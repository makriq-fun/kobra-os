/// Logical UI display specifications for Anycubic Kobra 2 Pro.
/// Physical panel: SLM4_3TFT480272_97_F_480x272 (4.3" 56x98mm ~124 PPI),
/// physically mounted vertically (portrait 272x480); on-device /dev/fb0 (480x272)
/// is driven via Slint SoftwareRenderer 90°/270° rotation.
pub const DISPLAY_WIDTH: u32 = 272;
pub const DISPLAY_HEIGHT: u32 = 480;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Ru,
    En,
}

impl Language {
    pub fn code(self) -> &'static str {
        match self {
            Language::Ru => "ru",
            Language::En => "en",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "en" | "english" => Language::En,
            _ => Language::Ru,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrinterState {
    Initializing,
    Ready,
    Heating,
    Printing,
    Paused,
    Complete,
    Cancelled,
    Error,
    EmergencyStop,
    Disconnected,
}

impl PrinterState {
    pub fn is_printing_or_paused(self) -> bool {
        matches!(self, PrinterState::Printing | PrinterState::Paused)
    }

    pub fn is_busy(self) -> bool {
        matches!(
            self,
            PrinterState::Initializing | PrinterState::Printing | PrinterState::Paused
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scenario {
    Init,
    Ready,
    Heating,
    Printing,
    Paused,
    Complete,
    Cancelled,
    Error,
    EmergencyStop,
    Disconnected,
}

impl Scenario {
    pub fn from_str_lossy(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "init" | "initializing" => Some(Self::Init),
            "ready" | "idle" => Some(Self::Ready),
            "heating" | "preheat" => Some(Self::Heating),
            "printing" | "print" => Some(Self::Printing),
            "paused" | "pause" => Some(Self::Paused),
            "complete" | "done" => Some(Self::Complete),
            "cancelled" | "canceled" => Some(Self::Cancelled),
            "error" | "fault" => Some(Self::Error),
            "estop" | "emergency" | "shutdown" => Some(Self::EmergencyStop),
            "disconnected" | "offline" => Some(Self::Disconnected),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Init => "init",
            Self::Ready => "ready",
            Self::Heating => "heating",
            Self::Printing => "printing",
            Self::Paused => "paused",
            Self::Complete => "complete",
            Self::Cancelled => "cancelled",
            Self::Error => "error",
            Self::EmergencyStop => "estop",
            Self::Disconnected => "disconnected",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageSource {
    Internal,
    Usb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbnailKind {
    Empty,
    Benchy,
    CalibrationCube,
    FanDuct,
    CableChain,
    Dragon,
    Gridfinity,
    SpoolHolder,
}

#[derive(Debug, Clone)]
pub struct GcodeFile {
    pub id: String,
    pub name: String,
    pub source: StorageSource,
    pub size_mb: f32,
    pub est_time_sec: u32,
    pub filament_g: f32,
    pub filament_m: f32,
    pub material: String,
    pub layer_height_mm: f32,
    pub total_layers: u32,
    pub nozzle_temp: u16,
    pub bed_temp: u16,
    pub modified: String,
    pub thumbnail: ThumbnailKind,
    pub preview: Option<crate::Preview>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobOutcome {
    Completed,
    Cancelled,
    Error,
}

#[derive(Debug, Clone)]
pub struct PrintHistoryEntry {
    pub filename: String,
    pub outcome: JobOutcome,
    pub duration_sec: u32,
    pub filament_g: f32,
    pub material: String,
    pub date_str: String,
    pub thumbnail: ThumbnailKind,
}

#[derive(Debug, Clone)]
pub struct MaterialProfile {
    pub name: String,
    pub nozzle_temp: u16,
    pub bed_temp: u16,
    pub fan_percent: u8,
    pub pressure_advance: f32,
}

#[derive(Debug, Clone)]
pub struct ThermalState {
    pub extruder_current: f32,
    pub extruder_target: f32,
    pub extruder_power: f32,
    pub bed_current: f32,
    pub bed_target: f32,
    pub bed_power: f32,
    pub extruder_history: Vec<f32>,
    pub bed_history: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct FanState {
    pub part_fan_percent: u8,
    pub hotend_fan_on: bool,
    pub board_fan_on: bool,
}

#[derive(Debug, Clone)]
pub struct MotionState {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub homed_x: bool,
    pub homed_y: bool,
    pub homed_z: bool,
    pub motors_enabled: bool,
}

#[derive(Debug, Clone)]
pub struct ActivePrintState {
    pub filename: String,
    pub thumbnail: ThumbnailKind,
    pub progress: f32, // 0.0 ..= 1.0
    pub current_layer: u32,
    pub total_layers: u32,
    pub elapsed_sec: u32,
    pub remaining_sec: u32,
    pub speed_factor: u16, // 50 ..= 200 %
    pub flow_factor: u16,  // 75 ..= 125 %
    pub material: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaperType {
    Zv,
    Mzv,
    Ei,
    TwoHumpEi,
    ThreeHumpEi,
}

impl ShaperType {
    pub const ALL: [ShaperType; 5] = [
        ShaperType::Zv,
        ShaperType::Mzv,
        ShaperType::Ei,
        ShaperType::TwoHumpEi,
        ShaperType::ThreeHumpEi,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ShaperType::Zv => "zv",
            ShaperType::Mzv => "mzv",
            ShaperType::Ei => "ei",
            ShaperType::TwoHumpEi => "2hump_ei",
            ShaperType::ThreeHumpEi => "3hump_ei",
        }
    }

    pub fn index(self) -> usize {
        match self {
            ShaperType::Zv => 0,
            ShaperType::Mzv => 1,
            ShaperType::Ei => 2,
            ShaperType::TwoHumpEi => 3,
            ShaperType::ThreeHumpEi => 4,
        }
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(ShaperType::Mzv)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalibrationTask {
    None,
    BedMesh { probed_points: u8, total_points: u8 },
    PidHotend { target: u16, progress_pct: u8 },
    PidBed { target: u16, progress_pct: u8 },
    InputShaperSweep { axis_x: bool, progress_pct: u8 },
}

#[derive(Debug, Clone)]
pub struct CalibrationState {
    pub mesh_loaded: bool,
    pub mesh_grid: [[f32; 5]; 5], // 5x5 LeviQ 2.0 probe grid (mm)
    pub z_offset_mm: f32,
    pub pressure_advance: f32,
    pub pa_smooth_time: f32,
    pub pid_hotend: (f32, f32, f32),
    pub pid_bed: (f32, f32, f32),
    pub shaper_x_type: ShaperType,
    pub shaper_x_freq: f32,
    pub shaper_y_type: ShaperType,
    pub shaper_y_freq: f32,
    pub shaper_stage: String,
    pub shaper_error: String,
    pub stealth_modes: Option<[bool; 4]>,
    pub unsaved_changes: bool,
    pub active_task: CalibrationTask,
}

impl CalibrationState {
    pub fn mesh_stats(&self) -> (f32, f32, f32) {
        let mut min_v = f32::MAX;
        let mut max_v = f32::MIN;
        for row in &self.mesh_grid {
            for &v in row {
                if v < min_v {
                    min_v = v;
                }
                if v > max_v {
                    max_v = v;
                }
            }
        }
        (min_v, max_v, max_v - min_v)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilamentAction {
    Idle,
    HeatingForLoad { target: u16 },
    Loading { progress_pct: u8 },
    HeatingForUnload { target: u16 },
    Unloading { progress_pct: u8 },
}

#[derive(Debug, Clone)]
pub struct WifiNetwork {
    pub ssid: String,
    pub rssi_pct: u8,
    pub secured: bool,
    pub connected: bool,
}

#[derive(Debug, Clone)]
pub struct NetworkState {
    pub wifi_enabled: bool,
    pub connected: bool,
    pub ssid: String,
    pub ip_address: String,
    pub rssi_pct: u8,
    pub mac_address: String,
    pub scanning: bool,
    pub networks: Vec<WifiNetwork>,
}

impl NetworkState {
    pub fn mainsail_url(&self) -> String {
        if self.connected && !self.ip_address.is_empty() {
            format!("http://{}/", self.ip_address)
        } else {
            "http://kobra.local/".to_string()
        }
    }
}

#[derive(Debug, Clone)]
pub struct HardwareCapabilities {
    /// Confirmed: Allwinner R528 PWM6 lcd0 backlight via dispdbg/disp ioctl.
    pub backlight_pwm: bool,
    /// Confirmed: Allwinner R528 PWM4 piezo buzzer (2.5 kHz); audio codec disabled.
    pub buzzer_pwm: bool,
    /// Board has LIS2DW12 on SPI0/SPI1, but live resonance test requires bridge/MCU driver.
    pub accelerometer_auto_shaper: bool,
    /// Per dsp_bridge KLIPPER_COMPAT.md: stock dsp0A.bin cannot hot-reset after M112 shutdown.
    pub mcu_hot_reset_supported: bool,
}

impl Default for HardwareCapabilities {
    fn default() -> Self {
        Self {
            backlight_pwm: true,
            buzzer_pwm: true,
            accelerometer_auto_shaper: false,
            mcu_hot_reset_supported: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DisplaySettings {
    pub brightness_pct: u8, // 10..=100
    pub screen_off_min: u8, // 0 = Never, 1, 5, 15, 30
    pub sound_enabled: bool,
    pub language: Language,
    pub screen_asleep: bool,
}

impl Default for DisplaySettings {
    fn default() -> Self {
        Self {
            brightness_pct: 85,
            screen_off_min: 15,
            sound_enabled: true,
            language: Language::Ru,
            screen_asleep: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SystemDiagnostics {
    pub board_model: String,
    pub klipper_version: String,
    pub moonraker_version: String,
    pub mainsail_version: String,
    pub dsp_bridge_version: String,
    pub nginx_version: String,
    pub ram_used_mib: f32,
    pub ram_total_mib: f32,
    pub cpu_load_pct: u8,
    pub soc_temp_c: f32,
    pub storage_used_gib: f32,
    pub storage_total_gib: f32,
    pub uptime_sec: u32,
    pub firmware_version: String,
    pub active_slot: String,
    pub fallback_slot: String,
    pub usb_update_available: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogSource {
    Klipper,
    Moonraker,
    System,
}

#[derive(Debug, Clone)]
pub struct LogEntry {
    pub timestamp: String,
    pub level: LogLevel,
    pub source: LogSource,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct GcodeMacro {
    pub name: String,
    pub description_ru: String,
    pub description_en: String,
    pub gcode: String,
}

#[derive(Debug, Clone)]
pub struct NotificationBanner {
    pub level: LogLevel,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuzzerEvent {
    Tap,
    Confirm,
    Complete,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct PrinterSnapshot {
    pub state: PrinterState,
    pub init_progress_pct: u8,
    pub init_stage: String,
    pub error_code: String,
    pub error_message: String,
    pub reconnect_countdown_sec: u8,
    pub thermal: ThermalState,
    pub fans: FanState,
    pub motion: MotionState,
    pub active_print: Option<ActivePrintState>,
    pub filament_action: FilamentAction,
    pub active_profile_index: usize,
    pub profiles: Vec<MaterialProfile>,
    pub calibration: CalibrationState,
    pub internal_files: Vec<GcodeFile>,
    pub usb_mounted: bool,
    pub usb_files: Vec<GcodeFile>,
    pub history: Vec<PrintHistoryEntry>,
    pub macros: Vec<GcodeMacro>,
    pub network: NetworkState,
    pub settings: DisplaySettings,
    pub capabilities: HardwareCapabilities,
    pub diagnostics: SystemDiagnostics,
    pub logs: Vec<LogEntry>,
    pub banner: Option<NotificationBanner>,
    pub last_buzzer_event: Option<BuzzerEvent>,
}

pub fn format_duration(sec: u32) -> String {
    let h = sec / 3600;
    let m = (sec % 3600) / 60;
    let s = sec % 60;
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

pub fn format_duration_hms(sec: u32) -> String {
    let h = sec / 3600;
    let m = (sec % 3600) / 60;
    let s = sec % 60;
    format!("{h:02}:{m:02}:{s:02}")
}
