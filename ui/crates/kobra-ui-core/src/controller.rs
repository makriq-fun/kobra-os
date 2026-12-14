use crate::backend::{PrinterBackend, SystemBackend};
use crate::model::*;
use crate::moonraker::MoonrakerBackend;
use crate::r528_system::{R528Paths, R528SystemBackend};
use crate::simulator::SimulatedBackend;
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

/// Common CLI options supported by Atelier (both desktop simulator and R528 device).
#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub device_mode: bool,
    pub moonraker_url: Option<String>,
    pub supervisor_sock: PathBuf,
    pub data_dir: PathBuf,
    pub wifi_ctrl_dir: PathBuf,
    pub fb_device: PathBuf,
    pub touch_device: PathBuf,
    pub scenario: Scenario,
    pub language: Language,
    pub usb_mounted: bool,
    pub usb_dir: Option<PathBuf>,
    pub accel_supported: bool,
    pub buzzer_supported: bool,
    pub screenshot_out: Option<PathBuf>,
    pub screen: Option<String>,
    pub subtab: Option<String>,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            device_mode: false,
            moonraker_url: None,
            supervisor_sock: PathBuf::from("/tmp/kobra-klipper/supervisor.sock"),
            data_dir: PathBuf::from("/mnt/UDISK/kobra-os/data"),
            wifi_ctrl_dir: PathBuf::from("/tmp/kobra-wifi"),
            fb_device: PathBuf::from("/dev/fb0"),
            touch_device: PathBuf::from("/dev/input/event0"),
            scenario: Scenario::Ready,
            language: Language::Ru,
            usb_mounted: true,
            usb_dir: None,
            accel_supported: true,
            buzzer_supported: true,
            screenshot_out: None,
            screen: None,
            subtab: None,
        }
    }
}

impl LaunchOptions {
    pub fn parse_args() -> Self {
        let mut opts = Self::default();
        let args: Vec<String> = std::env::args().collect();
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--device" => {
                    opts.device_mode = true;
                    if opts.moonraker_url.is_none() {
                        opts.moonraker_url = Some("http://127.0.0.1:7125".into());
                    }
                    i += 1;
                }
                "--moonraker" if i + 1 < args.len() => {
                    opts.moonraker_url = Some(args[i + 1].clone());
                    i += 2;
                }
                "--supervisor" if i + 1 < args.len() => {
                    opts.supervisor_sock = PathBuf::from(&args[i + 1]);
                    i += 2;
                }
                "--data" if i + 1 < args.len() => {
                    opts.data_dir = PathBuf::from(&args[i + 1]);
                    i += 2;
                }
                "--wifi-ctrl" if i + 1 < args.len() => {
                    opts.wifi_ctrl_dir = PathBuf::from(&args[i + 1]);
                    i += 2;
                }
                "--fb" if i + 1 < args.len() => {
                    opts.fb_device = PathBuf::from(&args[i + 1]);
                    i += 2;
                }
                "--touch" if i + 1 < args.len() => {
                    opts.touch_device = PathBuf::from(&args[i + 1]);
                    i += 2;
                }
                "--scenario" if i + 1 < args.len() => {
                    if let Some(s) = Scenario::from_str_lossy(&args[i + 1]) {
                        opts.scenario = s;
                    }
                    i += 2;
                }
                "--lang" if i + 1 < args.len() => {
                    opts.language = Language::from_str_lossy(&args[i + 1]);
                    i += 2;
                }
                "--usb-dir" if i + 1 < args.len() => {
                    opts.usb_dir = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                }
                "--usb" if i + 1 < args.len() => {
                    opts.usb_mounted = matches!(args[i + 1].as_str(), "on" | "1" | "true");
                    i += 2;
                }
                "--accel" if i + 1 < args.len() => {
                    opts.accel_supported = matches!(args[i + 1].as_str(), "on" | "1" | "true");
                    i += 2;
                }
                "--buzzer" if i + 1 < args.len() => {
                    opts.buzzer_supported = matches!(args[i + 1].as_str(), "on" | "1" | "true");
                    i += 2;
                }
                "--screenshot" if i + 1 < args.len() => {
                    opts.screenshot_out = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                }
                "--screen" if i + 1 < args.len() => {
                    opts.screen = Some(args[i + 1].clone());
                    i += 2;
                }
                "--subtab" if i + 1 < args.len() => {
                    opts.subtab = Some(args[i + 1].clone());
                    i += 2;
                }
                "-h" | "--help" => {
                    println!(
                        "Kobra 2 Pro Touch UI — Atelier Dark (272x480 Portrait)\n\
                         Options:\n\
                         \x20 --device                      Run on physical /dev/fb0 + /dev/input/event0\n\
                         \x20 --moonraker <url>             Connect to real Moonraker (e.g. http://127.0.0.1:7125)\n\
                         \x20 --supervisor <sock>           Path to kobra-supervisor IPC socket\n\
                         \x20 --data <dir>                  Persistent user data directory\n\
                         \x20 --wifi-ctrl <dir>             wpa_supplicant ctrl_interface directory\n\
                         \x20 --scenario <init|ready|heating|printing|paused|complete|cancelled|error|estop|disconnected>\n\
                         \x20 --lang <ru|en> --usb <on|off> --accel <on|off> --buzzer <on|off>\n\
                         \x20 --usb-dir <dir>               Browse local G-code as simulated USB storage\n\
                         \x20 --screen <name> [--subtab <name>] --screenshot <out.png>"
                    );
                    std::process::exit(0);
                }
                _ => i += 1,
            }
        }
        opts
    }

    pub fn is_simulator(&self) -> bool {
        !self.device_mode && self.moonraker_url.is_none()
    }
}

enum ControllerBackend {
    Simulated(SimulatedBackend),
    Hardware {
        printer: MoonrakerBackend,
        system: R528SystemBackend,
    },
}

/// Shared application controller wrapping `PrinterBackend` + `SystemBackend`.
pub struct AppController {
    backend: ControllerBackend,
    idle_sec: f32,
}

impl AppController {
    pub fn new(opts: &LaunchOptions) -> Self {
        if let Some(ref url) = opts.moonraker_url {
            // Previews survive restarts; the simulator keeps them in RAM only.
            crate::preview::set_cache_dir(opts.data_dir.join("cache/previews"));
            let paths = R528Paths {
                data_dir: opts.data_dir.clone(),
                supervisor_sock: opts.supervisor_sock.clone(),
                wifi_ctrl_dir: opts.wifi_ctrl_dir.clone(),
                usb_mount_dir: PathBuf::from("/mnt/exUDISK"),
            };
            let system = R528SystemBackend::new(paths.clone());
            let printer = MoonrakerBackend::new(url.clone(), system.shared_state(), paths);
            Self {
                backend: ControllerBackend::Hardware { printer, system },
                idle_sec: 0.0,
            }
        } else {
            Self::new_simulated(opts)
        }
    }

    pub fn new_simulated(opts: &LaunchOptions) -> Self {
        let mut sim = SimulatedBackend::new();
        sim.set_language(opts.language);
        if let Some(dir) = &opts.usb_dir {
            sim.load_usb_directory(dir, opts.screenshot_out.is_some());
        }
        if !opts.usb_mounted {
            sim.toggle_usb_mounted();
        }
        sim.set_capabilities(HardwareCapabilities {
            backlight_pwm: true,
            buzzer_pwm: opts.buzzer_supported,
            accelerometer_auto_shaper: opts.accel_supported,
            mcu_hot_reset_supported: false,
        });
        sim.set_scenario(opts.scenario);
        Self {
            backend: ControllerBackend::Simulated(sim),
            idle_sec: 0.0,
        }
    }

    pub fn is_simulator(&self) -> bool {
        matches!(self.backend, ControllerBackend::Simulated(_))
    }

    pub fn printer(&mut self) -> &mut dyn PrinterBackend {
        match &mut self.backend {
            ControllerBackend::Simulated(s) => s,
            ControllerBackend::Hardware { printer, .. } => printer,
        }
    }

    pub fn system(&mut self) -> &mut dyn SystemBackend {
        match &mut self.backend {
            ControllerBackend::Simulated(s) => s,
            ControllerBackend::Hardware { system, .. } => system,
        }
    }

    pub fn snapshot(&self) -> PrinterSnapshot {
        match &self.backend {
            ControllerBackend::Simulated(s) => s.snapshot(),
            ControllerBackend::Hardware { printer, .. } => printer.snapshot(),
        }
    }

    pub fn is_screen_asleep(&self) -> bool {
        self.snapshot().settings.screen_asleep
    }

    pub fn notify_touch(&mut self) {
        self.idle_sec = 0.0;
        if self.snapshot().settings.screen_asleep {
            self.system().set_screen_asleep(false);
        }
        self.system().trigger_buzzer(BuzzerEvent::Tap);
    }

    pub fn tick(&mut self, dt_sec: f32) {
        self.printer().tick(dt_sec);
        let snap = self.snapshot();
        if snap.settings.screen_off_min > 0 && !snap.settings.screen_asleep {
            self.idle_sec += dt_sec;
            if self.idle_sec >= snap.settings.screen_off_min as f32 * 60.0 {
                self.system().set_screen_asleep(true);
            }
        }
    }

    pub fn cycle_hw_capabilities(&mut self) {
        let mut caps = self.snapshot().capabilities;
        match (caps.accelerometer_auto_shaper, caps.buzzer_pwm) {
            (false, true) => {
                caps.accelerometer_auto_shaper = true;
                caps.buzzer_pwm = true;
            }
            (true, true) => {
                caps.accelerometer_auto_shaper = false;
                caps.buzzer_pwm = false;
            }
            _ => {
                caps.accelerometer_auto_shaper = false;
                caps.buzzer_pwm = true;
            }
        }
        self.system().set_capabilities(caps);
    }
}

pub type SharedController = Rc<RefCell<AppController>>;

/// Deterministic headless Slint SoftwareRenderer platform for capturing exact 272x480 PNGs
/// without needing X11/Wayland or a window manager.
pub struct HeadlessPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl HeadlessPlatform {
    pub fn install() -> Rc<MinimalSoftwareWindow> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        window.set_size(slint::PhysicalSize::new(DISPLAY_WIDTH, DISPLAY_HEIGHT));
        let _ = slint::platform::set_platform(Box::new(Self {
            window: window.clone(),
        }));
        window
    }
}

impl slint::platform::Platform for HeadlessPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
}

/// Render the active `MinimalSoftwareWindow` into an exact 272x480 PNG file.
pub fn save_headless_png(window: &Rc<MinimalSoftwareWindow>, out_path: &std::path::Path) -> Result<(), String> {
    let w = DISPLAY_WIDTH as usize;
    let h = DISPLAY_HEIGHT as usize;
    let mut rgba_buf = vec![PremultipliedRgbaColor::default(); w * h];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut rgba_buf, w);
    });

    let mut rgb8 = vec![0u8; w * h * 3];
    for (i, px) in rgba_buf.iter().enumerate() {
        rgb8[i * 3] = px.red;
        rgb8[i * 3 + 1] = px.green;
        rgb8[i * 3 + 2] = px.blue;
    }

    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let file = std::fs::File::create(out_path).map_err(|e| e.to_string())?;
    let mut encoder = png::Encoder::new(file, DISPLAY_WIDTH, DISPLAY_HEIGHT);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&rgb8).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn print_launch_banner(concept_name: &str, opts: &LaunchOptions) {
    println!("============================================================");
    println!("  Kobra 2 Pro Touch UI — {concept_name} (272x480 Portrait)");
    if opts.device_mode {
        println!(
            "  Mode: DEVICE (/dev/fb0 + /dev/input/event0) | Moonraker: {}",
            opts.moonraker_url.as_deref().unwrap_or("http://127.0.0.1:7125")
        );
    } else if let Some(ref url) = opts.moonraker_url {
        println!("  Mode: DESKTOP LIVE | Moonraker: {url}");
    } else {
        println!(
            "  Scenario: {} | Lang: {} | USB: {} | Accel: {} | Buzzer: {}",
            opts.scenario.id(),
            opts.language.code(),
            if opts.usb_mounted { "on" } else { "off" },
            if opts.accel_supported { "on" } else { "off" },
            if opts.buzzer_supported { "on" } else { "off" },
        );
    }
    println!("============================================================");
}
