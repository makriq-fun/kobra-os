use crate::model::*;

/// Moonraker-aligned abstraction for printer control & telemetry.
///
/// Implementing a real `MoonrakerBackend` (WebSocket JSON-RPC to `127.0.0.1:7125`)
/// drops straight into `AppController` without modifying any Slint UI code.
pub trait PrinterBackend {
    /// Advance internal simulation or poll incoming Moonraker notifications.
    fn tick(&mut self, dt_sec: f32);

    /// Read current printer telemetry & state snapshot.
    fn snapshot(&self) -> PrinterSnapshot;

    /// Apply a named simulator scenario (no-op on real hardware backends).
    fn set_scenario(&mut self, scenario: Scenario);

    // --- Heaters & Fans ---
    fn set_extruder_temp(&mut self, target_c: f32);
    fn set_bed_temp(&mut self, target_c: f32);
    fn cooldown_all(&mut self);
    fn set_part_fan(&mut self, percent: u8);

    // --- Motion ---
    fn home_all(&mut self);
    fn home_xy(&mut self);
    fn home_z(&mut self);
    fn jog_axis(&mut self, axis: char, delta_mm: f32);
    fn motors_off(&mut self);

    // --- Print Jobs & Files ---
    fn start_print(&mut self, file_id: &str);
    fn reprint_by_name(&mut self, filename: &str);
    fn delete_file(&mut self, file_id: &str);
    fn pause_print(&mut self);
    fn resume_print(&mut self);
    fn cancel_print(&mut self);
    fn set_speed_factor(&mut self, percent: u16);
    fn set_flow_factor(&mut self, percent: u16);

    // --- Filament & Profiles ---
    fn select_profile(&mut self, index: usize);
    fn update_profile(&mut self, index: usize, profile: MaterialProfile);
    fn apply_profile_preheat(&mut self, index: usize);
    fn start_filament_load(&mut self);
    fn start_filament_unload(&mut self);
    fn cancel_filament_action(&mut self);
    fn manual_extrude(&mut self, length_mm: f32);

    // --- Calibration ---
    fn start_bed_mesh(&mut self);
    fn clear_bed_mesh(&mut self);
    fn adjust_z_offset(&mut self, delta_mm: f32);
    fn start_pid_hotend(&mut self, target_c: u16);
    fn start_pid_bed(&mut self, target_c: u16);
    fn set_pressure_advance(&mut self, pa: f32);
    fn set_input_shaper(&mut self, x_type: ShaperType, x_freq: f32, y_type: ShaperType, y_freq: f32);
    fn start_input_shaper_calibrate(&mut self);
    fn save_config(&mut self);

    // --- Macros & Services ---
    fn run_macro(&mut self, macro_name: &str);
    fn run_gcode(&mut self, gcode: &str);
    fn emergency_stop(&mut self);
    fn restart_klipper(&mut self);
    fn restart_moonraker(&mut self);
    fn retry_connection(&mut self);
    fn clear_banner(&mut self);
    fn clear_logs(&mut self);
}

/// Platform/OS abstraction for hardware functions outside Moonraker's scope:
/// Wi-Fi (`wpa_cli`), USB storage mounts, Allwinner R528 PWM6 backlight (`dispdbg`),
/// PWM4 piezo buzzer, `/proc` diagnostics, and SoC reboot.
pub trait SystemBackend {
    fn set_brightness(&mut self, percent: u8);
    fn set_screen_off_minutes(&mut self, minutes: u8);
    fn set_screen_asleep(&mut self, asleep: bool);
    fn set_sound_enabled(&mut self, enabled: bool);
    fn set_language(&mut self, lang: Language);
    fn trigger_buzzer(&mut self, event: BuzzerEvent);

    // --- Network / Wi-Fi ---
    fn toggle_wifi(&mut self, enabled: bool);
    fn scan_wifi(&mut self);
    fn connect_wifi(&mut self, ssid: &str, password: &str);
    fn disconnect_wifi(&mut self);

    // --- USB & Hardware Capabilities ---
    fn toggle_usb_mounted(&mut self);
    fn eject_usb(&mut self);
    fn set_capabilities(&mut self, caps: HardwareCapabilities);

    // --- Power / Recovery / Firmware Updates ---
    fn reboot_soc(&mut self);
    fn trigger_usb_update(&mut self) {}
    fn rollback_slot(&mut self) {}
    fn switch_to_stock(&mut self) {}
}
