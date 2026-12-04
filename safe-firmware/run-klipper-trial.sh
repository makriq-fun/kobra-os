#!/bin/sh
# Bounded on-device trial: run dsp_bridge + unmodified Klipper 28f60f7e
# (kinematics: none, no motors, no heaters) in an already active one-shot boot
# protected by the hardware watchdog guard.
set -eu
umask 077
export PATH=/sbin:/bin:/usr/sbin:/usr/bin

STATE=/tmp/kobra-rescue-once
KLIPPER=/opt/klipper-trial
BRIDGE=/etc/kobra-rescue/dsp_bridge
DMA_ADDR=0x4784c000
HOLD_SECONDS=15

cmp -s "$STATE/boot-id" /proc/sys/kernel/random/boot_id || { echo "boot-id mismatch" >&2; exit 1; }
cmp -s /etc/rc.local /rom/etc/rc.local || { echo "rc.local not stock" >&2; exit 1; }
if pidof app >/dev/null 2>&1; then echo "stock app running" >&2; exit 1; fi
[ -r "$STATE/wdt-armed" ] || { echo "hardware watchdog guard not armed" >&2; exit 1; }
[ -x "$BRIDGE" ] && [ -x "$KLIPPER/python-armhf" ] || { echo "missing bridge or klipper bundle" >&2; exit 1; }

RUN=/tmp/klipper-trial
rm -rf "$RUN"
mkdir -m 0700 "$RUN"

BRIDGE_PID=
KLIPPY_PID=
cleanup() {
    if [ -n "$KLIPPY_PID" ] && kill -0 "$KLIPPY_PID" 2>/dev/null; then
        kill -TERM "$KLIPPY_PID" 2>/dev/null || :
        i=0
        while kill -0 "$KLIPPY_PID" 2>/dev/null && [ "$i" -lt 30 ]; do
            sleep 0.1 2>/dev/null || sleep 1
            i=$((i + 1))
        done
        kill -KILL "$KLIPPY_PID" 2>/dev/null || :
    fi
    if [ -n "$BRIDGE_PID" ] && kill -0 "$BRIDGE_PID" 2>/dev/null; then
        kill -TERM "$BRIDGE_PID" 2>/dev/null || :
        wait "$BRIDGE_PID" 2>/dev/null || :
    fi
}
trap cleanup EXIT INT TERM

"$BRIDGE" qualify bridge "$DMA_ADDR" "$RUN/mcu.pty" > "$RUN/bridge.log" 2>&1 &
BRIDGE_PID=$!

i=0
while [ ! -L "$RUN/mcu.pty" ]; do
    kill -0 "$BRIDGE_PID" 2>/dev/null || {
        echo "dsp_bridge exited before PTY_READY:" >&2
        cat "$RUN/bridge.log" >&2
        exit 1
    }
    i=$((i + 1))
    [ "$i" -le 50 ] || {
        echo "timed out waiting for PTY_READY:" >&2
        cat "$RUN/bridge.log" >&2
        exit 1
    }
    usleep 100000 2>/dev/null || sleep 1
done

cat > "$RUN/printer.cfg" <<EOF
[mcu]
serial: $RUN/mcu.pty
restart_method: command

[printer]
kinematics: none
max_velocity: 10
max_accel: 10
EOF

"$KLIPPER/python-armhf" "$KLIPPER/klippy/klippy.py" "$RUN/printer.cfg" \
    -a "$RUN/klippy.sock" -l "$RUN/klippy.log" -I "$RUN/gcode.pty" \
    > "$RUN/klippy.stdout" 2>&1 &
KLIPPY_PID=$!

set +e
"$KLIPPER/python-armhf" - "$RUN/klippy.sock" "$HOLD_SECONDS" "$BRIDGE_PID" "$KLIPPY_PID" <<'PY'
import json
import os
import socket
import sys
import time

sock_path = sys.argv[1]
hold_secs = float(sys.argv[2])
bridge_pid = int(sys.argv[3])
klippy_pid = int(sys.argv[4])

def rpc(method, params=None):
    req = {"id": 1, "method": method}
    if params is not None:
        req["params"] = params
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(3.0)
    s.connect(sock_path)
    try:
        s.sendall(json.dumps(req) + "\x03")
        buf = ""
        while "\x03" not in buf:
            chunk = s.recv(4096)
            if not chunk:
                raise RuntimeError("EOF from klippy.sock")
            buf += chunk
        msg = json.loads(buf.split("\x03", 1)[0])
        if "error" in msg:
            raise RuntimeError("RPC error: %r" % (msg["error"],))
        return msg["result"]
    finally:
        s.close()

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

deadline = time.time() + 20.0
ready_at = None
info = None
while time.time() < deadline:
    if os.path.exists(sock_path):
        try:
            info = rpc("info")
            st = info.get("state")
            if st == "ready":
                ready_at = time.time()
                print("KLIPPER_STATE_READY version=%s message=%s" % (
                    info.get("software_version"), info.get("state_message")))
                sys.stdout.flush()
                break
            elif st in ("error", "shutdown"):
                print("KLIPPER_FAILED state=%s message=%s" % (st, info.get("state_message")))
                sys.exit(2)
        except Exception:
            pass
    time.sleep(0.2)

if ready_at is None:
    print("KLIPPER_TIMEOUT last_info=%r" % (info,))
    sys.exit(3)

samples = []
end_hold = ready_at + hold_secs
while time.time() < end_hold:
    info = rpc("info")
    if info.get("state") != "ready":
        print("KLIPPER_LEFT_READY state=%s message=%s" % (info.get("state"), info.get("state_message")))
        sys.exit(4)
    q = rpc("objects/query", {"objects": {"mcu": ["mcu_version", "mcu_constants", "last_stats"]}})
    mcu = q["status"]["mcu"]
    st = mcu.get("last_stats", {})
    samples.append((time.time() - ready_at, st))
    print("SAMPLE t=%.1fs state=ready mcu_version=%s freq=%s bytes_w=%s bytes_r=%s retransmit=%s invalid=%s rtt=%s" % (
        time.time() - ready_at,
        mcu.get("mcu_version"),
        st.get("freq"),
        st.get("bytes_write"),
        st.get("bytes_read"),
        st.get("bytes_retransmit"),
        st.get("bytes_invalid"),
        st.get("srtt"),
    ))
    sys.stdout.flush()
    time.sleep(3.0)

print("MEM bridge_rss_kb=%d klippy_rss_kb=%d mem_available_kb=%d" % (
    rss_kb(bridge_pid), rss_kb(klippy_pid), mem_avail_kb()))
if len(samples) < 2:
    print("TOO_FEW_SAMPLES")
    sys.exit(5)
bw0 = samples[0][1].get("bytes_write", 0)
bw1 = samples[-1][1].get("bytes_write", 0)
br0 = samples[0][1].get("bytes_read", 0)
br1 = samples[-1][1].get("bytes_read", 0)
inv = samples[-1][1].get("bytes_invalid", 0)
if bw1 <= bw0 or br1 <= br0:
    print("TRAFFIC_DID_NOT_ADVANCE bw=%s->%s br=%s->%s" % (bw0, bw1, br0, br1))
    sys.exit(6)
print("KLIPPER_READY_VERIFIED duration=%.1fs bw=%s->%s br=%s->%s invalid=%s" % (
    time.time() - ready_at, bw0, bw1, br0, br1, inv))
PY
VERIFIER_RC=$?
set -e

# Shut down Klipper and dsp_bridge cleanly before printing logs so we see TRANSPORT_CLOSE_RETURNED.
cleanup
BRIDGE_PID=
KLIPPY_PID=

echo "=== bridge.log ==="
cat "$RUN/bridge.log"
echo "=== klippy.log (tail 50) ==="
tail -n 50 "$RUN/klippy.log" 2>/dev/null || :
exit "$VERIFIER_RC"
