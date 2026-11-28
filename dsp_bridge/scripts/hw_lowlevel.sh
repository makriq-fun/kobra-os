#!/bin/sh
# Low-level DSP test.  Run on the printer ONLY when /app/app is not running
# (test-mode boot).  No heaters, motors, homing or G-code are used.
set -u

BIN="${BIN:-/mnt/UDISK/dsp_bridge/dsp_bridge}"
OUT="${OUT:-/tmp/dsp_test}"
mkdir -p "$OUT"

if [ ! -x "$BIN" ]; then
    echo "missing $BIN" >&2
    exit 2
fi
if pidof app >/dev/null 2>&1; then
    echo "refusing: /app/app is running (DSP is owned by the factory app)" >&2
    exit 3
fi

echo "== dmesg before"
dmesg | tail -20 > "$OUT/dmesg-before.txt"

echo "== read-only descriptor"
"$BIN" probe --share-only 2>&1 | tee "$OUT/share-info.txt"

echo "== full probe (handshake)"
"$BIN" probe --hold-ms 500 --log-level debug 2>&1 | tee "$OUT/probe.txt"

echo "== identify / get_uptime / get_clock / get_config"
"$BIN" lowlevel --iterations 5 \
    --save-dictionary "$OUT/dictionary.json" \
    --log-level debug 2>&1 | tee "$OUT/lowlevel.txt"
rc=$?

echo "== dmesg after"
dmesg | tail -50 > "$OUT/dmesg-after.txt"

echo "== result"
if [ "$rc" -eq 0 ]; then
    echo "LOWLEVEL OK; artifacts in $OUT"
else
    echo "LOWLEVEL FAILED rc=$rc; artifacts in $OUT"
fi
exit "$rc"
