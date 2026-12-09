#!/bin/sh
# Unified process supervisor for the Kobra 2 Pro autonomous Klipper stack:
#   dsp_bridge -> Klipper v0.14.0 -> Moonraker v0.11.0 -> Nginx + Mainsail v2.19.0
set -eu
umask 022
export PATH=/sbin:/bin:/usr/sbin:/usr/bin

BUNDLE=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
DATA=${KOBRA_DATA_DIR:-/mnt/UDISK/kobra-os/data}
RUN=${KOBRA_RUN_DIR:-/tmp/kobra-klipper}
STATE=/tmp/kobra-rescue-once
BRIDGE=$BUNDLE/bin/dsp_bridge
HOST_MCU=$BUNDLE/bin/klipper-mcu-armhf
ATELIER=$BUNDLE/bin/kobra-ui-atelier
PYTHON=$BUNDLE/bin/python-armhf
NGINX=$BUNDLE/bin/nginx-armhf

require_guard() {
    [ -r "$STATE/boot-id" ] || { echo "missing boot-id" >&2; exit 1; }
    cmp -s "$STATE/boot-id" /proc/sys/kernel/random/boot_id || { echo "boot-id mismatch" >&2; exit 1; }
    cmp -s /etc/rc.local /rom/etc/rc.local || { echo "rc.local not stock" >&2; exit 1; }
    if pidof app >/dev/null 2>&1; then echo "stock app running" >&2; exit 1; fi
    [ -r "$STATE/wdt-armed" ] || { echo "hardware watchdog guard not armed" >&2; exit 1; }
}

stop_pidfile() {
    pidfile=$1
    wait_tenths=${2:-30}
    [ -r "$pidfile" ] || return 0
    pid=$(cat "$pidfile" 2>/dev/null || :)
    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
        kill -TERM "$pid" 2>/dev/null || :
        i=0
        while kill -0 "$pid" 2>/dev/null && [ "$i" -lt "$wait_tenths" ]; do
            usleep 100000 2>/dev/null || sleep 1
            i=$((i + 1))
        done
        kill -KILL "$pid" 2>/dev/null || :
    fi
    rm -f "$pidfile"
}

stop_stack() {
    # Order matters: tear down HTTP -> Moonraker -> Atelier -> Klipper -> Host MCU -> dsp_bridge (RPMsg).
    stop_pidfile "$RUN/nginx.pid" 20
    stop_pidfile "$RUN/moonraker.pid" 30
    stop_pidfile "$RUN/atelier.pid" 20
    stop_pidfile "$RUN/klippy.pid" 30
    stop_pidfile "$RUN/host_mcu.pid" 20
    stop_pidfile "$RUN/bridge.pid" 50
    rm -f "$RUN/mcu.pty" "$RUN/host_mcu.pty" "$RUN/klippy.sock" "$RUN/gcode.pty"
}

init_data_dirs() {
    mkdir -p "$DATA/config" "$DATA/gcodes" "$DATA/logs" "$DATA/database" "$DATA/comms" \
             "$DATA/tmp/client_body" "$DATA/tmp/proxy" "$DATA/tmp/fastcgi" \
             "$DATA/tmp/uwsgi" "$DATA/tmp/scgi" "$RUN"
    if [ ! -f "$DATA/config/printer.cfg" ]; then
        cp "$BUNDLE/configs/kobra2pro.cfg" "$DATA/config/printer.cfg"
    fi
    if [ ! -f "$DATA/config/moonraker.conf" ]; then
        cp "$BUNDLE/configs/moonraker.conf" "$DATA/config/moonraker.conf"
    fi
    sed -e "s|@BUNDLE@|$BUNDLE|g" \
        -e "s|@DATA@|$DATA|g" \
        -e "s|@RUN@|$RUN|g" \
        "$BUNDLE/configs/nginx.conf" > "$RUN/nginx.conf"
}

start_klipper_only() {
    "$PYTHON" "$BUNDLE/klipper/klippy/klippy.py" "$DATA/config/printer.cfg" \
        -a "$RUN/klippy.sock" -l "$DATA/logs/klippy.log" -I "$RUN/gcode.pty" \
        </dev/null >"$RUN/klippy.stdout" 2>&1 &
    printf '%s\n' "$!" > "$RUN/klippy.pid"
}

start_moonraker_only() {
    PATH="$BUNDLE/bin/shims:$PATH" "$PYTHON" "$BUNDLE/moonraker/moonraker/moonraker.py" \
        -d "$DATA" -c "$DATA/config/moonraker.conf" -l "$DATA/logs/moonraker.log" \
        </dev/null >"$RUN/moonraker.stdout" 2>&1 &
    printf '%s\n' "$!" > "$RUN/moonraker.pid"
}

start_nginx_only() {
    "$NGINX" -p "$RUN" -c "$RUN/nginx.conf" </dev/null >"$RUN/nginx.stdout" 2>&1 &
    printf '%s\n' "$!" > "$RUN/nginx.pid"
}

start_atelier_only() {
    [ "${KOBRA_NO_UI:-0}" = "0" ] || return 0
    [ -x "$ATELIER" ] || return 0
    "$ATELIER" --device --data "$DATA" --moonraker "http://127.0.0.1:7125" \
        --supervisor "$RUN/supervisor.sock" \
        </dev/null >"$RUN/atelier.stdout" 2>&1 &
    printf '%s\n' "$!" > "$RUN/atelier.pid"
}

wait_ready() {
    "$PYTHON" - "$RUN" <<'PY'
import json, os, socket, sys, time, urllib.request

run_dir = sys.argv[1]
sock_path = os.path.join(run_dir, "klippy.sock")

def check_daemons():
    for name in ("bridge", "klippy", "moonraker", "nginx"):
        p = os.path.join(run_dir, f"{name}.pid")
        try:
            pid = int(open(p).read().strip())
            os.kill(pid, 0)
        except Exception:
            print(json.dumps({"ok": False, "stage": name, "dead": True}))
            sys.exit(6)

def klippy_rpc(method, params=None):
    req = {"id": 1, "method": method}
    if params is not None:
        req["params"] = params
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(3.0)
        s.connect(sock_path)
        s.sendall((json.dumps(req) + "\x03").encode())
        buf = bytearray()
        while b"\x03" not in buf:
            ch = s.recv(4096)
            if not ch:
                raise RuntimeError("EOF from klippy.sock")
            buf.extend(ch)
        return json.loads(buf.split(b"\x03", 1)[0])

deadline = time.time() + 26.0
klippy_info = None
while time.time() < deadline:
    check_daemons()
    if os.path.exists(sock_path):
        try:
            info = klippy_rpc("info").get("result", {})
            klippy_info = info
            st = info.get("state")
            if st == "ready":
                break
            if st in ("error", "shutdown"):
                print(json.dumps({"ok": False, "stage": "klipper", "info": info}))
                sys.exit(2)
        except Exception:
            pass
    time.sleep(0.25)
else:
    print(json.dumps({"ok": False, "stage": "klipper", "timeout": True, "last": klippy_info}))
    sys.exit(3)

mr_info = None
while time.time() < deadline:
    check_daemons()
    try:
        with urllib.request.urlopen("http://127.0.0.1:7125/server/info", timeout=2.0) as r:
            mr_info = json.loads(r.read().decode()).get("result", {})
            if mr_info.get("klippy_connected") and mr_info.get("klippy_state") == "ready":
                break
    except Exception:
        pass
    time.sleep(0.3)
else:
    print(json.dumps({"ok": False, "stage": "moonraker", "timeout": True, "last": mr_info}))
    sys.exit(4)

nginx_ok = False
while time.time() < deadline:
    check_daemons()
    try:
        with urllib.request.urlopen("http://127.0.0.1:80/server/info", timeout=2.0) as r:
            if r.status == 200:
                nginx_ok = True
                break
    except Exception:
        pass
    time.sleep(0.25)
if not nginx_ok:
    print(json.dumps({"ok": False, "stage": "nginx", "timeout": True}))
    sys.exit(5)

print(json.dumps({
    "ok": True,
    "klipper": {
        "state": klippy_info.get("state"),
        "version": klippy_info.get("software_version"),
    },
    "moonraker": {
        "version": mr_info.get("moonraker_version"),
        "klippy_connected": mr_info.get("klippy_connected"),
        "klippy_state": mr_info.get("klippy_state"),
        "components": mr_info.get("components"),
    },
    "nginx": True,
}))
PY
}

start_stack() {
    require_guard
    if [ -r "$RUN/bridge.pid" ] && kill -0 "$(cat "$RUN/bridge.pid" 2>/dev/null || echo 0)" 2>/dev/null; then
        echo "kobra-stack already running" >&2
        exit 1
    fi
    init_data_dirs
    rm -f "$RUN/mcu.pty" "$RUN/klippy.sock" "$RUN/gcode.pty"

    "$BRIDGE" run --one-shot-guard --pty-link "$RUN/mcu.pty" --tmcuart-baud "${KOBRA_TMCUART_BAUD:-9000}" \
        </dev/null >"$DATA/logs/dsp_bridge.log" 2>&1 &
    bpid=$!
    printf '%s\n' "$bpid" > "$RUN/bridge.pid"

    i=0
    while [ ! -L "$RUN/mcu.pty" ]; do
        kill -0 "$bpid" 2>/dev/null || {
            echo "dsp_bridge exited before PTY_READY:" >&2
            cat "$DATA/logs/dsp_bridge.log" >&2
            exit 1
        }
        i=$((i + 1))
        [ "$i" -le 100 ] || {
            echo "timed out waiting for PTY_READY:" >&2
            cat "$DATA/logs/dsp_bridge.log" >&2
            stop_stack
            exit 1
        }
        usleep 100000 2>/dev/null || sleep 1
    done

    if [ -x "$HOST_MCU" ]; then
        rm -f "$RUN/host_mcu.pty"
        "$HOST_MCU" -I "$RUN/host_mcu.pty" </dev/null >"$RUN/host_mcu.log" 2>&1 &
        printf '%s\n' "$!" > "$RUN/host_mcu.pid"
        j=0
        while [ ! -e "$RUN/host_mcu.pty" ] && [ "$j" -lt 50 ]; do
            usleep 100000 2>/dev/null || sleep 1
            j=$((j + 1))
        done
    fi

    start_klipper_only
    start_moonraker_only
    start_nginx_only
    wait_ready
    start_atelier_only
}

status_stack() {
    "$PYTHON" - "$RUN" "$DATA" "$BUNDLE" <<'PY'
import json, os, socket, sys, urllib.request

run_dir, data_dir, bundle_dir = sys.argv[1:4]

def read_pid(name):
    p = os.path.join(run_dir, f"{name}.pid")
    if not os.path.exists(p):
        return 0
    try:
        pid = int(open(p).read().strip())
        os.kill(pid, 0)
        return pid
    except Exception:
        return 0

def proc_metrics(pid):
    if not pid:
        return {"pid": 0, "alive": False, "rss_kb": 0, "cpu_ticks": 0}
    rss = 0
    pss = 0
    try:
        for line in open(f"/proc/{pid}/status"):
            if line.startswith("VmRSS:"):
                rss = int(line.split()[1])
    except OSError:
        pass
    try:
        for line in open(f"/proc/{pid}/smaps_rollup"):
            if line.startswith("Pss:"):
                pss = int(line.split()[1])
    except OSError:
        pass
    cpu = 0
    try:
        parts = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
        cpu = int(parts[11]) + int(parts[12])
    except OSError:
        pass
    return {"pid": pid, "alive": True, "rss_kb": rss, "pss_kb": pss, "cpu_ticks": cpu}

def meminfo():
    out = {}
    for line in open("/proc/meminfo"):
        k, v = line.split(":", 1)
        if k in ("MemTotal", "MemFree", "MemAvailable", "Buffers", "Cached"):
            out[k] = int(v.split()[0])
    return out

def nginx_procs():
    master = read_pid("nginx")
    pids = []
    if master:
        pids.append(master)
        for entry in os.listdir("/proc"):
            if not entry.isdigit():
                continue
            pid = int(entry)
            if pid == master:
                continue
            try:
                for line in open(f"/proc/{pid}/status"):
                    if line.startswith("PPid:") and int(line.split()[1]) == master:
                        pids.append(pid)
                        break
            except OSError:
                pass
    total_rss = 0
    total_pss = 0
    total_cpu = 0
    for pid in pids:
        m = proc_metrics(pid)
        total_rss += m["rss_kb"]
        total_pss += m["pss_kb"]
        total_cpu += m["cpu_ticks"]
    return {
        "pids": pids,
        "alive": bool(pids),
        "rss_kb": total_rss,
        "pss_kb": total_pss,
        "cpu_ticks": total_cpu,
    }

out = {
    "uptime": open("/proc/uptime").read().strip(),
    "loadavg": open("/proc/loadavg").read().strip(),
    "meminfo_kb": meminfo(),
    "processes": {
        "dsp_bridge": proc_metrics(read_pid("bridge")),
        "host_mcu": proc_metrics(read_pid("host_mcu")),
        "klipper": proc_metrics(read_pid("klippy")),
        "moonraker": proc_metrics(read_pid("moonraker")),
        "nginx": nginx_procs(),
        "atelier": proc_metrics(read_pid("atelier")),
    },
}

try:
    with urllib.request.urlopen("http://127.0.0.1:7125/server/info", timeout=2.0) as r:
        out["moonraker_info"] = json.loads(r.read().decode()).get("result")
except Exception as e:
    out["moonraker_error"] = str(e)

try:
    with urllib.request.urlopen(
        "http://127.0.0.1:7125/printer/objects/query?mcu&extruder&heater_bed&fan&toolhead&print_stats&virtual_sdcard",
        timeout=3.0,
    ) as r:
        out["printer"] = json.loads(r.read().decode()).get("result", {}).get("status")
except Exception as e:
    out["printer_error"] = str(e)

print(json.dumps(out))
PY
}

estop_stack() {
    if [ -S "$RUN/klippy.sock" ]; then
        "$PYTHON" - "$RUN/klippy.sock" <<'PY'
import json, socket, sys
with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
    s.settimeout(3.0)
    s.connect(sys.argv[1])
    s.sendall(b'{"id": 1, "method": "emergency_stop"}\x03')
    buf = bytearray()
    while b"\x03" not in buf:
        ch = s.recv(4096)
        if not ch:
            break
        buf.extend(ch)
    print(buf.split(b"\x03", 1)[0].decode(errors="replace"))
PY
    else
        echo '{"error":"klippy.sock missing"}'
        exit 1
    fi
}

logs_stack() {
    for f in "$DATA/logs/dsp_bridge.log" "$RUN/host_mcu.log" "$DATA/logs/klippy.log" "$DATA/logs/moonraker.log" "$RUN/nginx-error.log" "$RUN/atelier.stdout" "$RUN/klippy.stdout" "$RUN/moonraker.stdout" "$RUN/nginx.stdout"; do
        echo "=== $f ==="
        tail -n 40 "$f" 2>/dev/null || true
    done
}

case "${1:-}" in
    start) start_stack ;;
    stop) stop_stack ;;
    status) status_stack ;;
    estop) estop_stack ;;
    logs) logs_stack ;;
    restart-klipper)
        require_guard
        stop_pidfile "$RUN/klippy.pid" 30
        start_klipper_only
        wait_ready
        ;;
    restart-moonraker)
        require_guard
        stop_pidfile "$RUN/moonraker.pid" 30
        start_moonraker_only
        wait_ready
        ;;
    reset-configs)
        cp "$BUNDLE/configs/kobra2pro.cfg" "$DATA/config/printer.cfg"
        cp "$BUNDLE/configs/moonraker.conf" "$DATA/config/moonraker.conf"
        echo "Reset configs from bundle defaults"
        ;;
    *)
        echo "usage: $0 start|stop|status|estop|logs|restart-klipper|restart-moonraker|reset-configs" >&2
        exit 2
        ;;
esac
