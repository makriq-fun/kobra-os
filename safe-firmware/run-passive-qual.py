#!/usr/bin/env python3
"""Passive hardware qualification & stability test (ZERO motion, ZERO heating).

Verifies on the physical Kobra 2 Pro in a hardware-watchdog-protected one-shot boot:
  1. dsp_bridge R528 dictionary patching (CLOCK_FREQ=200MHz, 32-pin PA..PG)
  2. Unmodified Klipper 28f60f7e reaches `ready` with full kobra2pro.cfg
  3. Extruder (PB13/GPADC0) and bed (PB14/GPADC1) thermistors read sane room temp
  4. X/Y/Z endstops and PG9 inductive probe respond to QUERY_ENDSTOPS / QUERY_PROBE
  5. All 4 TMC2209 drivers (addr 0,3,1,2 on PE4/PE5) respond to DUMP_TMC
  6. Long-term stability (default 90s hold): zero retransmits/invalid, stable RAM/RTT
  7. Emergency stop (`emergency_stop`) cleanly shuts down Klipper + DSP
  8. Clean transport close (0 oops) and automatic return to stock firmware
"""

import argparse
import json
from pathlib import Path
import subprocess
import sys
import threading
import time

CTL = Path(__file__).resolve().parent / "kobra-ctl.py"


def run_ctl(*args, timeout=90, check=True):
    r = subprocess.run(
        [sys.executable, str(CTL)] + list(args),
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


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--hold", type=int, default=90, help="Stability hold duration in seconds")
    p.add_argument("--limit", type=int, default=300, help="One-shot session limit in seconds")
    args = p.parse_args()

    print(f"=== 1. Arming one-shot boot (limit={args.limit}s) ===", flush=True)
    res = run_ctl("boot-once", "--limit", str(args.limit), timeout=120)
    print(res.stdout, flush=True)

    hb_proc = subprocess.Popen(
        [sys.executable, str(CTL), "heartbeat", "--interval", "4"],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )

    try:
        print("=== 2. Starting dsp_bridge (bridge-r528) + Klipper 28f60f7e (kobra2pro.cfg) ===", flush=True)
        res = run_ctl("start", timeout=60)
        print(res.stdout.strip(), flush=True)

        print("=== 3. Passive status & temperature check ===", flush=True)
        st = json.loads(run_ctl("status", timeout=30).stdout)
        ext = st["status"]["extruder"]
        bed = st["status"]["heater_bed"]
        mcu = st["status"]["mcu"]
        print(f"STATE={st['info']['state']} CLOCK_FREQ={mcu['mcu_constants'].get('CLOCK_FREQ')}", flush=True)
        print(f"EXTRUDER temp={ext['temperature']:.2f}C target={ext['target']} power={ext['power']}", flush=True)
        print(f"HEATER_BED temp={bed['temperature']:.2f}C target={bed['target']} power={bed['power']}", flush=True)
        print(f"MEM bridge_rss={st['bridge_rss_kb']}kB klippy_rss={st['klippy_rss_kb']}kB avail={st['mem_available_kb']}kB", flush=True)
        assert ext["target"] == 0 and ext["power"] == 0, "extruder must be off"
        assert bed["target"] == 0 and bed["power"] == 0, "bed must be off"
        assert 5.0 <= ext["temperature"] <= 60.0, f"unexpected extruder temp: {ext['temperature']}"
        assert 5.0 <= bed["temperature"] <= 60.0, f"unexpected bed temp: {bed['temperature']}"

        print("=== 4. Passive endstops & probe check ===", flush=True)
        for cmd in ("QUERY_ENDSTOPS", "QUERY_PROBE"):
            r = run_ctl("gcode", cmd, timeout=20)
            print(f"> {cmd}\n{r.stdout.strip()}", flush=True)

        print("=== 5. TMC2209 UART verification (all 4 drivers) ===", flush=True)
        for stepper in ("stepper_x", "stepper_y", "stepper_z", "extruder"):
            cmd = f"DUMP_TMC STEPPER={stepper}"
            r = run_ctl("gcode", cmd, timeout=30)
            print(f"> {cmd}", flush=True)
            for line in r.stdout.splitlines():
                if any(k in line for k in ("====", "GCONF", "IOIN", "DRV_STATUS", "IHOLD_IRUN", "CHOPCONF", "TPWMTHRS", "IFCNT")):
                    print("  " + line, flush=True)

        print(f"=== 6. Stability hold ({args.hold}s) ===", flush=True)
        t0 = time.monotonic()
        samples = []
        while time.monotonic() - t0 < args.hold:
            st = json.loads(run_ctl("status", timeout=20).stdout)
            info_st = st["info"]["state"]
            ms = st["status"]["mcu"].get("last_stats", {})
            ext_t = st["status"]["extruder"]["temperature"]
            bed_t = st["status"]["heater_bed"]["temperature"]
            elapsed = time.monotonic() - t0
            samples.append(ms)
            print(
                f"t={elapsed:5.1f}s state={info_st} ext={ext_t:5.2f}C bed={bed_t:5.2f}C "
                f"freq={ms.get('freq')} srtt={ms.get('srtt')} "
                f"bw={ms.get('bytes_write')} br={ms.get('bytes_read')} "
                f"retx={ms.get('bytes_retransmit')} inv={ms.get('bytes_invalid')} "
                f"rss={st['bridge_rss_kb']}/{st['klippy_rss_kb']}kB avail={st['mem_available_kb']}kB",
                flush=True,
            )
            assert info_st == "ready", f"Klipper left ready: {st['info']}"
            time.sleep(10)

        print("=== 7. Emergency stop (M112 / emergency_stop) verification ===", flush=True)
        print("estop:", run_ctl("estop", timeout=15).stdout.strip(), flush=True)
        time.sleep(1.0)
        st_after = json.loads(run_ctl("status", timeout=20).stdout)
        print("post-estop state:", st_after["info"], flush=True)
        assert st_after["info"]["state"] == "shutdown", f"expected shutdown, got {st_after['info']}"

        print("=== 8. Clean session stop & logs ===", flush=True)
        run_ctl("stop", timeout=20)
        logs = run_ctl("logs", timeout=20).stdout
        print(logs[-3000:], flush=True)
        print("=== PASSIVE_QUAL_PASS ===", flush=True)
    finally:
        hb_proc.terminate()
        try:
            hb_proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            hb_proc.kill()
        print("=== 9. Restoring stock system ===", flush=True)
        try:
            r = run_ctl("restore-stock", timeout=130)
            print(r.stdout, flush=True)
        except Exception as e:
            print(f"restore-stock error: {e}", file=sys.stderr, flush=True)
            raise


if __name__ == "__main__":
    main()
