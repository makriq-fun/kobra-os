"""Exercise the actual patched modules from the firmware output."""
from types import SimpleNamespace
from unittest.mock import Mock
import sys
import clocksync
from extras import tmc_uart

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

wire = object.__new__(tmc_uart.MCU_TMC_uart_bitbang)
reg = 0x6f
frame = wire._encode_write(5, 255, reg, 0x80000000)
assert wire._decode_read(reg, frame) == 0x80000000
bad = bytearray(frame)
bad[-1] ^= 4
assert wire._decode_read(reg, bad) is None
assert wire._decode_read(reg, b"") is None
driver = object.__new__(tmc_uart.MCU_TMC_uart)
driver.name, driver.addr, driver.instance_id = "stepper_z", 1, 0
driver.name_to_reg = {"DRV_STATUS": reg}
driver.printer = SimpleNamespace(get_start_args=dict, get_reactor=lambda: reactor,
                                 command_error=RuntimeError)
driver.mcu_uart = Mock()
read = driver.mcu_uart.reg_read
read.side_effect = [{"data": None}] * 5 + [{"data": 0}]
reactor.reset_mock()
assert driver._do_get_register("DRV_STATUS")["data"] == 0
assert reactor.pause.call_count == 5
read.side_effect = [{"data": None}] * 12
try:
    driver._do_get_register("DRV_STATUS")
except RuntimeError as exc:
    assert "stepper_z" in str(exc) and "DRV_STATUS" in str(exc)
else:
    raise AssertionError("persistent TMC failure was masked")

# Startup near a 32-bit clock wrap, including the estimate seen in rotation .1.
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
