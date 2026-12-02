#!/usr/bin/env python3
"""Test a Klipper checkout on the local DSP model and production pump."""

import argparse
from collections import Counter
from contextlib import ExitStack
import hashlib
import io
import json
import os
from pathlib import Path
import selectors
import socket
import subprocess
import sys
import tarfile
import tempfile
import time

from klipper_config_compat import adapt

SCRIPTS = Path(__file__).resolve().parent
FACTORY_SHA256 = "df6dc4a90d63e766811692fed1020d7a0945a8f9fb8af7597c8b40e023e66852"


def spawn(stack, argv, **kwargs):
    process = subprocess.Popen([str(arg) for arg in argv], **kwargs)

    def stop():
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        if process.stdout is not None:
            process.stdout.close()

    stack.callback(stop)
    return process


def await_socket(path, process):
    for _ in range(150):
        if path.exists():
            return
        if process.poll() is not None:
            break
        time.sleep(0.02)
    raise RuntimeError(f"server did not create {path.name}")


def get_state(path):
    with socket.socket(socket.AF_UNIX) as conn:
        conn.settimeout(1)
        conn.connect(str(path))
        conn.sendall(b'{"id": 1, "method": "info"}\x03')
        result = bytearray()
        while b"\x03" not in result:
            data = conn.recv(4096)
            if not data:
                raise RuntimeError("Klipper closed the webhook")
            result.extend(data)
        return json.loads(result.split(b"\x03", 1)[0])["result"]


def process_sample(process):
    task = Path("/proc") / str(process.pid)
    # Fields after (comm) start at field 3. utime and stime are fields 14 and 15.
    stat = (task / "stat").read_text().rsplit(")", 1)[1].split()
    fields = dict(line.split(":", 1) for line in (task / "status").read_text().splitlines())
    return int(stat[11]) + int(stat[12]), int(fields["VmRSS"].split()[0])


def run(args, work):
    revision = subprocess.check_output(
        ["git", "-C", str(args.checkout), "rev-parse", f"{args.revision}^{{commit}}"], text=True
    ).strip()
    if args.klippy_tree is None:
        archive = subprocess.check_output(
            ["git", "-C", str(args.checkout), "archive", revision, "klippy"]
        )
        source = work / "upstream"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        (source / "klippy/.version").write_text(revision + "\n")
        if args.config_compat:
            adapt(source, revision)
    else:
        source = args.klippy_tree.resolve()
        if (source / "klippy/.version").read_text().strip() != revision:
            raise ValueError("packaged Klipper revision does not match the requested checkout")

    dictionary = args.dictionary.resolve()
    if hashlib.sha256(dictionary.read_bytes()).hexdigest() != FACTORY_SHA256:
        raise ValueError("this integration check requires the recorded factory dictionary")
    if args.probe:
        with ExitStack() as stack:
            log = stack.enter_context((work / "probe-mcu.log").open("w"))
            peer = work / "probe.sock"
            backend = spawn(stack, [sys.executable, SCRIPTS / "fake_dsp.py", peer, dictionary, "--drop-first"],
                            stdout=log, stderr=log)
            await_socket(peer, backend)
            subprocess.run([args.bridge.resolve(), "sim-probe", peer], check=True, timeout=15)

    with ExitStack() as stack:
        backend_log = work / "simulator.log"
        log = stack.enter_context(backend_log.open("w"))
        sim_socket = work / "dsp.sock"
        backend = spawn(stack, [sys.executable, SCRIPTS / "fake_dsp.py", sim_socket, dictionary,
                                "--drop-first", "--minimal-config"], stdout=log, stderr=log)
        await_socket(sim_socket, backend)
        bridge_log = stack.enter_context((work / "bridge.log").open("w"))
        bridge_args = [args.bridge.resolve(), "simulate", sim_socket]
        if args.drop_doorbells:
            bridge_args.append("--drop-doorbells")
        bridge = spawn(stack, bridge_args, stdout=subprocess.PIPE, stderr=bridge_log, text=True)
        with selectors.DefaultSelector() as selector:
            selector.register(bridge.stdout, selectors.EVENT_READ)
            if not selector.select(3):
                raise RuntimeError("bridge did not report its PTY")
            ready = bridge.stdout.readline().strip()
        if not ready.startswith("PTY_READY /dev/pts/"):
            raise RuntimeError(f"invalid PTY readiness: {ready}")
        port = ready.split()[1]
        cfg = work / "printer.cfg"
        cfg.write_text(f"[mcu]\nserial: {port}\nrestart_method: command\n"
                       "[printer]\nkinematics: none\nmax_velocity: 10\nmax_accel: 10\n")
        webhook = work / "klippy.sock"
        klippy_log = stack.enter_context((work / "klippy-console.log").open("w"))
        host = spawn(stack, [args.python, source / "klippy/klippy.py", cfg, "-a", webhook,
                              "-l", work / "klippy.log", "-I", work / "gcode.pty"],
                     stdout=klippy_log, stderr=klippy_log, cwd=source)
        deadline = time.monotonic() + args.timeout
        stable_since = None
        samples = None
        while time.monotonic() < deadline:
            if host.poll() is not None or bridge.poll() is not None or backend.poll() is not None:
                raise RuntimeError("a test process exited")
            if webhook.exists():
                try:
                    state = get_state(webhook)
                except (OSError, RuntimeError):
                    time.sleep(0.1)
                    continue
                if state["state"] in ("shutdown", "error"):
                    message = state["state_message"]
                    if args.expect_error and args.expect_error in message:
                        counts = Counter(backend_log.read_text().splitlines())
                        if not counts["identify"] or not counts["get_clock"]:
                            raise RuntimeError("expected mismatch occurred before the transport test")
                        print(f"Klipper {revision}: reproduced {args.expect_error}")
                        return
                    raise RuntimeError(message)
                if state["state"] == "ready":
                    if stable_since is None:
                        stable_since = time.monotonic()
                        samples = [process_sample(p) for p in (host, bridge, backend)]
                    if time.monotonic() - stable_since >= args.ready_seconds:
                        break
                else:
                    stable_since = None
            time.sleep(0.1)
        else:
            raise RuntimeError("Klipper did not become and remain ready")
        counts = Counter(backend_log.read_text().splitlines())
        required = ("identify", "get_uptime", "get_clock", "allocate_oids", "finalize_config", "get_config")
        if any(not counts[name] for name in required) or counts["get_clock"] < 10:
            raise RuntimeError(f"incomplete simulated session: {counts}")
        allowed = {*required, "fault: dropped first accepted block"}
        if set(counts) - allowed:
            raise RuntimeError(f"unexpected messages from the minimal profile: {set(counts) - allowed}")
        if not counts["fault: dropped first accepted block"]:
            raise RuntimeError("retransmission fault did not run")
        if args.expect_error:
            raise RuntimeError("Klipper became ready despite the expected incompatibility")
        print(f"Klipper {revision}: ready; " + ", ".join(f"{name}={counts[name]}" for name in required))
        elapsed = time.monotonic() - stable_since
        ticks = os.sysconf("SC_CLK_TCK")
        for name, process, (initial, _) in zip(
            ("Klipper", "bridge", "DSP model"), (host, bridge, backend), samples
        ):
            cpu, rss = process_sample(process)
            print(f"{name}: RSS={rss} KiB, CPU(one core)={(cpu - initial) / ticks / elapsed:.1%}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("checkout", type=Path)
    parser.add_argument("revision")
    parser.add_argument("dictionary", type=Path)
    parser.add_argument("--bridge", type=Path, default=Path("target/debug/dsp_bridge"))
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--klippy-tree", type=Path, help="use a prebuilt tree with a matching .version")
    parser.add_argument("--config-compat", action="store_true", help="adapt the reviewed modern config query")
    parser.add_argument("--timeout", type=int, default=35)
    parser.add_argument("--ready-seconds", type=float, default=3)
    parser.add_argument("--drop-doorbells", action="store_true")
    parser.add_argument("--probe", action="store_true")
    parser.add_argument("--expect-error", help="assert a known upstream compatibility error")
    args = parser.parse_args()
    if not 3 <= args.ready_seconds < args.timeout:
        parser.error("--ready-seconds must be at least 3 and shorter than --timeout")
    if args.config_compat and (args.klippy_tree is not None or args.expect_error is not None):
        parser.error("--config-compat requires a fresh archived checkout and a positive test")
    with tempfile.TemporaryDirectory(prefix="kobra-sim-") as directory:
        work = Path(directory)
        try:
            run(args, work)
        except Exception:
            for filename in ("probe-mcu.log", "simulator.log", "bridge.log", "klippy-console.log", "klippy.log"):
                path = work / filename
                if path.exists():
                    print(f"--- {filename} ---", file=sys.stderr)
                    print("\n".join(path.read_text(errors="replace").splitlines()[-30:]), file=sys.stderr)
            raise


if __name__ == "__main__":
    main()
