//! Pure-Rust HTTP/1.1 + RFC 6455 WebSocket Moonraker backend for Atelier.
//!
//! Connects to local Moonraker (`127.0.0.1:7125` by default) on a dedicated
//! background thread with zero async-runtime overhead, keeping Atelier and
//! Mainsail synchronized in real time while never blocking the UI thread.

use crate::backend::PrinterBackend;
use crate::model::*;
use crate::r528_system::{supervisor_ipc, R528Paths, SharedSystemState};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

enum MrCmd {
    Gcode(String),
    Post(String),
    DeleteFile(String),
    StartPrint(String),
    StartUsbPrint(String),
    RestartKlipper,
    RestartMoonraker,
    RetryNow,
}

pub struct MoonrakerBackend {
    snap: Arc<Mutex<PrinterSnapshot>>,
    sys_state: Arc<Mutex<SharedSystemState>>,
    cmd_tx: Sender<MrCmd>,
    paths: R528Paths,
}

impl MoonrakerBackend {
    pub fn new(
        base_url: String,
        sys_state: Arc<Mutex<SharedSystemState>>,
        paths: R528Paths,
    ) -> Self {
        let initial = {
            let sys = sys_state.lock().unwrap();
            PrinterSnapshot {
                state: PrinterState::Initializing,
                init_progress_pct: 15,
                init_stage: "Connecting to Moonraker...".into(),
                error_code: String::new(),
                error_message: String::new(),
                reconnect_countdown_sec: 0,
                thermal: ThermalState {
                    extruder_current: 0.0,
                    extruder_target: 0.0,
                    extruder_power: 0.0,
                    bed_current: 0.0,
                    bed_target: 0.0,
                    bed_power: 0.0,
                },
                fans: FanState {
                    part_fan_percent: 0,
                    hotend_fan_on: false,
                    board_fan_on: false,
                },
                motion: MotionState {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    homed_x: false,
                    homed_y: false,
                    homed_z: false,
                    motors_enabled: false,
                },
                active_print: None,
                filament_action: FilamentAction::Idle,
                active_profile_index: sys.active_profile_index,
                profiles: sys.profiles.clone(),
                calibration: CalibrationState {
                    mesh_loaded: false,
                    mesh_grid: [[0.0; 5]; 5],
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
                    stealth_modes: None,
                    unsaved_changes: false,
                    active_task: CalibrationTask::None,
                },
                internal_files: Vec::new(),
                usb_mounted: sys.usb_mounted,
                usb_files: sys.usb_files.clone(),
                history: Vec::new(),
                macros: Vec::new(),
                network: sys.network.clone(),
                settings: sys.settings.clone(),
                capabilities: sys.capabilities.clone(),
                diagnostics: sys.diagnostics.clone(),
                logs: Vec::new(),
                banner: None,
                last_buzzer_event: None,
            }
        };

        let snap = Arc::new(Mutex::new(initial));
        let (cmd_tx, cmd_rx) = mpsc::channel::<MrCmd>();

        let (host, port) = parse_host_port(&base_url);
        {
            let snap_bg = snap.clone();
            let sys_bg = sys_state.clone();
            let paths_bg = paths.clone();
            thread::spawn(move || {
                moonraker_worker(host, port, snap_bg, sys_bg, cmd_rx, paths_bg);
            });
        }

        Self {
            snap,
            sys_state,
            cmd_tx,
            paths,
        }
    }

    fn send_gcode(&self, gcode: impl Into<String>) {
        let _ = self.cmd_tx.send(MrCmd::Gcode(gcode.into()));
    }
}

impl PrinterBackend for MoonrakerBackend {
    fn tick(&mut self, _dt_sec: f32) {
        // Merge live OS/HW state (Wi-Fi, USB, settings, diagnostics) into snapshot.
        let sys = self.sys_state.lock().unwrap().clone();
        if let Ok(mut s) = self.snap.lock() {
            s.settings = sys.settings;
            s.network = sys.network;
            s.usb_mounted = sys.usb_mounted;
            s.usb_files = sys.usb_files;
            s.profiles = sys.profiles;
            s.active_profile_index = sys.active_profile_index;
            s.capabilities.backlight_pwm = sys.capabilities.backlight_pwm;
            s.capabilities.buzzer_pwm = sys.capabilities.buzzer_pwm;
            s.diagnostics.ram_used_mib = sys.diagnostics.ram_used_mib;
            s.diagnostics.ram_total_mib = sys.diagnostics.ram_total_mib;
            s.diagnostics.cpu_load_pct = sys.diagnostics.cpu_load_pct;
            s.diagnostics.soc_temp_c = sys.diagnostics.soc_temp_c;
            s.diagnostics.storage_used_gib = sys.diagnostics.storage_used_gib;
            s.diagnostics.storage_total_gib = sys.diagnostics.storage_total_gib;
            s.diagnostics.uptime_sec = sys.diagnostics.uptime_sec;
            s.diagnostics.firmware_version = sys.diagnostics.firmware_version;
            s.diagnostics.active_slot = sys.diagnostics.active_slot;
            s.diagnostics.fallback_slot = sys.diagnostics.fallback_slot;
            s.diagnostics.usb_update_available = sys.diagnostics.usb_update_available;
            if let Some(ref fault) = sys.dsp_fault {
                if s.state != PrinterState::EmergencyStop {
                    s.state = PrinterState::Error;
                    s.error_code = "DSP_LINK_LOST".into();
                    s.error_message = fault.clone();
                }
            }
            if sys.banner.is_some() {
                s.banner = sys.banner;
            }
        }
    }

    fn snapshot(&self) -> PrinterSnapshot {
        self.snap.lock().unwrap().clone()
    }

    fn set_scenario(&mut self, _scenario: Scenario) {
        // No-op on real hardware backend.
    }

    fn set_extruder_temp(&mut self, target_c: f32) {
        let t = target_c.clamp(0.0, 260.0);
        self.send_gcode(format!("M104 S{t:.0}"));
    }

    fn set_bed_temp(&mut self, target_c: f32) {
        let t = target_c.clamp(0.0, 110.0);
        self.send_gcode(format!("M140 S{t:.0}"));
    }

    fn cooldown_all(&mut self) {
        self.send_gcode("TURN_OFF_HEATERS\nM106 S0");
    }

    fn set_part_fan(&mut self, percent: u8) {
        let p = percent.min(100);
        let pwm = ((p as u16) * 255 / 100) as u8;
        self.send_gcode(format!("M106 S{pwm}"));
    }

    fn home_all(&mut self) {
        self.send_gcode("G28");
    }

    fn home_xy(&mut self) {
        self.send_gcode("G28 X Y");
    }

    fn home_z(&mut self) {
        self.send_gcode("G28 Z");
    }

    fn jog_axis(&mut self, axis: char, delta_mm: f32) {
        let ax = axis.to_ascii_uppercase();
        let feed = if ax == 'Z' { 600 } else { 4800 };
        self.send_gcode(format!("G91\nG1 {ax}{delta_mm:.2} F{feed}\nG90"));
    }

    fn motors_off(&mut self) {
        self.send_gcode("M84");
    }

    fn start_print(&mut self, file_id: &str) {
        if let Some(usb_path) = file_id.strip_prefix("usb:") {
            let _ = self.cmd_tx.send(MrCmd::StartUsbPrint(usb_path.to_string()));
        } else {
            let _ = self.cmd_tx.send(MrCmd::StartPrint(file_id.to_string()));
        }
    }

    fn reprint_by_name(&mut self, filename: &str) {
        let _ = self.cmd_tx.send(MrCmd::StartPrint(filename.to_string()));
    }

    fn delete_file(&mut self, file_id: &str) {
        if let Some(usb_path) = file_id.strip_prefix("usb:") {
            let _ = fs::remove_file(usb_path);
        } else {
            let _ = self.cmd_tx.send(MrCmd::DeleteFile(file_id.to_string()));
        }
    }

    fn pause_print(&mut self) {
        let _ = self.cmd_tx.send(MrCmd::Post("/printer/print/pause".into()));
    }

    fn resume_print(&mut self) {
        let _ = self.cmd_tx.send(MrCmd::Post("/printer/print/resume".into()));
    }

    fn cancel_print(&mut self) {
        let _ = self.cmd_tx.send(MrCmd::Post("/printer/print/cancel".into()));
    }

    fn set_speed_factor(&mut self, percent: u16) {
        let p = percent.clamp(50, 250);
        self.send_gcode(format!("M220 S{p}"));
    }

    fn set_flow_factor(&mut self, percent: u16) {
        let p = percent.clamp(75, 125);
        self.send_gcode(format!("M221 S{p}"));
    }

    fn select_profile(&mut self, index: usize) {
        if let Ok(mut sys) = self.sys_state.lock() {
            if index < sys.profiles.len() {
                sys.active_profile_index = index;
            }
        }
    }

    fn update_profile(&mut self, index: usize, profile: MaterialProfile) {
        if let Ok(mut sys) = self.sys_state.lock() {
            if index < sys.profiles.len() {
                sys.profiles[index] = profile;
            }
        }
        // Persist profiles atomically via atelier.json
        let (settings, profiles, active_idx) = {
            let sys = self.sys_state.lock().unwrap();
            (sys.settings.clone(), sys.profiles.clone(), sys.active_profile_index)
        };
        let prof_json: Vec<serde_json::Value> = profiles
            .iter()
            .map(|p| {
                serde_json::json!({
                    "name": p.name,
                    "nozzle_temp": p.nozzle_temp,
                    "bed_temp": p.bed_temp,
                    "fan_percent": p.fan_percent,
                    "pressure_advance": p.pressure_advance,
                })
            })
            .collect();
        let payload = serde_json::json!({
            "brightness_pct": settings.brightness_pct,
            "screen_off_min": settings.screen_off_min,
            "sound_enabled": settings.sound_enabled,
            "language": settings.language.code(),
            "active_profile_index": active_idx,
            "profiles": prof_json,
        });
        let cfg_path = self.paths.data_dir.join("config/atelier.json");
        if let Ok(pretty) = serde_json::to_string_pretty(&payload) {
            let tmp = cfg_path.with_extension("tmp");
            if let Ok(mut f) = fs::File::create(&tmp) {
                let _ = f.write_all(pretty.as_bytes());
                let _ = f.sync_all();
                let _ = fs::rename(&tmp, &cfg_path);
            }
        }
    }

    fn apply_profile_preheat(&mut self, index: usize) {
        let prof = {
            let sys = self.sys_state.lock().unwrap();
            sys.profiles.get(index).cloned()
        };
        if let Some(p) = prof {
            self.send_gcode(format!(
                "M140 S{}\nM104 S{}\nSET_PRESSURE_ADVANCE ADVANCE={:.3}",
                p.bed_temp, p.nozzle_temp, p.pressure_advance
            ));
        }
    }

    fn start_filament_load(&mut self) {
        let temp = {
            let sys = self.sys_state.lock().unwrap();
            sys.profiles
                .get(sys.active_profile_index)
                .map(|p| p.nozzle_temp)
                .unwrap_or(210)
        };
        self.send_gcode(format!("LOAD_FILAMENT TEMP={temp}"));
    }

    fn start_filament_unload(&mut self) {
        let temp = {
            let sys = self.sys_state.lock().unwrap();
            sys.profiles
                .get(sys.active_profile_index)
                .map(|p| p.nozzle_temp)
                .unwrap_or(210)
        };
        self.send_gcode(format!("UNLOAD_FILAMENT TEMP={temp}"));
    }

    fn cancel_filament_action(&mut self) {
        self.send_gcode("M104 S0");
    }

    fn manual_extrude(&mut self, length_mm: f32) {
        self.send_gcode(format!("SAVE_GCODE_STATE NAME=ui_ext\nM83\nG1 E{length_mm:.1} F300\nRESTORE_GCODE_STATE NAME=ui_ext"));
    }

    fn start_bed_mesh(&mut self) {
        if let Ok(mut s) = self.snap.lock() {
            s.calibration.active_task = CalibrationTask::BedMesh {
                probed_points: 0,
                total_points: 25,
            };
        }
        self.send_gcode("G29");
    }

    fn clear_bed_mesh(&mut self) {
        self.send_gcode("BED_MESH_CLEAR");
    }

    fn adjust_z_offset(&mut self, delta_mm: f32) {
        self.send_gcode(format!("SET_GCODE_OFFSET Z_ADJUST={delta_mm:+.3} MOVE=1"));
        if let Ok(mut s) = self.snap.lock() {
            s.calibration.unsaved_changes = true;
        }
    }

    fn start_pid_hotend(&mut self, target_c: u16) {
        if let Ok(mut s) = self.snap.lock() {
            s.calibration.active_task = CalibrationTask::PidHotend {
                target: target_c,
                progress_pct: 10,
            };
        }
        self.send_gcode(format!("PID_CALIBRATE HEATER=extruder TARGET={target_c}"));
    }

    fn start_pid_bed(&mut self, target_c: u16) {
        if let Ok(mut s) = self.snap.lock() {
            s.calibration.active_task = CalibrationTask::PidBed {
                target: target_c,
                progress_pct: 10,
            };
        }
        self.send_gcode(format!("PID_CALIBRATE HEATER=heater_bed TARGET={target_c}"));
    }

    fn set_pressure_advance(&mut self, pa: f32) {
        let clamped = pa.clamp(0.0, 0.25);
        self.send_gcode(format!("SET_PRESSURE_ADVANCE ADVANCE={clamped:.3}"));
    }

    fn set_input_shaper(
        &mut self,
        x_type: ShaperType,
        x_freq: f32,
        y_type: ShaperType,
        y_freq: f32,
    ) {
        self.send_gcode(format!(
            "SET_INPUT_SHAPER SHAPER_TYPE_X={} SHAPER_FREQ_X={:.1} SHAPER_TYPE_Y={} SHAPER_FREQ_Y={:.1}",
            x_type.label(),
            x_freq.clamp(15.0, 140.0),
            y_type.label(),
            y_freq.clamp(15.0, 140.0),
        ));
    }

    fn start_input_shaper_calibrate(&mut self) {
        if let Ok(mut s) = self.snap.lock() {
            s.calibration.shaper_stage = "preparing".into();
            s.calibration.shaper_error.clear();
        }
        self.send_gcode("KOBRA_SHAPER_CALIBRATE");
    }

    fn save_config(&mut self) {
        // Persist live Z-offset into probe config before SAVE_CONFIG if adjusted.
        self.send_gcode("Z_OFFSET_APPLY_PROBE\nSAVE_CONFIG");
    }

    fn run_macro(&mut self, macro_name: &str) {
        self.send_gcode(macro_name.to_string());
    }

    fn run_gcode(&mut self, gcode: &str) {
        self.send_gcode(gcode.to_string());
    }

    fn emergency_stop(&mut self) {
        let _ = self.cmd_tx.send(MrCmd::Post("/printer/emergency_stop".into()));
    }

    fn restart_klipper(&mut self) {
        let _ = self.cmd_tx.send(MrCmd::RestartKlipper);
    }

    fn restart_moonraker(&mut self) {
        let _ = self.cmd_tx.send(MrCmd::RestartMoonraker);
    }

    fn retry_connection(&mut self) {
        let _ = self.cmd_tx.send(MrCmd::RetryNow);
    }

    fn clear_banner(&mut self) {
        if let Ok(mut s) = self.snap.lock() {
            s.banner = None;
        }
        if let Ok(mut sys) = self.sys_state.lock() {
            sys.banner = None;
        }
    }

    fn clear_logs(&mut self) {
        if let Ok(mut s) = self.snap.lock() {
            s.logs.clear();
        }
    }
}

fn parse_host_port(url: &str) -> (String, u16) {
    let trimmed = url
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/');
    let host_port = trimmed.split('/').next().unwrap_or("127.0.0.1:7125");
    if let Some((h, p)) = host_port.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return (h.to_string(), port);
        }
    }
    (host_port.to_string(), 7125)
}

fn url_encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    out
}

fn url_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    out
}

fn http_request(
    host: &str,
    port: u16,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    timeout_ms: u64,
) -> Option<(u16, Vec<u8>)> {
    let addr: SocketAddr = format!("{host}:{port}").to_socket_addrs().ok()?.next()?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(timeout_ms)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(timeout_ms)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(timeout_ms)));

    let content_len = body.map(|b| b.len()).unwrap_or(0);
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n"
    );
    if body.is_some() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {content_len}\r\n"
        ));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).ok()?;
    if let Some(b) = body {
        stream.write_all(b).ok()?;
    }

    let mut raw = Vec::new();
    if method == "GET" && path.starts_with("/server/files/gcodes/") {
        // Bound the thumbnail response including HTTP headers and chunk framing.
        const LIMIT: usize = 320 * 1024;
        stream.take(LIMIT as u64).read_to_end(&mut raw).ok()?;
        if raw.len() == LIMIT {
            return None;
        }
    } else {
        let _ = stream.read_to_end(&mut raw);
    }
    let header_end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let header_str = std::str::from_utf8(&raw[..header_end]).ok()?;
    let status_line = header_str.lines().next()?;
    let status: u16 = status_line.split_whitespace().nth(1)?.parse().ok()?;
    let body_raw = &raw[header_end + 4..];

    let is_chunked = header_str
        .lines()
        .any(|l| l.to_ascii_lowercase().contains("transfer-encoding: chunked"));
    let decoded = if is_chunked {
        decode_chunked(body_raw)
    } else {
        body_raw.to_vec()
    };
    Some((status, decoded))
}

fn decode_chunked(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_str = std::str::from_utf8(&data[..pos]).unwrap_or("").trim();
        let size_hex = size_str.split(';').next().unwrap_or("");
        let Ok(chunk_len) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        data = &data[pos + 2..];
        if chunk_len == 0 || chunk_len > data.len() {
            break;
        }
        out.extend_from_slice(&data[..chunk_len]);
        data = &data[chunk_len..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    out
}

fn http_get_json(host: &str, port: u16, path: &str) -> Option<serde_json::Value> {
    let (code, body) = http_request(host, port, "GET", path, None, 3500)?;
    if code >= 200 && code < 300 {
        serde_json::from_slice(&body).ok()
    } else {
        None
    }
}

// A queued touch may outlive the snapshot that enabled its button. Recheck
// Moonraker on the worker thread, including after a potentially long USB copy.
fn can_start_job(host: &str, port: u16) -> bool {
    http_get_json(
        host,
        port,
        "/printer/objects/query?print_stats=state&virtual_sdcard=is_active&pause_resume=is_paused",
    )
    .is_some_and(|reply| job_is_idle(&reply["result"]["status"]))
}

fn job_is_idle(status: &serde_json::Value) -> bool {
    matches!(
        status["print_stats"]["state"].as_str(),
        Some("standby" | "complete" | "cancelled")
    ) && status["virtual_sdcard"]["is_active"] == false
        && status["pause_resume"]["is_paused"] == false
}

fn start_if_idle(host: &str, port: u16, filename: &str) {
    if can_start_job(host, port) {
        let path = format!("/printer/print/start?filename={}", url_encode_query(filename));
        let _ = http_request(host, port, "POST", &path, Some(b""), 5000);
    } else {
        eprintln!("Atelier: print start blocked, printer not confirmed idle");
    }
}

#[cfg(test)]
mod job_tests {
    use super::{apply_klipper_status, hydrate_active_print_metadata, job_is_idle, PrintTracker};
    use crate::model::{GcodeFile, PrinterSnapshot, PrinterState, StorageSource, ThumbnailKind};
    use crate::simulator::SimulatedBackend;
    use crate::backend::PrinterBackend;
    use serde_json::json;

    fn idle_snapshot() -> PrinterSnapshot {
        let mut snap = SimulatedBackend::new().snapshot();
        snap.state = PrinterState::Ready;
        snap.active_print = None;
        snap.internal_files = vec![GcodeFile {
            id: "benchy.gcode".into(),
            name: "benchy.gcode".into(),
            source: StorageSource::Internal,
            size_mb: 2.5,
            est_time_sec: 1000,
            filament_g: 12.0,
            filament_m: 4.0,
            material: "PETG".into(),
            layer_height_mm: 0.20,
            total_layers: 100,
            nozzle_temp: 235,
            bed_temp: 75,
            modified: String::new(),
            thumbnail: ThumbnailKind::Empty,
            preview: None,
        }];
        snap
    }

    #[test]
    fn require_idle_print_stats_sd_and_pause_state() {
        let mut status = json!({
            "print_stats": {"state": "standby"},
            "virtual_sdcard": {"is_active": false},
            "pause_resume": {"is_paused": false}
        });
        assert!(!job_is_idle(&json!({})));
        for state in ["standby", "complete", "cancelled"] {
            status["print_stats"]["state"] = json!(state);
            assert!(job_is_idle(&status));
        }
        for state in ["printing", "paused", "error", "unknown"] {
            status["print_stats"]["state"] = json!(state);
            assert!(!job_is_idle(&status));
        }
        status["print_stats"]["state"] = json!("standby");
        for invalid in [json!(true), json!(null)] {
            status["virtual_sdcard"]["is_active"] = invalid.clone();
            assert!(!job_is_idle(&status));
            status["virtual_sdcard"]["is_active"] = json!(false);
            status["pause_resume"]["is_paused"] = invalid;
            assert!(!job_is_idle(&status));
            status["pause_resume"]["is_paused"] = json!(false);
        }
    }

    #[test]
    fn split_delta_updates_track_progress_layers_and_eta() {
        let mut snap = idle_snapshot();
        let mut tracker = PrintTracker::default();

        // Moonraker can deliver filename and state in separate delta updates.
        apply_klipper_status(&mut snap, &mut tracker, &json!({
            "print_stats": {"filename": "benchy.gcode"}
        }));
        apply_klipper_status(&mut snap, &mut tracker, &json!({
            "print_stats": {"state": "printing"},
            "gcode_move": {"speed_factor": 1.2, "extrude_factor": 0.95}
        }));
        assert_eq!(snap.state, PrinterState::Printing);
        let ap = snap.active_print.as_ref().expect("active_print created");
        assert_eq!(ap.filename, "benchy.gcode");
        assert_eq!(ap.total_layers, 100);
        assert_eq!(ap.material, "PETG");
        assert_eq!(ap.remaining_sec, 1000);
        assert_eq!(ap.speed_factor, 120);
        assert_eq!(ap.flow_factor, 95);

        // Subsequent deltas contain only changed fields (no filename or state).
        apply_klipper_status(&mut snap, &mut tracker, &json!({
            "print_stats": {
                "print_duration": 250.0,
                "info": {"current_layer": 25, "total_layer": 100}
            },
            "virtual_sdcard": {"progress": 0.25}
        }));
        let ap = snap.active_print.as_ref().unwrap();
        assert_eq!(ap.elapsed_sec, 250);
        assert!((ap.progress - 0.25).abs() < 1e-5);
        assert_eq!(ap.current_layer, 25);
        assert_eq!(ap.total_layers, 100);
        assert_eq!(ap.remaining_sec, 750);

        // Pause and resume preserve progress and layers.
        apply_klipper_status(&mut snap, &mut tracker, &json!({
            "print_stats": {"state": "paused"}
        }));
        assert_eq!(snap.state, PrinterState::Paused);
        apply_klipper_status(&mut snap, &mut tracker, &json!({
            "print_stats": {"state": "printing"}
        }));
        let ap = snap.active_print.as_ref().unwrap();
        assert_eq!(ap.elapsed_sec, 250);
        assert_eq!(ap.current_layer, 25);

        // Completing and reprinting the same file resets counters cleanly.
        apply_klipper_status(&mut snap, &mut tracker, &json!({
            "print_stats": {"state": "complete"}
        }));
        assert_eq!(snap.active_print.as_ref().unwrap().remaining_sec, 0);
        apply_klipper_status(&mut snap, &mut tracker, &json!({
            "print_stats": {"state": "printing", "print_duration": 0.0}
        }));
        let ap = snap.active_print.as_ref().unwrap();
        assert_eq!(ap.filename, "benchy.gcode");
        assert_eq!(ap.elapsed_sec, 0);
        assert_eq!(ap.current_layer, 0);
        assert_eq!(ap.progress, 0.0);
        assert_eq!(ap.remaining_sec, 1000);
    }

    #[test]
    fn z_fallback_tracks_layers_only_during_extrusion_and_skips_zhops() {
        let mut snap = idle_snapshot();
        let mut tracker = PrintTracker::default();

        apply_klipper_status(&mut snap, &mut tracker, &json!({
            "print_stats": {"state": "printing", "filename": "benchy.gcode", "filament_used": 0.0},
            "gcode_move": {"gcode_position": [10.0, 10.0, 10.0, 0.0]}
        }));
        // Travel / homing Z=10 before extrusion must not set layer 50.
        assert_eq!(snap.active_print.as_ref().unwrap().current_layer, 0);

        // First layer extrusion at Z=0.28 -> layer 1.
        apply_klipper_status(&mut snap, &mut tracker, &json!({
            "print_stats": {"filament_used": 12.0},
            "gcode_move": {"gcode_position": [50.0, 50.0, 0.28, 12.0]}
        }));
        assert_eq!(snap.active_print.as_ref().unwrap().current_layer, 1);

        // Z-hop without extrusion must keep layer 1.
        apply_klipper_status(&mut snap, &mut tracker, &json!({
            "gcode_move": {"gcode_position": [80.0, 80.0, 1.08, 12.0]}
        }));
        assert_eq!(snap.active_print.as_ref().unwrap().current_layer, 1);

        // Layer 5 extrusion at Z=1.08 (0.28 + 4*0.20) -> layer 5.
        apply_klipper_status(&mut snap, &mut tracker, &json!({
            "print_stats": {"filament_used": 40.0},
            "gcode_move": {"gcode_position": [80.0, 80.0, 1.08, 40.0]}
        }));
        assert_eq!(snap.active_print.as_ref().unwrap().current_layer, 5);
    }

    #[test]
    fn display_status_m73_progress_and_late_metadata_hydration() {
        let mut snap = idle_snapshot();
        let file = snap.internal_files.pop().unwrap();
        let mut tracker = PrintTracker::default();

        // Print starts before file metadata has been refreshed.
        apply_klipper_status(&mut snap, &mut tracker, &json!({
            "print_stats": {"state": "printing", "filename": "benchy.gcode", "print_duration": 100.0},
            "display_status": {"progress": 0.50},
            "virtual_sdcard": {"progress": 0.40}
        }));
        let ap = snap.active_print.as_ref().unwrap();
        assert!((ap.progress - 0.50).abs() < 1e-5);
        assert_eq!(ap.remaining_sec, 100);
        assert_eq!(ap.total_layers, 0);

        // Once Moonraker refreshes internal_files, metadata hydrates total_layers and blends ETA.
        snap.internal_files.push(file);
        hydrate_active_print_metadata(&mut snap, &mut tracker);
        let ap = snap.active_print.as_ref().unwrap();
        assert_eq!(ap.total_layers, 100);
        // Blended total at 50%: 0.5 * 1000 + 0.5 * 200 = 600 => remaining 500s.
        assert_eq!(ap.remaining_sec, 500);
    }
}

/// Minimal RFC 6455 client WebSocket over TcpStream.
struct SimpleWs {
    stream: TcpStream,
    read_buf: Vec<u8>,
}

impl SimpleWs {
    fn connect(host: &str, port: u16, path: &str) -> Option<Self> {
        let addr: SocketAddr = format!("{host}:{port}").to_socket_addrs().ok()?.next()?;
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).ok()?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

        let req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {host}:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).ok()?;

        let mut reader = BufReader::new(stream.try_clone().ok()?);
        let mut status = String::new();
        reader.read_line(&mut status).ok()?;
        if !status.contains("101") {
            return None;
        }
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).ok()?;
            if line == "\r\n" || line.is_empty() {
                break;
            }
        }
        let leftover = reader.buffer().to_vec();
        let _ = stream.set_read_timeout(Some(Duration::from_millis(80)));
        Some(Self {
            stream,
            read_buf: leftover,
        })
    }

    fn send_text(&mut self, text: &str) -> std::io::Result<()> {
        let payload = text.as_bytes();
        let mask: [u8; 4] = [0x37, 0xfa, 0x21, 0x3d];
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x81); // FIN + text frame
        if payload.len() < 126 {
            frame.push(0x80 | (payload.len() as u8));
        } else if payload.len() <= 65535 {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        self.stream.write_all(&frame)
    }

    fn send_pong(&mut self, payload: &[u8]) -> std::io::Result<()> {
        let mask: [u8; 4] = [0x11, 0x22, 0x33, 0x44];
        let mut frame = Vec::with_capacity(payload.len() + 6);
        frame.push(0x8A); // FIN + pong
        let len = payload.len().min(125);
        frame.push(0x80 | (len as u8));
        frame.extend_from_slice(&mask);
        for (i, &b) in payload[..len].iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        self.stream.write_all(&frame)
    }

    /// Poll for one text frame. Returns Ok(Some(text)), Ok(None) on timeout, Err on disconnect.
    fn recv_text(&mut self) -> Result<Option<String>, ()> {
        let mut tmp = [0u8; 4096];
        match self.stream.read(&mut tmp) {
            Ok(0) => return Err(()),
            Ok(n) => self.read_buf.extend_from_slice(&tmp[..n]),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => return Err(()),
        }

        loop {
            if self.read_buf.len() < 2 {
                return Ok(None);
            }
            let b0 = self.read_buf[0];
            let b1 = self.read_buf[1];
            let opcode = b0 & 0x0F;
            let masked = (b1 & 0x80) != 0;
            let mut idx = 2usize;
            let len: usize = match b1 & 0x7F {
                126 => {
                    if self.read_buf.len() < 4 {
                        return Ok(None);
                    }
                    idx = 4;
                    u16::from_be_bytes([self.read_buf[2], self.read_buf[3]]) as usize
                }
                127 => {
                    if self.read_buf.len() < 10 {
                        return Ok(None);
                    }
                    idx = 10;
                    u64::from_be_bytes(self.read_buf[2..10].try_into().unwrap()) as usize
                }
                n => n as usize,
            };
            let mask_len = if masked { 4 } else { 0 };
            if self.read_buf.len() < idx + mask_len + len {
                // Need more bytes from socket before parsing full frame.
                match self.stream.read(&mut tmp) {
                    Ok(0) => return Err(()),
                    Ok(n) => {
                        self.read_buf.extend_from_slice(&tmp[..n]);
                        continue;
                    }
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::TimedOut =>
                    {
                        return Ok(None);
                    }
                    Err(_) => return Err(()),
                }
            }
            let mask_key = if masked {
                Some([
                    self.read_buf[idx],
                    self.read_buf[idx + 1],
                    self.read_buf[idx + 2],
                    self.read_buf[idx + 3],
                ])
            } else {
                None
            };
            let mut payload = self.read_buf[idx + mask_len..idx + mask_len + len].to_vec();
            self.read_buf.drain(..idx + mask_len + len);
            if let Some(m) = mask_key {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= m[i & 3];
                }
            }
            match opcode {
                0x1 => {
                    return Ok(Some(String::from_utf8_lossy(&payload).into_owned()));
                }
                0x8 => return Err(()), // Close
                0x9 => {
                    let _ = self.send_pong(&payload);
                }
                _ => {} // Pong / continuation
            }
        }
    }
}

fn push_log(snap: &mut PrinterSnapshot, level: LogLevel, source: LogSource, msg: impl Into<String>) {
    let ts_sec = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let h = (ts_sec / 3600) % 24;
    let m = (ts_sec / 60) % 60;
    let s = ts_sec % 60;
    snap.logs.insert(
        0,
        LogEntry {
            timestamp: format!("{h:02}:{m:02}:{s:02}"),
            level,
            source,
            message: msg.into(),
        },
    );
    snap.logs.truncate(80);
}

fn parse_shaper_type(s: &str) -> ShaperType {
    match s.to_ascii_lowercase().as_str() {
        "zv" => ShaperType::Zv,
        "ei" => ShaperType::Ei,
        "2hump_ei" => ShaperType::TwoHumpEi,
        "3hump_ei" => ShaperType::ThreeHumpEi,
        _ => ShaperType::Mzv,
    }
}

#[derive(Default)]
struct PrintTracker {
    speed_factor: Option<u16>,
    flow_factor: Option<u16>,
    gcode_z_mm: Option<f32>,
    last_filament_used_mm: f64,
    has_klipper_current_layer: bool,
    has_klipper_total_layer: bool,
    has_display_progress: bool,
    meta_est_time_sec: u32,
    meta_layer_height_mm: f32,
    meta_hydrated_for: String,
}

impl PrintTracker {
    fn reset_job(&mut self) {
        self.last_filament_used_mm = 0.0;
        self.has_klipper_current_layer = false;
        self.has_klipper_total_layer = false;
        self.has_display_progress = false;
        self.meta_est_time_sec = 0;
        self.meta_layer_height_mm = 0.0;
        self.meta_hydrated_for.clear();
    }
}

fn estimate_remaining_sec(
    state: PrinterState,
    progress: f32,
    elapsed_sec: u32,
    slicer_est_sec: u32,
) -> u32 {
    if matches!(state, PrinterState::Complete | PrinterState::Cancelled) || progress >= 0.999 {
        return 0;
    }
    if slicer_est_sec > 0 {
        if progress > 0.02 && elapsed_sec > 5 {
            let file_total = elapsed_sec as f32 / progress;
            let slicer_total = slicer_est_sec as f32;
            let blended_total = slicer_total * (1.0 - progress) + file_total * progress;
            let rem = blended_total - elapsed_sec as f32;
            if rem > 0.0 {
                rem.round() as u32
            } else {
                (file_total - elapsed_sec as f32).max(0.0).round() as u32
            }
        } else {
            slicer_est_sec.saturating_sub(elapsed_sec)
        }
    } else if progress > 0.02 && elapsed_sec > 5 {
        let est_total = (elapsed_sec as f32 / progress).round() as u32;
        est_total.saturating_sub(elapsed_sec)
    } else {
        0
    }
}

fn estimate_layer_from_z(z_mm: f32, layer_height_mm: f32, total_layers: u32) -> Option<u32> {
    if z_mm <= 0.01 || layer_height_mm <= 0.01 {
        return None;
    }
    let mut layer = if z_mm <= layer_height_mm * 1.6 {
        1
    } else {
        1 + ((z_mm - layer_height_mm + 0.02) / layer_height_mm)
            .floor()
            .max(0.0) as u32
    };
    if total_layers > 0 {
        layer = layer.min(total_layers);
    }
    Some(layer)
}

fn hydrate_active_print_metadata(snap: &mut PrinterSnapshot, tracker: &mut PrintTracker) {
    let Some(ref mut ap) = snap.active_print else {
        return;
    };
    if ap.filename.is_empty() || tracker.meta_hydrated_for == ap.filename {
        return;
    }
    let Some(file) = snap
        .internal_files
        .iter()
        .find(|f| f.id == ap.filename || f.name == ap.filename)
    else {
        return;
    };
    tracker.meta_hydrated_for = ap.filename.clone();
    tracker.meta_est_time_sec = file.est_time_sec;
    tracker.meta_layer_height_mm = file.layer_height_mm;
    if !tracker.has_klipper_total_layer && file.total_layers > 0 {
        ap.total_layers = file.total_layers;
    }
    if !file.material.is_empty() {
        ap.material = file.material.clone();
    }
    ap.remaining_sec =
        estimate_remaining_sec(snap.state, ap.progress, ap.elapsed_sec, tracker.meta_est_time_sec);
}

fn apply_klipper_status(
    snap: &mut PrinterSnapshot,
    tracker: &mut PrintTracker,
    status: &serde_json::Value,
) {
    if let Some(ext) = status.get("extruder") {
        if let Some(t) = ext.get("temperature").and_then(|v| v.as_f64()) {
            snap.thermal.extruder_current = t as f32;
        }
        if let Some(t) = ext.get("target").and_then(|v| v.as_f64()) {
            snap.thermal.extruder_target = t as f32;
        }
        if let Some(p) = ext.get("power").and_then(|v| v.as_f64()) {
            snap.thermal.extruder_power = (p as f32).clamp(0.0, 1.0);
        }
        if let Some(pa) = ext.get("pressure_advance").and_then(|v| v.as_f64()) {
            snap.calibration.pressure_advance = pa as f32;
        }
        if let Some(st) = ext.get("smooth_time").and_then(|v| v.as_f64()) {
            snap.calibration.pa_smooth_time = st as f32;
        }
    }

    if let Some(bed) = status.get("heater_bed") {
        if let Some(t) = bed.get("temperature").and_then(|v| v.as_f64()) {
            snap.thermal.bed_current = t as f32;
        }
        if let Some(t) = bed.get("target").and_then(|v| v.as_f64()) {
            snap.thermal.bed_target = t as f32;
        }
        if let Some(p) = bed.get("power").and_then(|v| v.as_f64()) {
            snap.thermal.bed_power = (p as f32).clamp(0.0, 1.0);
        }
    }

    if let Some(fan) = status.get("fan") {
        if let Some(sp) = fan.get("speed").and_then(|v| v.as_f64()) {
            snap.fans.part_fan_percent = (sp * 100.0).round().clamp(0.0, 100.0) as u8;
        }
    }
    if let Some(hf) = status.get("heater_fan hotend_cooling_fan") {
        if let Some(sp) = hf.get("speed").and_then(|v| v.as_f64()) {
            snap.fans.hotend_fan_on = sp > 0.05;
        }
    }
    if let Some(cf) = status.get("controller_fan board_cooling_fan") {
        if let Some(sp) = cf.get("speed").and_then(|v| v.as_f64()) {
            snap.fans.board_fan_on = sp > 0.05;
        }
    }

    if let Some(th) = status.get("toolhead") {
        if let Some(pos) = th.get("position").and_then(|v| v.as_array()) {
            if pos.len() >= 3 {
                snap.motion.x = pos[0].as_f64().unwrap_or(0.0) as f32;
                snap.motion.y = pos[1].as_f64().unwrap_or(0.0) as f32;
                snap.motion.z = pos[2].as_f64().unwrap_or(0.0) as f32;
            }
        }
        if let Some(homed) = th.get("homed_axes").and_then(|v| v.as_str()) {
            snap.motion.homed_x = homed.contains('x');
            snap.motion.homed_y = homed.contains('y');
            snap.motion.homed_z = homed.contains('z');
            snap.motion.motors_enabled = !homed.is_empty();
        }
    }

    if let Some(gm) = status.get("gcode_move") {
        if let Some(sf) = gm.get("speed_factor").and_then(|v| v.as_f64()) {
            let pct = (sf * 100.0).round().clamp(1.0, 999.0) as u16;
            tracker.speed_factor = Some(pct);
            if let Some(ref mut ap) = snap.active_print {
                ap.speed_factor = pct;
            }
        }
        if let Some(ef) = gm.get("extrude_factor").and_then(|v| v.as_f64()) {
            let pct = (ef * 100.0).round().clamp(1.0, 999.0) as u16;
            tracker.flow_factor = Some(pct);
            if let Some(ref mut ap) = snap.active_print {
                ap.flow_factor = pct;
            }
        }
        if let Some(orig) = gm.get("homing_origin").and_then(|v| v.as_array()) {
            if let Some(z_adj) = orig.get(2).and_then(|v| v.as_f64()) {
                snap.calibration.z_offset_mm = z_adj as f32;
            }
        }
        if let Some(gpos) = gm.get("gcode_position").and_then(|v| v.as_array()) {
            if let Some(z) = gpos.get(2).and_then(|v| v.as_f64()) {
                tracker.gcode_z_mm = Some(z as f32);
            }
        }
    }

    if let Some(bm) = status.get("bed_mesh") {
        if let Some(pname) = bm.get("profile_name").and_then(|v| v.as_str()) {
            snap.calibration.mesh_loaded = !pname.is_empty();
        }
        if let Some(mat) = bm
            .get("probed_matrix")
            .or_else(|| bm.get("mesh_matrix"))
            .and_then(|v| v.as_array())
        {
            if !mat.is_empty() {
                let rows = mat.len();
                for r in 0..5 {
                    let src_r = (r * (rows.saturating_sub(1))) / 4;
                    if let Some(row) = mat.get(src_r).and_then(|v| v.as_array()) {
                        let cols = row.len();
                        if cols > 0 {
                            for c in 0..5 {
                                let src_c = (c * (cols.saturating_sub(1))) / 4;
                                if let Some(val) = row.get(src_c).and_then(|v| v.as_f64()) {
                                    snap.calibration.mesh_grid[r][c] = val as f32;
                                }
                            }
                        }
                    }
                }
                if snap.calibration.mesh_loaded {
                    if matches!(snap.calibration.active_task, CalibrationTask::BedMesh { .. }) {
                        snap.calibration.active_task = CalibrationTask::None;
                    }
                }
            }
        }
    }

    if let Some(cf) = status.get("configfile") {
        if let Some(pending) = cf.get("save_config_pending").and_then(|v| v.as_bool()) {
            snap.calibration.unsaved_changes = pending;
        }
        if let Some(settings) = cf.get("settings") {
            if let Some(ext) = settings.get("extruder") {
                let kp = ext.get("pid_kp").and_then(|v| v.as_f64()).unwrap_or(snap.calibration.pid_hotend.0 as f64) as f32;
                let ki = ext.get("pid_ki").and_then(|v| v.as_f64()).unwrap_or(snap.calibration.pid_hotend.1 as f64) as f32;
                let kd = ext.get("pid_kd").and_then(|v| v.as_f64()).unwrap_or(snap.calibration.pid_hotend.2 as f64) as f32;
                snap.calibration.pid_hotend = (kp, ki, kd);
            }
            if let Some(bed) = settings.get("heater_bed") {
                let kp = bed.get("pid_kp").and_then(|v| v.as_f64()).unwrap_or(snap.calibration.pid_bed.0 as f64) as f32;
                let ki = bed.get("pid_ki").and_then(|v| v.as_f64()).unwrap_or(snap.calibration.pid_bed.1 as f64) as f32;
                let kd = bed.get("pid_kd").and_then(|v| v.as_f64()).unwrap_or(snap.calibration.pid_bed.2 as f64) as f32;
                snap.calibration.pid_bed = (kp, ki, kd);
            }
            if let Some(sh) = settings.get("input_shaper") {
                if let Some(tx) = sh.get("shaper_type_x").and_then(|v| v.as_str()) {
                    snap.calibration.shaper_x_type = parse_shaper_type(tx);
                }
                if let Some(fx) = sh.get("shaper_freq_x").and_then(|v| v.as_f64()) {
                    snap.calibration.shaper_x_freq = fx as f32;
                }
                if let Some(ty) = sh.get("shaper_type_y").and_then(|v| v.as_str()) {
                    snap.calibration.shaper_y_type = parse_shaper_type(ty);
                }
                if let Some(fy) = sh.get("shaper_freq_y").and_then(|v| v.as_f64()) {
                    snap.calibration.shaper_y_freq = fy as f32;
                }
            }
        }
    }

    if let Some(calibration) = status.get("kobra_calibration") {
        snap.capabilities.accelerometer_auto_shaper = true;
        let state = &mut snap.calibration;
        if let Some(stage) = calibration.get("stage").and_then(|v| v.as_str()) {
            state.shaper_stage = stage.to_owned();
        }
        if let Some(error) = calibration.get("error").and_then(|v| v.as_str()) {
            state.shaper_error = error.to_owned();
        }
        if let Some(modes) = calibration.get("modes").and_then(|v| v.as_array()) {
            if modes.len() == 4 {
                state.stealth_modes = Some(std::array::from_fn(|index| {
                    modes[index].as_str() == Some("StealthChop")
                }));
            }
        }
        if let Some(results) = calibration.get("results") {
            if let Some(x) = results.get("x") {
                if let Some(kind) = x.get("type").and_then(|v| v.as_str()) {
                    state.shaper_x_type = parse_shaper_type(kind);
                }
                if let Some(freq) = x.get("frequency").and_then(|v| v.as_f64()) {
                    state.shaper_x_freq = freq as f32;
                }
            }
            if let Some(y) = results.get("y") {
                if let Some(kind) = y.get("type").and_then(|v| v.as_str()) {
                    state.shaper_y_type = parse_shaper_type(kind);
                }
                if let Some(freq) = y.get("frequency").and_then(|v| v.as_f64()) {
                    state.shaper_y_freq = freq as f32;
                }
            }
        }
    }

    let mut extruded_now = false;
    if let Some(ps) = status.get("print_stats") {
        let pstate = ps.get("state").and_then(|v| v.as_str());
        if let Some(st) = pstate {
            crate::preview::set_print_active(matches!(st, "printing" | "paused"));
        }
        let fname = ps.get("filename").and_then(|v| v.as_str());
        let print_duration = ps.get("print_duration").and_then(|v| v.as_f64());
        let filament_used = ps.get("filament_used").and_then(|v| v.as_f64());
        let info = ps.get("info");
        let cur_layer = info
            .and_then(|i| i.get("current_layer"))
            .and_then(|v| v.as_u64())
            .map(|v| v as u32);
        let tot_layer = info
            .and_then(|i| i.get("total_layer"))
            .and_then(|v| v.as_u64())
            .map(|v| v as u32);

        let prev_state = snap.state;
        if let Some(st) = pstate {
            if !matches!(
                snap.state,
                PrinterState::EmergencyStop | PrinterState::Error | PrinterState::Disconnected
            ) {
                match st {
                    "printing" => snap.state = PrinterState::Printing,
                    "paused" => snap.state = PrinterState::Paused,
                    "complete" => snap.state = PrinterState::Complete,
                    "cancelled" => snap.state = PrinterState::Cancelled,
                    "error" => {
                        snap.state = PrinterState::Error;
                        snap.error_code = "PRINT_ERROR".into();
                        snap.error_message = ps
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("Print failed")
                            .to_string();
                    }
                    "standby" => {
                        if snap.thermal.extruder_target > 0.0 || snap.thermal.bed_target > 0.0 {
                            snap.state = PrinterState::Heating;
                        } else {
                            snap.state = PrinterState::Ready;
                        }
                    }
                    _ => {}
                }
            }
        }

        let non_empty_fname = fname.filter(|f| !f.is_empty());
        let filename_changed = non_empty_fname.is_some_and(|f| {
            snap.active_print
                .as_ref()
                .is_some_and(|ap| !ap.filename.is_empty() && ap.filename != f)
        });
        let started_fresh_print = pstate == Some("printing")
            && !matches!(prev_state, PrinterState::Printing | PrinterState::Paused);
        let job_state = matches!(
            pstate,
            Some("printing" | "paused" | "complete" | "cancelled")
        ) || matches!(
            snap.state,
            PrinterState::Printing
                | PrinterState::Paused
                | PrinterState::Complete
                | PrinterState::Cancelled
        );

        if pstate == Some("standby") && non_empty_fname.is_none() {
            snap.active_print = None;
            tracker.reset_job();
        } else if filename_changed || started_fresh_print {
            let kept_name = non_empty_fname
                .map(|f| f.to_string())
                .or_else(|| snap.active_print.as_ref().map(|ap| ap.filename.clone()))
                .unwrap_or_default();
            tracker.reset_job();
            snap.active_print = Some(ActivePrintState {
                filename: kept_name,
                thumbnail: ThumbnailKind::Empty,
                progress: 0.0,
                current_layer: 0,
                total_layers: 0,
                elapsed_sec: 0,
                remaining_sec: 0,
                speed_factor: tracker.speed_factor.unwrap_or(100),
                flow_factor: tracker.flow_factor.unwrap_or(100),
                material: "PLA".into(),
            });
        } else if snap.active_print.is_none() && (job_state || non_empty_fname.is_some()) {
            tracker.reset_job();
            snap.active_print = Some(ActivePrintState {
                filename: non_empty_fname.unwrap_or("").to_string(),
                thumbnail: ThumbnailKind::Empty,
                progress: 0.0,
                current_layer: 0,
                total_layers: 0,
                elapsed_sec: 0,
                remaining_sec: 0,
                speed_factor: tracker.speed_factor.unwrap_or(100),
                flow_factor: tracker.flow_factor.unwrap_or(100),
                material: "PLA".into(),
            });
        }

        if let Some(ref mut ap) = snap.active_print {
            if let Some(f) = non_empty_fname {
                if ap.filename != f {
                    ap.filename = f.to_string();
                    tracker.meta_hydrated_for.clear();
                }
            }
            if let Some(dur) = print_duration {
                ap.elapsed_sec = dur.max(0.0) as u32;
            }
            if let Some(tot) = tot_layer {
                if tot > 0 {
                    ap.total_layers = tot;
                    tracker.has_klipper_total_layer = true;
                }
            }
            if let Some(cur) = cur_layer {
                ap.current_layer = cur;
                tracker.has_klipper_current_layer = true;
            }
            if let Some(f) = filament_used {
                if f > tracker.last_filament_used_mm + 0.05 {
                    extruded_now = true;
                }
                tracker.last_filament_used_mm = f;
            }
            if let Some(sf) = tracker.speed_factor {
                ap.speed_factor = sf;
            }
            if let Some(ef) = tracker.flow_factor {
                ap.flow_factor = ef;
            }
        }
    }

    hydrate_active_print_metadata(snap, tracker);

    let ds_progress = status
        .get("display_status")
        .and_then(|ds| ds.get("progress"))
        .and_then(|v| v.as_f64())
        .map(|p| (p as f32).clamp(0.0, 1.0));
    let vsd_progress = status
        .get("virtual_sdcard")
        .and_then(|vsd| vsd.get("progress"))
        .and_then(|v| v.as_f64())
        .map(|p| (p as f32).clamp(0.0, 1.0));

    if let Some(ref mut ap) = snap.active_print {
        if let Some(p) = ds_progress {
            ap.progress = p;
            tracker.has_display_progress = true;
        } else if let Some(p) = vsd_progress {
            if !tracker.has_display_progress {
                ap.progress = p;
            }
        }
        if snap.state == PrinterState::Complete && ap.progress > 0.0 {
            ap.progress = 1.0;
        }
        if !tracker.has_klipper_current_layer
            && snap.state == PrinterState::Printing
            && extruded_now
        {
            if let Some(z) = tracker.gcode_z_mm {
                if let Some(est) =
                    estimate_layer_from_z(z, tracker.meta_layer_height_mm, ap.total_layers)
                {
                    ap.current_layer = est;
                }
            }
        }
        ap.remaining_sec = estimate_remaining_sec(
            snap.state,
            ap.progress,
            ap.elapsed_sec,
            tracker.meta_est_time_sec,
        );
    }

    // Update Ready <-> Heating transition dynamically when not printing/faulted.
    if matches!(snap.state, PrinterState::Ready | PrinterState::Heating) {
        let heating = (snap.thermal.extruder_target > 1.0
            && (snap.thermal.extruder_target - snap.thermal.extruder_current).abs() > 3.0)
            || (snap.thermal.bed_target > 1.0
                && (snap.thermal.bed_target - snap.thermal.bed_current).abs() > 2.5);
        snap.state = if heating {
            PrinterState::Heating
        } else {
            PrinterState::Ready
        };
    }
}

fn fetch_files_and_metadata(
    host: &str,
    port: u16,
    gcodes: &Path,
    thumb_cache: &mut HashMap<String, crate::preview::Preview>,
) -> Vec<GcodeFile> {
    let Some(list_val) = http_get_json(host, port, "/server/files/list?root=gcodes") else {
        return Vec::new();
    };
    let Some(arr) = list_val.get("result").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    let previous = std::mem::take(thumb_cache);
    for item in arr.iter().take(48) {
        let Some(path) = item.get("path").and_then(|v| v.as_str()) else {
            continue;
        };
        let size_bytes = item.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        let modified_ts = item.get("modified").and_then(|v| v.as_f64()).unwrap_or(0.0) as u64;

        let mut est_time = 0u32;
        let mut filament_g = 0.0f32;
        let mut filament_m = 0.0f32;
        // Unknown stays empty; the UI then shows `filament_type` from the G-code.
        let mut material = String::new();
        let mut layer_h = 0.20f32;
        let mut total_layers = 0u32;
        let mut nozzle_t = 0u16;
        let mut bed_t = 0u16;
        let mut preview = None;
        let revision = format!("{path}:{size_bytes}:{}", item["modified"]);

        let local = gcodes.join(path);
        if matches!(host, "127.0.0.1" | "localhost" | "::1")
            && Path::new(path).components().all(|c| matches!(c, std::path::Component::Normal(_)))
            && local.is_file()
        {
            let item = previous.get(&revision).cloned()
                .unwrap_or_else(|| crate::preview::schedule(local));
            thumb_cache.insert(revision.clone(), item.clone());
            preview = Some(item);
        }

        let meta_url = format!("/server/files/metadata?filename={}", url_encode_query(path));
        if let Some(meta_val) = http_get_json(host, port, &meta_url) {
            if let Some(m) = meta_val.get("result") {
                est_time = m.get("estimated_time").and_then(|v| v.as_f64()).unwrap_or(0.0) as u32;
                filament_g = m.get("filament_weight_total").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                filament_m = (m.get("filament_total").and_then(|v| v.as_f64()).unwrap_or(0.0) / 1000.0) as f32;
                if let Some(ft) = m.get("filament_type").and_then(|v| v.as_str()) {
                    if !ft.is_empty() {
                        material = ft.split(';').next().unwrap_or(ft).to_string();
                    }
                }
                layer_h = m.get("layer_height").and_then(|v| v.as_f64()).unwrap_or(0.20) as f32;
                total_layers = m.get("layer_count").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                nozzle_t = m.get("first_layer_extr_temp").and_then(|v| v.as_f64()).unwrap_or(0.0) as u16;
                bed_t = m.get("first_layer_bed_temp").and_then(|v| v.as_f64()).unwrap_or(0.0) as u16;

                if let Some(thumbs) = m.get("thumbnails").and_then(|v| v.as_array()).filter(|_| preview.is_none()) {
                    // Pick medium thumbnail (~96-160px) to minimize RAM/CPU decoding.
                    let mut choices: Vec<_> = thumbs
                        .iter()
                        .filter_map(|t| {
                            let rel = t.get("relative_path")?.as_str()?;
                            let w = t.get("width").and_then(|x| x.as_u64()).unwrap_or(0);
                            Some((rel, w))
                        })
                        .collect();
                    choices.sort_by_key(|(_, w)| w.abs_diff(128));
                    for (rel, _) in choices.into_iter().take(3) {
                        let key = format!("{revision}:{rel}");
                        let image = previous.get(&key).cloned().or_else(|| {
                            let full = Path::new(path).parent()?.join(rel);
                            let url = format!("/server/files/gcodes/{}", url_encode_path(full.to_str()?));
                            let (200, bytes) = http_request(host, port, "GET", &url, None, 2000)? else {
                                return None;
                            };
                            crate::preview::remote(&bytes)
                        });
                        if let Some(image) = image {
                            thumb_cache.insert(key, image.clone());
                            preview = Some(image);
                            break;
                        }
                    }
                }
            }
        }

        files.push(GcodeFile {
            id: path.to_string(),
            name: Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string()),
            source: StorageSource::Internal,
            size_mb: size_bytes as f32 / (1024.0 * 1024.0),
            est_time_sec: est_time,
            filament_g,
            filament_m,
            material,
            layer_height_mm: layer_h,
            total_layers,
            nozzle_temp: nozzle_t,
            bed_temp: bed_t,
            modified: format_unix_short(modified_ts),
            thumbnail: ThumbnailKind::Empty,
            preview,
        });
    }
    files.sort_by(|a, b| b.modified.cmp(&a.modified));
    files
}

fn fetch_history(host: &str, port: u16) -> Vec<PrintHistoryEntry> {
    let Some(val) = http_get_json(host, port, "/server/history/list?limit=20") else {
        return Vec::new();
    };
    let Some(jobs) = val
        .get("result")
        .and_then(|r| r.get("jobs"))
        .and_then(|j| j.as_array())
    else {
        return Vec::new();
    };
    jobs.iter()
        .filter_map(|j| {
            let filename = j.get("filename")?.as_str()?.to_string();
            let status = j.get("status").and_then(|v| v.as_str()).unwrap_or("");
            let outcome = match status {
                "completed" => JobOutcome::Completed,
                "cancelled" => JobOutcome::Cancelled,
                _ => JobOutcome::Error,
            };
            let duration_sec = j.get("print_duration").and_then(|v| v.as_f64()).unwrap_or(0.0) as u32;
            let fil_mm = j.get("filament_used").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let filament_g = (fil_mm / 1000.0 * 2.98) as f32;
            let start_time = j.get("start_time").and_then(|v| v.as_f64()).unwrap_or(0.0) as u64;
            let material = j
                .get("metadata")
                .and_then(|m| m.get("filament_type"))
                .and_then(|v| v.as_str())
                .unwrap_or("PLA")
                .to_string();
            Some(PrintHistoryEntry {
                thumbnail: ThumbnailKind::Empty,
                filename,
                outcome,
                duration_sec,
                filament_g,
                material,
                date_str: format_unix_short(start_time),
            })
        })
        .collect()
}

fn format_unix_short(ts: u64) -> String {
    if ts == 0 {
        return "—".into();
    }
    let days = ts / 86400;
    let rem = ts % 86400;
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    format!("D{} {:02}:{:02}", days % 365, h, m)
}

fn moonraker_worker(
    host: String,
    port: u16,
    snap: Arc<Mutex<PrinterSnapshot>>,
    _sys_state: Arc<Mutex<SharedSystemState>>,
    cmd_rx: Receiver<MrCmd>,
    paths: R528Paths,
) {
    let mut thumb_cache: HashMap<String, crate::preview::Preview> = HashMap::new();
    let mut rpc_id: u64 = 10;

    loop {
        // Until Klipper reports print_stats, assume a print may be running.
        crate::preview::set_print_active(true);
        // Attempt WebSocket connection to Moonraker.
        let ws = SimpleWs::connect(&host, port, "/websocket");
        let Some(mut ws) = ws else {
            if let Ok(mut s) = snap.lock() {
                if s.state != PrinterState::Initializing {
                    s.state = PrinterState::Disconnected;
                }
                s.reconnect_countdown_sec = 3;
            }
            for sec in (1..=3).rev() {
                if let Ok(mut s) = snap.lock() {
                    s.reconnect_countdown_sec = sec;
                }
                for _ in 0..10 {
                    if let Ok(cmd) = cmd_rx.try_recv() {
                        match cmd {
                            MrCmd::RetryNow => break,
                            MrCmd::RestartMoonraker => {
                                let _ = supervisor_ipc(
                                    &paths.supervisor_sock,
                                    &serde_json::json!({"cmd": "restart", "service": "moonraker"}),
                                );
                            }
                            MrCmd::RestartKlipper => {
                                let _ = supervisor_ipc(
                                    &paths.supervisor_sock,
                                    &serde_json::json!({"cmd": "restart", "service": "klipper"}),
                                );
                            }
                            _ => {}
                        }
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
            continue;
        };

        // Initial bootstrap over HTTP (server info, printer info, temp history, macros, files, history).
        if let Some(info) = http_get_json(&host, port, "/server/info") {
            if let Some(r) = info.get("result") {
                let klippy_state = r
                    .get("klippy_state")
                    .and_then(|v| v.as_str())
                    .unwrap_or("startup")
                    .to_string();
                let mr_ver = r
                    .get("moonraker_version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("v0.11.0")
                    .to_string();
                if let Ok(mut s) = snap.lock() {
                    s.diagnostics.moonraker_version = mr_ver;
                    push_log(&mut s, LogLevel::Info, LogSource::Moonraker, format!("Connected ({klippy_state})"));
                }
            }
        }
        if let Some(pinfo) = http_get_json(&host, port, "/printer/info") {
            if let Some(r) = pinfo.get("result") {
                if let Ok(mut s) = snap.lock() {
                    if let Some(v) = r.get("software_version").and_then(|x| x.as_str()) {
                        s.diagnostics.klipper_version = v.to_string();
                    }
                    let st = r.get("state").and_then(|x| x.as_str()).unwrap_or("");
                    let msg = r.get("state_message").and_then(|x| x.as_str()).unwrap_or("");
                    update_klippy_lifecycle(&mut s, st, msg);
                }
            }
        }
        // Discover macros and LIS2DW resonance_tester capability.
        if let Some(olist) = http_get_json(&host, port, "/printer/objects/list") {
            if let Some(objs) = olist.get("result").and_then(|r| r.get("objects")).and_then(|o| o.as_array()) {
                let mut macros = Vec::new();
                let mut has_res = false;
                for obj in objs.iter().filter_map(|v| v.as_str()) {
                    if obj == "kobra_calibration" {
                        has_res = true;
                    }
                    if let Some(name) = obj.strip_prefix("gcode_macro ") {
                        if !name.starts_with('_') {
                            macros.push(GcodeMacro {
                                name: name.to_string(),
                                description_ru: format!("Макрос {name}"),
                                description_en: format!("Macro {name}"),
                                gcode: name.to_string(),
                            });
                        }
                    }
                }
                if let Ok(mut s) = snap.lock() {
                    s.capabilities.accelerometer_auto_shaper = has_res;
                    if !macros.is_empty() {
                        s.macros = macros;
                    }
                }
            }
        }

        // Subscribe to live Klipper objects over WebSocket.
        rpc_id += 1;
        let sub_req = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "printer.objects.subscribe",
            "params": {
                "objects": {
                    "extruder": ["temperature", "target", "power", "pressure_advance", "smooth_time"],
                    "heater_bed": ["temperature", "target", "power"],
                    "fan": ["speed"],
                    "heater_fan hotend_cooling_fan": ["speed"],
                    "controller_fan board_cooling_fan": ["speed"],
                    "toolhead": ["position", "homed_axes"],
                    "gcode_move": ["speed_factor", "extrude_factor", "homing_origin", "gcode_position"],
                    "print_stats": ["state", "filename", "print_duration", "total_duration", "filament_used", "message", "info"],
                    "virtual_sdcard": ["progress", "is_active"],
                    "display_status": ["progress"],
                    "bed_mesh": ["profile_name", "probed_matrix", "mesh_matrix"],
                    "configfile": ["save_config_pending", "settings"],
                    "kobra_calibration": ["stage", "results", "error", "modes"]
                }
            },
            "id": rpc_id
        });
        let _ = ws.send_text(&sub_req.to_string());

        let mut tracker = PrintTracker::default();

        // Fetch initial file list & print history.
        let initial_files = fetch_files_and_metadata(&host, port, &paths.data_dir.join("gcodes"), &mut thumb_cache);
        let initial_hist = fetch_history(&host, port);
        if let Ok(mut s) = snap.lock() {
            s.internal_files = initial_files;
            s.history = initial_hist;
            hydrate_active_print_metadata(&mut s, &mut tracker);
        }

        let mut last_ping = Instant::now();
        let mut files_dirty = false;
        let mut history_dirty = false;
        let mut last_list_refresh = Instant::now();

        loop {
            // Drain outgoing UI commands.
            while let Ok(cmd) = cmd_rx.try_recv() {
                match cmd {
                    MrCmd::Gcode(script) => {
                        rpc_id += 1;
                        let msg = serde_json::json!({
                            "jsonrpc": "2.0",
                            "method": "printer.gcode.script",
                            "params": { "script": script },
                            "id": rpc_id
                        });
                        let _ = ws.send_text(&msg.to_string());
                    }
                    MrCmd::Post(path) => {
                        let _ = http_request(&host, port, "POST", &path, Some(b""), 3000);
                    }
                    MrCmd::DeleteFile(rel) => {
                        let p = format!("/server/files/gcodes/{}", url_encode_path(&rel));
                        let _ = http_request(&host, port, "DELETE", &p, None, 3000);
                        files_dirty = true;
                    }
                    MrCmd::StartPrint(filename) => start_if_idle(&host, port, &filename),
                    MrCmd::StartUsbPrint(usb_path) => {
                        if !can_start_job(&host, port) {
                            continue;
                        }
                        // Copy from USB into internal gcodes so removing USB mid-print is safe!
                        let src = Path::new(&usb_path);
                        if let Some(fname) = src.file_name().and_then(|n| n.to_str()) {
                            let dest_name = format!("usb_{fname}");
                            let dest_path = paths.data_dir.join("gcodes").join(&dest_name);
                            if fs::copy(src, &dest_path).is_ok() {
                                start_if_idle(&host, port, &dest_name);
                                files_dirty = true;
                            }
                        }
                    }
                    MrCmd::RestartKlipper => {
                        let _ = http_request(&host, port, "POST", "/printer/restart", Some(b""), 3000);
                    }
                    MrCmd::RestartMoonraker => {
                        let _ = supervisor_ipc(
                            &paths.supervisor_sock,
                            &serde_json::json!({"cmd": "restart", "service": "moonraker"}),
                        );
                    }
                    MrCmd::RetryNow => {}
                }
            }

            // Read incoming WebSocket frames.
            match ws.recv_text() {
                Ok(Some(txt)) => {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&txt) {
                        if let Some(method) = val.get("method").and_then(|v| v.as_str()) {
                            match method {
                                "notify_status_update" => {
                                    if let Some(st) = val.get("params").and_then(|p| p.get(0)) {
                                        if let Ok(mut s) = snap.lock() {
                                            apply_klipper_status(&mut s, &mut tracker, st);
                                        }
                                    }
                                }
                                "notify_klippy_ready" => {
                                    tracker = PrintTracker::default();
                                    if let Ok(mut s) = snap.lock() {
                                        update_klippy_lifecycle(&mut s, "ready", "");
                                        push_log(&mut s, LogLevel::Info, LogSource::Klipper, "Klipper is ready");
                                    }
                                    // Re-subscribe after Klipper restart!
                                    rpc_id += 1;
                                    let _ = ws.send_text(&sub_req.to_string());
                                    files_dirty = true;
                                }
                                "notify_klippy_shutdown" => {
                                    let msg = http_get_json(&host, port, "/printer/info")
                                        .and_then(|v| v.get("result")?.get("state_message")?.as_str().map(|x| x.to_string()))
                                        .unwrap_or_else(|| "MCU shutdown".into());
                                    if let Ok(mut s) = snap.lock() {
                                        update_klippy_lifecycle(&mut s, "shutdown", &msg);
                                        push_log(&mut s, LogLevel::Error, LogSource::Klipper, format!("Shutdown: {msg}"));
                                    }
                                }
                                "notify_klippy_disconnected" => {
                                    if let Ok(mut s) = snap.lock() {
                                        s.state = PrinterState::Initializing;
                                        s.init_progress_pct = 45;
                                        s.init_stage = "Klipper restarting...".into();
                                    }
                                }
                                "notify_filelist_changed" => {
                                    files_dirty = true;
                                }
                                "notify_history_changed" => {
                                    history_dirty = true;
                                }
                                "notify_gcode_response" => {
                                    if let Some(line) = val.get("params").and_then(|p| p.get(0)).and_then(|v| v.as_str()) {
                                        if let Ok(mut s) = snap.lock() {
                                            let lvl = if line.starts_with("!!") {
                                                LogLevel::Error
                                            } else if line.starts_with("//") {
                                                LogLevel::Info
                                            } else {
                                                LogLevel::Info
                                            };
                                            push_log(&mut s, lvl, LogSource::Klipper, line);
                                            if line.contains("PID parameters:") || line.contains("Recommended shaper") {
                                                s.calibration.active_task = CalibrationTask::None;
                                                s.calibration.unsaved_changes = true;
                                            }
                                            if line.contains("Writing raw accelerometer data") {
                                                s.calibration.active_task = CalibrationTask::None;
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        } else if let Some(res) = val.get("result") {
                            if let Some(st) = res.get("status") {
                                if let Ok(mut s) = snap.lock() {
                                    apply_klipper_status(&mut s, &mut tracker, st);
                                }
                            }
                        }
                    }
                }
                Ok(None) => {}
                Err(()) => {
                    // WebSocket disconnected -> reconnect outer loop.
                    break;
                }
            }

            // Refresh files/history lazily when notified.
            if (files_dirty || history_dirty) && last_list_refresh.elapsed() >= Duration::from_secs(2) {
                last_list_refresh = Instant::now();
                if files_dirty {
                    files_dirty = false;
                    let fl = fetch_files_and_metadata(&host, port, &paths.data_dir.join("gcodes"), &mut thumb_cache);
                    if let Ok(mut s) = snap.lock() {
                        s.internal_files = fl;
                        hydrate_active_print_metadata(&mut s, &mut tracker);
                    }
                }
                if history_dirty {
                    history_dirty = false;
                    let hl = fetch_history(&host, port);
                    if let Ok(mut s) = snap.lock() {
                        s.history = hl;
                    }
                }
            }

            // Periodic WebSocket keepalive / Klipper info check every 15s.
            if last_ping.elapsed() >= Duration::from_secs(15) {
                last_ping = Instant::now();
                rpc_id += 1;
                let ping = serde_json::json!({"jsonrpc": "2.0", "method": "server.info", "id": rpc_id});
                if ws.send_text(&ping.to_string()).is_err() {
                    break;
                }
            }
        }
    }
}

fn update_klippy_lifecycle(snap: &mut PrinterSnapshot, state: &str, msg: &str) {
    match state {
        "ready" => {
            if matches!(
                snap.state,
                PrinterState::Initializing
                    | PrinterState::Disconnected
                    | PrinterState::Error
                    | PrinterState::EmergencyStop
            ) {
                snap.state = PrinterState::Ready;
            }
            snap.error_code.clear();
            snap.error_message.clear();
            snap.init_progress_pct = 100;
        }
        "startup" => {
            snap.state = PrinterState::Initializing;
            snap.init_progress_pct = 65;
            snap.init_stage = if msg.is_empty() {
                "Klipper initializing MCU...".into()
            } else {
                msg.to_string()
            };
        }
        "shutdown" => {
            if msg.contains("Command request") || msg.contains("M112") || msg.contains("Emergency") {
                snap.state = PrinterState::EmergencyStop;
                snap.error_code = "M112_ESTOP".into();
            } else {
                snap.state = PrinterState::Error;
                snap.error_code = "MCU_SHUTDOWN".into();
            }
            snap.error_message = msg.to_string();
        }
        "error" => {
            snap.state = PrinterState::Error;
            snap.error_code = "KLIPPER_ERROR".into();
            snap.error_message = msg.to_string();
        }
        _ => {}
    }
}
