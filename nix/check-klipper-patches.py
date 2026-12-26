"""Check the Kobra OS patches in nix/klipper-patches against the built Klippy.

Run with PYTHONPATH pointing at the patched klippy directory.
"""
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock
import sys

import clocksync
sys.modules.setdefault("stepper", SimpleNamespace())
from extras import tmc, tmc_uart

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

# 0004: bit-bang TMC2209 UART retries and periodic comm-error tolerance.
wire = object.__new__(tmc_uart.MCU_TMC_uart_bitbang)
reg = 0x6f
frame = wire._encode_write(5, 255, reg, 0x80000000)
assert wire._decode_read(reg, frame) == 0x80000000


class FakeCommandError(Exception):
    pass


class FakeMutex:
    def __enter__(self):
        return self

    def __exit__(self, *args):
        return False


def make_tmc_uart(read_results):
    u = object.__new__(tmc_uart.MCU_TMC_uart)
    u_reactor = Mock()
    u_reactor.monotonic.return_value = 10.
    u.printer = SimpleNamespace(
        get_start_args=lambda: {},
        get_reactor=lambda: u_reactor,
        command_error=FakeCommandError,
    )
    u.name = "extruder"
    u.name_to_reg = {"DRV_STATUS": 0x6f, "IFCNT": 0x02, "IHOLD_IRUN": 0x10}
    u.instance_id = None
    u.addr = 2
    u.ifcnt = 5
    u.mutex = FakeMutex()
    u.mcu_uart = Mock()
    u.mcu_uart.reg_read.side_effect = [{"data": v, "#receive_time": 10.} for v in read_results]
    return u, u_reactor


# _do_get_register retries up to 8 times with phase-shifting reactor pauses.
u, u_reactor = make_tmc_uart([None] * 7 + [0x40120000])
assert u._do_get_register("DRV_STATUS")["data"] == 0x40120000
assert u_reactor.pause.call_count == 7

u_fail, u_fail_reactor = make_tmc_uart([None] * 8)
try:
    u_fail._do_get_register("DRV_STATUS")
except FakeCommandError as exc:
    assert "Unable to read tmc uart 'extruder' register DRV_STATUS" in str(exc)
else:
    raise AssertionError("expected _do_get_register failure after 8 corrupted reads")
assert u_fail_reactor.pause.call_count == 7

# set_register retries up to 10 times when IFCNT does not advance.
u_set, u_set_reactor = make_tmc_uart([5] * 9 + [6])
u_set.set_register("IHOLD_IRUN", 0x00011008)
assert u_set.ifcnt == 6
assert u_set_reactor.pause.call_count == 9

# TMCErrorCheck._do_periodic_check tolerates up to 14 consecutive transient UART
# read failures, resets on success, shuts down on the 15th, and shuts down
# immediately on any real driver fault.
ec = object.__new__(tmc.TMCErrorCheck)
ec_reactor = Mock()
ec_reactor.NEVER = 999999.
ec_reactor.monotonic.return_value = 50.
ec.printer = Mock()
ec.printer.command_error = FakeCommandError
ec.printer.get_reactor.return_value = ec_reactor
ec.stepper_name = "extruder"
ec.drv_status_reg_info = [0, "DRV_STATUS", 0, 0, 0]
ec.gstat_reg_info = None
ec.adc_temp_reg = None
ec.comm_error_count = 0

ec._query_register = Mock(
    side_effect=FakeCommandError("Unable to read tmc uart 'extruder' register DRV_STATUS")
)
for expected in range(1, 15):
    assert ec._do_periodic_check(50.) == 51.
    assert ec.comm_error_count == expected
    assert ec.printer.invoke_shutdown.call_count == 0

# A single clean read resets the consecutive error counter.
ec._query_register = Mock(return_value=0)
assert ec._do_periodic_check(51.) == 52.
assert ec.comm_error_count == 0

# 15 consecutive transient UART read errors still trigger shutdown.
ec_reactor.monotonic.return_value = 60.
ec._query_register = Mock(
    side_effect=FakeCommandError("Unable to read tmc uart 'extruder' register DRV_STATUS")
)
for _ in range(14):
    assert ec._do_periodic_check(60.) == 61.
assert ec.printer.invoke_shutdown.call_count == 0
assert ec._do_periodic_check(60.) == ec_reactor.NEVER
assert ec.printer.invoke_shutdown.call_count == 1

# Real driver faults (ot, s2g, drv_err, etc.) shut down immediately on cycle 1.
ec.comm_error_count = 0
ec.printer.invoke_shutdown.reset_mock()
ec._query_register = Mock(
    side_effect=FakeCommandError("TMC 'extruder' reports error: DRV_STATUS: 00000002 ot=1")
)
assert ec._do_periodic_check(70.) == ec_reactor.NEVER
assert ec.printer.invoke_shutdown.call_count == 1

print("KLIPPER_PATCHES_OK")
