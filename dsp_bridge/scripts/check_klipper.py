#!/usr/bin/env python3
"""Test Klipper against the local DSP model and production pump.

Supports both minimal config verification and full Kobra 2 Pro hardware
configuration testing (`--printer-cfg`), including thermistor telemetry,
endstop/probe queries, TMC2209 UART register dumps, RESTART, emergency_stop,
and FIRMWARE_RESTART recovery.
"""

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


def rpc(path, method, params=None, timeout=5.0, capture_output=False):
    with socket.socket(socket.AF_UNIX) as conn:
        conn.settimeout(timeout)
        conn.connect(str(path))
        if capture_output:
            sub = {
                "id": 999999,
                "method": "gcode/subscribe_output",
                "params": {"response_template": {"out": 1}},
            }
            conn.sendall((json.dumps(sub) + "\x03").encode())
        req = {"id": 1, "method": method}
        if params is not None:
            req["params"] = params
        conn.sendall((json.dumps(req) + "\x03").encode())
        buf = bytearray()
        outputs = []
        while True:
            while b"\x03" not in buf:
                data = conn.recv(4096)
                if not data:
                    raise RuntimeError("Klipper closed the webhook")
                buf.extend(data)
            part, _, rest = buf.partition(b"\x03")
            buf = bytearray(rest)
            msg = json.loads(part.decode())
            if msg.get("out") == 1 and "params" in msg:
                resp = msg["params"].get("response")
                if resp is not None:
                    outputs.append(resp)
                continue
            if msg.get("id") == 999999:
                continue
            if msg.get("id") == 1:
                if "error" in msg:
                    raise RuntimeError(f"Klipper RPC error on {method}: {msg['error']}")
                res = msg.get("result")
                return (res, outputs) if capture_output else res


def wait_for_state(webhook, want_state, timeout, procs):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        for name, proc in procs.items():
            if proc.poll() is not None:
                raise RuntimeError(f"process {name} exited with rc={proc.returncode}")
        if webhook.exists():
            try:
                info = rpc(webhook, "info", timeout=2.0)
                last = info
                if info["state"] == want_state:
                    return info
                if want_state == "ready" and info["state"] in ("error", "shutdown"):
                    raise RuntimeError(f"Klipper entered {info['state']}: {info['state_message']}")
            except OSError:
                pass
        time.sleep(0.1)
    raise RuntimeError(f"timed out waiting for Klipper state={want_state} (last={last})")


def process_sample(process):
    task = Path("/proc") / str(process.pid)
    stat = (task / "stat").read_text().rsplit(")", 1)[1].split()
    fields = dict(line.split(":", 1) for line in (task / "status").read_text().splitlines())
    return int(stat[11]) + int(stat[12]), int(fields["VmRSS"].split()[0])


def prepare_cfg(src_cfg, port, gcodes_dir, dst_cfg):
    lines = []
    # This model has only the DSP. Keep the printer settings, excluding
    # the Linux SPI accelerometer and its calibration module.
    skip = False
    for line in src_cfg.read_text().splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            skip = stripped in ("[mcu host]", "[lis2dw hotend]", "[resonance_tester]")
        if skip:
            continue
        if stripped.startswith("serial:"):
            lines.append(f"serial: {port}")
        elif stripped.startswith("path:"):
            lines.append(f"path: {gcodes_dir}")
        else:
            lines.append(line)
    dst_cfg.write_text("\n".join(lines) + "\n")


def run(args, work):
    if args.klippy_tree is None:
        revision = subprocess.check_output(
            ["git", "-C", str(args.checkout), "rev-parse", f"{args.revision}^{{commit}}"],
            text=True,
        ).strip()
        archive = subprocess.check_output(
            ["git", "-C", str(args.checkout), "archive", revision, "klippy"]
        )
        source = work / "upstream"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        (source / "klippy/.version").write_text(revision + "\n")
    else:
        source = args.klippy_tree.resolve()
        revision = (source / "klippy/.version").read_text().strip()

    dictionary = args.dictionary.resolve()
    if hashlib.sha256(dictionary.read_bytes()).hexdigest() != FACTORY_SHA256:
        raise ValueError("this integration check requires the recorded factory dictionary")

    if args.probe:
        with ExitStack() as stack:
            log = stack.enter_context((work / "probe-mcu.log").open("w"))
            peer = work / "probe.sock"
            backend = spawn(
                stack,
                [sys.executable, SCRIPTS / "fake_dsp.py", peer, dictionary, "--drop-first"],
                stdout=log,
                stderr=log,
            )
            await_socket(peer, backend)
            subprocess.run([args.bridge.resolve(), "sim-probe", peer], check=True, timeout=15)

    full_hw = args.printer_cfg is not None
    with ExitStack() as stack:
        backend_log = work / "simulator.log"
        log = stack.enter_context(backend_log.open("w"))
        sim_socket = work / "dsp.sock"
        fake_cmd = [sys.executable, SCRIPTS / "fake_dsp.py", sim_socket, dictionary, "--drop-first"]
        if full_hw:
            fake_cmd.append("--full-hw")
        else:
            fake_cmd.extend(["--minimal-config", "--clock-freq", "200000000"])
        backend = spawn(stack, fake_cmd, stdout=log, stderr=log)
        await_socket(sim_socket, backend)

        bridge_log = stack.enter_context((work / "bridge.log").open("w"))
        bridge_args = [
            args.bridge.resolve(),
            "simulate",
            sim_socket,
            "--compat",
            args.compat,
        ]
        if args.drop_doorbells:
            bridge_args.append("--drop-doorbells")
        if args.test_lifecycle:
            bridge_args.append("--persist")
        bridge = spawn(stack, bridge_args, stdout=subprocess.PIPE, stderr=bridge_log, text=True)

        with selectors.DefaultSelector() as selector:
            selector.register(bridge.stdout, selectors.EVENT_READ)
            if not selector.select(5):
                raise RuntimeError("bridge did not report its PTY")
            ready = bridge.stdout.readline().strip()
        if not ready.startswith("PTY_READY /dev/pts/"):
            raise RuntimeError(f"invalid PTY readiness: {ready}")
        port = ready.split()[1]

        gcodes = work / "gcodes"
        gcodes.mkdir()
        cfg = work / "printer.cfg"
        if full_hw:
            prepare_cfg(args.printer_cfg, port, gcodes, cfg)
        else:
            cfg.write_text(
                f"[mcu]\nserial: {port}\nrestart_method: command\n"
                "[printer]\nkinematics: none\nmax_velocity: 10\nmax_accel: 10\n"
            )

        webhook = work / "klippy.sock"
        klippy_log = stack.enter_context((work / "klippy-console.log").open("w"))
        host = spawn(
            stack,
            [
                args.python,
                source / "klippy/klippy.py",
                cfg,
                "-a",
                webhook,
                "-l",
                work / "klippy.log",
                "-I",
                work / "gcode.pty",
            ],
            stdout=klippy_log,
            stderr=klippy_log,
            cwd=source,
        )
        procs = {"host": host, "bridge": bridge, "backend": backend}
        wait_for_state(webhook, "ready", args.timeout, procs)
        samples = [process_sample(p) for p in (host, bridge, backend)]
        stable_since = time.monotonic()

        if full_hw:
            # Ready can precede the first ADC report.
            deadline = time.monotonic() + 3.
            while True:
                status = rpc(
                    webhook,
                    "objects/query",
                    {"objects": {"mcu": None, "extruder": None, "heater_bed": None}},
                )["status"]
                if all(status[h]["temperature"] for h in ("extruder", "heater_bed")):
                    break
                if time.monotonic() >= deadline:
                    break
                time.sleep(.1)
            clock_freq = status["mcu"]["mcu_constants"]["CLOCK_FREQ"]
            assert int(clock_freq) == 200_000_000, f"unexpected CLOCK_FREQ={clock_freq}"
            ext_t = status["extruder"]["temperature"]
            bed_t = status["heater_bed"]["temperature"]
            assert 15.0 <= ext_t <= 35.0, f"unexpected simulated extruder temp {ext_t}"
            assert 15.0 <= bed_t <= 35.0, f"unexpected simulated bed temp {bed_t}"

            _, endstop_out = rpc(
                webhook, "gcode/script", {"script": "QUERY_ENDSTOPS"}, capture_output=True
            )
            assert any(
                "stepper_x:open" in l and "stepper_y:open" in l and "stepper_z:open" in l
                for l in endstop_out
            ), endstop_out
            _, probe_out = rpc(
                webhook, "gcode/script", {"script": "QUERY_PROBE"}, capture_output=True
            )
            assert any("open" in l for l in probe_out), probe_out
            for stepper in ("stepper_x", "stepper_y", "stepper_z", "extruder"):
                _, tmc_out = rpc(
                    webhook,
                    "gcode/script",
                    {"script": f"DUMP_TMC STEPPER={stepper}"},
                    capture_output=True,
                )
                assert any("version=0x21" in l for l in tmc_out), f"{stepper} DUMP_TMC: {tmc_out}"
            print(
                f"Full hardware checks PASS: CLOCK_FREQ={clock_freq} ext={ext_t:.2f}C bed={bed_t:.2f}C endstops+probe+4xTMC2209 ok"
            )

        while time.monotonic() - stable_since < args.ready_seconds:
            info = rpc(webhook, "info")
            if info["state"] != "ready":
                raise RuntimeError(f"Klipper left ready: {info}")
            time.sleep(0.2)

        elapsed = time.monotonic() - stable_since
        ticks = os.sysconf("SC_CLK_TCK")
        for name, process, (initial, _) in zip(
            ("Klipper", "bridge", "DSP model"), (host, bridge, backend), samples
        ):
            cpu, rss = process_sample(process)
            print(f"{name}: RSS={rss} KiB, CPU(one core)={(cpu - initial) / ticks / elapsed:.1%}")

        if args.test_lifecycle:
            # 1. Host RESTART (keeps DSP configured, tests persistent PTY reconnect).
            rpc(webhook, "gcode/script", {"script": "RESTART"}, timeout=10.0)
            time.sleep(0.5)
            wait_for_state(webhook, "ready", 20.0, procs)
            print("Lifecycle PASS: RESTART -> ready")

            # 2. Emergency Stop (M112) -> shutdown.
            rpc(webhook, "emergency_stop", timeout=5.0)
            wait_for_state(webhook, "shutdown", 10.0, procs)
            print("Lifecycle PASS: emergency_stop -> shutdown")

            # 3. FIRMWARE_RESTART -> DSP reset + re-handshake -> ready.
            rpc(webhook, "gcode/script", {"script": "FIRMWARE_RESTART"}, timeout=10.0)
            time.sleep(0.5)
            wait_for_state(webhook, "ready", 20.0, procs)
            print("Lifecycle PASS: FIRMWARE_RESTART -> ready")

        counts = Counter(backend_log.read_text().splitlines())
        required = ("identify", "get_uptime", "get_clock", "allocate_oids", "finalize_config", "get_config")
        if any(not counts[name] for name in required):
            raise RuntimeError(f"incomplete simulated session: {counts}")
        if not counts["fault: dropped first accepted block"]:
            raise RuntimeError("retransmission fault did not run")
        print(f"Klipper {revision}: PASS; " + ", ".join(f"{name}={counts[name]}" for name in required))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("checkout", type=Path)
    parser.add_argument("revision")
    parser.add_argument("dictionary", type=Path)
    parser.add_argument("--bridge", type=Path, default=Path("target/debug/dsp_bridge"))
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--klippy-tree", type=Path, help="use a prebuilt tree with a matching .version")
    parser.add_argument("--printer-cfg", type=Path, help="run full hardware config simulation")
    parser.add_argument("--compat", choices=("v14", "legacy", "raw"), default="v14")
    parser.add_argument("--timeout", type=int, default=35)
    parser.add_argument("--ready-seconds", type=float, default=3)
    parser.add_argument("--drop-doorbells", action="store_true")
    parser.add_argument("--probe", action="store_true")
    parser.add_argument("--test-lifecycle", action="store_true", help="test RESTART, estop, FIRMWARE_RESTART")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="kobra-sim-") as directory:
        work = Path(directory)
        try:
            run(args, work)
        except Exception:
            for filename in ("probe-mcu.log", "simulator.log", "bridge.log", "klippy-console.log", "klippy.log"):
                path = work / filename
                if path.exists():
                    print(f"--- {filename} ---", file=sys.stderr)
                    print("\n".join(path.read_text(errors="replace").splitlines()[-40:]), file=sys.stderr)
            raise


if __name__ == "__main__":
    main()
