"""Check the Kobra OS patches in nix/klipper-patches against the built Klippy.

Run with PYTHONPATH pointing at the patched klippy directory.
"""
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock
import sys

import clocksync
from extras import tmc_uart

KLIPPY = Path(clocksync.__file__).parent

# 0001: discard delayed MCU clock samples during startup.
sys.modules["serialhdl"] = SimpleNamespace(error=RuntimeError)
reactor = Mock()
reactor.monotonic.return_value = 1.
sync = clocksync.ClockSync(reactor)
serial = Mock()
good = {"#sent_time": 1., "#receive_time": 1.001}
late = {"#sent_time": 1., "#receive_time": 1.025}
serial.send_with_response.side_effect = [late, dict(good, **{"#sent_time": 0}), good]
assert sync._startup_sample(serial, "get_clock", "clock") == good
assert reactor.pause.call_count == 2
serial.send_with_response.side_effect = [late] * 8
try:
    sync._startup_sample(serial, "get_uptime", "uptime")
except RuntimeError as exc:
    assert "sample" in str(exc)
else:
    raise AssertionError("accepted delayed clock")


# Startup near a 32-bit clock wrap, including an estimate seen on the printer.
def connect_at(rate):
    transport = Mock()
    transport.msgparser.get_constant_float.return_value = 200_000_000
    base = (1 << 32) - 1_000_000
    transport.send_with_response.side_effect = [
        {"high": 0, "clock": (base + i * rate // 20) & 0xffffffff,
         "#sent_time": 1. + i / 20., "#receive_time": 1.001 + i / 20.}
        for i in range(9)]
    clock = clocksync.ClockSync(reactor)
    clock.connect(transport)
    return clock


assert abs(connect_at(200_000_000).clock_est[2] - 200_000_000) < 1
try:
    connect_at(193_610_875)
except RuntimeError as exc:
    assert "frequency" in str(exc)
else:
    raise AssertionError("accepted unstable startup frequency")

# 0002: poll the LIS2DW12 FIFO every 12 samples.
lis2dw = (KLIPPY / "extras/lis2dw.py").read_text()
assert "seconds_to_clock(12. / self.data_rate)" in lis2dw
assert "seconds_to_clock(4. / self.data_rate)" not in lis2dw

# 0003: write accelerometer CSV from a thread, never from a forked process.
adxl = (KLIPPY / "extras/adxl345.py").read_text()
write_to_file = adxl[adxl.index("    def write_to_file"):]
write_to_file = write_to_file[:write_to_file.index("\n    def ", 1)]
assert "threading.Thread" in write_to_file
assert "multiprocessing" not in write_to_file

# TMC UART read checks live in dsp_bridge. Klippy's tmc_uart must stay upstream.
assert "reactor.pause" not in (KLIPPY / "extras/tmc_uart.py").read_text()
wire = object.__new__(tmc_uart.MCU_TMC_uart_bitbang)
reg = 0x6f
frame = wire._encode_write(5, 255, reg, 0x80000000)
assert wire._decode_read(reg, frame) == 0x80000000

print("KLIPPER_PATCHES_OK")
