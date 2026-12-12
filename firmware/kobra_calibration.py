"""Kobra 2 Pro calibration and idle TMC2209 mode controls."""

from array import array
from collections import deque
import json
import logging
from pathlib import Path
import subprocess
import tempfile

from . import resonance_tester


STEPPERS = ("stepper_x", "stepper_y", "stepper_z", "extruder")


class SweepSamples:
    # Three cascaded 4-sample box filters limit aliasing before taking every
    # fourth LIS2DW sample. The fitter compensates their passband response.
    weights = (1, 3, 6, 10, 12, 12, 10, 6, 3, 1)

    def __init__(self, start):
        self.start = start
        self.end = float("inf")
        self.done = False
        self.values = array("d")
        self.window = deque(maxlen=len(self.weights))
        self.count = 0
        self.errors = 0

    def receive(self, batch):
        if self.done:
            return False
        self.errors = max(self.errors, batch["errors"] + batch["overflows"])
        for sample in batch["data"]:
            if self.start <= sample[0] <= self.end:
                self.window.append(sample)
                self.count += 1
                if self.count % 4 or len(self.window) != len(self.weights):
                    continue
                x = y = z = 0.
                for weight, (_, sx, sy, sz) in zip(self.weights, self.window):
                    x += weight * sx
                    y += weight * sy
                    z += weight * sz
                self.values.extend(((self.window[4][0] + self.window[5][0]) * .5,
                                    x / 64., y / 64., z / 64.))
        return True


class KobraCalibration:
    def __init__(self, config):
        self.printer = config.get_printer()
        self.gcode = self.printer.lookup_object("gcode")
        self.stage = "idle"
        self.results = {}
        self.error = ""
        self.gcode.register_command("KOBRA_SHAPER_CALIBRATE", self.cmd_shaper,
                                    desc="Measure and fit Input Shaper for X and Y")
        self.gcode.register_command("SET_STEPPER_MODE", self.cmd_mode,
                                    desc="Select StealthChop or SpreadCycle on an idle TMC2209")

    def get_status(self, eventtime):
        modes = []
        for name in STEPPERS:
            driver = self.printer.lookup_object("tmc2209 " + name, None)
            if driver is None:
                break
            fields = driver.fields
            stealth = (not fields.get_field("en_spreadcycle")
                       and fields.get_field("tpwmthrs") < 0xfffff)
            modes.append("StealthChop" if stealth else "SpreadCycle")
        return {"stage": self.stage, "results": self.results,
                "error": self.error, "modes": modes}

    def require_idle(self, gcmd):
        eventtime = self.printer.get_reactor().monotonic()
        stats = self.printer.lookup_object("print_stats").get_status(eventtime)
        if stats["state"] in ("printing", "paused"):
            raise gcmd.error("Calibration and driver changes require an idle printer")

    def cmd_mode(self, gcmd):
        self.require_idle(gcmd)
        name = gcmd.get("STEPPER").lower()
        mode = gcmd.get("MODE").lower()
        if name not in STEPPERS or mode not in ("stealthchop", "spreadcycle"):
            raise gcmd.error("Use a Kobra stepper and MODE=STEALTHCHOP or SPREADCYCLE")
        driver = self.printer.lookup_object("tmc2209 " + name)
        fields = driver.fields
        spread = int(mode == "spreadcycle")
        gconf = fields.get_field("en_spreadcycle")
        threshold = fields.get_field("tpwmthrs")
        current_spread = bool(gconf) or threshold == 0xfffff
        if current_spread == bool(spread):
            return
        toolhead = self.printer.lookup_object("toolhead")
        toolhead.wait_moves()
        self.gcode.run_script_from_command("M84")
        print_time = toolhead.get_last_move_time()
        try:
            value = fields.set_field("tpwmthrs", 0xfffff if spread else 0)
            driver.mcu_tmc.set_register("TPWMTHRS", value, print_time)
            value = fields.set_field("en_spreadcycle", spread)
            driver.mcu_tmc.set_register("GCONF", value, print_time)
            readback = driver.mcu_tmc.get_register("GCONF")
            if fields.get_field("en_spreadcycle", readback) != spread:
                raise gcmd.error("TMC2209 mode readback did not match the request")
        except self.printer.command_error:
            for reg, field, original in (("GCONF", "en_spreadcycle", gconf),
                                          ("TPWMTHRS", "tpwmthrs", threshold)):
                value = fields.set_field(field, original)
                try:
                    driver.mcu_tmc.set_register(reg, value, print_time)
                except self.printer.command_error:
                    self.printer.invoke_shutdown("Failed to restore TMC2209 mode on " + name)
                    break
            raise
        configfile = self.printer.lookup_object("configfile")
        configfile.set("tmc2209 " + name, "stealthchop_threshold", "0" if spread else "999999")
        gcmd.respond_info("%s: %s. Run SAVE_CONFIG to keep this setting."
                          % (name, "SpreadCycle" if spread else "StealthChop"))

    def measure(self, gcmd, tester, toolhead, axis, point, output):
        direction = resonance_tester.TestAxis(axis=axis)
        chip = next((chip for axes, chip in tester.accel_chips if axis in axes), None)
        if chip is None:
            raise gcmd.error("No accelerometer for axis " + axis.upper())
        toolhead.manual_move(point, tester.move_speed)
        toolhead.wait_moves()
        toolhead.dwell(0.5)
        capture = SweepSamples(toolhead.get_last_move_time())
        try:
            chip.batch_bulk.add_client(capture.receive)
            tester.executor.run_test(tester.generator.gen_test(), direction, gcmd)
            capture.end = toolhead.get_last_move_time()
            toolhead.wait_moves()
            reactor = self.printer.get_reactor()
            reactor.pause(reactor.monotonic() + 0.2)
        finally:
            capture.done = True
        if capture.errors or len(capture.values) < 4 * 20000:
            raise gcmd.error("Incomplete accelerometer data on " + axis.upper())
        with output.open("wb") as samples:
            capture.values.tofile(samples)

    def run_process(self, command, timeout):
        reactor = self.printer.get_reactor()
        deadline = reactor.monotonic() + timeout
        with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as process:
            while process.poll() is None:
                if reactor.monotonic() >= deadline:
                    process.kill()
                    raise self.printer.command_error("Calibration process timed out")
                reactor.pause(reactor.monotonic() + 0.1)
            output = process.communicate()[0].decode("utf-8", errors="replace")
            return process.returncode, output.strip()

    def fit(self, gcmd, bundle, output, axis, scv):
        # Older rollback slots can carry the matching fitter alongside their
        # existing manifest-protected command.
        fitter_script = bundle / "bin/fit-atelier-shaper.py"
        if not fitter_script.is_file():
            fitter_script = bundle / "bin/fit-x-shaper.py"
        code, result = self.run_process([
            str(bundle / "bin/python-armhf"), str(fitter_script),
            "--packed", "--decimated", "--json", "--axis", axis,
            "--max-frequency", "135", "--square-corner-velocity", str(scv), str(output),
        ], 60.)
        if code:
            raise gcmd.error("Input Shaper fit failed on %s: %s" % (axis.upper(), result))
        return json.loads(result)

    def cmd_shaper(self, gcmd):
        self.stage, self.error = "preparing", ""
        self.results = {}
        toolhead = self.printer.lookup_object("toolhead")
        initial = toolhead.get_status(self.printer.get_reactor().monotonic())
        measuring = False
        bundle = Path(__file__).resolve().parents[3]
        ctl = str(bundle / "bin/shims/supervisorctl")
        paused_services = []
        try:
            self.require_idle(gcmd)
            heaters = self.printer.lookup_object("heaters")
            for name in ("extruder", "heater_bed"):
                if heaters.lookup_heater(name).get_temp(self.printer.get_reactor().monotonic())[1]:
                    raise gcmd.error("Turn off both heaters before measuring resonances")
            status, _ = self.run_process([ctl, "status", "webcam"], 5.)
            if status == 0:
                status, message = self.run_process([ctl, "stop", "webcam"], 5.)
                if status:
                    raise gcmd.error("Could not pause webcam: " + message)
                paused_services.append("webcam")
            self.gcode.run_script_from_command("G28")
            tester = self.printer.lookup_object("resonance_tester")
            params = {"FREQ_START": "15", "FREQ_END": "135", "HZ_PER_SEC": "2",
                      "ACCEL_PER_HZ": "45"}
            test_cmd = self.gcode.create_gcode_command("TEST_RESONANCES", "", params)
            tester.generator.prepare_test(test_cmd, is_z=False)
            point = tester.probe_points[0]
            config_dir = Path(self.printer.get_start_args()["config_file"]).resolve().parent
            results = {}
            with tempfile.TemporaryDirectory(prefix=".shaper-", dir=config_dir) as work:
                for axis in ("x", "y"):
                    samples = Path(work) / (axis + ".bin")
                    self.stage = "measure_" + axis
                    measuring = True
                    self.measure(test_cmd, tester, toolhead, axis, point, samples)
                self.gcode.run_script_from_command("M84")
                self.stage = "fit_x"
                reactor = self.printer.get_reactor()
                reactor.pause(reactor.monotonic() + 0.3)
                status, _ = self.run_process([ctl, "status", "moonraker"], 5.)
                if status == 0:
                    status, message = self.run_process([ctl, "stop", "moonraker"], 6.)
                    if status:
                        raise gcmd.error("Could not pause Moonraker: " + message)
                    paused_services.append("moonraker")
                for axis in ("x", "y"):
                    samples = Path(work) / (axis + ".bin")
                    self.stage = "fit_" + axis
                    results[axis] = self.fit(gcmd, bundle, samples, axis,
                                             initial["square_corner_velocity"])
                    samples.unlink()
            params = " ".join(
                "SHAPER_TYPE_%s=%s SHAPER_FREQ_%s=%.1f"
                % (axis.upper(), result["type"], axis.upper(), result["frequency"])
                for axis, result in results.items())
            self.gcode.run_script_from_command("SET_INPUT_SHAPER " + params)
            configfile = self.printer.lookup_object("configfile")
            for axis, result in results.items():
                configfile.set("input_shaper", "shaper_type_" + axis, result["type"])
                configfile.set("input_shaper", "shaper_freq_" + axis, "%.1f" % result["frequency"])
            self.results = results
            self.stage = "complete"
            gcmd.respond_info("X/Y shapers applied. Run SAVE_CONFIG to keep them.")
        except (OSError, ValueError, self.printer.command_error) as error:
            logging.exception("Kobra Input Shaper calibration failed")
            self.error = str(error)
            self.stage = "error"
            raise gcmd.error(self.error)
        finally:
            for service in reversed(paused_services):
                try:
                    code, reason = self.run_process([ctl, "start", service], 5.)
                    if code:
                        logging.error("Could not restore %s: %s", service, reason)
                except (OSError, self.printer.command_error):
                    logging.exception("Could not restore %s after calibration", service)
            if measuring and not self.printer.is_shutdown():
                self.printer.lookup_object("input_shaper").enable_shaping()
                toolhead.set_max_velocities(initial["max_velocity"], initial["max_accel"],
                                            initial["square_corner_velocity"],
                                            initial["minimum_cruise_ratio"])


def load_config(config):
    return KobraCalibration(config)
