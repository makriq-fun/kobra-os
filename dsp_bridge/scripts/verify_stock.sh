#!/bin/sh
# Read-only verification that the printer is back in factory mode.
# Run on the printer as root.  Does not modify anything.
set -u

fail=0
check() {
    name="$1"; shift
    if "$@"; then
        echo "OK   $name"
    else
        echo "FAIL $name"
        fail=$((fail + 1))
    fi
}

echo "== identity"
uname -a
cat /proc/uptime

echo "== factory app"
if pidof app >/dev/null 2>&1; then
    app_pid="$(pidof app)"
    echo "OK   /app/app running (pid $app_pid)"
    for fd in /proc/"$app_pid"/fd/*; do
        target="$(readlink "$fd" 2>/dev/null)" || continue
        case "$target" in
            *rpmsg*|*watchdog*|*dsp_debug*|*kbuf*)
                echo "     $fd -> $target"
                ;;
        esac
    done
else
    echo "FAIL /app/app is not running"
    fail=$((fail + 1))
fi

echo "== rc.local"
md5sum /etc/rc.local
check "rc.local is factory" \
    test "$(md5sum /etc/rc.local | cut -d' ' -f1)" = "b31d243c29e449f5e94c1d8f7a406488"

echo "== DSP partition hash"
md5sum /dev/mmcblk0p6 2>/dev/null
check "dsp0A unchanged" \
    test "$(md5sum /dev/mmcblk0p6 2>/dev/null | cut -d' ' -f1)" = "37bad15448faf1541e3d6b3eba08e277"

echo "== devices"
ls -l /dev/dsp_debug /dev/kbuf* /dev/rpmsg* /dev/watchdog 2>&1

echo "== network"
ip addr show wlan0 2>/dev/null || ifconfig wlan0 2>/dev/null
ip route 2>/dev/null || route -n 2>/dev/null

echo "== temperatures (read-only)"
for z in /sys/class/thermal/thermal_zone*; do
    [ -r "$z/temp" ] && echo "$z $(cat "$z/temp")"
done

echo "== recent kernel messages"
dmesg | tail -30

if [ "$fail" -eq 0 ]; then
    echo "RESULT: factory mode looks healthy"
    exit 0
else
    echo "RESULT: $fail check(s) failed"
    exit 1
fi
