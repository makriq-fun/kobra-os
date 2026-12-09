#!/usr/bin/env python3
"""Host-side deployment and control CLI for Kobra 2 Pro one-shot firmware sessions."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

REPO = Path(__file__).resolve().parent.parent
DEFAULT_KEY = Path(os.environ.get("KOBRA_SSH_KEY", os.path.expanduser("~/.ssh/id_ed25519")))
DEFAULT_HOST = os.environ.get("KOBRA_HOST", "kobra.local")


def ssh_base(host, key, port):
    return [
        "ssh",
        "-F", "/dev/null",
        "-i", str(key),
        "-p", str(port),
        "-o", "BatchMode=yes",
        "-o", "ConnectTimeout=5",
        "-o", "ServerAliveInterval=10",
        "-o", "StrictHostKeyChecking=no",
        "-o", "UserKnownHostsFile=/dev/null",
        "-o", "LogLevel=ERROR",
        f"root@{host}",
    ]


def ssh_run(args, port, cmd, stdin_bytes=None, timeout=60, check=True):
    return subprocess.run(
        ssh_base(args.host, args.key, port) + [cmd],
        input=stdin_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=timeout,
        check=check,
    )


def rescue_cmd(args, cmd, stdin_bytes=None, timeout=60):
    res = ssh_run(args, 2222, cmd, stdin_bytes=stdin_bytes, timeout=timeout, check=False)
    if res.returncode != 0:
        sys.stderr.write(res.stderr.decode(errors="replace"))
        sys.stderr.write(res.stdout.decode(errors="replace"))
        raise SystemExit(res.returncode)
    return res.stdout.decode(errors="replace")


def cmd_deploy(args):
    bundle = Path(args.bundle).resolve()
    if not (bundle / "bin/dsp_bridge").is_file() or not (bundle / "bin/kobra-stack").is_file():
        raise SystemExit(f"Invalid firmware bundle directory: {bundle}")

    # Verify printer is in stock mode on port 22.
    res = ssh_run(args, 22, "cmp -s /etc/rc.local /rom/etc/rc.local && echo stock_ok", timeout=10)
    if "stock_ok" not in res.stdout.decode():
        raise SystemExit("Printer is not in stock mode on port 22; refusing deploy")

    # 1. Update /etc/kobra-rescue/{dsp_bridge,rescue-command.sh,boot-once.sh}.
    bridge_bytes = (bundle / "bin/dsp_bridge").read_bytes()
    bridge_sha = hashlib.sha256(bridge_bytes).hexdigest()
    ssh_run(
        args,
        22,
        "cat > /etc/kobra-rescue/dsp_bridge.new && chmod 0700 /etc/kobra-rescue/dsp_bridge.new && mv -f /etc/kobra-rescue/dsp_bridge.new /etc/kobra-rescue/dsp_bridge",
        stdin_bytes=bridge_bytes,
        timeout=30,
    )
    remote_sha = ssh_run(args, 22, "sha256sum /etc/kobra-rescue/dsp_bridge").stdout.decode().split()[0]
    if remote_sha != bridge_sha:
        raise SystemExit(f"dsp_bridge SHA-256 mismatch: local={bridge_sha} remote={remote_sha}")

    for name in ("rescue-command.sh", "boot-once.sh"):
        content = (REPO / "firmware" / name).read_bytes()
        ssh_run(
            args,
            22,
            f"cat > /etc/kobra-rescue/{name}.new && chmod 0700 /etc/kobra-rescue/{name}.new && mv -f /etc/kobra-rescue/{name}.new /etc/kobra-rescue/{name}",
            stdin_bytes=content,
            timeout=15,
        )
    print(f"Updated /etc/kobra-rescue (dsp_bridge sha256={bridge_sha[:16]}...)", flush=True)

    # 2. Stream compressed firmware bundle to /mnt/UDISK/.kobra-klipper/bundle.new and swap atomically.
    print(f"Streaming {bundle} to /mnt/UDISK/.kobra-klipper/bundle ...", flush=True)
    tar_proc = subprocess.Popen(
        ["tar", "-cz", "-C", str(bundle), "."],
        stdout=subprocess.PIPE,
    )
    remote_script = (
        "set -eu; "
        "mkdir -p /mnt/UDISK/.kobra-klipper; "
        "rm -rf /mnt/UDISK/.kobra-klipper/bundle.new /mnt/UDISK/.klipper-trial; "
        "mkdir -p /mnt/UDISK/.kobra-klipper/bundle.new; "
        "tar -xz -C /mnt/UDISK/.kobra-klipper/bundle.new; "
        "rm -rf /mnt/UDISK/.kobra-klipper/bundle.old; "
        "[ ! -d /mnt/UDISK/.kobra-klipper/bundle ] || mv /mnt/UDISK/.kobra-klipper/bundle /mnt/UDISK/.kobra-klipper/bundle.old; "
        "mv /mnt/UDISK/.kobra-klipper/bundle.new /mnt/UDISK/.kobra-klipper/bundle; "
        "rm -rf /mnt/UDISK/.kobra-klipper/bundle.old; "
        "sync; "
        "du -sh /mnt/UDISK/.kobra-klipper/bundle /mnt/UDISK/.kobra-klipper/bundle/*"
    )
    ssh_proc = subprocess.Popen(
        ssh_base(args.host, args.key, 22) + [remote_script],
        stdin=tar_proc.stdout,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    tar_proc.stdout.close()
    out, err = ssh_proc.communicate(timeout=300)
    tar_rc = tar_proc.wait()
    if tar_rc != 0 or ssh_proc.returncode != 0:
        sys.stderr.write(err.decode(errors="replace"))
        raise SystemExit(f"Deploy failed: tar_rc={tar_rc} ssh_rc={ssh_proc.returncode}")
    print(out.decode(errors="replace").strip())

    # 3. Verify installed ARMv7 dsp_bridge selftest directly on printer (safe read-only test).
    st = ssh_run(args, 22, "/mnt/UDISK/.kobra-klipper/bundle/bin/dsp_bridge selftest", timeout=20)
    print(st.stdout.decode(errors="replace").strip())


def cmd_boot_once(args):
    old_boot = ssh_run(args, 22, "cat /proc/sys/kernel/random/boot_id").stdout.decode().strip()
    print(f"Stock boot_id: {old_boot}")
    arm_cmd = f"/etc/kobra-rescue/boot-once.sh arm {args.limit} && /sbin/reboot"
    ssh_run(args, 22, arm_cmd, timeout=15, check=False)
    print(f"Armed one-shot boot (limit={args.limit}s), waiting for port 2222...")
    deadline = time.time() + 90
    while time.time() < deadline:
        try:
            res = ssh_run(args, 2222, "status", timeout=5, check=False)
            if res.returncode == 0:
                text = res.stdout.decode(errors="replace").strip()
                print("One-shot boot UP:")
                print(text)
                hb = ssh_run(args, 2222, "heartbeat", timeout=5, check=True)
                print("Initial heartbeat ok:", hb.stdout.decode().strip())
                return
        except subprocess.TimeoutExpired:
            pass
        time.sleep(2)
    raise SystemExit("Timed out waiting for one-shot boot on port 2222")


def cmd_heartbeat(args):
    print(f"Heartbeat loop started (interval={args.interval}s, duration={args.duration}s)...", flush=True)
    end = time.time() + args.duration if args.duration > 0 else float("inf")
    fails = 0
    while time.time() < end:
        try:
            res = ssh_run(args, 2222, "heartbeat", timeout=5, check=False)
            if res.returncode == 0:
                fails = 0
            else:
                fails += 1
                print(f"heartbeat rc={res.returncode}", file=sys.stderr, flush=True)
        except Exception as e:
            fails += 1
            print(f"heartbeat err={e}", file=sys.stderr, flush=True)
        if fails >= 5:
            raise SystemExit("heartbeat failed 5 times in a row")
        time.sleep(args.interval)


def cmd_stack_simple(args):
    out = rescue_cmd(args, args.rescue_op, timeout=args.timeout)
    if args.pretty_json:
        print(json.dumps(json.loads(out), indent=2, sort_keys=True))
    else:
        print(out.strip())


def cmd_restore_stock(args):
    old_boot = ""
    try:
        old_boot = ssh_run(args, 2222, "status", timeout=5, check=False).stdout.decode().splitlines()[0].strip()
    except Exception:
        pass
    print("Stopping firmware stack cleanly (best-effort)...")
    try:
        ssh_run(args, 2222, "stack-stop", timeout=20, check=False)
    except Exception:
        pass
    print("Requesting return to stock via exit-worker...")
    try:
        ssh_run(args, 2222, "exit-worker", timeout=10, check=False)
    except Exception:
        pass
    print("Waiting for stock system on port 22...")
    deadline = time.time() + 120
    while time.time() < deadline:
        try:
            res = ssh_run(
                args,
                22,
                "cat /proc/sys/kernel/random/boot_id; cmp -s /etc/rc.local /rom/etc/rc.local && echo rc.local=stock; echo app_pid=$(pidof app); cat /etc/kobra-rescue/last-result 2>/dev/null || true",
                timeout=5,
                check=False,
            )
            out = res.stdout.decode()
            lines = out.splitlines()
            new_boot = lines[0].strip() if lines else ""
            has_app = any(l.startswith("app_pid=") and len(l) > len("app_pid=") for l in lines)
            if res.returncode == 0 and "rc.local=stock" in out and has_app and (not old_boot or new_boot != old_boot):
                print("Stock system restored:")
                print(out.strip())
                return
        except subprocess.TimeoutExpired:
            pass
        time.sleep(3)
    raise SystemExit("Timed out waiting for stock system on port 22")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--host", default=DEFAULT_HOST, help="Printer IP or hostname")
    p.add_argument("--key", type=Path, default=DEFAULT_KEY, help="SSH private key path")
    sub = p.add_subparsers(dest="cmd", required=True)

    s = sub.add_parser("deploy", help="Deploy Nix firmware bundle to printer (stock mode)")
    s.add_argument("--bundle", default=str(REPO / "result-bundle"), help="Built Nix firmware-bundle path")
    s.set_defaults(fn=cmd_deploy)

    s = sub.add_parser("boot-once")
    s.add_argument("--limit", type=int, default=600)
    s.set_defaults(fn=cmd_boot_once)

    s = sub.add_parser("heartbeat")
    s.add_argument("--interval", type=float, default=4.0)
    s.add_argument("--duration", type=float, default=0.0)
    s.set_defaults(fn=cmd_heartbeat)

    for name, op, timeout, pretty in (
        ("stack-start", "stack-start", 60, True),
        ("stack-stop", "stack-stop", 30, False),
        ("stack-status", "stack-status", 20, True),
        ("stack-estop", "stack-estop", 15, False),
        ("stack-logs", "stack-logs", 20, False),
        ("stack-restart-klipper", "stack-restart-klipper", 60, True),
        ("stack-restart-moonraker", "stack-restart-moonraker", 60, True),
        ("stack-reset-configs", "stack-reset-configs", 15, False),
        ("dmesg", "dmesg-tail", 15, False),
    ):
        s = sub.add_parser(name)
        s.set_defaults(fn=cmd_stack_simple, rescue_op=op, timeout=timeout, pretty_json=pretty)

    s = sub.add_parser("restore-stock")
    s.set_defaults(fn=cmd_restore_stock)

    args = p.parse_args()
    args.fn(args)


if __name__ == "__main__":
    main()
