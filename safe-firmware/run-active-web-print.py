#!/usr/bin/env python3
"""Active physical verification & test print via the autonomous Mainsail/Moonraker web stack.

Runs inside a hardware-watchdog-protected one-shot boot on Anycubic Kobra 2 Pro:
  1. Boots full autonomous stack (dsp_bridge v0.2.0 + Klipper v0.14.0 + Moonraker v0.11.0 + Mainsail + Nginx)
  2. Safe Cancel Print test via Moonraker HTTP API (no extrusion/heating, verifies CANCEL_PRINT + parking)
  3. Live 5x5 BED_MESH_CALIBRATE at bed print temperature
  4. Multipart G-code upload + print start via Moonraker HTTP API (20x20x2.0mm calibration tile)
  5. Continuous telemetry & resource monitoring (temps, progress, MemAvailable, per-process RSS, CPU, DSP srtt/errors)
  6. Post-print Emergency Stop (POST /printer/emergency_stop -> shutdown) verification
  7. Clean transport teardown (0 kernel oops) and automatic restoration to stock firmware
"""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

REPO = Path(__file__).resolve().parent.parent
CTL = Path(__file__).resolve().parent / "kobra-ctl.py"
GEN = Path(__file__).resolve().parent / "gen_test_print.py"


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


def http_json(url, method="GET", body=None, headers=None, timeout=15):
    hdrs = dict(headers or {})
    if body is not None and isinstance(body, (dict, list)):
        body = json.dumps(body).encode()
        hdrs.setdefault("Content-Type", "application/json")
    req = urllib.request.Request(url, data=body, headers=hdrs, method=method)
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        raw = resp.read()
        return resp.status, json.loads(raw.decode()) if raw else {}


def upload_gcode(base_url, filename, content_bytes):
    boundary = "----KobraActiveVerify7MA4YWxkTrZu0gW"
    parts = [
        f"--{boundary}\r\n"
        f'Content-Disposition: form-data; name="root"\r\n\r\n'
        f"gcodes\r\n".encode(),
        f"--{boundary}\r\n"
        f'Content-Disposition: form-data; name="file"; filename="{filename}"\r\n'
        f"Content-Type: application/octet-stream\r\n\r\n".encode()
        + content_bytes
        + b"\r\n",
        f"--{boundary}--\r\n".encode(),
    ]
    body = b"".join(parts)
    status, data = http_json(
        f"{base_url}/server/files/upload",
        method="POST",
        body=body,
        headers={"Content-Type": f"multipart/form-data; boundary={boundary}"},
        timeout=30,
    )
    assert status == 201, (status, data)
    return data


def gcode_script(base_url, script, timeout=240):
    q = urllib.parse.urlencode({"script": script})
    status, data = http_json(f"{base_url}/printer/gcode/script?{q}", method="POST", body=b"", timeout=timeout)
    assert status == 200, (status, data)
    return data


def query_objects(base_url):
    _, data = http_json(
        f"{base_url}/printer/objects/query?"
        "mcu&extruder&heater_bed&fan&toolhead&print_stats&virtual_sdcard&bed_mesh",
        timeout=10,
    )
    return data["result"]["status"]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--host", default=os.environ.get("KOBRA_HOST", "192.168.3.45"))
    p.add_argument("--hotend", type=int, default=240)
    p.add_argument("--bed", type=int, default=80)
    p.add_argument("--fan", type=int, default=75)
    p.add_argument("--size", type=float, default=20.0)
    p.add_argument("--layers", type=int, default=10)
    p.add_argument("--limit", type=int, default=1500)
    args = p.parse_args()

    base_url = f"http://{args.host}"

    print(f"=== 1. Arming one-shot boot on {args.host} (limit={args.limit}s) ===", flush=True)
    print(run_ctl(args.host, "boot-once", "--limit", str(args.limit), timeout=120).stdout, flush=True)

    hb_proc = subprocess.Popen(
        [sys.executable, str(CTL), "--host", args.host, "heartbeat", "--interval", "4"],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )

    try:
        print("=== 2. Starting full autonomous stack (http://%s/) ===" % args.host, flush=True)
        print(run_ctl(args.host, "stack-start", timeout=75).stdout, flush=True)

        # Quick Mainsail & Moonraker sanity check
        with urllib.request.urlopen(f"{base_url}/", timeout=10) as r:
            assert r.status == 200 and b"Mainsail" in r.read()
        _, mr = http_json(f"{base_url}/server/info")
        assert mr["result"]["klippy_state"] == "ready"
        assert not mr["result"]["warnings"], mr["result"]["warnings"]
        print(
            f"Web UI ready: http://{args.host}/ | Moonraker {mr['result']['moonraker_version']} | warnings=[]",
            flush=True,
        )

        # === 3. Separate safe Cancel Print test (no heat, no extrusion) ===
        print("=== 3. Safe Cancel Print test via Moonraker HTTP API (no heat/extrusion) ===", flush=True)
        cancel_name = "kobra_cancel_test.gcode"
        cancel_gcode = (
            "; Safe dry cancel-print test (no heat, no extrusion)\n"
            "G90\n"
            "M106 S128\n"
            "G28\n"
            "G1 Z20.0 F600\n"
            "G1 X110.0 Y110.0 F3600\n"
            "G4 P20000\n"
            "M106 S0\n"
        ).encode()
        upload_gcode(base_url, cancel_name, cancel_gcode)
        http_json(
            f"{base_url}/printer/print/start?{urllib.parse.urlencode({'filename': cancel_name})}",
            method="POST",
            body=b"",
            timeout=15,
        )
        # Wait until homed and actively dwelling inside the dry job, then cancel.
        t_cancel = time.monotonic()
        while time.monotonic() - t_cancel < 45:
            q = query_objects(base_url)
            ps = q["print_stats"]
            th = q["toolhead"]
            if ps["state"] == "printing" and th.get("homed_axes") == "xyz" and q["fan"]["speed"] >= 0.45:
                if abs(th["position"][0] - 110.0) < 1.0 and abs(th["position"][1] - 110.0) < 1.0:
                    break
            time.sleep(1.0)
        else:
            raise RuntimeError(f"Cancel test job did not reach dwell position: {q}")

        print("Sending POST /printer/print/cancel ...", flush=True)
        http_json(f"{base_url}/printer/print/cancel", method="POST", body=b"", timeout=30)
        t_wait = time.monotonic()
        while time.monotonic() - t_wait < 30:
            q = query_objects(base_url)
            if q["print_stats"]["state"] == "cancelled":
                break
            time.sleep(0.5)
        else:
            raise RuntimeError(f"Print did not enter cancelled state: {q['print_stats']}")

        assert q["extruder"]["target"] == 0 and q["heater_bed"]["target"] == 0
        assert q["fan"]["speed"] == 0.0, q["fan"]
        print(
            f"OK   CANCEL_PRINT verified: state={q['print_stats']['state']} "
            f"pos=({q['toolhead']['position'][0]:.1f},{q['toolhead']['position'][1]:.1f},{q['toolhead']['position'][2]:.1f}) "
            f"fan={q['fan']['speed']} ext_t={q['extruder']['target']} bed_t={q['heater_bed']['target']}",
            flush=True,
        )
        http_json(f"{base_url}/server/files/gcodes/{cancel_name}", method="DELETE", timeout=10)

        # === 4. Generate, upload via Moonraker HTTP multipart, and start PETG test print ===
        # G-code runs full real-world sequence: M140/M104 standby -> G28 -> M190 -> 5x5 BED_MESH_CALIBRATE -> M109 -> print -> park.
        print(
            f"=== 4. Uploading & starting PETG test print ({args.size:.0f}x{args.size:.0f}x{args.layers*0.2:.1f}mm, "
            f"{args.hotend}/{args.bed}C, fan={args.fan}/255, with 5x5 BED_MESH_CALIBRATE) ===",
            flush=True,
        )
        print_name = "kobra2pro_v14_petg_tile.gcode"
        with tempfile.TemporaryDirectory(prefix="kobra-print-") as td:
            local_gcode = Path(td) / print_name
            subprocess.run(
                [
                    sys.executable, str(GEN), str(local_gcode),
                    "--hotend", str(args.hotend),
                    "--bed", str(args.bed),
                    "--fan", str(args.fan),
                    "--size", str(args.size),
                    "--layers", str(args.layers),
                    "--calibrate-mesh",
                ],
                check=True,
            )
            gcode_bytes = local_gcode.read_bytes()

        up = upload_gcode(base_url, print_name, gcode_bytes)
        print(f"OK   Uploaded {print_name} ({len(gcode_bytes)} bytes) via POST /server/files/upload", flush=True)
        _, flist = http_json(f"{base_url}/server/files/list?root=gcodes")
        assert any(item["path"] == print_name for item in flist["result"]), flist

        http_json(
            f"{base_url}/printer/print/start?{urllib.parse.urlencode({'filename': print_name})}",
            method="POST",
            body=b"",
            timeout=15,
        )
        print(f"OK   Started print via POST /printer/print/start (filename={print_name})", flush=True)

        # Monitor until complete
        t_start = time.monotonic()
        min_avail_kb = 10**9
        peak_rss = {"dsp_bridge": 0, "klipper": 0, "moonraker": 0, "nginx": 0}
        max_srtt = 0.0
        max_load1 = 0.0
        samples = 0
        final_ps = None
        final_ms = None

        while time.monotonic() - t_start < 900:
            st = json.loads(run_ctl(args.host, "stack-status", timeout=20).stdout)
            mr_info = st.get("moonraker_info", {})
            pr = st.get("printer", {})
            if mr_info.get("klippy_state") != "ready":
                raise RuntimeError(f"Klipper left ready state during print: {mr_info}")
            ps = pr["print_stats"]
            vsd = pr["virtual_sdcard"]
            ext = pr["extruder"]
            bed = pr["heater_bed"]
            fan = pr["fan"]
            ms = pr["mcu"]["last_stats"]
            mi = st["meminfo_kb"]
            procs = st["processes"]
            load1 = float(st["loadavg"].split()[0])

            # Hard thermal safety guard
            if ext["temperature"] > args.hotend + 25 or bed["temperature"] > args.bed + 15:
                http_json(f"{base_url}/printer/emergency_stop", method="POST", body=b"", timeout=5)
                raise RuntimeError(f"Thermal limit exceeded: ext={ext} bed={bed}")

            samples += 1
            min_avail_kb = min(min_avail_kb, mi["MemAvailable"])
            for k in peak_rss:
                peak_rss[k] = max(peak_rss[k], procs[k]["rss_kb"])
            max_srtt = max(max_srtt, float(ms.get("srtt", 0.0)))
            max_load1 = max(max_load1, load1)

            elapsed = time.monotonic() - t_start
            print(
                f"t={elapsed:5.1f}s state={ps['state']:8s} prog={vsd['progress']*100:5.1f}% "
                f"ext={ext['temperature']:5.1f}/{ext['target']:.0f}C bed={bed['temperature']:5.1f}/{bed['target']:.0f}C "
                f"fan={fan['speed']*100:3.0f}% srtt={ms.get('srtt')} inv={ms.get('bytes_invalid')} "
                f"stall={ms.get('print_stall')} seq={ms.get('send_seq')} | "
                f"MemAvail={mi['MemAvailable']/1024:.1f}MiB load={load1:.2f} "
                f"RSS(b/k/m/n)={procs['dsp_bridge']['rss_kb']/1024:.2f}/{procs['klipper']['rss_kb']/1024:.1f}/"
                f"{procs['moonraker']['rss_kb']/1024:.1f}/{procs['nginx']['rss_kb']/1024:.1f}MiB",
                flush=True,
            )
            final_ps = ps
            final_ms = ms
            if ps["state"] == "complete":
                break
            if ps["state"] in ("error", "cancelled"):
                raise RuntimeError(f"Print terminated unexpectedly: {ps}")
            time.sleep(10.0)
        else:
            http_json(f"{base_url}/printer/print/cancel", method="POST", body=b"", timeout=15)
            raise RuntimeError("Test print timed out after 900s")

        print(
            f"=== PRINT_COMPLETE_WEB_UI: duration={final_ps['print_duration']:.1f}s "
            f"total={final_ps['total_duration']:.1f}s filament={final_ps['filament_used']:.1f}mm "
            f"samples={samples} min_MemAvail={min_avail_kb/1024:.1f}MiB max_load1={max_load1:.2f} "
            f"max_srtt={max_srtt:.3f}s inv={final_ms.get('bytes_invalid')} stall={final_ms.get('print_stall')} ===",
            flush=True,
        )
        # Format peak_rss cleanly
        print("PEAK_RSS_MIB:", json.dumps({k: round(v / 1024.0, 2) for k, v in peak_rss.items()}), flush=True)
        assert final_ms.get("bytes_invalid", 0) == 0
        assert final_ms.get("print_stall", 0) == 0

        # Wait briefly and verify heaters are turned off after print completion
        time.sleep(2.0)
        q_done = query_objects(base_url)
        assert q_done["extruder"]["target"] == 0 and q_done["heater_bed"]["target"] == 0
        assert q_done["fan"]["speed"] == 0.0

        # === 6. Separate short safe Emergency Stop verification ===
        print("=== 6. Post-print Emergency Stop verification (POST /printer/emergency_stop) ===", flush=True)
        http_json(f"{base_url}/printer/emergency_stop", method="POST", body=b"", timeout=10)
        time.sleep(1.0)
        _, mr_after = http_json(f"{base_url}/server/info")
        print(f"OK   post-estop klippy_state={mr_after['result']['klippy_state']}", flush=True)
        assert mr_after["result"]["klippy_state"] == "shutdown"

        # === 7. Clean teardown & kernel oops check ===
        print("=== 7. Clean stack stop & kernel log check ===", flush=True)
        run_ctl(args.host, "stack-stop", timeout=30)
        logs = run_ctl(args.host, "stack-logs", timeout=20).stdout
        print(logs[-3500:], flush=True)
        dmesg = run_ctl(args.host, "dmesg", timeout=15).stdout
        assert "Oops" not in dmesg and "BUG:" not in dmesg, f"Kernel error in dmesg:\n{dmesg}"
        print("=== ACTIVE_WEB_PRINT_QUAL_PASS ===", flush=True)
    except Exception:
        print("=== SAFETY ABORT / DIAGNOSTICS ===", flush=True)
        try:
            http_json(f"{base_url}/printer/emergency_stop", method="POST", body=b"", timeout=5)
        except Exception:
            pass
        try:
            print(run_ctl(args.host, "stack-logs", timeout=20, check=False).stdout[-3500:], flush=True)
        except Exception:
            pass
        raise
    finally:
        hb_proc.terminate()
        try:
            hb_proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            hb_proc.kill()
        print("=== 8. Restoring stock system ===", flush=True)
        print(run_ctl(args.host, "restore-stock", timeout=130).stdout, flush=True)


if __name__ == "__main__":
    main()
