use crate::backend::{PrinterBackend, SystemBackend};
use crate::model::*;
use crate::simulator::SimulatedBackend;
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

/// Common CLI options supported by all three UI binaries.
#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub scenario: Scenario,
    pub language: Language,
    pub usb_mounted: bool,
    pub accel_supported: bool,
    pub buzzer_supported: bool,
    pub screenshot_out: Option<PathBuf>,
    pub screen: Option<String>,
    pub subtab: Option<String>,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            scenario: Scenario::Ready,
            language: Language::Ru,
            usb_mounted: true,
            accel_supported: false,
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
                        "Kobra 2 Pro Touch UI — Atelier (272x480 Portrait)\n\
                         Options:\n\
                         \x20 --scenario <init|ready|heating|printing|paused|complete|cancelled|error|estop|disconnected>\n\
                         \x20 --lang <ru|en>\n\
                         \x20 --usb <on|off>\n\
                         \x20 --accel <on|off>\n\
                         \x20 --buzzer <on|off>\n\
                         \x20 --screen <name> [--subtab <name>] --screenshot <out.png>\n\
                         Hotkeys while running:\n\
                         \x20 F1=Init F2=Ready F3=Heating F4=Printing F5=Paused F6=Complete\n\
                         \x20 F7=Error F8=E-Stop F9=Disconnected F10=ToggleUSB F11=ToggleAccel/Buzzer\n\
                         \x20 F12=Open/Close Simulator Drawer"
                    );
                    std::process::exit(0);
                }
                _ => i += 1,
            }
        }
        opts
    }
}

/// Shared application controller wrapping `PrinterBackend` + `SystemBackend`.
///
/// Designed for zero-rewrite replacement of `SimulatedBackend` with
/// `MoonrakerBackend` + `R528SystemBackend`.
pub struct AppController {
    backend: SimulatedBackend,
    idle_sec: f32,
}

impl AppController {
    pub fn new_simulated(opts: &LaunchOptions) -> Self {
        let mut sim = SimulatedBackend::new();
        sim.set_language(opts.language);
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
            backend: sim,
            idle_sec: 0.0,
        }
    }

    pub fn printer(&mut self) -> &mut dyn PrinterBackend {
        &mut self.backend
    }

    pub fn system(&mut self) -> &mut dyn SystemBackend {
        &mut self.backend
    }

    pub fn snapshot(&self) -> PrinterSnapshot {
        self.backend.snapshot()
    }

    pub fn notify_touch(&mut self) {
        self.idle_sec = 0.0;
        if self.backend.snapshot().settings.screen_asleep {
            self.backend.set_screen_asleep(false);
        }
        self.backend.trigger_buzzer(BuzzerEvent::Tap);
    }

    pub fn tick(&mut self, dt_sec: f32) {
        self.backend.tick(dt_sec);
        let snap = self.backend.snapshot();
        if snap.settings.screen_off_min > 0 && !snap.settings.screen_asleep {
            self.idle_sec += dt_sec;
            if self.idle_sec >= snap.settings.screen_off_min as f32 * 60.0 {
                self.backend.set_screen_asleep(true);
            }
        }
    }

    pub fn cycle_hw_capabilities(&mut self) {
        let mut caps = self.backend.snapshot().capabilities;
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
        self.backend.set_capabilities(caps);
    }
}

pub type SharedController = Rc<RefCell<AppController>>;

/// Deterministic headless Slint SoftwareRenderer platform for capturing exact 480x272 PNGs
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

/// Render the active `MinimalSoftwareWindow` into an exact 480x272 PNG file.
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
    println!("  Scenario: {} | Lang: {} | USB: {} | Accel: {} | Buzzer: {}",
        opts.scenario.id(),
        opts.language.code(),
        if opts.usb_mounted { "on" } else { "off" },
        if opts.accel_supported { "on" } else { "off" },
        if opts.buzzer_supported { "on" } else { "off" },
    );
    println!("  Hotkeys: F1=Init F2=Ready F3=Heat F4=Print F5=Pause F6=Done");
    println!("           F7=Err F8=E-Stop F9=Offline F10=USB F11=HW F12=SimDrawer");
    println!("============================================================");
}
