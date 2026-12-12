"""Use the Kobra 2 Pro's nozzle contact to transfer a known Z calibration."""

from statistics import median

from . import manual_probe, probe


class LeviqZOffset:
    def __init__(self, config):
        self.printer = config.get_printer()
        self.name = config.get_name()
        self.contact_x, self.contact_y = config.getfloatlist("contact_xy", count=2)
        self.contact_min_z = config.getfloat("contact_min_z", -1.25,
                                             minval=-2., maxval=0.)
        self.reference_z = config.getfloat("reference_z", None)
        self.wipe_xy = config.getfloatlist("wipe_xy", None, count=2)
        self.wipe_reference_z = config.getfloat("wipe_reference_z", None)
        if self.wipe_xy is not None:
            self.wipe_z = config.getfloat("wipe_z", minval=-3., maxval=8.)
            self.wipe_half_width = config.getfloat("wipe_half_width", 3., minval=1., maxval=5.)
            self.wipe_temp = config.getfloat("wipe_temperature", 230., minval=180., maxval=250.)
        pins = self.printer.lookup_object("pins")
        self.switch = pins.setup_pin("endstop", config.get("pin"))
        probe.LookupZSteppers(config, self.switch.add_stepper)
        self.gcode = self.printer.lookup_object("gcode")
        self.gcode.register_command("QUERY_LEVIQ_SWITCH", self.cmd_query,
                                    desc="Report the LeviQ nozzle switch state")
        self.gcode.register_command("AUTO_Z_OFFSET", self.cmd_calibrate,
                                    desc="Measure Z offset using the LeviQ nozzle switch")

    def switch_triggered(self, toolhead):
        return self.switch.query_endstop(toolhead.get_last_move_time())

    def cmd_query(self, gcmd):
        toolhead = self.printer.lookup_object("toolhead")
        state = "TRIGGERED" if self.switch_triggered(toolhead) else "open"
        gcmd.respond_info("LeviQ nozzle switch: " + state)

    def wipe_nozzle(self, gcmd, toolhead, heaters, extruder, low, high):
        x, y = self.wipe_xy
        left, right = x - self.wipe_half_width, x + self.wipe_half_width
        if not (low.x <= left < right <= high.x and low.y <= y <= high.y
                and low.z <= self.wipe_z < 10. <= high.z):
            raise gcmd.error("LeviQ wipe path is outside the configured travel limits")
        temp = gcmd.get_float("WIPE_TEMP", self.wipe_temp, minval=180., maxval=250.)
        clearance = max(10., toolhead.get_position()[2])
        toolhead.manual_move([None, None, clearance], 6.)
        toolhead.manual_move([left, y, None], 25.)
        toolhead.wait_moves()
        try:
            gcmd.respond_info("Heating nozzle for the LeviQ wipe")
            heaters.set_temperature(extruder, temp, wait=True)
            self.gcode.run_script_from_command("SAVE_GCODE_STATE NAME=leviq_wipe")
            try:
                self.gcode.run_script_from_command("M83\nG1 E-2 F240")
            finally:
                self.gcode.run_script_from_command("RESTORE_GCODE_STATE NAME=leviq_wipe")
            self.wipe_pass(toolhead, left, right, clearance)
            gcmd.respond_info("LeviQ hot wipe complete. Cooling for a second wipe.")
            heaters.set_temperature(extruder, 0.)
            self.gcode.run_script_from_command("TEMPERATURE_WAIT SENSOR=extruder MAXIMUM=140")
            self.wipe_pass(toolhead, left, right, clearance)
            gcmd.respond_info("LeviQ cool wipe complete. Measuring nozzle height.")
        finally:
            if not self.printer.is_shutdown():
                toolhead.manual_move([None, None, clearance], 6.)
                toolhead.wait_moves()
                heaters.set_temperature(extruder, 0.)

    def wipe_pass(self, toolhead, left, right, clearance):
        toolhead.manual_move([left, None, None], 8.)
        toolhead.manual_move([None, None, self.wipe_z], 1.)
        for position in (right, left, right, left, right):
            toolhead.manual_move([position, None, None], 8.)
        toolhead.manual_move([None, None, clearance], 6.)
        toolhead.wait_moves()

    def measure_contact(self, gcmd, toolhead):
        homing = self.printer.lookup_object("homing")
        if self.switch_triggered(toolhead):
            raise gcmd.error("LeviQ nozzle switch is already triggered")
        clearance = max(10., toolhead.get_position()[2])
        toolhead.manual_move([None, None, clearance], 6.)
        toolhead.manual_move([self.contact_x, self.contact_y, None], 25.)
        toolhead.manual_move([None, None, 2.], 4.)
        readings = []
        try:
            for _ in range(3):
                if self.switch_triggered(toolhead):
                    raise gcmd.error("LeviQ nozzle switch did not release")
                target = toolhead.get_position()
                target[2] = self.contact_min_z
                contact = homing.probing_move(self.switch, target, 1.)[2]
                if not self.switch_triggered(toolhead):
                    raise gcmd.error("LeviQ nozzle switch did not stay triggered")
                readings.append(contact)
                toolhead.manual_move([None, None, 2.], 4.)
            if self.switch_triggered(toolhead):
                raise gcmd.error("LeviQ nozzle switch did not release")
        finally:
            if not self.printer.is_shutdown():
                toolhead.manual_move([None, None, clearance], 6.)
                toolhead.wait_moves()
        spread = max(readings) - min(readings)
        if spread > 0.05:
            raise gcmd.error("LeviQ trigger range %.3f mm exceeds 0.050 mm" % spread)
        gcmd.respond_info("LeviQ contact: %.3f mm (3 samples, range %.3f mm)"
                          % (median(readings), spread))
        return median(readings)

    def cmd_calibrate(self, gcmd):
        reference = gcmd.get_int("REFERENCE", 0, minval=0, maxval=1)
        dry_run = gcmd.get_int("DRY_RUN", 0, minval=0, maxval=1)
        wipe = gcmd.get_int("WIPE", int(self.wipe_xy is not None), minval=0, maxval=1)
        if wipe and self.wipe_xy is None:
            raise gcmd.error("Configure a verified LeviQ wipe position before enabling the wipe")
        reference_z = self.wipe_reference_z if wipe else self.reference_z
        if reference_z is None and not (reference or dry_run):
            raise gcmd.error("Confirm the first-layer Z, then run AUTO_Z_OFFSET REFERENCE=1")
        eventtime = self.printer.get_reactor().monotonic()
        print_stats = self.printer.lookup_object("print_stats")
        if print_stats.get_status(eventtime)["state"] in ("printing", "paused"):
            raise gcmd.error("AUTO_Z_OFFSET requires an idle printer")
        if self.printer.lookup_object("gcode_move").get_status()["homing_origin"].z:
            raise gcmd.error("Save or clear the live Z adjustment before AUTO_Z_OFFSET")
        manual_probe.verify_no_manual_probe(self.printer)
        toolhead = self.printer.lookup_object("toolhead")
        limits = toolhead.get_kinematics().get_status(eventtime)
        low, high = limits["axis_minimum"], limits["axis_maximum"]
        if not (low.x <= self.contact_x <= high.x
                and low.y <= self.contact_y <= high.y
                and low.z <= self.contact_min_z < 2. <= high.z):
            raise gcmd.error("LeviQ contact is outside the configured travel limits")
        bed_mesh = self.printer.lookup_object("bed_mesh")
        profile = bed_mesh.get_status(eventtime)["profile_name"]
        heaters = self.printer.lookup_object("heaters")
        extruder = heaters.lookup_heater("extruder")
        original_target = extruder.get_temp(eventtime)[1]
        self.gcode.run_script_from_command("BED_MESH_CLEAR")
        try:
            self.gcode.run_script_from_command("G28")
            if wipe:
                self.wipe_nozzle(gcmd, toolhead, heaters, extruder, low, high)
            measured_z = self.measure_contact(gcmd, toolhead)
        finally:
            if wipe and original_target and not self.printer.is_shutdown():
                heaters.set_temperature(extruder, original_target)
            if profile and not self.printer.is_shutdown():
                bed_mesh.cmd_BED_MESH_PROFILE(
                    self.gcode.create_gcode_command("BED_MESH_PROFILE", "", {"LOAD": profile}))
        if dry_run:
            return
        configfile = self.printer.lookup_object("configfile")
        if reference:
            option = "wipe_reference_z" if wipe else "reference_z"
            configfile.set(self.name, option, "%.4f" % measured_z)
            gcmd.respond_info("LeviQ reference measured. Run SAVE_CONFIG to keep it.")
            return
        offset = self.printer.lookup_object("probe").get_offsets()[2]
        correction = reference_z - measured_z
        if abs(correction) > 0.35:
            raise gcmd.error("LeviQ correction %.3f mm exceeds 0.350 mm. Check the nozzle and switch."
                             % correction)
        if abs(correction) < 0.01:
            gcmd.respond_info("LeviQ Z offset is already within 0.01 mm of the reference")
            return
        configfile.set("probe", "z_offset", "%.3f" % (offset + correction))
        gcmd.respond_info("LeviQ Z offset: %.3f mm. Run SAVE_CONFIG to apply it."
                          % (offset + correction))


def load_config(config):
    return LeviqZOffset(config)
