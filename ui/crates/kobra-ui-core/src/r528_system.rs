//! Real Allwinner R528 OS & Hardware backend for Atelier (`R528SystemBackend`).
//!
//! Integrates:
//! - PWM6 LCD backlight via `/sys/kernel/debug/dispdbg` (`setbl 0..255`)
//! - PWM4 piezo buzzer via `/sys/class/pwm/pwmchip0/pwm4` (non-blocking worker thread)
//! - Wi-Fi via `wpa_cli` + `kobra-supervisor` IPC + IPv4/RSSI/MAC inspection
//! - USB flash drive browsing (`/mnt/exUDISK`) & safe eject via `kobra-supervisor`
//! - Real `/proc` + `/sys` + `statvfs` diagnostics
//! - Power-cut-safe atomic persistence (`<data>/config/atelier.json`)

use crate::backend::SystemBackend;
use crate::model::*;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct R528Paths {
    pub data_dir: PathBuf,
    pub supervisor_sock: PathBuf,
    pub wifi_ctrl_dir: PathBuf,
    pub usb_mount_dir: PathBuf,
}

impl Default for R528Paths {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("/mnt/UDISK/kobra-os/data"),
            supervisor_sock: PathBuf::from("/tmp/kobra-klipper/supervisor.sock"),
            wifi_ctrl_dir: PathBuf::from("/tmp/kobra-wifi"),
            usb_mount_dir: PathBuf::from("/mnt/exUDISK"),
        }
    }
}

#[derive(Clone)]
pub struct SharedSystemState {
    pub settings: DisplaySettings,
    pub network: NetworkState,
    pub usb_mounted: bool,
    pub usb_files: Vec<GcodeFile>,
    pub diagnostics: SystemDiagnostics,
    pub profiles: Vec<MaterialProfile>,
    pub active_profile_index: usize,
    pub capabilities: HardwareCapabilities,
    pub dsp_fault: Option<String>,
    pub logs: Vec<LogEntry>,
    pub banner: Option<NotificationBanner>,
}

enum WifiTask {
    Scan,
    Connect { ssid: String, password: String },
    Disconnect,
}

pub struct R528SystemBackend {
    paths: R528Paths,
    state: Arc<Mutex<SharedSystemState>>,
    buzzer_tx: Sender<BuzzerEvent>,
    wifi_tx: Sender<WifiTask>,
}

impl R528SystemBackend {
    pub fn new(paths: R528Paths) -> Self {
        let mut settings = DisplaySettings::default();
        let mut profiles = default_material_profiles();
        let mut active_profile_index = 0usize;

        // Load persisted settings from atomic atelier.json if present.
        let cfg_path = paths.data_dir.join("config/atelier.json");
        if let Ok(raw) = fs::read_to_string(&cfg_path) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(b) = v.get("brightness_pct").and_then(|x| x.as_u64()) {
                    settings.brightness_pct = (b as u8).clamp(10, 100);
                }
                if let Some(m) = v.get("screen_off_min").and_then(|x| x.as_u64()) {
                    settings.screen_off_min = m as u8;
                }
                if let Some(s) = v.get("sound_enabled").and_then(|x| x.as_bool()) {
                    settings.sound_enabled = s;
                }
                if let Some(l) = v.get("language").and_then(|x| x.as_str()) {
                    settings.language = Language::from_str_lossy(l);
                }
                if let Some(idx) = v.get("active_profile_index").and_then(|x| x.as_u64()) {
                    active_profile_index = idx as usize;
                }
                if let Some(arr) = v.get("profiles").and_then(|x| x.as_array()) {
                    let loaded: Vec<MaterialProfile> = arr
                        .iter()
                        .filter_map(|p| {
                            Some(MaterialProfile {
                                name: p.get("name")?.as_str()?.to_string(),
                                nozzle_temp: p.get("nozzle_temp")?.as_u64()? as u16,
                                bed_temp: p.get("bed_temp")?.as_u64()? as u16,
                                fan_percent: p.get("fan_percent")?.as_u64()? as u8,
                                pressure_advance: p.get("pressure_advance")?.as_f64()? as f32,
                            })
                        })
                        .collect();
                    if !loaded.is_empty() {
                        profiles = loaded;
                    }
                }
            }
        }
        if active_profile_index >= profiles.len() {
            active_profile_index = 0;
        }

        let backlight_hw = Path::new("/sys/kernel/debug/dispdbg/command").exists();
        let buzzer_hw = Path::new("/sys/class/pwm/pwmchip0").exists();

        if backlight_hw {
            apply_backlight_pwm6(settings.brightness_pct);
        }

        let shared = Arc::new(Mutex::new(SharedSystemState {
            settings,
            network: NetworkState {
                wifi_enabled: true,
                connected: false,
                ssid: String::new(),
                ip_address: String::new(),
                rssi_pct: 0,
                mac_address: read_wlan_mac(),
                scanning: false,
                networks: Vec::new(),
            },
            usb_mounted: false,
            usb_files: Vec::new(),
            diagnostics: SystemDiagnostics {
                board_model: "Trigorilla Spe A V1.0.0 (R528)".into(),
                klipper_version: "v0.14.0".into(),
                moonraker_version: "v0.11.0".into(),
                mainsail_version: "v2.19.0".into(),
                dsp_bridge_version: "0.3.0".into(),
                nginx_version: "1.22.1".into(),
                ram_used_mib: 0.0,
                ram_total_mib: 109.0,
                cpu_load_pct: 0,
                soc_temp_c: 0.0,
                storage_used_gib: 0.0,
                storage_total_gib: 6.5,
                uptime_sec: 0,
                firmware_version: "1.0.0".into(),
                active_slot: "a".into(),
                fallback_slot: String::new(),
                usb_update_available: false,
            },
            profiles,
            active_profile_index,
            capabilities: HardwareCapabilities {
                backlight_pwm: backlight_hw,
                buzzer_pwm: buzzer_hw,
                accelerometer_auto_shaper: true,
                mcu_hot_reset_supported: false,
            },
            dsp_fault: None,
            logs: Vec::new(),
            banner: None,
        }));

        // Dedicated non-blocking PWM4 piezo buzzer thread.
        let (buzzer_tx, buzzer_rx) = mpsc::channel::<BuzzerEvent>();
        if buzzer_hw {
            thread::spawn(move || buzzer_worker(buzzer_rx));
        }

        // Dedicated Wi-Fi worker thread (scan/connect/disconnect never blocks UI).
        let (wifi_tx, wifi_rx) = mpsc::channel::<WifiTask>();
        {
            let st = shared.clone();
            let p = paths.clone();
            thread::spawn(move || wifi_worker(wifi_rx, st, p));
        }

        // Periodic OS telemetry + supervisor/USB/Wi-Fi polling thread (every 2.5s).
        {
            let st = shared.clone();
            let p = paths.clone();
            thread::spawn(move || telemetry_worker(st, p));
        }

        Self {
            paths,
            state: shared,
            buzzer_tx,
            wifi_tx,
        }
    }

    pub fn shared_state(&self) -> Arc<Mutex<SharedSystemState>> {
        self.state.clone()
    }

    pub fn save_settings_and_profiles(&self) {
        let (settings, profiles, active_idx) = {
            let st = self.state.lock().unwrap();
            (
                st.settings.clone(),
                st.profiles.clone(),
                st.active_profile_index,
            )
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
            let _ = atomic_write(&cfg_path, &pretty);
        }
    }

    pub fn restart_service(&self, name: &str) {
        let _ = supervisor_ipc(
            &self.paths.supervisor_sock,
            &serde_json::json!({"cmd": "restart", "service": name}),
        );
    }

    pub fn clear_banner(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.banner = None;
        }
    }

    pub fn clear_logs(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.logs.clear();
        }
    }
}

impl SystemBackend for R528SystemBackend {
    fn set_brightness(&mut self, percent: u8) {
        let pct = percent.clamp(10, 100);
        {
            let mut st = self.state.lock().unwrap();
            st.settings.brightness_pct = pct;
            if !st.settings.screen_asleep && st.capabilities.backlight_pwm {
                apply_backlight_pwm6(pct);
            }
        }
        self.save_settings_and_profiles();
    }

    fn set_screen_off_minutes(&mut self, minutes: u8) {
        {
            let mut st = self.state.lock().unwrap();
            st.settings.screen_off_min = minutes;
        }
        self.save_settings_and_profiles();
    }

    fn set_screen_asleep(&mut self, asleep: bool) {
        let (hw, pct) = {
            let mut st = self.state.lock().unwrap();
            st.settings.screen_asleep = asleep;
            (st.capabilities.backlight_pwm, st.settings.brightness_pct)
        };
        if hw {
            if asleep {
                apply_backlight_raw(0);
            } else {
                apply_backlight_pwm6(pct);
            }
        }
    }

    fn set_sound_enabled(&mut self, enabled: bool) {
        {
            let mut st = self.state.lock().unwrap();
            if st.capabilities.buzzer_pwm {
                st.settings.sound_enabled = enabled;
            }
        }
        self.save_settings_and_profiles();
    }

    fn set_language(&mut self, lang: Language) {
        {
            let mut st = self.state.lock().unwrap();
            st.settings.language = lang;
        }
        self.save_settings_and_profiles();
    }

    fn trigger_buzzer(&mut self, event: BuzzerEvent) {
        let should_beep = {
            let st = self.state.lock().unwrap();
            st.capabilities.buzzer_pwm && st.settings.sound_enabled
        };
        if should_beep {
            let _ = self.buzzer_tx.send(event);
        }
    }

    fn toggle_wifi(&mut self, enabled: bool) {
        let cmd = if enabled { "wifi_enable" } else { "wifi_disable" };
        let _ = supervisor_ipc(&self.paths.supervisor_sock, &serde_json::json!({"cmd": cmd}));
        if let Ok(mut st) = self.state.lock() {
            st.network.wifi_enabled = enabled;
            if !enabled {
                st.network.connected = false;
                st.network.ip_address.clear();
            }
        }
    }

    fn scan_wifi(&mut self) {
        if let Ok(mut st) = self.state.lock() {
            if !st.network.wifi_enabled {
                return;
            }
            st.network.scanning = true;
        }
        let _ = self.wifi_tx.send(WifiTask::Scan);
    }

    fn connect_wifi(&mut self, ssid: &str, password: &str) {
        let _ = self.wifi_tx.send(WifiTask::Connect {
            ssid: ssid.to_string(),
            password: password.to_string(),
        });
    }

    fn disconnect_wifi(&mut self) {
        let _ = self.wifi_tx.send(WifiTask::Disconnect);
    }

    fn toggle_usb_mounted(&mut self) {
        // Real hardware USB is managed by hotplug/supervisor.
    }

    fn eject_usb(&mut self) {
        let ok = supervisor_ipc(
            &self.paths.supervisor_sock,
            &serde_json::json!({"cmd": "usb_eject"}),
        )
        .and_then(|v| v.get("ok").and_then(|b| b.as_bool()))
        .unwrap_or(false);
        if let Ok(mut st) = self.state.lock() {
            if ok {
                st.usb_mounted = false;
                st.usb_files.clear();
                st.diagnostics.usb_update_available = false;
                let ru = st.settings.language == Language::Ru;
                st.banner = Some(NotificationBanner {
                    level: LogLevel::Info,
                    title: if ru { "USB извлечён".into() } else { "USB Ejected".into() },
                    detail: "/mnt/exUDISK".into(),
                });
            }
        }
    }

    fn set_capabilities(&mut self, caps: HardwareCapabilities) {
        if let Ok(mut st) = self.state.lock() {
            st.capabilities = caps;
        }
    }

    fn reboot_soc(&mut self) {
        let sent = supervisor_ipc(
            &self.paths.supervisor_sock,
            &serde_json::json!({"cmd": "reboot"}),
        );
        if sent.is_none() {
            let _ = Command::new("/bin/sync").status();
            let _ = Command::new("/sbin/reboot").spawn();
        }
    }

    fn trigger_usb_update(&mut self) {
        let res = supervisor_ipc(
            &self.paths.supervisor_sock,
            &serde_json::json!({"cmd": "update"}),
        );
        if let Ok(mut st) = self.state.lock() {
            let ru = st.settings.language == Language::Ru;
            if res.as_ref().and_then(|v| v.get("ok")?.as_bool()).unwrap_or(false) {
                st.banner = Some(NotificationBanner {
                    level: LogLevel::Info,
                    title: if ru { "Обновление прошивки...".into() } else { "Updating firmware...".into() },
                    detail: if ru { "Не выключайте питание".into() } else { "Do not power off".into() },
                });
            } else {
                st.banner = Some(NotificationBanner {
                    level: LogLevel::Error,
                    title: if ru { "Пакет обновления не найден".into() } else { "Update package not found".into() },
                    detail: "kobra-fw-update.tar.gz".into(),
                });
            }
        }
    }

    fn rollback_slot(&mut self) {
        let _ = supervisor_ipc(
            &self.paths.supervisor_sock,
            &serde_json::json!({"cmd": "rollback"}),
        );
    }

    fn switch_to_stock(&mut self) {
        let _ = supervisor_ipc(
            &self.paths.supervisor_sock,
            &serde_json::json!({"cmd": "switch_stock"}),
        );
    }
}

pub fn default_material_profiles() -> Vec<MaterialProfile> {
    vec![
        MaterialProfile {
            name: "PLA".into(),
            nozzle_temp: 205,
            bed_temp: 60,
            fan_percent: 100,
            pressure_advance: 0.020,
        },
        MaterialProfile {
            name: "PETG".into(),
            nozzle_temp: 240,
            bed_temp: 80,
            fan_percent: 35,
            pressure_advance: 0.028,
        },
        MaterialProfile {
            name: "TPU".into(),
            nozzle_temp: 220,
            bed_temp: 50,
            fan_percent: 50,
            pressure_advance: 0.010,
        },
        MaterialProfile {
            name: "ABS".into(),
            nozzle_temp: 250,
            bed_temp: 100,
            fan_percent: 20,
            pressure_advance: 0.025,
        },
    ]
}

fn atomic_write(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = File::create(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    if let Some(parent) = path.parent() {
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

fn apply_backlight_pwm6(percent: u8) {
    // Map 10..=100% smoothly onto 20..=255 PWM6 duty.
    let val = if percent == 0 {
        0u16
    } else {
        (15 + (percent as u16 * 240) / 100).min(255)
    };
    apply_backlight_raw(val as u8);
}

fn apply_backlight_raw(val: u8) {
    let dir = Path::new("/sys/kernel/debug/dispdbg");
    if !dir.is_dir() {
        return;
    }
    let _ = fs::write(dir.join("command"), "setbl\n");
    let _ = fs::write(dir.join("name"), "lcd0\n");
    let _ = fs::write(dir.join("param"), format!("{val}\n"));
    let _ = fs::write(dir.join("start"), "1\n");
}

fn buzzer_worker(rx: Receiver<BuzzerEvent>) {
    let pwm_dir = Path::new("/sys/class/pwm/pwmchip0/pwm4");
    if !pwm_dir.is_dir() {
        let _ = fs::write("/sys/class/pwm/pwmchip0/export", "4\n");
        thread::sleep(Duration::from_millis(20));
    }
    let _ = fs::write(pwm_dir.join("period"), "400000\n");
    let _ = fs::write(pwm_dir.join("duty_cycle"), "200000\n");
    let _ = fs::write(pwm_dir.join("polarity"), "inversed\n");
    let _ = fs::write(pwm_dir.join("enable"), "0\n");

    let pulse = |on_ms: u64, off_ms: u64| {
        let _ = fs::write(pwm_dir.join("enable"), "1\n");
        thread::sleep(Duration::from_millis(on_ms));
        let _ = fs::write(pwm_dir.join("enable"), "0\n");
        if off_ms > 0 {
            thread::sleep(Duration::from_millis(off_ms));
        }
    };

    while let Ok(ev) = rx.recv() {
        // Coalesce bursty tap events so rapid taps never queue up.
        let mut latest = ev;
        while let Ok(next) = rx.try_recv() {
            latest = next;
        }
        match latest {
            BuzzerEvent::Tap => pulse(12, 0),
            BuzzerEvent::Confirm => pulse(32, 0),
            BuzzerEvent::Complete => {
                pulse(75, 55);
                pulse(75, 55);
                pulse(140, 0);
            }
            BuzzerEvent::Warning => {
                pulse(65, 55);
                pulse(65, 0);
            }
            BuzzerEvent::Error => pulse(210, 0),
        }
    }
}

pub fn supervisor_ipc(sock_path: &Path, req: &serde_json::Value) -> Option<serde_json::Value> {
    let mut stream = UnixStream::connect(sock_path).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let line = format!("{req}\n");
    stream.write_all(line.as_bytes()).ok()?;
    let mut reader = BufReader::new(stream);
    let mut resp = String::new();
    reader.read_line(&mut resp).ok()?;
    serde_json::from_str(resp.trim()).ok()
}

fn wpa_cli(ctrl_dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("/usr/sbin/wpa_cli")
        .arg("-p")
        .arg(ctrl_dir)
        .arg("-i")
        .arg("wlan0")
        .args(args)
        .output()
        .ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        None
    }
}

fn dbm_to_rssi_pct(dbm: i32) -> u8 {
    if dbm >= -50 {
        100
    } else if dbm <= -100 {
        5
    } else {
        ((dbm + 100) * 2).clamp(5, 100) as u8
    }
}

fn connect_wifi(paths: &R528Paths, ssid: &str, password: &str) -> bool {
    let cli = |args: &[&str]| wpa_cli(&paths.wifi_ctrl_dir, args);
    let ok = |args: &[&str]| cli(args).is_some_and(|reply| reply.trim() == "OK");
    let current_id = cli(&["status"]).and_then(|status| {
        status.lines().find_map(|line| line.strip_prefix("id=").map(str::to_owned))
    });
    let Some(id) = cli(&["add_network"])
        .and_then(|reply| reply.trim().parse::<u32>().ok())
        .map(|id| id.to_string())
    else {
        return false;
    };
    let hex_ssid: String = ssid.as_bytes().iter().map(|byte| format!("{byte:02x}")).collect();
    let configured = ok(&["set_network", &id, "ssid", &hex_ssid])
        && if password.is_empty() {
            ok(&["set_network", &id, "key_mgmt", "NONE"])
        } else {
            let quoted = format!("\"{}\"", password.replace('"', "\\\""));
            ok(&["set_network", &id, "psk", &quoted])
        };
    if configured && ok(&["select_network", &id]) {
        let expected_id = format!("id={id}");
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            let connected = cli(&["status"]).is_some_and(|status| {
                status.lines().any(|line| line == "wpa_state=COMPLETED")
                    && status.lines().any(|line| line == expected_id)
            });
            if connected {
                let config_dir = paths.data_dir.join("config");
                return ok(&["save_config"])
                    && File::open(config_dir.join("wpa_supplicant.conf"))
                        .and_then(|file| file.sync_all())
                        .is_ok()
                    && File::open(config_dir).and_then(|dir| dir.sync_all()).is_ok();
            }
            thread::sleep(Duration::from_millis(400));
        }
    }

    cli(&["remove_network", &id]);
    if let Some(previous_id) = current_id {
        cli(&["select_network", &previous_id]);
    } else {
        cli(&["enable_network", "all"]);
    }
    false
}

fn wifi_worker(rx: Receiver<WifiTask>, state: Arc<Mutex<SharedSystemState>>, paths: R528Paths) {
    while let Ok(task) = rx.recv() {
        match task {
            WifiTask::Scan => {
                let _ = wpa_cli(&paths.wifi_ctrl_dir, &["scan"]);
                thread::sleep(Duration::from_millis(2200));
                let cur_ssid = state
                    .lock()
                    .ok()
                    .map(|s| s.network.ssid.clone())
                    .unwrap_or_default();
                let mut nets: Vec<WifiNetwork> = Vec::new();
                if let Some(raw) = wpa_cli(&paths.wifi_ctrl_dir, &["scan_results"]) {
                    for line in raw.lines().skip(1) {
                        let cols: Vec<&str> = line.split('\t').collect();
                        if cols.len() < 5 {
                            continue;
                        }
                        let ssid = cols[4].trim();
                        if ssid.is_empty() || ssid.starts_with("\\x00") {
                            continue;
                        }
                        let dbm = cols[2].trim().parse::<i32>().unwrap_or(-80);
                        let pct = dbm_to_rssi_pct(dbm);
                        let flags = cols[3];
                        let secured = flags.contains("WPA") || flags.contains("WEP");
                        let connected = !cur_ssid.is_empty() && ssid == cur_ssid;
                        if let Some(existing) = nets.iter_mut().find(|n| n.ssid == ssid) {
                            if pct > existing.rssi_pct {
                                existing.rssi_pct = pct;
                            }
                            existing.connected |= connected;
                        } else {
                            nets.push(WifiNetwork {
                                ssid: ssid.to_string(),
                                rssi_pct: pct,
                                secured,
                                connected,
                            });
                        }
                    }
                }
                nets.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.rssi_pct.cmp(&a.rssi_pct)));
                if let Ok(mut st) = state.lock() {
                    st.network.scanning = false;
                    st.network.networks = nets;
                }
            }
            WifiTask::Connect { ssid, password } => {
                let ok = connect_wifi(&paths, &ssid, &password);
                if let Ok(mut st) = state.lock() {
                    let ru = st.settings.language == Language::Ru;
                    st.banner = Some(NotificationBanner {
                        level: if ok { LogLevel::Info } else { LogLevel::Error },
                        title: if ok {
                            if ru { "Сеть Wi-Fi сохранена".into() } else { "Wi-Fi network saved".into() }
                        } else if ru {
                            "Ошибка wpa_cli".into()
                        } else {
                            "Wi-Fi error".into()
                        },
                        detail: ssid,
                    });
                }
            }
            WifiTask::Disconnect => {
                let _ = wpa_cli(&paths.wifi_ctrl_dir, &["disconnect"]);
                if let Ok(mut st) = state.lock() {
                    st.network.connected = false;
                    st.network.ip_address.clear();
                    for n in &mut st.network.networks {
                        n.connected = false;
                    }
                }
            }
        }
    }
}

fn read_wlan_mac() -> String {
    fs::read_to_string("/sys/class/net/wlan0/address")
        .map(|s| s.trim().to_ascii_uppercase())
        .unwrap_or_else(|_| "00:00:00:00:00:00".into())
}

fn read_wlan_ip() -> String {
    // Parse busybox `ifconfig wlan0` output ("inet addr:192.168.1.50").
    if let Ok(out) = Command::new("/sbin/ifconfig").arg("wlan0").output() {
        let s = String::from_utf8_lossy(&out.stdout);
        for tok in s.split_whitespace() {
            if let Some(ip) = tok.strip_prefix("addr:") {
                if ip.contains('.') && ip != "0.0.0.0" {
                    return ip.to_string();
                }
            }
        }
    }
    String::new()
}

fn read_wlan_rssi_pct() -> u8 {
    if let Ok(raw) = fs::read_to_string("/proc/net/wireless") {
        for line in raw.lines() {
            if line.contains("wlan0:") {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if let Some(lvl) = parts.get(3) {
                    let v = lvl.trim_end_matches('.').parse::<i32>().unwrap_or(-70);
                    return if v <= 0 {
                        dbm_to_rssi_pct(v)
                    } else {
                        (v.min(100)) as u8
                    };
                }
            }
        }
    }
    75
}

fn read_cpu_ticks() -> Option<(u64, u64)> {
    let raw = fs::read_to_string("/proc/stat").ok()?;
    let line = raw.lines().next()?;
    let nums: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|s| s.parse().ok())
        .collect();
    if nums.len() < 4 {
        return None;
    }
    let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
    let total: u64 = nums.iter().sum();
    Some((total.saturating_sub(idle), total))
}

fn read_mem_mib() -> (f32, f32) {
    let mut total_kb = 111_532u64;
    let mut avail_kb = 30_000u64;
    if let Ok(raw) = fs::read_to_string("/proc/meminfo") {
        for line in raw.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                total_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(total_kb);
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                avail_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(avail_kb);
            }
        }
    }
    let used_kb = total_kb.saturating_sub(avail_kb);
    (used_kb as f32 / 1024.0, total_kb as f32 / 1024.0)
}

fn read_soc_temp_c() -> f32 {
    fs::read_to_string("/sys/class/thermal/thermal_zone0/temp")
        .ok()
        .and_then(|s| s.trim().parse::<f32>().ok())
        .map(|milli| if milli > 200.0 { milli / 1000.0 } else { milli })
        .unwrap_or(0.0)
}

fn read_uptime_sec() -> u32 {
    fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split('.').next()?.parse().ok())
        .unwrap_or(0)
}

fn read_storage_gib(path: &Path) -> (f32, f32) {
    let c_path = match std::ffi::CString::new(path.to_string_lossy().as_bytes()) {
        Ok(c) => c,
        Err(_) => return (0.0, 6.5),
    };
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c_path.as_ptr(), &mut st) == 0 {
            let frsize = st.f_frsize as f64;
            let total = (st.f_blocks as f64 * frsize) / (1024.0 * 1024.0 * 1024.0);
            let avail = (st.f_bavail as f64 * frsize) / (1024.0 * 1024.0 * 1024.0);
            let used = (total - avail).max(0.0);
            return (used as f32, total as f32);
        }
    }
    (0.0, 6.5)
}

type UsbPreviews = std::collections::HashMap<(PathBuf, u64, std::time::SystemTime), crate::Preview>;

pub(crate) fn scan_usb_gcodes(root: &Path, cache: &mut UsbPreviews) -> Vec<GcodeFile> {
    let mut previous = std::mem::take(cache);
    let mut files = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    if let Ok(entries) = fs::read_dir(root) {
        for e in entries.flatten() {
            if e.path().is_dir() && !e.file_name().to_string_lossy().starts_with('.') {
                dirs.push(e.path());
            }
        }
    }
    'scan: for d in dirs {
        let Ok(entries) = fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            let ext = p
                .extension()
                .and_then(|x| x.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if !matches!(ext.as_str(), "gcode" | "gco" | "g") {
                continue;
            }
            let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let Ok(meta) = e.metadata() else { continue };
            let size_mb = meta.len() as f32 / (1024.0 * 1024.0);
            let preview = if let Ok(time) = meta.modified() {
                let key = (p.clone(), meta.len(), time);
                let image = previous.remove(&key).unwrap_or_else(|| crate::preview::schedule(p.clone()));
                cache.insert(key, image.clone());
                image
            } else {
                crate::preview::schedule(p.clone())
            };
            files.push(GcodeFile {
                id: format!("usb:{}", p.to_string_lossy()),
                name: name.clone(),
                source: StorageSource::Usb,
                size_mb,
                est_time_sec: 0,
                filament_g: 0.0,
                filament_m: 0.0,
                // Filled from the G-code by the preview worker (`filament_type`).
                material: String::new(),
                layer_height_mm: 0.20,
                total_layers: 0,
                nozzle_temp: 0,
                bed_temp: 0,
                modified: "USB".into(),
                thumbnail: ThumbnailKind::Empty,
                preview: Some(preview),
            });
            if files.len() >= 64 {
                break 'scan;
            }
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
}

fn telemetry_worker(state: Arc<Mutex<SharedSystemState>>, paths: R528Paths) {
    let mut prev_cpu = read_cpu_ticks();
    let mut previews = UsbPreviews::new();
    let mut last_usb_scan = Instant::now() - Duration::from_secs(30);

    loop {
        let (ram_used, ram_total) = read_mem_mib();
        let soc_temp = read_soc_temp_c();
        let uptime = read_uptime_sec();
        let (disk_used, disk_total) = read_storage_gib(&paths.data_dir);

        let cpu_pct = if let (Some((b1, t1)), Some((b2, t2))) = (prev_cpu, read_cpu_ticks()) {
            prev_cpu = Some((b2, t2));
            let dt = t2.saturating_sub(t1);
            let db = b2.saturating_sub(b1);
            if dt > 0 {
                ((db * 100) / dt).min(100) as u8
            } else {
                0
            }
        } else {
            prev_cpu = read_cpu_ticks();
            0
        };

        // Query kobra-supervisor IPC for slot/version/USB/WiFi/DSP fault state.
        let sup = supervisor_ipc(&paths.supervisor_sock, &serde_json::json!({"cmd": "status"}));

        // Query live Wi-Fi status.
        let mut ssid = String::new();
        let mut connected = false;
        if let Some(status_raw) = wpa_cli(&paths.wifi_ctrl_dir, &["status"]) {
            let mut wpa_completed = false;
            for line in status_raw.lines() {
                if let Some(v) = line.strip_prefix("ssid=") {
                    ssid = v.trim().to_string();
                } else if line.trim() == "wpa_state=COMPLETED" {
                    wpa_completed = true;
                }
            }
            connected = wpa_completed;
        }
        let ip = if connected { read_wlan_ip() } else { String::new() };
        let rssi = if connected { read_wlan_rssi_pct() } else { 0 };
        let mac = read_wlan_mac();

        let usb_mounted = sup
            .as_ref()
            .and_then(|v| v.get("usb_mounted")?.as_bool())
            .unwrap_or_else(|| paths.usb_mount_dir.is_dir());
        let usb_update_avail = sup
            .as_ref()
            .and_then(|v| v.get("usb_update_package"))
            .map(|v| !v.is_null())
            .unwrap_or(false);

        let mut new_usb_files = None;
        if !usb_mounted {
            previews.clear();
        } else if last_usb_scan.elapsed() >= Duration::from_secs(6) {
            last_usb_scan = Instant::now();
            new_usb_files = Some(scan_usb_gcodes(&paths.usb_mount_dir, &mut previews));
        }

        if let Ok(mut st) = state.lock() {
            st.diagnostics.ram_used_mib = ram_used;
            st.diagnostics.ram_total_mib = ram_total;
            st.diagnostics.cpu_load_pct = cpu_pct;
            st.diagnostics.soc_temp_c = soc_temp;
            st.diagnostics.storage_used_gib = disk_used;
            st.diagnostics.storage_total_gib = disk_total;
            st.diagnostics.uptime_sec = uptime;

            if let Some(ref s) = sup {
                if let Some(slot) = s.get("slot").and_then(|v| v.as_str()) {
                    st.diagnostics.active_slot = slot.to_string();
                }
                if let Some(fb) = s.get("fallback_slot").and_then(|v| v.as_str()) {
                    st.diagnostics.fallback_slot = fb.to_string();
                }
                if let Some(ver) = s.get("version").and_then(|v| v.get("version")).and_then(|v| v.as_str()) {
                    st.diagnostics.firmware_version = ver.to_string();
                }
                if let Some(we) = s.get("wifi_enabled").and_then(|v| v.as_bool()) {
                    st.network.wifi_enabled = we;
                }
                st.dsp_fault = s
                    .get("dsp_fault")
                    .and_then(|v| v.as_str())
                    .map(|x| x.to_string());
            }

            st.diagnostics.usb_update_available = usb_update_avail;
            st.network.connected = connected && !ip.is_empty();
            st.network.ssid = ssid.clone();
            st.network.ip_address = ip;
            st.network.rssi_pct = rssi;
            if !mac.is_empty() {
                st.network.mac_address = mac;
            }
            let is_conn = st.network.connected;
            for n in &mut st.network.networks {
                n.connected = is_conn && n.ssid == ssid;
            }

            st.usb_mounted = usb_mounted;
            if !usb_mounted {
                st.usb_files.clear();
            } else if let Some(files) = new_usb_files {
                st.usb_files = files;
            }
        }

        thread::sleep(Duration::from_millis(2500));
    }
}
