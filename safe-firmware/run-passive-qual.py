#!/usr/bin/env python3
"""Passive hardware qualification of the full autonomous stack (ZERO motion, ZERO heating).

Verifies on the physical Kobra 2 Pro in a hardware-watchdog-protected one-shot boot:
  1. dsp_bridge v0.2.0 + unmodified Klipper v0.14.0 + Moonraker v0.11.0 + Mainsail v2.19.0 + Nginx
  2. Mainsail HTTP static UI, gzip assets, Moonraker HTTP API, and WebSocket JSON-RPC over LAN
  3. Thermistors (extruder PB13, bed PB14), endstops, PG9 probe, and all 4 TMC2209 drivers
  4. Multipart G-code upload/list/download/delete + config & log access via Nginx -> Moonraker
  5. Stability hold + per-component RAM (RSS/PSS), CPU, MemAvailable, and DSP latency/error telemetry
  6. Lifecycle & resilience: POST /printer/restart, POST /printer/emergency_stop,
     POST /printer/firmware_restart, and Klipper/Moonraker process restart recovery
  7. Clean transport teardown (0 kernel oops) and automatic return to stock firmware
"""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import time

REPO = Path(__file__).resolve().parent.parent
CTL = Path(__file__).resolve().parent / "kobra-ctl.py"
VERIFY = REPO / "dsp_bridge/scripts/verify_full_stack.py"


def run_ctl(host, *args, timeout=90, check=True):
    r = subprocess.run(
        [sys.executable, str(CTL), "--host", host] + list(args),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        timeout=timeout,
        check=False,
    )
    if check and r.returncode != 0:
        sys.stderr.write(f"kobra-ctl {args} failed rc={r.returncode}\nSTDOUT:\n{r.stdout}\nSTDERR:\n{r.stderr}\n")
        raise subprocess.CalledProcessError(r.returncode, r.args, r.stdout, r.stderr)
    return r


def format_mem_line(st):
    mi = st["meminfo_kb"]
    pr = st["processes"]
    return (
        f"MemAvail={mi['MemAvailable']/1024:.1f}MiB/{mi['MemTotal']/1024:.1f}MiB | "
        f"RSS(PSS) MiB: bridge={pr['dsp_bridge']['rss_kb']/1024:.2f}({pr['dsp_bridge']['pss_kb']/1024:.2f}) "
        f"klipper={pr['klipper']['rss_kb']/1024:.1f}({pr['klipper']['pss_kb']/1024:.1f}) "
        f"moonraker={pr['moonraker']['rss_kb']/1024:.1f}({pr['moonraker']['pss_kb']/1024:.1f}) "
        f"nginx={pr['nginx']['rss_kb']/1024:.1f}({pr['nginx']['pss_kb']/1024:.1f})"
    )


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--host", default=os.environ.get("KOBRA_HOST", "192.168.3.45"))
    p.add_argument("--hold", type=int, default=45, help="Stability hold duration in seconds")
    p.add_argument("--limit", type=int, default=420, help="One-shot session limit in seconds")
    args = p.parse_args()

    print(f"=== 1. Arming one-shot boot on {args.host} (limit={args.limit}s) ===", flush=True)
    print(run_ctl(args.host, "boot-once", "--limit", str(args.limit), timeout=120).stdout, flush=True)

    hb_proc = subprocess.Popen(
        [sys.executable, str(CTL), "--host", args.host, "heartbeat", "--interval", "4"],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )

    try:
        print("=== 2. Starting full autonomous stack (dsp_bridge + Klipper v0.14.0 + Moonraker v0.11.0 + Mainsail + Nginx) ===", flush=True)
        print(run_ctl(args.host, "stack-start", timeout=75).stdout, flush=True)

        print("=== 3. Verifying Mainsail UI, HTTP API, WebSocket, file upload, config/logs, and lifecycle ===", flush=True)
        subprocess.run(
            [sys.executable, str(VERIFY), "--url", f"http://{args.host}"],
            check=True,
            timeout=120,
        )

        print("=== 4. Process crash/restart resilience (Klipper restart + Moonraker restart) ===", flush=True)
        print(run_ctl(args.host, "stack-restart-klipper", timeout=75).stdout, flush=True)
        print(run_ctl(args.host, "stack-restart-moonraker", timeout=75).stdout, flush=True)

        print(f"=== 5. Stability hold ({args.hold}s) & resource measurement ===", flush=True)
        t0 = time.monotonic()
        while time.monotonic() - t0 < args.hold:
            st = json.loads(run_ctl(args.host, "stack-status", timeout=20).stdout)
            mr = st.get("moonraker_info", {})
            pr = st.get("printer", {})
            ms = pr.get("mcu", {}).get("last_stats", {})
            ext_t = pr.get("extruder", {}).get("temperature", 0.0)
            bed_t = pr.get("heater_bed", {}).get("temperature", 0.0)
            assert mr.get("klippy_state") == "ready", st
            assert pr["extruder"]["target"] == 0 and pr["heater_bed"]["target"] == 0
            print(
                f"t={time.monotonic()-t0:4.1f}s ext={ext_t:5.2f}C bed={bed_t:5.2f}C "
                f"freq={ms.get('freq')} srtt={ms.get('srtt')} inv={ms.get('bytes_invalid')} "
                f"retx={ms.get('bytes_retransmit')} | {format_mem_line(st)}",
                flush=True,
            )
            time.sleep(10)

        print("=== 6. Emergency stop (POST /printer/emergency_stop) verification ===", flush=True)
        import urllib.request
        req = urllib.request.Request(f"http://{args.host}/printer/emergency_stop", method="POST", data=b"")
        with urllib.request.urlopen(req, timeout=10) as r:
            assert r.status == 200
        time.sleep(1.0)
        st_estop = json.loads(run_ctl(args.host, "stack-status", timeout=20).stdout)
        mr_estop = st_estop.get("moonraker_info", {})
        print("post-estop moonraker_info:", json.dumps({
            "klippy_state": mr_estop.get("klippy_state"),
            "warnings": mr_estop.get("warnings"),
        }), flush=True)
        assert mr_estop.get("klippy_state") == "shutdown", st_estop

        print("=== 7. Clean stack stop & kernel log check ===", flush=True)
        run_ctl(args.host, "stack-stop", timeout=30)
        logs = run_ctl(args.host, "stack-logs", timeout=20).stdout
        print(logs[-3500:], flush=True)
        dmesg = run_ctl(args.host, "dmesg", timeout=15).stdout
        assert "Oops" not in dmesg and "BUG:" not in dmesg, f"Kernel error in dmesg:\n{dmesg}"
        print("=== PASSIVE_FULL_STACK_QUAL_PASS ===", flush=True)
    except Exception:
        print("=== DIAGNOSTIC DUMP ON FAILURE ===", flush=True)
        try:
            print(run_ctl(args.host, "stack-logs", timeout=20, check=False).stdout[-4000:], flush=True)
        except Exception as e:
            print(f"stack-logs failed: {e}", flush=True)
        try:
            print("=== dmesg ===", flush=True)
            print(run_ctl(args.host, "dmesg", timeout=15, check=False).stdout[-2500:], flush=True)
        except Exception as e:
            print(f"dmesg failed: {e}", flush=True)
        raise
    finally:
        hb_proc.terminate()
        try:
            hb_proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            hb_proc.kill()
        print("=== 7. Restoring stock system ===", flush=True)
        print(run_ctl(args.host, "restore-stock", timeout=130).stdout, flush=True)


if __name__ == "__main__":
    main()
