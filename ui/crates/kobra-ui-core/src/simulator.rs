use crate::backend::{PrinterBackend, SystemBackend};
use crate::model::*;

/// Combined realistic Kobra 2 Pro simulator implementing both `PrinterBackend`
/// and `SystemBackend` over a shared state (wrapped cleanly in `AppController`).
pub struct SimulatedBackend {
    snap: PrinterSnapshot,
    sim_clock_sec: f32,
    sample_accum_sec: f32,
    task_accum_sec: f32,
    scan_timer_sec: f32,
    reconnect_accum_sec: f32,
    pending_print_file_id: Option<String>,
}

impl SimulatedBackend {
    pub(crate) fn load_usb_directory(&mut self, root: &std::path::Path, wait: bool) {
        self.snap.usb_files = crate::r528_system::scan_usb_gcodes(root, &mut Default::default());
        if wait {
            for file in &self.snap.usb_files {
                if let Some(preview) = &file.preview {
                    preview.wait();
                }
            }
        }
    }

    pub fn new() -> Self {
        let initial_mesh = [
            [-0.065, -0.032, 0.008, 0.025, 0.042],
            [-0.048, -0.015, 0.024, 0.052, 0.061],
            [-0.022, 0.014, 0.045, 0.068, 0.054],
            [-0.038, -0.005, 0.028, 0.039, 0.021],
            [-0.072, -0.041, -0.012, 0.004, -0.018],
        ];

        let internal_files = vec![
            GcodeFile {
                id: "int_benchy".into(),
                name: "3DBenchy_PLA_020.gcode".into(),
                source: StorageSource::Internal,
                size_mb: 4.8,
                est_time_sec: 2640,
                filament_g: 13.4,
                filament_m: 4.5,
                material: "PLA".into(),
                layer_height_mm: 0.20,
                total_layers: 240,
                nozzle_temp: 205,
                bed_temp: 60,
                modified: "2026-12-04 11:20".into(),
                thumbnail: ThumbnailKind::Benchy,
                preview: None,
            },
            GcodeFile {
                id: "int_cube".into(),
                name: "Voron_Cube_PETG.gcode".into(),
                source: StorageSource::Internal,
                size_mb: 1.9,
                est_time_sec: 1380,
                filament_g: 9.2,
                filament_m: 3.1,
                material: "PETG".into(),
                layer_height_mm: 0.20,
                total_layers: 150,
                nozzle_temp: 235,
                bed_temp: 80,
                modified: "2026-12-03 19:45".into(),
                thumbnail: ThumbnailKind::CalibrationCube,
                preview: None,
            },
            GcodeFile {
                id: "int_fanduct".into(),
                name: "K2P_5015_FanDuct_ASA.gcode".into(),
                source: StorageSource::Internal,
                size_mb: 7.4,
                est_time_sec: 5400,
                filament_g: 28.6,
                filament_m: 9.6,
                material: "ASA".into(),
                layer_height_mm: 0.16,
                total_layers: 312,
                nozzle_temp: 250,
                bed_temp: 100,
                modified: "2026-12-02 22:10".into(),
                thumbnail: ThumbnailKind::FanDuct,
                preview: None,
            },
            GcodeFile {
                id: "int_chain".into(),
                name: "Cable_Chain_x12_PETG.gcode".into(),
                source: StorageSource::Internal,
                size_mb: 11.2,
                est_time_sec: 7920,
                filament_g: 46.0,
                filament_m: 15.4,
                material: "PETG".into(),
                layer_height_mm: 0.20,
                total_layers: 118,
                nozzle_temp: 235,
                bed_temp: 80,
                modified: "2026-12-01 16:05".into(),
                thumbnail: ThumbnailKind::CableChain,
                preview: None,
            },
        ];

        let usb_files = vec![
            GcodeFile {
                id: "usb_dragon".into(),
                name: "Flexi_Dragon_SilkPLA.gcode".into(),
                source: StorageSource::Usb,
                size_mb: 18.6,
                est_time_sec: 12900,
                filament_g: 74.5,
                filament_m: 25.0,
                material: "PLA".into(),
                layer_height_mm: 0.16,
                total_layers: 205,
                nozzle_temp: 210,
                bed_temp: 60,
                modified: "2026-12-04 14:02".into(),
                thumbnail: ThumbnailKind::Dragon,
                preview: None,
            },
            GcodeFile {
                id: "usb_grid".into(),
                name: "Gridfinity_2x3_Bin.gcode".into(),
                source: StorageSource::Usb,
                size_mb: 6.3,
                est_time_sec: 4620,
                filament_g: 52.0,
                filament_m: 17.4,
                material: "PLA".into(),
                layer_height_mm: 0.24,
                total_layers: 175,
                nozzle_temp: 205,
                bed_temp: 60,
                modified: "2026-12-04 09:18".into(),
                thumbnail: ThumbnailKind::Gridfinity,
                preview: None,
            },
            GcodeFile {
                id: "usb_spool".into(),
                name: "Spool_Holder_TPU.gcode".into(),
                source: StorageSource::Usb,
                size_mb: 5.1,
                est_time_sec: 6180,
                filament_g: 39.2,
                filament_m: 13.1,
                material: "TPU".into(),
                layer_height_mm: 0.20,
                total_layers: 260,
                nozzle_temp: 225,
                bed_temp: 50,
                modified: "2026-12-03 13:55".into(),
                thumbnail: ThumbnailKind::SpoolHolder,
                preview: None,
            },
        ];

        let history = vec![
            PrintHistoryEntry {
                filename: "PETG_Test_20x20.gcode".into(),
                outcome: JobOutcome::Completed,
                duration_sec: 742,
                filament_g: 4.1,
                material: "PETG".into(),
                date_str: "04.12 14:22".into(),
                thumbnail: ThumbnailKind::CalibrationCube,
            },
            PrintHistoryEntry {
                filename: "3DBenchy_PLA_020.gcode".into(),
                outcome: JobOutcome::Completed,
                duration_sec: 2595,
                filament_g: 13.4,
                material: "PLA".into(),
                date_str: "03.12 21:10".into(),
                thumbnail: ThumbnailKind::Benchy,
            },
            PrintHistoryEntry {
                filename: "K2P_5015_FanDuct_ASA.gcode".into(),
                outcome: JobOutcome::Cancelled,
                duration_sec: 1120,
                filament_g: 6.2,
                material: "ASA".into(),
                date_str: "02.12 18:40".into(),
                thumbnail: ThumbnailKind::FanDuct,
            },
            PrintHistoryEntry {
                filename: "Cable_Chain_x12_PETG.gcode".into(),
                outcome: JobOutcome::Completed,
                duration_sec: 7810,
                filament_g: 46.0,
                material: "PETG".into(),
                date_str: "01.12 15:30".into(),
                thumbnail: ThumbnailKind::CableChain,
            },
        ];

        let profiles = vec![
            MaterialProfile {
                name: "PLA".into(),
                nozzle_temp: 205,
                bed_temp: 60,
                fan_percent: 100,
                pressure_advance: 0.020,
            },
            MaterialProfile {
                name: "PETG".into(),
                nozzle_temp: 235,
                bed_temp: 80,
                fan_percent: 50,
                pressure_advance: 0.032,
            },
            MaterialProfile {
                name: "TPU".into(),
                nozzle_temp: 225,
                bed_temp: 50,
                fan_percent: 60,
                pressure_advance: 0.012,
            },
            MaterialProfile {
                name: "ASA".into(),
                nozzle_temp: 250,
                bed_temp: 100,
                fan_percent: 25,
                pressure_advance: 0.025,
            },
        ];

        let macros = vec![
            GcodeMacro {
                name: "CLEAN_NOZZLE".into(),
                description_ru: "Очистка сопла на силиконовой щётке".into(),
                description_en: "Wipe nozzle across silicone brush".into(),
                gcode: "CLEAN_NOZZLE".into(),
            },
            GcodeMacro {
                name: "PARK_REAR".into(),
                description_ru: "Парковка головы X10 Y200 Z+15".into(),
                description_en: "Park toolhead at X10 Y200 Z+15".into(),
                gcode: "G90\nG1 X10 Y200 F3600".into(),
            },
            GcodeMacro {
                name: "BED_MESH_LOAD".into(),
                description_ru: "Загрузить профиль default".into(),
                description_en: "Load saved default bed mesh".into(),
                gcode: "BED_MESH_PROFILE LOAD=default".into(),
            },
            GcodeMacro {
                name: "PREHEAT_PLA".into(),
                description_ru: "Прогрев PLA (205°C / 60°C)".into(),
                description_en: "Preheat PLA (205°C / 60°C)".into(),
                gcode: "M140 S60\nM104 S205".into(),
            },
            GcodeMacro {
                name: "PREHEAT_PETG".into(),
                description_ru: "Прогрев PETG (235°C / 80°C)".into(),
                description_en: "Preheat PETG (235°C / 80°C)".into(),
                gcode: "M140 S80\nM104 S235".into(),
            },
            GcodeMacro {
                name: "COOLDOWN".into(),
                description_ru: "Отключить нагрев и обдув".into(),
                description_en: "Turn off heaters and part fan".into(),
                gcode: "TURN_OFF_HEATERS\nM106 S0".into(),
            },
        ];

        let networks = vec![
            WifiNetwork {
                ssid: "Workshop_5G".into(),
                rssi_pct: 88,
                secured: true,
                connected: true,
            },
            WifiNetwork {
                ssid: "Lab_2.4G".into(),
                rssi_pct: 64,
                secured: true,
                connected: false,
            },
            WifiNetwork {
                ssid: "Kobra_Guest".into(),
                rssi_pct: 42,
                secured: false,
                connected: false,
            },
            WifiNetwork {
                ssid: "HomeMesh_IoT".into(),
                rssi_pct: 29,
                secured: true,
                connected: false,
            },
        ];

        let logs = vec![
            LogEntry {
                timestamp: "15:24:01".into(),
                level: LogLevel::Info,
                source: LogSource::System,
                message: "dsp_bridge v0.2.0 attached to /tmp/kobra-klipper/mcu.pty (200MHz)".into(),
            },
            LogEntry {
                timestamp: "15:24:03".into(),
                level: LogLevel::Info,
                source: LogSource::Klipper,
                message: "Klipper v0.14.0 ready; TMC2209 X/Y/Z/E initialized".into(),
            },
            LogEntry {
                timestamp: "15:24:04".into(),
                level: LogLevel::Info,
                source: LogSource::Moonraker,
                message: "Moonraker v0.11.0 listening on 127.0.0.1:7125".into(),
            },
            LogEntry {
                timestamp: "15:24:06".into(),
                level: LogLevel::Info,
                source: LogSource::System,
                message: "Mainsail v2.19.0 served via Nginx at http://192.168.1.50/".into(),
            },
            LogEntry {
                timestamp: "15:25:12".into(),
                level: LogLevel::Info,
                source: LogSource::Klipper,
                message: "Bed mesh profile 'default' loaded (5x5, range 0.140 mm)".into(),
            },
        ];

        let snap = PrinterSnapshot {
            state: PrinterState::Ready,
            init_progress_pct: 100,
            init_stage: "Ready".into(),
            error_code: String::new(),
            error_message: String::new(),
            reconnect_countdown_sec: 0,
            thermal: ThermalState {
                extruder_current: 26.4,
                extruder_target: 0.0,
                extruder_power: 0.0,
                bed_current: 24.8,
                bed_target: 0.0,
                bed_power: 0.0,
                extruder_history: vec![26.4; 48],
                bed_history: vec![24.8; 48],
            },
            fans: FanState {
                part_fan_percent: 0,
                hotend_fan_on: false,
                board_fan_on: false,
            },
            motion: MotionState {
                x: 86.0,
                y: 97.0,
                z: 10.0,
                homed_x: true,
                homed_y: true,
                homed_z: true,
                motors_enabled: true,
            },
            active_print: None,
            filament_action: FilamentAction::Idle,
            active_profile_index: 0,
            profiles,
            calibration: CalibrationState {
                mesh_loaded: true,
                mesh_grid: initial_mesh,
                z_offset_mm: 0.400,
                pressure_advance: 0.020,
                pa_smooth_time: 0.040,
                pid_hotend: (35.24, 5.51, 56.39),
                pid_bed: (60.97, 1.48, 627.95),
                shaper_x_type: ShaperType::Mzv,
                shaper_x_freq: 68.6,
                shaper_y_type: ShaperType::Mzv,
                shaper_y_freq: 62.0,
                shaper_stage: String::new(),
                shaper_error: String::new(),
                stealth_modes: Some([false, false, true, true]),
                unsaved_changes: false,
                active_task: CalibrationTask::None,
            },
            internal_files,
            usb_mounted: true,
            usb_files,
            history,
            macros,
            network: NetworkState {
                wifi_enabled: true,
                connected: true,
                ssid: "Workshop_5G".into(),
                ip_address: "192.168.1.50".into(),
                rssi_pct: 88,
                mac_address: "7C:B5:66:2A:4F:19".into(),
                scanning: false,
                networks,
            },
            settings: DisplaySettings::default(),
            capabilities: HardwareCapabilities::default(),
            diagnostics: SystemDiagnostics {
                board_model: "Trigorilla Spe A V1.0.0 (R528)".into(),
                klipper_version: "v0.14.0".into(),
                moonraker_version: "v0.11.0".into(),
                mainsail_version: "v2.19.0".into(),
                dsp_bridge_version: "v0.2.0".into(),
                nginx_version: "1.22.1".into(),
                ram_used_mib: 78.4,
                ram_total_mib: 109.0,
                cpu_load_pct: 11,
                soc_temp_c: 43.5,
                storage_used_gib: 0.64,
                storage_total_gib: 6.50,
                uptime_sec: 4820,
                firmware_version: "1.0.0".into(),
                active_slot: "a".into(),
                fallback_slot: "b".into(),
                usb_update_available: false,
            },
            logs,
            banner: None,
            last_buzzer_event: None,
        };

        Self {
            snap,
            sim_clock_sec: 0.0,
            sample_accum_sec: 0.0,
            task_accum_sec: 0.0,
            scan_timer_sec: 0.0,
            reconnect_accum_sec: 0.0,
            pending_print_file_id: None,
        }
    }

    fn timestamp_now(&self) -> String {
        let total = 15 * 3600 + 28 * 60 + self.sim_clock_sec as u32;
        let h = (total / 3600) % 24;
        let m = (total % 3600) / 60;
        let s = total % 60;
        format!("{h:02}:{m:02}:{s:02}")
    }

    fn push_log(&mut self, level: LogLevel, source: LogSource, msg: impl Into<String>) {
        let ts = self.timestamp_now();
        self.snap.logs.insert(
            0,
            LogEntry {
                timestamp: ts,
                level,
                source,
                message: msg.into(),
            },
        );
        if self.snap.logs.len() > 60 {
            self.snap.logs.truncate(60);
        }
    }

    fn set_banner(&mut self, level: LogLevel, title_ru: &str, title_en: &str, detail: impl Into<String>) {
        let title = match self.snap.settings.language {
            Language::Ru => title_ru.to_string(),
            Language::En => title_en.to_string(),
        };
        self.snap.banner = Some(NotificationBanner {
            level,
            title,
            detail: detail.into(),
        });
    }

    fn seed_history(&mut self, ext_start: f32, ext_end: f32, bed_start: f32, bed_end: f32) {
        let n = 48;
        self.snap.thermal.extruder_history.clear();
        self.snap.thermal.bed_history.clear();
        for i in 0..n {
            let t = i as f32 / (n - 1) as f32;
            let wave = (t * 14.0).sin() * 0.4;
            self.snap
                .thermal
                .extruder_history
                .push(ext_start + (ext_end - ext_start) * t + wave);
            self.snap
                .thermal
                .bed_history
                .push(bed_start + (bed_end - bed_start) * t + wave * 0.4);
        }
    }

    fn find_file(&self, file_id: &str) -> Option<GcodeFile> {
        self.snap
            .internal_files
            .iter()
            .chain(self.snap.usb_files.iter())
            .find(|f| f.id == file_id)
            .cloned()
    }
}

impl Default for SimulatedBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl PrinterBackend for SimulatedBackend {
    fn tick(&mut self, dt_sec: f32) {
        self.sim_clock_sec += dt_sec;
        self.snap.diagnostics.uptime_sec = 4820 + self.sim_clock_sec as u32;

        // 1. Initialization sequence
        if self.snap.state == PrinterState::Initializing {
            let next = (self.snap.init_progress_pct as f32 + dt_sec * 24.0).min(100.0) as u8;
            self.snap.init_progress_pct = next;
            self.snap.init_stage = if next < 35 {
                "dsp_bridge: RPMsg HiFi4 handshake...".into()
            } else if next < 70 {
                "Klipper v0.14.0: TMC2209 & MCU config...".into()
            } else if next < 98 {
                "Moonraker v0.11.0: API & bed mesh...".into()
            } else {
                "Ready".into()
            };
            if next >= 100 {
                self.snap.state = PrinterState::Ready;
                self.push_log(LogLevel::Info, LogSource::Klipper, "Initialization complete");
            }
            return;
        }

        // 2. Disconnected countdown
        if self.snap.state == PrinterState::Disconnected {
            self.reconnect_accum_sec += dt_sec;
            if self.reconnect_accum_sec >= 1.0 {
                self.reconnect_accum_sec = 0.0;
                if self.snap.reconnect_countdown_sec > 1 {
                    self.snap.reconnect_countdown_sec -= 1;
                } else {
                    self.snap.reconnect_countdown_sec = 5;
                }
            }
            return;
        }

        // 3. Wi-Fi scanning timer
        if self.snap.network.scanning {
            self.scan_timer_sec -= dt_sec;
            if self.scan_timer_sec <= 0.0 {
                self.snap.network.scanning = false;
                self.push_log(LogLevel::Info, LogSource::System, "Wi-Fi scan completed: 4 networks found");
            }
        }

        // 4. Thermal physics (disabled during EmergencyStop / Error)
        let active_heaters = !matches!(
            self.snap.state,
            PrinterState::EmergencyStop | PrinterState::Error
        );
        let ambient = 24.5f32;
        if active_heaters {
            let ext_diff = self.snap.thermal.extruder_target - self.snap.thermal.extruder_current;
            if self.snap.thermal.extruder_target > 0.5 && ext_diff > 0.1 {
                let rate = (ext_diff * 0.25).clamp(1.2, 8.5);
                self.snap.thermal.extruder_current =
                    (self.snap.thermal.extruder_current + rate * dt_sec).min(self.snap.thermal.extruder_target);
                self.snap.thermal.extruder_power = (ext_diff / 25.0).clamp(0.18, 1.0);
            } else if self.snap.thermal.extruder_target > 0.5 {
                let wobble = (self.sim_clock_sec * 1.9).sin() * 0.25;
                self.snap.thermal.extruder_current = self.snap.thermal.extruder_target + wobble;
                self.snap.thermal.extruder_power = 0.28 + 0.04 * (self.sim_clock_sec * 1.3).cos();
            } else {
                let cool = ((self.snap.thermal.extruder_current - ambient) * 0.06).max(0.4);
                self.snap.thermal.extruder_current =
                    (self.snap.thermal.extruder_current - cool * dt_sec).max(ambient);
                self.snap.thermal.extruder_power = 0.0;
            }

            let bed_diff = self.snap.thermal.bed_target - self.snap.thermal.bed_current;
            if self.snap.thermal.bed_target > 0.5 && bed_diff > 0.1 {
                let rate = (bed_diff * 0.16).clamp(0.6, 2.8);
                self.snap.thermal.bed_current =
                    (self.snap.thermal.bed_current + rate * dt_sec).min(self.snap.thermal.bed_target);
                self.snap.thermal.bed_power = (bed_diff / 18.0).clamp(0.15, 1.0);
            } else if self.snap.thermal.bed_target > 0.5 {
                let wobble = (self.sim_clock_sec * 0.8).sin() * 0.15;
                self.snap.thermal.bed_current = self.snap.thermal.bed_target + wobble;
                self.snap.thermal.bed_power = 0.22 + 0.03 * (self.sim_clock_sec * 0.7).sin();
            } else {
                let cool = ((self.snap.thermal.bed_current - ambient) * 0.03).max(0.2);
                self.snap.thermal.bed_current =
                    (self.snap.thermal.bed_current - cool * dt_sec).max(ambient);
                self.snap.thermal.bed_power = 0.0;
            }
        } else {
            self.snap.thermal.extruder_power = 0.0;
            self.snap.thermal.bed_power = 0.0;
            self.snap.thermal.extruder_current =
                (self.snap.thermal.extruder_current - 1.5 * dt_sec).max(ambient);
            self.snap.thermal.bed_current =
                (self.snap.thermal.bed_current - 0.5 * dt_sec).max(ambient);
        }

        // Auto fans
        self.snap.fans.hotend_fan_on = self.snap.thermal.extruder_current >= 50.0;
        self.snap.fans.board_fan_on =
            self.snap.thermal.extruder_target > 0.5 || self.snap.thermal.bed_target > 0.5 || self.snap.state == PrinterState::Printing;

        // Heating -> Printing transition if a print job is queued
        if self.snap.state == PrinterState::Heating {
            let ext_ok = self.snap.thermal.extruder_target < 1.0
                || (self.snap.thermal.extruder_current - self.snap.thermal.extruder_target).abs() < 1.5;
            let bed_ok = self.snap.thermal.bed_target < 1.0
                || (self.snap.thermal.bed_current - self.snap.thermal.bed_target).abs() < 1.5;
            if ext_ok && bed_ok {
                if let Some(fid) = self.pending_print_file_id.take() {
                    if let Some(file) = self.find_file(&fid) {
                        self.snap.state = PrinterState::Printing;
                        self.snap.fans.part_fan_percent = if file.material == "PLA" { 100 } else { 50 };
                        self.snap.active_print = Some(ActivePrintState {
                            filename: file.name.clone(),
                            thumbnail: file.thumbnail,
                            progress: 0.01,
                            current_layer: 1,
                            total_layers: file.total_layers,
                            elapsed_sec: 1,
                            remaining_sec: file.est_time_sec,
                            speed_factor: 100,
                            flow_factor: 100,
                            material: file.material.clone(),
                        });
                        self.push_log(LogLevel::Info, LogSource::Klipper, format!("Printing started: {}", file.name));
                    }
                } else if self.snap.thermal.extruder_target < 1.0 && self.snap.thermal.bed_target < 1.0 {
                    self.snap.state = PrinterState::Ready;
                }
            }
        }

        // 5. Active print progression
        if self.snap.state == PrinterState::Printing {
            if let Some(ref mut job) = self.snap.active_print {
                let speed_mul = job.speed_factor as f32 / 100.0;
                // Accelerated nicely so user can watch progress smoothly (~0.35% per sec)
                let delta_p = 0.0035 * speed_mul * dt_sec;
                job.progress = (job.progress + delta_p).min(1.0);
                job.elapsed_sec += (dt_sec * 4.0) as u32;
                let rem = ((1.0 - job.progress) / 0.0035 * 4.0 / speed_mul.max(0.5)) as u32;
                job.remaining_sec = rem;
                job.current_layer = ((job.progress * job.total_layers as f32).ceil() as u32).clamp(1, job.total_layers);

                // Animate toolhead coordinates softly
                self.snap.motion.x = 110.0 + (self.sim_clock_sec * 2.1).sin() * 48.0;
                self.snap.motion.y = 110.0 + (self.sim_clock_sec * 1.7).cos() * 42.0;
                self.snap.motion.z = (job.current_layer as f32) * 0.20;

                if job.progress >= 1.0 {
                    let done_name = job.filename.clone();
                    let done_mat = job.material.clone();
                    let done_thumb = job.thumbnail;
                    let done_dur = job.elapsed_sec;
                    self.snap.state = PrinterState::Complete;
                    self.snap.thermal.extruder_target = 0.0;
                    self.snap.thermal.bed_target = 0.0;
                    self.snap.fans.part_fan_percent = 0;
                    self.snap.history.insert(
                        0,
                        PrintHistoryEntry {
                            filename: done_name.clone(),
                            outcome: JobOutcome::Completed,
                            duration_sec: done_dur,
                            filament_g: 13.4,
                            material: done_mat,
                            date_str: "Now".into(),
                            thumbnail: done_thumb,
                        },
                    );
                    self.snap.last_buzzer_event = Some(BuzzerEvent::Complete);
                    self.set_banner(
                        LogLevel::Info,
                        "Печать завершена",
                        "Print Complete",
                        done_name.clone(),
                    );
                    self.push_log(LogLevel::Info, LogSource::Klipper, format!("Print completed: {done_name}"));
                }
            }
        }

        // 6. Filament guided action
        match self.snap.filament_action {
            FilamentAction::HeatingForLoad { target } => {
                if self.snap.thermal.extruder_current >= target as f32 - 2.0 {
                    self.snap.filament_action = FilamentAction::Loading { progress_pct: 5 };
                    self.push_log(LogLevel::Info, LogSource::Klipper, "Extruder at temp — loading filament");
                }
            }
            FilamentAction::Loading { progress_pct } => {
                let next = (progress_pct as f32 + dt_sec * 22.0).min(100.0) as u8;
                if next >= 100 {
                    self.snap.filament_action = FilamentAction::Idle;
                    self.set_banner(LogLevel::Info, "Филамент загружен", "Filament Loaded", "80 mm extruded");
                    self.push_log(LogLevel::Info, LogSource::Klipper, "Filament load complete");
                } else {
                    self.snap.filament_action = FilamentAction::Loading { progress_pct: next };
                }
            }
            FilamentAction::HeatingForUnload { target } => {
                if self.snap.thermal.extruder_current >= target as f32 - 2.0 {
                    self.snap.filament_action = FilamentAction::Unloading { progress_pct: 5 };
                    self.push_log(LogLevel::Info, LogSource::Klipper, "Extruder at temp — unloading filament");
                }
            }
            FilamentAction::Unloading { progress_pct } => {
                let next = (progress_pct as f32 + dt_sec * 25.0).min(100.0) as u8;
                if next >= 100 {
                    self.snap.filament_action = FilamentAction::Idle;
                    self.set_banner(LogLevel::Info, "Филамент выгружен", "Filament Unloaded", "Retracted cleanly");
                    self.push_log(LogLevel::Info, LogSource::Klipper, "Filament unload complete");
                } else {
                    self.snap.filament_action = FilamentAction::Unloading { progress_pct: next };
                }
            }
            FilamentAction::Idle => {}
        }

        // 7. Calibration tasks
        self.task_accum_sec += dt_sec;
        if self.task_accum_sec >= 0.22 {
            self.task_accum_sec = 0.0;
            match self.snap.calibration.active_task {
                CalibrationTask::BedMesh {
                    probed_points,
                    total_points,
                } => {
                    let next = probed_points + 1;
                    let r = ((probed_points / 5) as usize).min(4);
                    let c = ((probed_points % 5) as usize).min(4);
                    // Subtle realistic PEI sheet curvature
                    let val = ((r as f32 - 2.0) * -0.014 + (c as f32 - 2.0) * 0.018)
                        + ((r * 3 + c * 7) as f32).sin() * 0.018;
                    self.snap.calibration.mesh_grid[r][c] = (val * 1000.0).round() / 1000.0;
                    if next >= total_points {
                        self.snap.calibration.active_task = CalibrationTask::None;
                        self.snap.calibration.mesh_loaded = true;
                        self.snap.calibration.unsaved_changes = true;
                        let (_, _, range) = self.snap.calibration.mesh_stats();
                        self.set_banner(
                            LogLevel::Info,
                            "Карта стола построена",
                            "Bed Mesh Complete",
                            format!("5×5 LeviQ 2.0 • Δ {range:.3} mm"),
                        );
                        self.push_log(
                            LogLevel::Info,
                            LogSource::Klipper,
                            format!("BED_MESH_CALIBRATE done (range {range:.3} mm)"),
                        );
                    } else {
                        self.snap.calibration.active_task = CalibrationTask::BedMesh {
                            probed_points: next,
                            total_points,
                        };
                    }
                }
                CalibrationTask::PidHotend {
                    target,
                    progress_pct,
                } => {
                    let next = (progress_pct + 6).min(100);
                    if next >= 100 {
                        self.snap.calibration.active_task = CalibrationTask::None;
                        self.snap.calibration.pid_hotend = (34.88, 5.42, 56.10);
                        self.snap.calibration.unsaved_changes = true;
                        self.snap.thermal.extruder_target = 0.0;
                        self.set_banner(
                            LogLevel::Info,
                            "PID сопла завершён",
                            "Hotend PID Tuned",
                            "Kp=34.88 Ki=5.42 Kd=56.10",
                        );
                        self.push_log(LogLevel::Info, LogSource::Klipper, "PID_CALIBRATE extruder complete");
                    } else {
                        self.snap.calibration.active_task = CalibrationTask::PidHotend {
                            target,
                            progress_pct: next,
                        };
                    }
                }
                CalibrationTask::PidBed {
                    target,
                    progress_pct,
                } => {
                    let next = (progress_pct + 5).min(100);
                    if next >= 100 {
                        self.snap.calibration.active_task = CalibrationTask::None;
                        self.snap.calibration.pid_bed = (61.42, 1.51, 624.80);
                        self.snap.calibration.unsaved_changes = true;
                        self.snap.thermal.bed_target = 0.0;
                        self.set_banner(
                            LogLevel::Info,
                            "PID стола завершён",
                            "Bed PID Tuned",
                            "Kp=61.42 Ki=1.51 Kd=624.80",
                        );
                        self.push_log(LogLevel::Info, LogSource::Klipper, "PID_CALIBRATE heater_bed complete");
                    } else {
                        self.snap.calibration.active_task = CalibrationTask::PidBed {
                            target,
                            progress_pct: next,
                        };
                    }
                }
                CalibrationTask::InputShaperSweep {
                    axis_x,
                    progress_pct,
                } => {
                    let next = (progress_pct + 8).min(100);
                    if next >= 100 {
                        if axis_x {
                            self.snap.calibration.shaper_x_type = ShaperType::Mzv;
                            self.snap.calibration.shaper_x_freq = 67.4;
                            self.snap.calibration.active_task = CalibrationTask::InputShaperSweep {
                                axis_x: false,
                                progress_pct: 0,
                            };
                        } else {
                            self.snap.calibration.shaper_y_type = ShaperType::Ei;
                            self.snap.calibration.shaper_y_freq = 61.8;
                            self.snap.calibration.active_task = CalibrationTask::None;
                            self.snap.calibration.unsaved_changes = true;
                            self.set_banner(
                                LogLevel::Info,
                                "Input Shaper откалиброван",
                                "Input Shaper Calibrated",
                                "X: mzv@67.4Hz • Y: ei@61.8Hz",
                            );
                            self.push_log(LogLevel::Info, LogSource::Klipper, "SHAPER_CALIBRATE X/Y done");
                        }
                    } else {
                        self.snap.calibration.active_task = CalibrationTask::InputShaperSweep {
                            axis_x,
                            progress_pct: next,
                        };
                    }
                }
                CalibrationTask::None => {}
            }
        }

        // 8. Sample thermal graph + diagnostics every ~0.8s
        self.sample_accum_sec += dt_sec;
        if self.sample_accum_sec >= 0.8 {
            self.sample_accum_sec = 0.0;
            self.snap.thermal.extruder_history.push(self.snap.thermal.extruder_current);
            if self.snap.thermal.extruder_history.len() > 48 {
                self.snap.thermal.extruder_history.remove(0);
            }
            self.snap.thermal.bed_history.push(self.snap.thermal.bed_current);
            if self.snap.thermal.bed_history.len() > 48 {
                self.snap.thermal.bed_history.remove(0);
            }

            let base_cpu = if self.snap.state == PrinterState::Printing { 24 } else { 10 };
            let jitter = ((self.sim_clock_sec * 1.7).sin() * 3.0) as i32;
            self.snap.diagnostics.cpu_load_pct = (base_cpu + jitter).clamp(4, 95) as u8;
            self.snap.diagnostics.ram_used_mib = if self.snap.state == PrinterState::Printing {
                79.2 + (self.sim_clock_sec * 0.5).sin() * 0.3
            } else {
                78.1 + (self.sim_clock_sec * 0.5).sin() * 0.2
            };
            self.snap.diagnostics.soc_temp_c = 43.0 + (self.snap.diagnostics.cpu_load_pct as f32) * 0.18;
        }
    }

    fn snapshot(&self) -> PrinterSnapshot {
        self.snap.clone()
    }

    fn set_scenario(&mut self, scenario: Scenario) {
        self.pending_print_file_id = None;
        self.snap.calibration.active_task = CalibrationTask::None;
        self.snap.filament_action = FilamentAction::Idle;
        self.snap.error_code.clear();
        self.snap.error_message.clear();
        self.snap.banner = None;

        match scenario {
            Scenario::Init => {
                self.snap.state = PrinterState::Initializing;
                self.snap.init_progress_pct = 28;
                self.snap.init_stage = "dsp_bridge: RPMsg HiFi4 handshake...".into();
                self.snap.active_print = None;
            }
            Scenario::Ready => {
                self.snap.state = PrinterState::Ready;
                self.snap.active_print = None;
                self.snap.thermal.extruder_target = 0.0;
                self.snap.thermal.bed_target = 0.0;
                self.snap.thermal.extruder_current = 26.8;
                self.snap.thermal.bed_current = 24.9;
                self.snap.fans.part_fan_percent = 0;
                self.seed_history(26.5, 26.8, 24.7, 24.9);
                self.push_log(LogLevel::Info, LogSource::System, "Scenario: Ready");
            }
            Scenario::Heating => {
                self.snap.state = PrinterState::Heating;
                self.snap.active_print = None;
                self.snap.thermal.extruder_target = 210.0;
                self.snap.thermal.bed_target = 60.0;
                self.snap.thermal.extruder_current = 148.5;
                self.snap.thermal.bed_current = 46.2;
                self.snap.thermal.extruder_power = 0.92;
                self.snap.thermal.bed_power = 0.78;
                self.seed_history(32.0, 148.5, 25.0, 46.2);
                self.push_log(LogLevel::Info, LogSource::Klipper, "Scenario: Heating PLA (210/60°C)");
            }
            Scenario::Printing => {
                self.snap.state = PrinterState::Printing;
                self.snap.thermal.extruder_target = 205.0;
                self.snap.thermal.bed_target = 60.0;
                self.snap.thermal.extruder_current = 205.2;
                self.snap.thermal.bed_current = 60.1;
                self.snap.thermal.extruder_power = 0.31;
                self.snap.thermal.bed_power = 0.24;
                self.snap.fans.part_fan_percent = 100;
                self.snap.motion = MotionState {
                    x: 118.4,
                    y: 104.2,
                    z: 20.4,
                    homed_x: true,
                    homed_y: true,
                    homed_z: true,
                    motors_enabled: true,
                };
                self.snap.active_print = Some(ActivePrintState {
                    filename: "3DBenchy_PLA_020.gcode".into(),
                    thumbnail: ThumbnailKind::Benchy,
                    progress: 0.425,
                    current_layer: 102,
                    total_layers: 240,
                    elapsed_sec: 1122,
                    remaining_sec: 1518,
                    speed_factor: 100,
                    flow_factor: 100,
                    material: "PLA".into(),
                });
                self.seed_history(198.0, 205.2, 57.5, 60.1);
                self.push_log(LogLevel::Info, LogSource::Klipper, "Scenario: Printing 3DBenchy (42.5%)");
            }
            Scenario::Paused => {
                self.set_scenario(Scenario::Printing);
                self.snap.state = PrinterState::Paused;
                self.snap.motion.x = 10.0;
                self.snap.motion.y = 200.0;
                self.snap.motion.z = 30.4;
                self.set_banner(
                    LogLevel::Warn,
                    "Печать на паузе",
                    "Print Paused",
                    "Toolhead parked at X10 Y200",
                );
                self.push_log(LogLevel::Warn, LogSource::Klipper, "Scenario: Print Paused");
            }
            Scenario::Complete => {
                self.snap.state = PrinterState::Complete;
                self.snap.thermal.extruder_target = 0.0;
                self.snap.thermal.bed_target = 0.0;
                self.snap.thermal.extruder_current = 64.0;
                self.snap.thermal.bed_current = 42.0;
                self.snap.fans.part_fan_percent = 0;
                self.snap.active_print = Some(ActivePrintState {
                    filename: "3DBenchy_PLA_020.gcode".into(),
                    thumbnail: ThumbnailKind::Benchy,
                    progress: 1.0,
                    current_layer: 240,
                    total_layers: 240,
                    elapsed_sec: 2610,
                    remaining_sec: 0,
                    speed_factor: 100,
                    flow_factor: 100,
                    material: "PLA".into(),
                });
                self.seed_history(205.0, 64.0, 60.0, 42.0);
                self.set_banner(LogLevel::Info, "Печать завершена", "Print Finished", "3DBenchy_PLA_020.gcode");
            }
            Scenario::Cancelled => {
                self.snap.state = PrinterState::Cancelled;
                self.snap.thermal.extruder_target = 0.0;
                self.snap.thermal.bed_target = 0.0;
                self.snap.thermal.extruder_current = 112.0;
                self.snap.thermal.bed_current = 51.0;
                self.snap.fans.part_fan_percent = 0;
                self.snap.active_print = Some(ActivePrintState {
                    filename: "Voron_Cube_PETG.gcode".into(),
                    thumbnail: ThumbnailKind::CalibrationCube,
                    progress: 0.34,
                    current_layer: 51,
                    total_layers: 150,
                    elapsed_sec: 480,
                    remaining_sec: 0,
                    speed_factor: 100,
                    flow_factor: 100,
                    material: "PETG".into(),
                });
                self.seed_history(235.0, 112.0, 80.0, 51.0);
                self.set_banner(LogLevel::Warn, "Печать отменена", "Print Cancelled", "Heaters disabled");
            }
            Scenario::Error => {
                self.snap.state = PrinterState::Error;
                self.snap.thermal.extruder_target = 0.0;
                self.snap.thermal.bed_target = 0.0;
                self.snap.thermal.extruder_current = 184.2;
                self.snap.thermal.bed_current = 59.8;
                self.snap.error_code = "HEATER_VERIFY_FAIL".into();
                self.snap.error_message =
                    "Heater extruder not heating at expected rate (verify_heater: PB13 ADC)".into();
                self.set_banner(
                    LogLevel::Error,
                    "Ошибка нагревателя",
                    "Heater Verification Error",
                    "Extruder PB13 — Klipper shutdown",
                );
                self.push_log(
                    LogLevel::Error,
                    LogSource::Klipper,
                    "Heater extruder not heating at expected rate; transitioning to shutdown",
                );
            }
            Scenario::EmergencyStop => {
                self.snap.state = PrinterState::EmergencyStop;
                self.snap.thermal.extruder_target = 0.0;
                self.snap.thermal.bed_target = 0.0;
                self.snap.fans.part_fan_percent = 0;
                self.snap.motion.motors_enabled = false;
                self.snap.error_code = "M112_ESTOP".into();
                self.snap.error_message = "Emergency Stop triggered by user (DSP hardware shutdown)".into();
                self.push_log(LogLevel::Error, LogSource::Klipper, "M112: Emergency Stop!");
            }
            Scenario::Disconnected => {
                self.snap.state = PrinterState::Disconnected;
                self.snap.reconnect_countdown_sec = 5;
                self.push_log(
                    LogLevel::Error,
                    LogSource::Moonraker,
                    "WebSocket connection lost to 127.0.0.1:7125",
                );
            }
        }
    }

    fn set_extruder_temp(&mut self, target_c: f32) {
        let clamped = target_c.clamp(0.0, 265.0);
        self.snap.thermal.extruder_target = clamped;
        if clamped > 0.5 && self.snap.state == PrinterState::Ready {
            self.snap.state = PrinterState::Heating;
        } else if clamped < 0.5 && self.snap.thermal.bed_target < 0.5 && self.snap.state == PrinterState::Heating {
            self.snap.state = PrinterState::Ready;
        }
        self.push_log(LogLevel::Info, LogSource::Klipper, format!("M104 S{clamped:.0}"));
    }

    fn set_bed_temp(&mut self, target_c: f32) {
        let clamped = target_c.clamp(0.0, 115.0);
        self.snap.thermal.bed_target = clamped;
        if clamped > 0.5 && self.snap.state == PrinterState::Ready {
            self.snap.state = PrinterState::Heating;
        } else if clamped < 0.5 && self.snap.thermal.extruder_target < 0.5 && self.snap.state == PrinterState::Heating {
            self.snap.state = PrinterState::Ready;
        }
        self.push_log(LogLevel::Info, LogSource::Klipper, format!("M140 S{clamped:.0}"));
    }

    fn cooldown_all(&mut self) {
        self.snap.thermal.extruder_target = 0.0;
        self.snap.thermal.bed_target = 0.0;
        self.snap.fans.part_fan_percent = 0;
        if self.snap.state == PrinterState::Heating {
            self.snap.state = PrinterState::Ready;
        }
        self.push_log(LogLevel::Info, LogSource::Klipper, "TURN_OFF_HEATERS");
    }

    fn set_part_fan(&mut self, percent: u8) {
        let p = percent.min(100);
        self.snap.fans.part_fan_percent = p;
        let pwm = (p as f32 * 2.55).round() as u8;
        self.push_log(LogLevel::Info, LogSource::Klipper, format!("M106 S{pwm} ({p}%)"));
    }

    fn home_all(&mut self) {
        if self.snap.state.is_printing_or_paused() {
            return;
        }
        self.snap.motion = MotionState {
            x: 86.0,
            y: 97.0,
            z: 10.0,
            homed_x: true,
            homed_y: true,
            homed_z: true,
            motors_enabled: true,
        };
        self.push_log(LogLevel::Info, LogSource::Klipper, "G28 (Safe Z Home at X86 Y97)");
    }

    fn home_xy(&mut self) {
        if self.snap.state.is_printing_or_paused() {
            return;
        }
        self.snap.motion.x = 0.0;
        self.snap.motion.y = 0.0;
        self.snap.motion.homed_x = true;
        self.snap.motion.homed_y = true;
        self.snap.motion.motors_enabled = true;
        self.push_log(LogLevel::Info, LogSource::Klipper, "G28 X Y");
    }

    fn home_z(&mut self) {
        if self.snap.state.is_printing_or_paused() {
            return;
        }
        self.snap.motion.z = 10.0;
        self.snap.motion.homed_z = true;
        self.snap.motion.motors_enabled = true;
        self.push_log(LogLevel::Info, LogSource::Klipper, "G28 Z (LeviQ 2.0 probe)");
    }

    fn jog_axis(&mut self, axis: char, delta_mm: f32) {
        if self.snap.state.is_printing_or_paused() {
            return;
        }
        self.snap.motion.motors_enabled = true;
        match axis.to_ascii_uppercase() {
            'X' => self.snap.motion.x = (self.snap.motion.x + delta_mm).clamp(-5.0, 230.0),
            'Y' => self.snap.motion.y = (self.snap.motion.y + delta_mm).clamp(-8.0, 230.0),
            'Z' => self.snap.motion.z = (self.snap.motion.z + delta_mm).clamp(-5.0, 250.0),
            _ => {}
        }
        self.push_log(
            LogLevel::Info,
            LogSource::Klipper,
            format!("G91; G0 {axis}{delta_mm:+.1} F3600"),
        );
    }

    fn motors_off(&mut self) {
        if self.snap.state.is_printing_or_paused() {
            return;
        }
        self.snap.motion.motors_enabled = false;
        self.snap.motion.homed_x = false;
        self.snap.motion.homed_y = false;
        self.snap.motion.homed_z = false;
        self.push_log(LogLevel::Info, LogSource::Klipper, "M84 — steppers disabled");
    }

    fn start_print(&mut self, file_id: &str) {
        let Some(file) = self.find_file(file_id) else {
            return;
        };
        self.pending_print_file_id = Some(file.id.clone());
        self.snap.thermal.extruder_target = file.nozzle_temp as f32;
        self.snap.thermal.bed_target = file.bed_temp as f32;
        self.snap.state = PrinterState::Heating;
        self.snap.active_print = Some(ActivePrintState {
            filename: file.name.clone(),
            thumbnail: file.thumbnail,
            progress: 0.0,
            current_layer: 0,
            total_layers: file.total_layers,
            elapsed_sec: 0,
            remaining_sec: file.est_time_sec,
            speed_factor: 100,
            flow_factor: 100,
            material: file.material.clone(),
        });
        self.set_banner(
            LogLevel::Info,
            "Подготовка к печати",
            "Starting Print",
            format!("{} ({}°/{}°C)", file.name, file.nozzle_temp, file.bed_temp),
        );
        self.push_log(
            LogLevel::Info,
            LogSource::Moonraker,
            format!("printer.print.start filename={}", file.name),
        );
    }

    fn reprint_by_name(&mut self, filename: &str) {
        if let Some(f) = self
            .snap
            .internal_files
            .iter()
            .chain(self.snap.usb_files.iter())
            .find(|f| f.name == filename)
            .cloned()
        {
            self.start_print(&f.id);
        } else {
            self.set_banner(LogLevel::Warn, "Файл не найден", "File not found", filename.to_string());
        }
    }

    fn delete_file(&mut self, file_id: &str) {
        let removed_name = self.find_file(file_id).map(|f| f.name);
        self.snap.internal_files.retain(|f| f.id != file_id);
        self.snap.usb_files.retain(|f| f.id != file_id);
        if let Some(name) = removed_name {
            self.set_banner(LogLevel::Info, "Файл удалён", "File Deleted", name.clone());
            self.push_log(LogLevel::Info, LogSource::Moonraker, format!("Deleted G-code: {name}"));
        }
    }

    fn pause_print(&mut self) {
        if self.snap.state == PrinterState::Printing {
            self.snap.state = PrinterState::Paused;
            self.snap.motion.x = 10.0;
            self.snap.motion.y = 200.0;
            self.snap.motion.z = (self.snap.motion.z + 10.0).min(250.0);
            self.push_log(LogLevel::Warn, LogSource::Klipper, "PAUSE macro executed");
        }
    }

    fn resume_print(&mut self) {
        if self.snap.state == PrinterState::Paused {
            self.snap.state = PrinterState::Printing;
            self.snap.banner = None;
            self.push_log(LogLevel::Info, LogSource::Klipper, "RESUME macro executed");
        }
    }

    fn cancel_print(&mut self) {
        if let Some(job) = self.snap.active_print.clone() {
            self.snap.history.insert(
                0,
                PrintHistoryEntry {
                    filename: job.filename.clone(),
                    outcome: JobOutcome::Cancelled,
                    duration_sec: job.elapsed_sec,
                    filament_g: (job.progress * 15.0).max(0.5),
                    material: job.material,
                    date_str: "Now".into(),
                    thumbnail: job.thumbnail,
                },
            );
        }
        self.pending_print_file_id = None;
        self.snap.state = PrinterState::Cancelled;
        self.snap.thermal.extruder_target = 0.0;
        self.snap.thermal.bed_target = 0.0;
        self.snap.fans.part_fan_percent = 0;
        self.snap.motion.x = 10.0;
        self.snap.motion.y = 200.0;
        self.set_banner(LogLevel::Warn, "Печать отменена", "Print Cancelled", "CANCEL_PRINT completed");
        self.push_log(LogLevel::Warn, LogSource::Klipper, "CANCEL_PRINT executed");
    }

    fn set_speed_factor(&mut self, percent: u16) {
        let p = percent.clamp(50, 200);
        if let Some(ref mut job) = self.snap.active_print {
            job.speed_factor = p;
        }
        self.push_log(LogLevel::Info, LogSource::Klipper, format!("M220 S{p}"));
    }

    fn set_flow_factor(&mut self, percent: u16) {
        let p = percent.clamp(75, 125);
        if let Some(ref mut job) = self.snap.active_print {
            job.flow_factor = p;
        }
        self.push_log(LogLevel::Info, LogSource::Klipper, format!("M221 S{p}"));
    }

    fn select_profile(&mut self, index: usize) {
        if index < self.snap.profiles.len() {
            self.snap.active_profile_index = index;
        }
    }

    fn update_profile(&mut self, index: usize, profile: MaterialProfile) {
        if let Some(slot) = self.snap.profiles.get_mut(index) {
            *slot = profile.clone();
            self.set_banner(
                LogLevel::Info,
                "Профиль сохранён",
                "Profile Saved",
                format!("{} {}°/{}°C", profile.name, profile.nozzle_temp, profile.bed_temp),
            );
            self.push_log(
                LogLevel::Info,
                LogSource::System,
                format!("Updated material profile {}", profile.name),
            );
        }
    }

    fn apply_profile_preheat(&mut self, index: usize) {
        if let Some(p) = self.snap.profiles.get(index).cloned() {
            self.snap.active_profile_index = index;
            self.snap.thermal.extruder_target = p.nozzle_temp as f32;
            self.snap.thermal.bed_target = p.bed_temp as f32;
            self.snap.calibration.pressure_advance = p.pressure_advance;
            if self.snap.state == PrinterState::Ready {
                self.snap.state = PrinterState::Heating;
            }
            self.push_log(
                LogLevel::Info,
                LogSource::Klipper,
                format!("Applied profile {}: {}°/{}°C PA={:.3}", p.name, p.nozzle_temp, p.bed_temp, p.pressure_advance),
            );
        }
    }

    fn start_filament_load(&mut self) {
        let target = self
            .snap
            .profiles
            .get(self.snap.active_profile_index)
            .map(|p| p.nozzle_temp)
            .unwrap_or(210);
        if self.snap.thermal.extruder_current < 170.0 {
            self.snap.thermal.extruder_target = target as f32;
            self.snap.filament_action = FilamentAction::HeatingForLoad { target };
            self.push_log(LogLevel::Info, LogSource::Klipper, format!("Heating to {target}°C for filament load"));
        } else {
            self.snap.filament_action = FilamentAction::Loading { progress_pct: 5 };
            self.push_log(LogLevel::Info, LogSource::Klipper, "LOAD_FILAMENT started");
        }
    }

    fn start_filament_unload(&mut self) {
        let target = self
            .snap
            .profiles
            .get(self.snap.active_profile_index)
            .map(|p| p.nozzle_temp)
            .unwrap_or(210);
        if self.snap.thermal.extruder_current < 170.0 {
            self.snap.thermal.extruder_target = target as f32;
            self.snap.filament_action = FilamentAction::HeatingForUnload { target };
            self.push_log(LogLevel::Info, LogSource::Klipper, format!("Heating to {target}°C for filament unload"));
        } else {
            self.snap.filament_action = FilamentAction::Unloading { progress_pct: 5 };
            self.push_log(LogLevel::Info, LogSource::Klipper, "UNLOAD_FILAMENT started");
        }
    }

    fn cancel_filament_action(&mut self) {
        self.snap.filament_action = FilamentAction::Idle;
        self.push_log(LogLevel::Warn, LogSource::Klipper, "Filament action cancelled");
    }

    fn manual_extrude(&mut self, length_mm: f32) {
        if self.snap.thermal.extruder_current < 170.0 {
            self.set_banner(
                LogLevel::Warn,
                "Защита от холодной экструзии",
                "Cold Extrude Prevented",
                format!("Nozzle {:.0}°C < 170°C", self.snap.thermal.extruder_current),
            );
            return;
        }
        self.push_log(
            LogLevel::Info,
            LogSource::Klipper,
            format!("G91; G1 E{length_mm:+.1} F300"),
        );
    }

    fn start_bed_mesh(&mut self) {
        if self.snap.state.is_printing_or_paused() {
            return;
        }
        self.snap.calibration.active_task = CalibrationTask::BedMesh {
            probed_points: 0,
            total_points: 25,
        };
        self.push_log(LogLevel::Info, LogSource::Klipper, "BED_MESH_CALIBRATE (5x5 LeviQ 2.0)");
    }

    fn clear_bed_mesh(&mut self) {
        self.snap.calibration.mesh_loaded = false;
        self.snap.calibration.mesh_grid = [[0.0; 5]; 5];
        self.push_log(LogLevel::Info, LogSource::Klipper, "BED_MESH_CLEAR");
    }

    fn adjust_z_offset(&mut self, delta_mm: f32) {
        self.snap.calibration.z_offset_mm =
            ((self.snap.calibration.z_offset_mm + delta_mm).clamp(-2.5, 2.5) * 1000.0).round() / 1000.0;
        self.snap.calibration.unsaved_changes = true;
        self.push_log(
            LogLevel::Info,
            LogSource::Klipper,
            format!("SET_GCODE_OFFSET Z={:.3}", self.snap.calibration.z_offset_mm),
        );
    }

    fn start_pid_hotend(&mut self, target_c: u16) {
        if self.snap.state.is_printing_or_paused() {
            return;
        }
        self.snap.thermal.extruder_target = target_c as f32;
        self.snap.calibration.active_task = CalibrationTask::PidHotend {
            target: target_c,
            progress_pct: 4,
        };
        self.push_log(
            LogLevel::Info,
            LogSource::Klipper,
            format!("PID_CALIBRATE HEATER=extruder TARGET={target_c}"),
        );
    }

    fn start_pid_bed(&mut self, target_c: u16) {
        if self.snap.state.is_printing_or_paused() {
            return;
        }
        self.snap.thermal.bed_target = target_c as f32;
        self.snap.calibration.active_task = CalibrationTask::PidBed {
            target: target_c,
            progress_pct: 4,
        };
        self.push_log(
            LogLevel::Info,
            LogSource::Klipper,
            format!("PID_CALIBRATE HEATER=heater_bed TARGET={target_c}"),
        );
    }

    fn set_pressure_advance(&mut self, pa: f32) {
        self.snap.calibration.pressure_advance = ((pa.clamp(0.0, 0.25)) * 1000.0).round() / 1000.0;
        self.snap.calibration.unsaved_changes = true;
        self.push_log(
            LogLevel::Info,
            LogSource::Klipper,
            format!("SET_PRESSURE_ADVANCE ADVANCE={:.3}", self.snap.calibration.pressure_advance),
        );
    }

    fn set_input_shaper(&mut self, x_type: ShaperType, x_freq: f32, y_type: ShaperType, y_freq: f32) {
        self.snap.calibration.shaper_x_type = x_type;
        self.snap.calibration.shaper_x_freq = (x_freq.clamp(15.0, 140.0) * 10.0).round() / 10.0;
        self.snap.calibration.shaper_y_type = y_type;
        self.snap.calibration.shaper_y_freq = (y_freq.clamp(15.0, 140.0) * 10.0).round() / 10.0;
        self.snap.calibration.unsaved_changes = true;
        self.push_log(
            LogLevel::Info,
            LogSource::Klipper,
            format!(
                "SET_INPUT_SHAPER X={}@{:.1}Hz Y={}@{:.1}Hz",
                x_type.label(),
                self.snap.calibration.shaper_x_freq,
                y_type.label(),
                self.snap.calibration.shaper_y_freq
            ),
        );
    }

    fn start_input_shaper_calibrate(&mut self) {
        if !self.snap.capabilities.accelerometer_auto_shaper {
            self.set_banner(
                LogLevel::Warn,
                "Акселерометр не активен",
                "Accelerometer Unavailable",
                "LIS2DW12 SPI bridge pending in dsp_bridge",
            );
            return;
        }
        self.snap.calibration.active_task = CalibrationTask::InputShaperSweep {
            axis_x: true,
            progress_pct: 5,
        };
        self.push_log(LogLevel::Info, LogSource::Klipper, "SHAPER_CALIBRATE started (X -> Y)");
    }

    fn save_config(&mut self) {
        self.snap.calibration.unsaved_changes = false;
        self.set_banner(
            LogLevel::Info,
            "Конфигурация сохранена",
            "Configuration Saved",
            "SAVE_CONFIG written to printer.cfg",
        );
        self.push_log(LogLevel::Info, LogSource::Klipper, "SAVE_CONFIG completed");
    }

    fn run_macro(&mut self, macro_name: &str) {
        match macro_name {
            "PREHEAT_PLA" => self.apply_profile_preheat(0),
            "PREHEAT_PETG" => self.apply_profile_preheat(1),
            "COOLDOWN" => self.cooldown_all(),
            "PARK_REAR" => {
                self.snap.motion.x = 10.0;
                self.snap.motion.y = 200.0;
                self.snap.motion.z = (self.snap.motion.z + 15.0).min(250.0);
            }
            "BED_MESH_LOAD" => {
                self.snap.calibration.mesh_loaded = true;
            }
            _ => {}
        }
        self.set_banner(LogLevel::Info, "Макрос выполнен", "Macro Executed", macro_name);
        self.push_log(LogLevel::Info, LogSource::Klipper, format!("Macro: {macro_name}"));
    }

    fn run_gcode(&mut self, gcode: &str) {
        if let Some(args) = gcode.strip_prefix("SET_STEPPER_MODE ") {
            let mut args = args.split_ascii_whitespace();
            let axis = args.next().and_then(|arg| arg.strip_prefix("STEPPER="));
            let mode = args.next().and_then(|arg| arg.strip_prefix("MODE="));
            if let Some(index) = ["stepper_x", "stepper_y", "stepper_z", "extruder"]
                .iter().position(|name| Some(*name) == axis)
            {
                if let (Some(modes), Some(mode)) = (&mut self.snap.calibration.stealth_modes, mode) {
                    modes[index] = mode == "STEALTHCHOP";
                    self.snap.calibration.unsaved_changes = true;
                    self.motors_off();
                }
            }
        }
        self.push_log(LogLevel::Info, LogSource::Klipper, format!("G-code: {gcode}"));
    }

    fn emergency_stop(&mut self) {
        self.set_scenario(Scenario::EmergencyStop);
    }

    fn restart_klipper(&mut self) {
        self.snap.state = PrinterState::Initializing;
        self.snap.init_progress_pct = 45;
        self.snap.init_stage = "Restarting Klipper v0.14.0...".into();
        self.snap.active_print = None;
        self.snap.error_code.clear();
        self.snap.error_message.clear();
        self.push_log(LogLevel::Warn, LogSource::Moonraker, "machine.services.restart service=klipper");
    }

    fn restart_moonraker(&mut self) {
        self.snap.state = PrinterState::Initializing;
        self.snap.init_progress_pct = 62;
        self.snap.init_stage = "Restarting Moonraker v0.11.0...".into();
        self.snap.error_code.clear();
        self.snap.error_message.clear();
        self.push_log(LogLevel::Warn, LogSource::System, "Restarting Moonraker service");
    }

    fn retry_connection(&mut self) {
        self.snap.state = PrinterState::Ready;
        self.snap.reconnect_countdown_sec = 0;
        self.set_banner(LogLevel::Info, "Связь восстановлена", "Reconnected", "Moonraker 127.0.0.1:7125");
        self.push_log(LogLevel::Info, LogSource::Moonraker, "Reconnected to Moonraker WebSocket");
    }

    fn clear_banner(&mut self) {
        self.snap.banner = None;
    }

    fn clear_logs(&mut self) {
        self.snap.logs.clear();
        self.push_log(LogLevel::Info, LogSource::System, "Logs cleared");
    }
}

impl SystemBackend for SimulatedBackend {
    fn set_brightness(&mut self, percent: u8) {
        self.snap.settings.brightness_pct = percent.clamp(10, 100);
        self.push_log(
            LogLevel::Info,
            LogSource::System,
            format!("PWM6 backlight set to {}%", self.snap.settings.brightness_pct),
        );
    }

    fn set_screen_off_minutes(&mut self, minutes: u8) {
        self.snap.settings.screen_off_min = minutes;
    }

    fn set_screen_asleep(&mut self, asleep: bool) {
        self.snap.settings.screen_asleep = asleep;
    }

    fn set_sound_enabled(&mut self, enabled: bool) {
        if self.snap.capabilities.buzzer_pwm {
            self.snap.settings.sound_enabled = enabled;
        }
    }

    fn set_language(&mut self, lang: Language) {
        self.snap.settings.language = lang;
    }

    fn trigger_buzzer(&mut self, event: BuzzerEvent) {
        if self.snap.capabilities.buzzer_pwm && self.snap.settings.sound_enabled {
            self.snap.last_buzzer_event = Some(event);
        }
    }

    fn toggle_wifi(&mut self, enabled: bool) {
        self.snap.network.wifi_enabled = enabled;
        if !enabled {
            self.snap.network.connected = false;
            self.snap.network.ip_address.clear();
            for n in &mut self.snap.network.networks {
                n.connected = false;
            }
            self.push_log(LogLevel::Info, LogSource::System, "Wi-Fi radio disabled");
        } else {
            self.snap.network.connected = true;
            self.snap.network.ssid = "Workshop_5G".into();
            self.snap.network.ip_address = "192.168.1.50".into();
            if let Some(first) = self.snap.network.networks.first_mut() {
                first.connected = true;
            }
            self.push_log(LogLevel::Info, LogSource::System, "Wi-Fi enabled -> Workshop_5G");
        }
    }

    fn scan_wifi(&mut self) {
        if self.snap.network.wifi_enabled {
            self.snap.network.scanning = true;
            self.scan_timer_sec = 1.4;
        }
    }

    fn connect_wifi(&mut self, ssid: &str, _password: &str) {
        self.snap.network.wifi_enabled = true;
        self.snap.network.connected = true;
        self.snap.network.ssid = ssid.to_string();
        let last_octet = 40 + (ssid.len() as u8 % 50);
        self.snap.network.ip_address = format!("192.168.3.{last_octet}");
        for n in &mut self.snap.network.networks {
            n.connected = n.ssid == ssid;
            if n.connected {
                self.snap.network.rssi_pct = n.rssi_pct;
            }
        }
        self.set_banner(
            LogLevel::Info,
            "Wi-Fi подключён",
            "Wi-Fi Connected",
            format!("{ssid} ({})", self.snap.network.ip_address),
        );
        self.push_log(
            LogLevel::Info,
            LogSource::System,
            format!("Connected to Wi-Fi '{ssid}' ({})", self.snap.network.ip_address),
        );
    }

    fn disconnect_wifi(&mut self) {
        self.snap.network.connected = false;
        self.snap.network.ip_address.clear();
        for n in &mut self.snap.network.networks {
            n.connected = false;
        }
        self.push_log(LogLevel::Warn, LogSource::System, "Wi-Fi disconnected");
    }

    fn toggle_usb_mounted(&mut self) {
        self.snap.usb_mounted = !self.snap.usb_mounted;
        if self.snap.usb_mounted {
            self.set_banner(LogLevel::Info, "USB подключён", "USB Mounted", "/mnt/sda1 (3 files)");
            self.push_log(LogLevel::Info, LogSource::System, "USB flash drive mounted at /mnt/sda1");
        } else {
            self.set_banner(LogLevel::Warn, "USB отключён", "USB Removed", "/mnt/sda1 unmounted");
            self.push_log(LogLevel::Warn, LogSource::System, "USB flash drive unmounted");
        }
    }

    fn eject_usb(&mut self) {
        if self.snap.usb_mounted {
            self.snap.usb_mounted = false;
            self.set_banner(LogLevel::Info, "USB безопасно извлечён", "USB Safely Ejected", "/mnt/sda1");
            self.push_log(LogLevel::Info, LogSource::System, "USB drive safely ejected");
        }
    }

    fn set_capabilities(&mut self, caps: HardwareCapabilities) {
        self.snap.capabilities = caps.clone();
        if !caps.buzzer_pwm {
            self.snap.settings.sound_enabled = false;
        }
        self.push_log(
            LogLevel::Info,
            LogSource::System,
            format!(
                "HW caps: buzzer={} accel={}",
                caps.buzzer_pwm, caps.accelerometer_auto_shaper
            ),
        );
    }

    fn reboot_soc(&mut self) {
        self.snap.state = PrinterState::Initializing;
        self.snap.init_progress_pct = 10;
        self.snap.init_stage = "Rebooting Allwinner R528 SoC...".into();
        self.snap.active_print = None;
        self.snap.error_code.clear();
        self.snap.error_message.clear();
        self.push_log(LogLevel::Warn, LogSource::System, "SoC reboot initiated (clearing DSP shutdown)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Strings;
    use crate::visuals::{render_bed_mesh_heatmap, render_qr_code, render_thumbnail, VisualTheme};

    #[test]
    fn reprint_uses_only_the_requested_model() {
        let mut sim = SimulatedBackend::new();
        sim.set_scenario(Scenario::Ready);
        sim.reprint_by_name("deleted.gcode");
        assert_eq!(sim.snapshot().state, PrinterState::Ready);
        let filename = sim.snapshot().internal_files[1].name.clone();
        sim.reprint_by_name(&filename);
        assert_eq!(sim.snapshot().active_print.unwrap().filename, filename);
    }

    #[test]
    fn scenarios_cover_full_lifecycle() {
        let mut sim = SimulatedBackend::new();
        for sc in [
            Scenario::Init,
            Scenario::Ready,
            Scenario::Heating,
            Scenario::Printing,
            Scenario::Paused,
            Scenario::Complete,
            Scenario::Cancelled,
            Scenario::Error,
            Scenario::EmergencyStop,
            Scenario::Disconnected,
        ] {
            sim.set_scenario(sc);
            let snap = sim.snapshot();
            assert!(!Strings::for_lang(Language::Ru).state_label(snap.state).is_empty());
            assert!(!Strings::for_lang(Language::En).state_label(snap.state).is_empty());
        }
    }

    #[test]
    fn heating_and_print_flow_progresses() {
        let mut sim = SimulatedBackend::new();
        sim.start_print("int_benchy");
        assert_eq!(sim.snapshot().state, PrinterState::Heating);
        for _ in 0..400 {
            sim.tick(0.2);
        }
        let snap = sim.snapshot();
        assert!(matches!(snap.state, PrinterState::Printing | PrinterState::Complete));
        assert!(snap.thermal.extruder_current >= 200.0);
        sim.pause_print();
        if snap.state == PrinterState::Printing {
            assert_eq!(sim.snapshot().state, PrinterState::Paused);
            sim.resume_print();
            assert_eq!(sim.snapshot().state, PrinterState::Printing);
            sim.cancel_print();
            assert_eq!(sim.snapshot().state, PrinterState::Cancelled);
        }
    }

    #[test]
    fn hardware_capabilities_gate_accel_and_buzzer() {
        let mut sim = SimulatedBackend::new();
        // Default: accel disabled on stock dsp_bridge v0.2.0
        sim.start_input_shaper_calibrate();
        assert_eq!(sim.snapshot().calibration.active_task, CalibrationTask::None);

        // Enable accelerometer -> sweep runs
        sim.set_capabilities(HardwareCapabilities {
            backlight_pwm: true,
            buzzer_pwm: false,
            accelerometer_auto_shaper: true,
            mcu_hot_reset_supported: false,
        });
        assert!(!sim.snapshot().settings.sound_enabled);
        sim.set_sound_enabled(true);
        assert!(!sim.snapshot().settings.sound_enabled);
        sim.start_input_shaper_calibrate();
        assert!(matches!(
            sim.snapshot().calibration.active_task,
            CalibrationTask::InputShaperSweep { .. }
        ));
    }

    #[test]
    fn bed_mesh_and_wifi_and_visuals_work() {
        let mut sim = SimulatedBackend::new();
        sim.start_bed_mesh();
        for _ in 0..40 {
            sim.tick(0.25);
        }
        let snap = sim.snapshot();
        assert!(snap.calibration.mesh_loaded);
        assert!(snap.calibration.unsaved_changes);
        sim.save_config();
        assert!(!sim.snapshot().calibration.unsaved_changes);

        sim.connect_wifi("Lab_2.4G", "kobra2026");
        assert_eq!(sim.snapshot().network.ssid, "Lab_2.4G");
        assert!(sim.snapshot().network.connected);

        let qr = render_qr_code(&sim.snapshot().network.mainsail_url(), 96, [0, 0, 0], [255, 255, 255]);
        assert_eq!(qr.size().width, 96);
        let mesh = render_bed_mesh_heatmap(&snap.calibration.mesh_grid, true, None, 120, 120, VisualTheme::AtelierLight);
        assert_eq!(mesh.size().width, 120);
        let thumb = render_thumbnail(ThumbnailKind::Benchy, VisualTheme::TelemetryDark, 64);
        assert_eq!(thumb.size().width, 64);
    }
}
