#!/bin/sh
# Managed Klipper 28f60f7e + dsp_bridge (bridge-r528) session harness
# for supervised hardware qualification, calibration, and test printing
# inside an active one-shot boot protected by the hardware watchdog guard.
set -eu
umask 077
export PATH=/sbin:/bin:/usr/sbin:/usr/bin

STATE=/tmp/kobra-rescue-once
RUN=/tmp/klipper-session
BRIDGE=/etc/kobra-rescue/dsp_bridge
DMA_ADDR=0x4784c000
DEFAULT_CFG=/etc/kobra-rescue/kobra2pro.cfg

find_klipper() {
    for d in /mnt/UDISK/.klipper-trial /opt/klipper-trial; do
        if [ -x "$d/python-armhf" ] && [ -r "$d/klippy/klippy.py" ]; then
            printf '%s\n' "$d"
            return 0
        fi
    done
    echo "missing klipper runtime bundle" >&2
    return 1
}

require_guard() {
    [ -r "$STATE/boot-id" ] || { echo "missing boot-id" >&2; exit 1; }
    cmp -s "$STATE/boot-id" /proc/sys/kernel/random/boot_id || { echo "boot-id mismatch" >&2; exit 1; }
    cmp -s /etc/rc.local /rom/etc/rc.local || { echo "rc.local not stock" >&2; exit 1; }
    if pidof app >/dev/null 2>&1; then echo "stock app running" >&2; exit 1; fi
    [ -r "$STATE/wdt-armed" ] || { echo "hardware watchdog guard not armed" >&2; exit 1; }
}

stop_session() {
    if [ -r "$RUN/klippy.pid" ]; then
        kpid=$(cat "$RUN/klippy.pid" 2>/dev/null || :)
        if [ -n "$kpid" ] && kill -0 "$kpid" 2>/dev/null; then
            kill -TERM "$kpid" 2>/dev/null || :
            i=0
            while kill -0 "$kpid" 2>/dev/null && [ "$i" -lt 30 ]; do
                usleep 100000 2>/dev/null || sleep 1
                i=$((i + 1))
            done
            kill -KILL "$kpid" 2>/dev/null || :
        fi
        rm -f "$RUN/klippy.pid"
    fi
    if [ -r "$RUN/bridge.pid" ]; then
        bpid=$(cat "$RUN/bridge.pid" 2>/dev/null || :)
        if [ -n "$bpid" ] && kill -0 "$bpid" 2>/dev/null; then
            kill -TERM "$bpid" 2>/dev/null || :
            i=0
            while kill -0 "$bpid" 2>/dev/null && [ "$i" -lt 30 ]; do
                usleep 100000 2>/dev/null || sleep 1
                i=$((i + 1))
            done
            kill -KILL "$bpid" 2>/dev/null || :
        fi
        rm -f "$RUN/bridge.pid"
    fi
}

start_session() {
    cfg_src=${1:-$DEFAULT_CFG}
    require_guard
    KLIPPER=$(find_klipper)
    [ -x "$BRIDGE" ] || { echo "missing dsp_bridge" >&2; exit 1; }
    [ -r "$cfg_src" ] || { echo "missing config $cfg_src" >&2; exit 1; }

    # Never allow starting a second DSP session on the same boot if bridge already ran.
    if [ -r "$RUN/bridge.pid" ] && kill -0 "$(cat "$RUN/bridge.pid" 2>/dev/null || echo 0)" 2>/dev/null; then
        echo "session already running" >&2
        exit 1
    fi

    mkdir -p "$RUN/gcodes"
    chmod 0700 "$RUN"
    cp "$cfg_src" "$RUN/printer.cfg"
    rm -f "$RUN/mcu.pty" "$RUN/klippy.sock" "$RUN/gcode.pty"

    "$BRIDGE" qualify bridge-r528 "$DMA_ADDR" "$RUN/mcu.pty" </dev/null >"$RUN/bridge.log" 2>&1 &
    bpid=$!
    printf '%s\n' "$bpid" > "$RUN/bridge.pid"

    i=0
    while [ ! -L "$RUN/mcu.pty" ]; do
        kill -0 "$bpid" 2>/dev/null || {
            echo "dsp_bridge exited before PTY_READY:" >&2
            cat "$RUN/bridge.log" >&2
            exit 1
        }
        i=$((i + 1))
        [ "$i" -le 100 ] || {
            echo "timed out waiting for PTY_READY:" >&2
            cat "$RUN/bridge.log" >&2
            stop_session
            exit 1
        }
        usleep 100000 2>/dev/null || sleep 1
    done

    "$KLIPPER/python-armhf" "$KLIPPER/klippy/klippy.py" "$RUN/printer.cfg" \
        -a "$RUN/klippy.sock" -l "$RUN/klippy.log" -I "$RUN/gcode.pty" \
        </dev/null >"$RUN/klippy.stdout" 2>&1 &
    kpid=$!
    printf '%s\n' "$kpid" > "$RUN/klippy.pid"

    "$KLIPPER/python-armhf" - "$RUN/klippy.sock" "$bpid" "$kpid" <<'PY'
import json, os, socket, sys, time
sock_path, bpid, kpid = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
def rpc(method, params=None):
    req = {"id": 1, "method": method}
    if params is not None:
        req["params"] = params
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(5.0)
    s.connect(sock_path)
    try:
        s.sendall(json.dumps(req) + "\x03")
        buf = ""
        while "\x03" not in buf:
            ch = s.recv(4096)
            if not ch:
                raise RuntimeError("EOF")
            buf += ch
        return json.loads(buf.split("\x03", 1)[0])
    finally:
        s.close()

deadline = time.time() + 25.0
last = None
while time.time() < deadline:
    if os.path.exists(sock_path):
        try:
            resp = rpc("info")
            info = resp.get("result", {})
            last = info
            st = info.get("state")
            if st == "ready":
                print(json.dumps({"ok": True, "bridge_pid": bpid, "klippy_pid": kpid, "info": info}))
                sys.exit(0)
            if st in ("error", "shutdown"):
                print(json.dumps({"ok": False, "bridge_pid": bpid, "klippy_pid": kpid, "info": info}))
                sys.exit(2)
        except Exception:
            pass
    time.sleep(0.2)
print(json.dumps({"ok": False, "timeout": True, "last": last}))
sys.exit(3)
PY
}

rpc_stdin() {
    require_guard
    KLIPPER=$(find_klipper)
    [ -S "$RUN/klippy.sock" ] || { echo "klippy.sock missing" >&2; exit 1; }
    "$KLIPPER/python-armhf" -c '
import json, socket, sys
sock_path = sys.argv[1]
raw = sys.stdin.read().strip()
if not raw:
    sys.stderr.write("empty RPC payload\n")
    sys.exit(2)
req = json.loads(raw)
timeout = float(req.pop("_timeout", 60.0))
capture = bool(req.pop("_capture_output", False))
if "id" not in req:
    req["id"] = 2
target_id = req["id"]
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(timeout)
s.connect(sock_path)
try:
    if capture:
        sub = {"id": 999999, "method": "gcode/subscribe_output", "params": {"response_template": {"out": 1}}}
        s.sendall(json.dumps(sub) + "\x03")
    s.sendall(json.dumps(req) + "\x03")
    buf = ""
    outputs = []
    while True:
        while "\x03" not in buf:
            ch = s.recv(4096)
            if not ch:
                raise RuntimeError("EOF from klippy.sock")
            buf += ch
        part, buf = buf.split("\x03", 1)
        msg = json.loads(part)
        if msg.get("out") == 1 and "params" in msg:
            resp = msg["params"].get("response")
            if resp is not None:
                outputs.append(resp)
            continue
        if msg.get("id") == 999999:
            continue
        if msg.get("id") == target_id:
            if capture:
                msg["output"] = outputs
            sys.stdout.write(json.dumps(msg) + "\n")
            break
finally:
    s.close()
' "$RUN/klippy.sock"
}

estop_session() {
    require_guard
    KLIPPER=$(find_klipper)
    if [ -S "$RUN/klippy.sock" ]; then
        "$KLIPPER/python-armhf" -c '
import json, socket, sys
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(3.0)
s.connect(sys.argv[1])
try:
    s.sendall(json.dumps({"id": 1, "method": "emergency_stop"}) + "\x03")
    buf = ""
    while "\x03" not in buf:
        ch = s.recv(4096)
        if not ch:
            break
        buf += ch
    sys.stdout.write(buf.split("\x03", 1)[0] + "\n")
finally:
    s.close()
' "$RUN/klippy.sock"
    else
        echo '{"error":"klippy.sock missing"}'
        exit 1
    fi
}

status_session() {
    require_guard
    KLIPPER=$(find_klipper)
    bpid=$(cat "$RUN/bridge.pid" 2>/dev/null || echo 0)
    kpid=$(cat "$RUN/klippy.pid" 2>/dev/null || echo 0)
    "$KLIPPER/python-armhf" - "$RUN/klippy.sock" "$bpid" "$kpid" <<'PY'
import json, os, socket, sys
sock_path, bpid, kpid = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
def rss_kb(pid):
    try:
        for line in open("/proc/%d/status" % pid):
            if line.startswith("VmRSS:"):
                return int(line.split()[1])
    except IOError:
        pass
    return -1
def mem_avail_kb():
    for line in open("/proc/meminfo"):
        if line.startswith("MemAvailable:"):
            return int(line.split()[1])
    return -1
def rpc(method, params=None):
    req = {"id": 1, "method": method}
    if params is not None:
        req["params"] = params
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(5.0)
    s.connect(sock_path)
    try:
        s.sendall(json.dumps(req) + "\x03")
        buf = ""
        while "\x03" not in buf:
            ch = s.recv(4096)
            if not ch:
                raise RuntimeError("EOF")
            buf += ch
        return json.loads(buf.split("\x03", 1)[0]).get("result")
    finally:
        s.close()

out = {
    "bridge_rss_kb": rss_kb(bpid),
    "klippy_rss_kb": rss_kb(kpid),
    "mem_available_kb": mem_avail_kb(),
    "uptime": open("/proc/uptime").read().strip(),
}
if os.path.exists(sock_path):
    out["info"] = rpc("info")
    objs = rpc("objects/list")["objects"]
    want = {}
    for k in ("mcu", "extruder", "heater_bed", "fan", "heater_fan hotend_cooling_fan",
              "controller_fan board_cooling_fan", "toolhead", "probe", "bed_mesh",
              "virtual_sdcard", "print_stats", "idle_timeout", "gcode_move"):
        if k in objs:
            want[k] = None
    out["status"] = rpc("objects/query", {"objects": want})["status"]
print(json.dumps(out))
PY
}

put_cfg() {
    require_guard
    mkdir -p "$RUN/gcodes"
    chmod 0700 "$RUN"
    dd bs=1024 count=256 of="$RUN/override.cfg" 2>/dev/null
    wc -c "$RUN/override.cfg"
}

put_gcode() {
    require_guard
    mkdir -p "$RUN/gcodes"
    chmod 0700 "$RUN"
    dd bs=1024 count=10240 of="$RUN/gcodes/test.gcode" 2>/dev/null
    wc -c "$RUN/gcodes/test.gcode"
}

logs_session() {
    echo "=== bridge.log ==="
    cat "$RUN/bridge.log" 2>/dev/null || true
    echo "=== klippy.log (tail 80) ==="
    tail -n 80 "$RUN/klippy.log" 2>/dev/null || true
}

case "${1:-}" in
    start) start_session "$DEFAULT_CFG" ;;
    start-override) start_session "$RUN/override.cfg" ;;
    rpc) rpc_stdin ;;
    status) status_session ;;
    estop) estop_session ;;
    stop) stop_session ;;
    put-cfg) put_cfg ;;
    put-gcode) put_gcode ;;
    logs) logs_session ;;
    *) echo "usage: $0 start|start-override|rpc|status|estop|stop|put-cfg|put-gcode|logs" >&2; exit 2 ;;
esac
