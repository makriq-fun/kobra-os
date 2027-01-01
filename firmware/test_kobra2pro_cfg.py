"""Unit tests for kobra2pro.cfg hardware/safety invariants and test print generator."""

import configparser
from pathlib import Path
import tempfile
import unittest

import gen_test_print

SAFE_DIR = Path(__file__).resolve().parent
CFG_PATH = SAFE_DIR / "configs/kobra2pro.cfg"


class Kobra2ProConfigTests(unittest.TestCase):
    def setUp(self):
        self.cfg = configparser.ConfigParser(inline_comment_prefixes=("#", ";"))
        self.cfg.read(CFG_PATH)

    def test_required_sections_and_safe_thermal_limits(self):
        for sec in (
            "mcu", "mcu host", "printer", "stepper_x", "stepper_y", "stepper_z", "extruder",
            "heater_bed", "verify_heater extruder", "verify_heater heater_bed",
            "tmc2209 stepper_x", "tmc2209 stepper_y", "tmc2209 stepper_z",
            "tmc2209 extruder", "fan", "heater_fan hotend_cooling_fan",
            "controller_fan board_cooling_fan", "probe", "safe_z_home",
            "bed_mesh", "lis2dw hotend", "lis2dw bed", "resonance_tester",
            "filament_switch_sensor filament_sensor", "virtual_sdcard",
        ):
            self.assertIn(sec, self.cfg, f"missing section [{sec}]")

        # Mesh fade must be enabled with safe range (> bed tilt amplitude).
        self.assertGreaterEqual(self.cfg.getfloat("bed_mesh", "fade_start"), 0.5)
        self.assertGreaterEqual(self.cfg.getfloat("bed_mesh", "fade_end"), 5.0)
        self.assertNotIn("fade_target", self.cfg["bed_mesh"])
        # Default mesh must be autoloaded on startup when present so slicers
        # without START_PRINT do not print on an uncompensated bed.
        self.assertIn("delayed_gcode LOAD_DEFAULT_BED_MESH", self.cfg)
        self.assertGreater(
            self.cfg.getfloat("delayed_gcode LOAD_DEFAULT_BED_MESH", "initial_duration"),
            0.0,
        )
        autoload_gcode = self.cfg.get(
            "delayed_gcode LOAD_DEFAULT_BED_MESH", "gcode", raw=True
        )
        self.assertIn("'default' in printer.bed_mesh.profiles", autoload_gcode)
        self.assertIn("BED_MESH_PROFILE LOAD=default", autoload_gcode)
        self.assertEqual(self.cfg.get("lis2dw hotend", "spi_bus"), "spidev1.0")
        self.assertGreaterEqual(self.cfg.getint("lis2dw hotend", "spi_speed"), 4000000)
        self.assertEqual(self.cfg.get("lis2dw bed", "spi_bus"), "spidev0.0")
        self.assertEqual(self.cfg.getint("lis2dw bed", "spi_speed"), 500000)
        self.assertEqual(self.cfg.get("filament_switch_sensor filament_sensor", "switch_pin"), "!PE7")

        # Cold-end open-thermistor protection must stay enabled (unlike stock -200).
        self.assertGreaterEqual(self.cfg.getfloat("extruder", "min_temp"), 5.0)
        self.assertLessEqual(self.cfg.getfloat("extruder", "max_temp"), 275.0)
        self.assertGreaterEqual(self.cfg.getfloat("extruder", "min_extrude_temp"), 170.0)
        self.assertGreaterEqual(self.cfg.getfloat("heater_bed", "min_temp"), 5.0)
        self.assertLessEqual(self.cfg.getfloat("heater_bed", "max_temp"), 125.0)
        self.assertEqual(self.cfg.getfloat("extruder", "pullup_resistor"), 4700.0)
        self.assertEqual(self.cfg.getfloat("heater_bed", "pullup_resistor"), 4700.0)

    def test_runout_calls_pause_only_through_klipper(self):
        sensor = self.cfg["filament_switch_sensor filament_sensor"]
        self.assertTrue(sensor.getboolean("pause_on_runout"))
        for line in sensor["runout_gcode"].splitlines():
            self.assertNotEqual(line.strip().partition(" ")[0].upper(), "PAUSE")

    def test_verified_r528_pins_and_tmc_addresses(self):
        expected_pins = {
            ("stepper_x", "step_pin"): "PE1",
            ("stepper_x", "dir_pin"): "PE0",
            ("stepper_x", "enable_pin"): "!PE14",
            ("stepper_x", "endstop_pin"): "!PE8",
            ("stepper_y", "step_pin"): "PG11",
            ("stepper_y", "dir_pin"): "!PE11",
            ("stepper_y", "enable_pin"): "!PG8",
            ("stepper_y", "endstop_pin"): "!PE13",
            ("stepper_z", "step_pin"): "PG15",
            ("stepper_z", "dir_pin"): "!PG14",
            ("stepper_z", "enable_pin"): "!PG18",
            ("stepper_z", "endstop_pin"): "probe:z_virtual_endstop",
            ("extruder", "step_pin"): "PC1",
            ("extruder", "dir_pin"): "PC0",
            ("extruder", "enable_pin"): "!PG7",
            ("extruder", "heater_pin"): "PG12",
            ("extruder", "sensor_pin"): "PB13",
            ("heater_bed", "heater_pin"): "PG17",
            ("heater_bed", "sensor_pin"): "PB14",
            ("probe", "pin"): "PG9",
            ("fan", "pin"): "PG13",
            ("heater_fan hotend_cooling_fan", "pin"): "PG6",
            ("controller_fan board_cooling_fan", "pin"): "PG10",
        }
        for (sec, opt), val in expected_pins.items():
            self.assertEqual(self.cfg.get(sec, opt), val, f"mismatch for [{sec}] {opt}")

        tmc_addrs = {
            "tmc2209 stepper_x": 0,
            "tmc2209 stepper_z": 1,
            "tmc2209 extruder": 2,
            "tmc2209 stepper_y": 3,
        }
        for sec, addr in tmc_addrs.items():
            self.assertEqual(self.cfg.get(sec, "tx_pin"), "PE4")
            self.assertEqual(self.cfg.get(sec, "uart_pin"), "PE5")
            self.assertEqual(self.cfg.getint(sec, "uart_address"), addr)
            self.assertAlmostEqual(self.cfg.getfloat(sec, "sense_resistor"), 0.075)
            self.assertNotIn("microsteps", self.cfg[sec])

        # Klipper 28f60f7e rejects `stepper:` in [controller_fan] and requires position_min <= position_endstop.
        self.assertNotIn("stepper", self.cfg["controller_fan board_cooling_fan"])
        self.assertLessEqual(
            self.cfg.getfloat("stepper_y", "position_min"),
            self.cfg.getfloat("stepper_y", "position_endstop"),
        )

    def test_generate_test_print_has_safe_end_sequence(self):
        with tempfile.TemporaryDirectory() as td:
            out = Path(td) / "tile.gcode"
            gen_test_print.generate(out, hotend_temp=240, bed_temp=80, fan_speed=75)
            text = out.read_text()
            for token in ("G90", "M83", "M140 S80", "M104 S240", "M190 S80", "M109 S240",
                          "; LAYER 0", "; LAYER 15", "M104 S0", "M140 S0", "M106 S0", "M84"):
                self.assertIn(token, text)


if __name__ == "__main__":
    unittest.main()
