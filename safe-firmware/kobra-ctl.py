#!/usr/bin/env python3
"""Host-side controller for supervised Kobra 2 Pro Klipper one-shot sessions."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

REPO = Path(__file__).resolve().parent.parent
KEY = REPO / "exploit/id_ed25519"
HOST = "192.168.3.45"


def ssh_base(port):
    return [
        "ssh",
        "-F", "/dev/null",
        "-i", str(KEY),
        "-p", str(port),
        "-o", "BatchMode=yes",
        "-o", "ConnectTimeout=5",
        "-o", "ServerAliveInterval=10",
        "-o", "StrictHostKeyChecking=no",
        "-o", "UserKnownHostsFile=/dev/null",
        "-o", "LogLevel=ERROR",
        f"root@{HOST}",
    ]


def ssh_run(port, cmd, stdin_bytes=None, timeout=60, check=True):
    return subprocess.run(
        ssh_base(port) + [cmd],
        input=stdin_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=timeout,
        check=check,
    )


def rescue_cmd(cmd, stdin_bytes=None, timeout=60):
    res = ssh_run(2222, cmd, stdin_bytes=stdin_bytes, timeout=timeout, check=False)
    if res.returncode != 0:
        sys.stderr.write(res.stderr.decode(errors="replace"))
        sys.stderr.write(res.stdout.decode(errors="replace"))
        raise SystemExit(res.returncode)
    return res.stdout.decode(errors="replace")


def cmd_rpc(args):
    params = json.loads(args.params) if args.params else None
    req = {"id": 2, "method": args.method, "_timeout": args.timeout}
    if params is not None:
        req["params"] = params
    if args.capture:
        req["_capture_output"] = True
    out = rescue_cmd("klipper-rpc", stdin_bytes=(json.dumps(req) + "\n").encode(), timeout=args.timeout + 15)
    print(out.strip())


def cmd_gcode(args):
    req = {
        "id": 2,
        "method": "gcode/script",
        "params": {"script": args.script},
        "_timeout": args.timeout,
        "_capture_output": True,
    }
    out = rescue_cmd("klipper-rpc", stdin_bytes=(json.dumps(req) + "\n").encode(), timeout=args.timeout + 15)
    parsed = json.loads(out)
    for line in parsed.get("output", []):
        print(line)
    if "error" in parsed:
        print("ERROR:", parsed["error"], file=sys.stderr)
        sys.exit(1)


def cmd_status(_args):
    out = rescue_cmd("klipper-status", timeout=20)
    data = json.loads(out)
    print(json.dumps(data, indent=2, sort_keys=True))


def cmd_start(args):
    if args.cfg:
        cfg_bytes = Path(args.cfg).read_bytes()
        print("Uploading override cfg:", rescue_cmd("klipper-put-cfg", stdin_bytes=cfg_bytes).strip())
        out = rescue_cmd("klipper-start-override", timeout=40)
    else:
        out = rescue_cmd("klipper-start", timeout=40)
    print(out.strip())


def cmd_put_gcode(args):
    data = Path(args.file).read_bytes()
    print("Uploaded gcode:", rescue_cmd("klipper-put-gcode", stdin_bytes=data, timeout=60).strip())


def cmd_estop(_args):
    print(rescue_cmd("klipper-estop", timeout=10).strip())


def cmd_stop(_args):
    print(rescue_cmd("klipper-stop", timeout=20).strip())


def cmd_logs(_args):
    print(rescue_cmd("klipper-logs", timeout=20))


def cmd_boot_once(args):
    old_boot = ssh_run(22, "cat /proc/sys/kernel/random/boot_id").stdout.decode().strip()
    print(f"Stock boot_id: {old_boot}")
    arm_cmd = f"/etc/kobra-rescue/boot-once.sh arm {args.limit} && /sbin/reboot"
    ssh_run(22, arm_cmd, timeout=15, check=False)
    print(f"Armed one-shot boot (limit={args.limit}s), waiting for port 2222...")
    deadline = time.time() + 90
    while time.time() < deadline:
        try:
            res = ssh_run(2222, "status", timeout=5, check=False)
            if res.returncode == 0:
                text = res.stdout.decode(errors="replace").strip()
                print("One-shot boot UP:")
                print(text)
                # Send initial heartbeat immediately
                hb = ssh_run(2222, "heartbeat", timeout=5, check=True)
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
            res = ssh_run(2222, "heartbeat", timeout=5, check=False)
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


def cmd_restore_stock(_args):
    old_boot = ""
    try:
        old_boot = ssh_run(2222, "status", timeout=5, check=False).stdout.decode().splitlines()[0].strip()
    except Exception:
        pass
    print("Stopping Klipper session (best-effort)...")
    try:
        ssh_run(2222, "klipper-stop", timeout=15, check=False)
    except Exception:
        pass
    print("Requesting return to stock via exit-worker...")
    try:
        ssh_run(2222, "exit-worker", timeout=10, check=False)
    except Exception:
        pass
    print("Waiting for stock system on port 22...")
    deadline = time.time() + 120
    while time.time() < deadline:
        try:
            res = ssh_run(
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
    sub = p.add_subparsers(dest="cmd", required=True)

    s = sub.add_parser("boot-once")
    s.add_argument("--limit", type=int, default=300)
    s.set_defaults(fn=cmd_boot_once)

    s = sub.add_parser("heartbeat")
    s.add_argument("--interval", type=float, default=4.0)
    s.add_argument("--duration", type=float, default=0.0)
    s.set_defaults(fn=cmd_heartbeat)

    s = sub.add_parser("start")
    s.add_argument("--cfg", help="local printer.cfg override to upload before starting")
    s.set_defaults(fn=cmd_start)

    s = sub.add_parser("status")
    s.set_defaults(fn=cmd_status)

    s = sub.add_parser("gcode")
    s.add_argument("script")
    s.add_argument("--timeout", type=float, default=60.0)
    s.set_defaults(fn=cmd_gcode)

    s = sub.add_parser("rpc")
    s.add_argument("method")
    s.add_argument("--params")
    s.add_argument("--capture", action="store_true")
    s.add_argument("--timeout", type=float, default=30.0)
    s.set_defaults(fn=cmd_rpc)

    s = sub.add_parser("put-gcode")
    s.add_argument("file")
    s.set_defaults(fn=cmd_put_gcode)

    s = sub.add_parser("estop")
    s.set_defaults(fn=cmd_estop)

    s = sub.add_parser("stop")
    s.set_defaults(fn=cmd_stop)

    s = sub.add_parser("logs")
    s.set_defaults(fn=cmd_logs)

    s = sub.add_parser("restore-stock")
    s.set_defaults(fn=cmd_restore_stock)

    args = p.parse_args()
    args.fn(args)


if __name__ == "__main__":
    main()
