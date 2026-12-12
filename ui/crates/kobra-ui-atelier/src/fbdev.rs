//! Linux `/dev/fb0` + `/dev/input/event0` (sunxi-ts resistive touch) Slint
//! SoftwareRenderer platform for Anycubic Kobra 2 Pro (Allwinner R528).
//!
//! Hardware facts verified on physical printer:
//! - `/dev/fb0`: 480x272 visible, 480x544 virtual (double-buffered), 32 bpp BGRA8888,
//!   line_length = 1920 bytes, ~62 Hz refresh.
//! - Physical mounting: portrait 272x480 rotated 90° CW into 480x272 framebuffer:
//!   `(px=0, py=0)` [top-left] -> `(fb_x=479, fb_y=0)`.
//! - `/dev/input/event0`: `sunxi-ts` 4-wire resistive touchscreen with factory tslib
//!   calibration matrix `8279 -3 -1412288 12 -4941 18807080 65536 480 272`.

use kobra_ui_core::{DISPLAY_HEIGHT, DISPLAY_WIDTH};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RenderingRotation, RepaintBufferType,
    TargetPixel,
};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{LogicalPosition, PhysicalSize};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

const FB_WIDTH: usize = 480;
const FB_HEIGHT: usize = 272;

// Linux fbdev ioctls
const FBIOGET_VSCREENINFO: libc::c_ulong = 0x4600;
const FBIOPAN_DISPLAY: libc::c_ulong = 0x4606;
const FBIOGET_FSCREENINFO: libc::c_ulong = 0x4602;

// Linux input event constants
const EV_SYN: u16 = 0x00;
const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;
const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;
const BTN_TOUCH: u16 = 0x14a;
const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_PRESSURE: u16 = 0x18;

/// Exact Linux kernel `struct input_event` wire layout.
///
/// CRITICAL ABI NOTE: On 32-bit ARMv7 Linux 5.4 (Allwinner R528), the kernel
/// writes 16-byte `input_event` records (`u32 tv_sec`, `u32 tv_usec`, `u16 type`,
/// `u16 code`, `i32 value`). Rust's `armv7-unknown-linux-musleabihf` target uses
/// musl 1.2+ with 64-bit `time_t`, making `libc::input_event` 24 bytes! Using
/// `libc::input_event` directly misaligns every evdev read on 32-bit kernels.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
struct KernelInputEvent {
    #[cfg(target_pointer_width = "32")]
    tv_sec: u32,
    #[cfg(target_pointer_width = "32")]
    tv_usec: u32,
    #[cfg(target_pointer_width = "64")]
    tv_sec: i64,
    #[cfg(target_pointer_width = "64")]
    tv_usec: i64,
    type_: u16,
    code: u16,
    value: i32,
}

#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<KernelInputEvent>() == 16);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<KernelInputEvent>() == 24);

/// Direct 32-bit BGRA8888 framebuffer pixel implementing Slint `TargetPixel`
/// so SoftwareRenderer writes straight into mmap'd `/dev/fb0` with zero copy.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Bgra8Pixel {
    pub b: u8,
    pub g: u8,
    pub r: u8,
    pub a: u8,
}

impl TargetPixel for Bgra8Pixel {
    #[inline(always)]
    fn blend(&mut self, color: PremultipliedRgbaColor) {
        let a = color.alpha as u16;
        if a == 255 {
            self.b = color.blue;
            self.g = color.green;
            self.r = color.red;
            self.a = 255;
        } else if a > 0 {
            let inv = 255 - a;
            self.b = (color.blue as u16 + ((self.b as u16 * inv + 127) / 255)).min(255) as u8;
            self.g = (color.green as u16 + ((self.g as u16 * inv + 127) / 255)).min(255) as u8;
            self.r = (color.red as u16 + ((self.r as u16 * inv + 127) / 255)).min(255) as u8;
            self.a = 255;
        }
    }

    #[inline(always)]
    fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self { b, g, r, a: 255 }
    }

    #[inline(always)]
    fn background() -> Self {
        Self {
            b: 0x14,
            g: 0x10,
            r: 0x0E,
            a: 255,
        }
    }
}

#[repr(C)]
struct FbBitfield {
    offset: u32,
    length: u32,
    msb_right: u32,
}

#[repr(C)]
struct FbVarScreeninfo {
    xres: u32,
    yres: u32,
    xres_virtual: u32,
    yres_virtual: u32,
    xoffset: u32,
    yoffset: u32,
    bits_per_pixel: u32,
    grayscale: u32,
    red: FbBitfield,
    green: FbBitfield,
    blue: FbBitfield,
    transp: FbBitfield,
    nonstd: u32,
    activate: u32,
    height: u32,
    width: u32,
    accel_flags: u32,
    pixclock: u32,
    left_margin: u32,
    right_margin: u32,
    upper_margin: u32,
    lower_margin: u32,
    hsync_len: u32,
    vsync_len: u32,
    sync: u32,
    vmode: u32,
    rotate: u32,
    colorspace: u32,
    reserved: [u32; 4],
}

#[repr(C)]
struct FbFixScreeninfo {
    id: [u8; 16],
    smem_start: libc::c_ulong,
    smem_len: u32,
    fb_type: u32,
    type_aux: u32,
    visual: u32,
    xpanstep: u16,
    ypanstep: u16,
    ywrapstep: u16,
    line_length: u32,
    mmio_start: libc::c_ulong,
    mmio_len: u32,
    accel: u32,
    capabilities: u16,
    reserved: [u16; 2],
}

pub struct Framebuffer {
    file: File,
    vinfo: FbVarScreeninfo,
    ptr: *mut Bgra8Pixel,
    map_len: usize,
    stride_px: usize,
    double_buffered: bool,
    back_page: usize,
}

impl Framebuffer {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;

        let mut vinfo: FbVarScreeninfo = unsafe { std::mem::zeroed() };
        let mut finfo: FbFixScreeninfo = unsafe { std::mem::zeroed() };
        unsafe {
            if libc::ioctl(file.as_raw_fd(), FBIOGET_VSCREENINFO as _, &mut vinfo) < 0 {
                return Err("FBIOGET_VSCREENINFO failed".into());
            }
            if libc::ioctl(file.as_raw_fd(), FBIOGET_FSCREENINFO as _, &mut finfo) < 0 {
                return Err("FBIOGET_FSCREENINFO failed".into());
            }
        }

        if vinfo.bits_per_pixel != 32 {
            return Err(format!("expected 32 bpp fb0, got {}", vinfo.bits_per_pixel));
        }

        let stride_bytes = finfo.line_length as usize;
        let stride_px = stride_bytes / 4;
        let double_buffered = vinfo.yres_virtual >= vinfo.yres * 2;
        let map_len = (stride_bytes * vinfo.yres_virtual as usize).max(finfo.smem_len as usize);

        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                map_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(format!("mmap fb0 failed: {}", std::io::Error::last_os_error()));
        }

        eprintln!(
            "fbdev: opened {} {}x{} (virt {}x{}, stride={}px, double_buf={})",
            path.display(),
            vinfo.xres,
            vinfo.yres,
            vinfo.xres_virtual,
            vinfo.yres_virtual,
            stride_px,
            double_buffered
        );

        Ok(Self {
            file,
            vinfo,
            ptr: ptr as *mut Bgra8Pixel,
            map_len,
            stride_px,
            double_buffered,
            back_page: if double_buffered { 1 } else { 0 },
        })
    }

    pub fn back_buffer_mut(&mut self) -> (&mut [Bgra8Pixel], usize) {
        let y_off = if self.double_buffered {
            self.back_page * self.vinfo.yres as usize
        } else {
            0
        };
        let px_off = y_off * self.stride_px;
        let page_px = self.stride_px * self.vinfo.yres as usize;
        let slice = unsafe { std::slice::from_raw_parts_mut(self.ptr.add(px_off), page_px) };
        (slice, self.stride_px)
    }

    pub fn present(&mut self) {
        if !self.double_buffered {
            return;
        }
        self.vinfo.xoffset = 0;
        self.vinfo.yoffset = (self.back_page as u32) * self.vinfo.yres;
        unsafe {
            let _ = libc::ioctl(self.file.as_raw_fd(), FBIOPAN_DISPLAY as _, &mut self.vinfo);
        }
        self.back_page ^= 1;
    }
}

impl Drop for Framebuffer {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr as *mut libc::c_void, self.map_len);
        }
    }
}

/// tslib linear calibration matrix (`a0..a6` from `/etc/pointercal` or factory Kobra 2 Pro default).
#[derive(Clone, Copy, Debug)]
pub struct TouchCalibration {
    pub a: [i64; 7],
    pub fb_w: i32,
    pub fb_h: i32,
}

impl Default for TouchCalibration {
    fn default() -> Self {
        // Verified live factory calibration from `/tmp/pointercal` on this Kobra 2 Pro:
        // `8279 -3 -1412288 12 -4941 18807080 65536 480 272`
        Self {
            a: [8279, -3, -1412288, 12, -4941, 18807080, 65536],
            fb_w: FB_WIDTH as i32,
            fb_h: FB_HEIGHT as i32,
        }
    }
}

impl TouchCalibration {
    pub fn load(data_dir: &Path) -> Self {
        for candidate in [
            data_dir.join("config/pointercal"),
            Path::new("/tmp/pointercal").to_path_buf(),
            Path::new("/etc/pointercal").to_path_buf(),
        ] {
            if let Ok(raw) = fs::read_to_string(&candidate) {
                if let Some(calibration) = Self::parse(&raw) {
                    return calibration;
                }
                eprintln!("touch: ignoring invalid calibration {}", candidate.display());
            }
        }
        Self::default()
    }

    fn parse(raw: &str) -> Option<Self> {
        let nums = raw
            .split_whitespace()
            .map(str::parse::<i32>)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let mut calibration = Self::default();
        if !matches!(nums.len(), 7 | 9 | 10) || nums[6] <= 0 {
            return None;
        }
        if nums.len() >= 9
            && nums[7..9] != [calibration.fb_w, calibration.fb_h]
        {
            return None;
        }
        // The optional tenth tslib field records an additional calibration rotation.
        if nums.get(9).is_some_and(|&rotation| rotation != 0) {
            return None;
        }
        for (dest, &value) in calibration.a.iter_mut().zip(&nums) {
            *dest = i64::from(value);
        }
        let [a, b, _, d, e, _, _] = calibration.a;
        (a * e != b * d).then_some(calibration)
    }

    /// Map raw resistive ADC `(rx, ry)` -> portrait `(px, py)` in `0..272 x 0..480`.
    pub fn map_to_portrait(&self, rx: i32, ry: i32) -> (f32, f32) {
        let x = rx as i64;
        let y = ry as i64;
        let fb_x = ((self.a[0] * x + self.a[1] * y + self.a[2]) / self.a[6])
            .clamp(0, (self.fb_w - 1) as i64) as f32;
        let fb_y = ((self.a[3] * x + self.a[4] * y + self.a[5]) / self.a[6])
            .clamp(0, (self.fb_h - 1) as i64) as f32;

        // Verified against `stock-fb.png`:
        // Portrait top-left (0,0) -> (fb_x=479, fb_y=0)
        // Portrait bottom-right (271,479) -> (fb_x=0, fb_y=271)
        let px = fb_y.clamp(0.0, (DISPLAY_WIDTH - 1) as f32);
        let py = ((self.fb_w - 1) as f32 - fb_x).clamp(0.0, (DISPLAY_HEIGHT - 1) as f32);
        (px, py)
    }
}

#[derive(Debug, PartialEq)]
pub enum TouchAction {
    Down(f32, f32),
    Move(f32, f32),
    Up(f32, f32),
    Cancel,
}

/// Pure-Rust `/dev/input/event0` (`sunxi-ts`) resistive touch reader with median & dejitter filter.
pub struct ResistiveTouch {
    file: Option<File>,
    cal: TouchCalibration,
    raw_x: i32,
    raw_y: i32,
    has_x: bool,
    has_y: bool,
    pressure: i32,
    btn_down: bool,
    pressed: bool,
    discard_frame: bool,
    wait_for_release: bool,
    history: [(f32, f32); 9],
    samples: usize,
    release: Option<(u64, Instant)>,
    started_us: u64,
    trace: bool,
    last_pos: (f32, f32),
}

impl ResistiveTouch {
    // sunxi-ts reports in bursts about 33 ms apart. A swipe can briefly
    // lose contact between bursts, including a BTN_TOUCH release.
    const RELEASE_DELAY: Duration = Duration::from_millis(42);

    pub fn open(path: &Path, data_dir: &Path) -> Self {
        let cal = TouchCalibration::load(data_dir);
        let file = OpenOptions::new().read(true).open(path).ok();
        if let Some(ref f) = file {
            unsafe {
                let flags = libc::fcntl(f.as_raw_fd(), libc::F_GETFL);
                let _ = libc::fcntl(f.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
            eprintln!("touch: opened {} (cal={:?})", path.display(), cal.a);
        } else {
            eprintln!("touch: WARNING could not open {}", path.display());
        }
        Self {
            file,
            cal,
            raw_x: 0,
            raw_y: 0,
            has_x: false,
            has_y: false,
            pressure: 0,
            btn_down: false,
            pressed: false,
            discard_frame: false,
            wait_for_release: false,
            history: [(0.0, 0.0); 9],
            samples: 0,
            release: None,
            started_us: 0,
            trace: std::env::var_os("KOBRA_TOUCH_TRACE").is_some(),
            last_pos: (136.0, 240.0),
        }
    }

    pub fn raw_fd(&self) -> Option<i32> {
        self.file.as_ref().map(|f| f.as_raw_fd())
    }

    pub fn poll_events(&mut self) -> Vec<TouchAction> {
        let mut actions = Vec::new();
        if self.file.is_none() {
            return actions;
        }

        let ev_size = std::mem::size_of::<KernelInputEvent>();
        let mut buf = [0u8; 64 * 24];
        loop {
            let read_res = self.file.as_mut().unwrap().read(&mut buf);
            match read_res {
                Ok(0) => break,
                Ok(n) => {
                    let count = n / ev_size;
                    for i in 0..count {
                        let ev: KernelInputEvent = unsafe {
                            std::ptr::read_unaligned(
                                buf.as_ptr().add(i * ev_size) as *const KernelInputEvent
                            )
                        };
                        let us = ev.tv_sec as u64 * 1_000_000 + ev.tv_usec as u64;
                        self.process_kernel_event(us, ev.type_, ev.code, ev.value, &mut actions);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        if self.release_wait() == Some(Duration::ZERO) {
            self.finish(&mut actions);
        }
        actions
    }

    fn release_wait(&self) -> Option<Duration> {
        self.release
            .map(|(_, at)| Self::RELEASE_DELAY.saturating_sub(at.elapsed()))
    }

    fn process_kernel_event(
        &mut self,
        us: u64,
        type_: u16,
        code: u16,
        value: i32,
        actions: &mut Vec<TouchAction>,
    ) {
        if (type_, code) == (EV_SYN, SYN_DROPPED) {
            if self.pressed {
                actions.push(TouchAction::Cancel);
            }
            self.pressed = false;
            self.samples = 0;
            self.release = None;
            self.has_x = false;
            self.has_y = false;
            self.btn_down = false;
            self.pressure = 0;
            self.discard_frame = true;
            self.wait_for_release = true;
            return;
        }
        if self.discard_frame {
            self.discard_frame = (type_, code) != (EV_SYN, SYN_REPORT);
            return;
        }
        if self.wait_for_release && (type_, code, value) == (EV_KEY, BTN_TOUCH, 0) {
            self.wait_for_release = false;
        }
        match type_ {
            EV_ABS => match code {
                ABS_X => {
                    self.raw_x = value;
                    self.has_x = true;
                }
                ABS_Y => {
                    self.raw_y = value;
                    self.has_y = true;
                }
                ABS_PRESSURE => {
                    self.pressure = value;
                }
                _ => {}
            },
            EV_KEY if code == BTN_TOUCH => {
                self.btn_down = value != 0;
            }
            EV_SYN if code == SYN_REPORT && !self.wait_for_release => {
                let down = self.btn_down || self.pressure > 0;
                let before = actions.len();
                // Kernel time separates distinct taps even when the renderer
                // has queued both contacts before poll_events runs.
                if let Some((end, _)) = self.release {
                    if us.saturating_sub(end) >= Self::RELEASE_DELAY.as_micros() as u64 {
                        self.finish(actions);
                    }
                }
                if down && self.has_x && self.has_y {
                    self.release = None;
                    if self.samples == 0 {
                        self.started_us = us;
                    }
                    self.sample(self.cal.map_to_portrait(self.raw_x, self.raw_y), actions);
                } else if !down && self.samples > 0 && self.release.is_none() {
                    self.release = Some((us, Instant::now()));
                }
                if self.trace {
                    eprintln!(
                        "touch down={down} raw=({}, {}) mapped={:?} events={:?}",
                        self.raw_x,
                        self.raw_y,
                        self.cal.map_to_portrait(self.raw_x, self.raw_y),
                        &actions[before..]
                    );
                }
            }
            _ => {}
        }
    }

    fn press(&mut self, pos: (f32, f32), actions: &mut Vec<TouchAction>) {
        self.pressed = true;
        self.last_pos = pos;
        actions.push(TouchAction::Down(pos.0, pos.1));
    }

    fn finish(&mut self, actions: &mut Vec<TouchAction>) {
        let Some((end, _)) = self.release.take() else {
            return;
        };
        if !self.pressed {
            // Evdev can omit unchanged axes on a stationary hold. Isolated
            // sub-millisecond spikes also occur, so require a real dwell or
            // a cluster of at least three samples for a short tap.
            if self.samples == 1 && end.saturating_sub(self.started_us) >= 15_000 {
                self.press(self.history[8], actions);
            } else if self.samples < 8 {
                self.try_start(actions);
            }
        }
        if self.pressed {
            actions.push(TouchAction::Up(self.last_pos.0, self.last_pos.1));
        }
        if self.trace {
            eprintln!(
                "touch release pressed={} pos={:?}",
                self.pressed, self.last_pos
            );
        }
        self.pressed = false;
        self.samples = 0;
    }

    fn try_start(&mut self, actions: &mut Vec<TouchAction>) {
        // Up to four initial conversions were wrong on the physical panel.
        // Look for a cluster near the end of the first eight-report burst.
        let tail = &self.history[9 - self.samples.min(5)..];
        let pos = median_point(tail);
        if tail
            .iter()
            .filter(|&&p| distance_sq(p, pos) <= 16.0 * 16.0)
            .count()
            >= 3
        {
            self.press(pos, actions);
            self.history.fill(pos);
        }
    }

    fn sample(&mut self, point: (f32, f32), actions: &mut Vec<TouchAction>) {
        self.history.rotate_left(1);
        self.history[8] = point;
        self.samples = (self.samples + 1).min(self.history.len());
        if !self.pressed {
            if self.samples >= 8 {
                self.try_start(actions);
            }
            return;
        }
        // Reject up to four noisy conversions during lift and let small
        // movements accumulate relative to the last dispatched position.
        let pos = median_point(&self.history);
        if distance_sq(pos, self.last_pos) >= 6.0 * 6.0 {
            self.last_pos = pos;
            actions.push(TouchAction::Move(pos.0, pos.1));
        }
    }
}

fn distance_sq(a: (f32, f32), b: (f32, f32)) -> f32 {
    let (x, y) = (a.0 - b.0, a.1 - b.1);
    x * x + y * y
}

fn median_point(points: &[(f32, f32)]) -> (f32, f32) {
    let mut xs = [0.0; 9];
    let mut ys = [0.0; 9];
    for (i, &(x, y)) in points.iter().enumerate() {
        xs[i] = x;
        ys[i] = y;
    }
    let n = points.len();
    xs[..n].sort_unstable_by(f32::total_cmp);
    ys[..n].sort_unstable_by(f32::total_cmp);
    (xs[n / 2], ys[n / 2])
}

pub struct FbdevPlatform {
    window: Rc<MinimalSoftwareWindow>,
    start: Instant,
}

impl FbdevPlatform {
    pub fn install(double_buffered: bool) -> Rc<MinimalSoftwareWindow> {
        let buf_type = if double_buffered {
            RepaintBufferType::SwappedBuffers
        } else {
            RepaintBufferType::ReusedBuffer
        };
        let window = MinimalSoftwareWindow::new(buf_type);
        // Set logical portrait size (272x480); SoftwareRenderer rotates into 480x272 fb0!
        window.set_size(PhysicalSize::new(DISPLAY_WIDTH, DISPLAY_HEIGHT));
        window.draw_if_needed(|renderer| {
            renderer.set_rendering_rotation(RenderingRotation::Rotate90);
        });
        let _ = slint::platform::set_platform(Box::new(Self {
            window: window.clone(),
            start: Instant::now(),
        }));
        window
    }
}

impl Platform for FbdevPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }
}

/// Recognizes deliberate horizontal swipes across the workspace (`36 < y < 416`)
/// without interfering with button taps or vertical Flickable scrolling.
#[derive(Default)]
pub struct SwipeTracker {
    start: Option<(f32, f32)>,
    fired: bool,
}

impl SwipeTracker {
    const MIN_DX: f32 = 46.0;
    const RATIO: f32 = 1.6;
    const TOP_SAFE_Y: f32 = 36.0;
    const BOTTOM_SAFE_Y: f32 = 416.0;

    pub fn on_down(&mut self, x: f32, y: f32) {
        self.start = Some((x, y));
        self.fired = false;
    }

    /// Returns `Some(+1)` for swipe-left (next screen) or `Some(-1)` for swipe-right (prev screen).
    pub fn on_move(&mut self, x: f32, y: f32, allowed: bool) -> Option<i32> {
        if self.fired || !allowed {
            return None;
        }
        let (sx, sy) = self.start?;
        if sy < Self::TOP_SAFE_Y || sy > Self::BOTTOM_SAFE_Y {
            return None;
        }
        let dx = x - sx;
        let dy = y - sy;
        if dx.abs() >= Self::MIN_DX && dx.abs() > dy.abs() * Self::RATIO {
            self.fired = true;
            return Some(if dx < 0.0 { 1 } else { -1 });
        }
        None
    }

    pub fn on_up(&mut self, x: f32, y: f32, allowed: bool) -> (bool, Option<i32>) {
        let was_fired = self.fired;
        let late = if !was_fired {
            self.on_move(x, y, allowed)
        } else {
            None
        };
        self.start = None;
        self.fired = false;
        (was_fired || late.is_some(), late)
    }

    pub fn is_swiping(&self) -> bool {
        self.fired
    }
}

/// Event loop driver for `/dev/fb0` + `/dev/input/event0` with low idle CPU and up to 60 FPS animations.
pub fn run_fbdev_loop<FTick, FWake, FSwipeAllowed, FSwipe>(
    window: Rc<MinimalSoftwareWindow>,
    mut fb: Framebuffer,
    mut touch: ResistiveTouch,
    mut on_tick: FTick,
    mut is_asleep: impl FnMut() -> bool,
    mut on_wake_touch: FWake,
    mut swipe_allowed: FSwipeAllowed,
    mut on_swipe: FSwipe,
) where
    FTick: FnMut(f32),
    FWake: FnMut(),
    FSwipeAllowed: FnMut() -> bool,
    FSwipe: FnMut(i32),
{
    let mut last_tick = Instant::now();
    let mut perf_window_start = Instant::now();
    let mut rendered_frames: u32 = 0;
    let mut total_render_us: u64 = 0;
    let mut max_render_us: u64 = 0;
    let mut wake_swallow_until_up = false;
    let mut swipe = SwipeTracker::default();

    // Force initial full paint.
    window.request_redraw();

    loop {
        slint::platform::update_timers_and_animations();

        // 1. Process resistive touch events (with horizontal swipe navigation).
        for action in touch.poll_events() {
            if is_asleep() {
                if matches!(action, TouchAction::Down(_, _)) {
                    on_wake_touch();
                    wake_swallow_until_up = true;
                    window.request_redraw();
                }
                continue;
            }
            if wake_swallow_until_up {
                if matches!(action, TouchAction::Up(_, _) | TouchAction::Cancel) {
                    wake_swallow_until_up = false;
                }
                continue;
            }
            match action {
                TouchAction::Down(x, y) => {
                    swipe.on_down(x, y);
                    window.dispatch_event(WindowEvent::PointerPressed {
                        position: LogicalPosition::new(x, y),
                        button: PointerEventButton::Left,
                    });
                }
                TouchAction::Move(x, y) => {
                    if let Some(delta) = swipe.on_move(x, y, swipe_allowed()) {
                        // Cancel any in-progress button press so swiping over a card never clicks it.
                        window.dispatch_event(WindowEvent::PointerMoved {
                            position: LogicalPosition::new(-100.0, -100.0),
                        });
                        window.dispatch_event(WindowEvent::PointerReleased {
                            position: LogicalPosition::new(-100.0, -100.0),
                            button: PointerEventButton::Left,
                        });
                        window.dispatch_event(WindowEvent::PointerExited);
                        on_swipe(delta);
                    } else if !swipe.is_swiping() {
                        window.dispatch_event(WindowEvent::PointerMoved {
                            position: LogicalPosition::new(x, y),
                        });
                    }
                }
                TouchAction::Up(x, y) => {
                    let (swiped, late_delta) = swipe.on_up(x, y, swipe_allowed());
                    if let Some(delta) = late_delta {
                        window.dispatch_event(WindowEvent::PointerMoved {
                            position: LogicalPosition::new(-100.0, -100.0),
                        });
                        window.dispatch_event(WindowEvent::PointerReleased {
                            position: LogicalPosition::new(-100.0, -100.0),
                            button: PointerEventButton::Left,
                        });
                        window.dispatch_event(WindowEvent::PointerExited);
                        on_swipe(delta);
                    } else if !swiped {
                        window.dispatch_event(WindowEvent::PointerReleased {
                            position: LogicalPosition::new(x, y),
                            button: PointerEventButton::Left,
                        });
                        window.dispatch_event(WindowEvent::PointerExited);
                    }
                }
                TouchAction::Cancel => {
                    swipe = SwipeTracker::default();
                    window.dispatch_event(WindowEvent::PointerMoved {
                        position: LogicalPosition::new(-100.0, -100.0),
                    });
                    window.dispatch_event(WindowEvent::PointerReleased {
                        position: LogicalPosition::new(-100.0, -100.0),
                        button: PointerEventButton::Left,
                    });
                    window.dispatch_event(WindowEvent::PointerExited);
                }
            }
        }

        // 2. Periodic backend sync tick (~4 Hz, or 1 Hz while asleep).
        let asleep = is_asleep();
        let tick_interval = if asleep {
            Duration::from_millis(1000)
        } else {
            Duration::from_millis(250)
        };
        if last_tick.elapsed() >= tick_interval {
            let dt = last_tick.elapsed().as_secs_f32();
            last_tick = Instant::now();
            on_tick(dt);
        }

        // 3. Render ONLY if dirty and awake (zero wasted CPU in idle!).
        if !asleep {
            let mut did_render = false;
            let t0 = Instant::now();
            window.draw_if_needed(|renderer| {
                renderer.set_rendering_rotation(RenderingRotation::Rotate90);
                let (buf, stride) = fb.back_buffer_mut();
                renderer.render(buf, stride);
                did_render = true;
            });
            if did_render {
                let dt_us = t0.elapsed().as_micros() as u64;
                fb.present();
                rendered_frames += 1;
                total_render_us += dt_us;
                max_render_us = max_render_us.max(dt_us);
            }
        }

        // 4. Write lightweight perf telemetry every 5s (in tmpfs, zero flash wear).
        if perf_window_start.elapsed() >= Duration::from_secs(5) {
            let secs = perf_window_start.elapsed().as_secs_f32().max(0.01);
            let avg_ms = if rendered_frames > 0 {
                (total_render_us as f64 / rendered_frames as f64) / 1000.0
            } else {
                0.0
            };
            let max_ms = max_render_us as f64 / 1000.0;
            let fps = rendered_frames as f32 / secs;
            let perf_json = format!(
                "{{\"fps\":{fps:.1},\"frames_5s\":{rendered_frames},\"avg_render_ms\":{avg_ms:.2},\"max_render_ms\":{max_ms:.2},\"asleep\":{asleep}}}\n"
            );
            let _ = fs::write("/tmp/kobra-klipper/atelier-perf.json", perf_json);
            perf_window_start = Instant::now();
            rendered_frames = 0;
            total_render_us = 0;
            max_render_us = 0;
        }

        // 5. Sleep efficiently via poll() on /dev/input/event0 until next touch or timer!
        let next_anim = slint::platform::duration_until_next_timer_update();
        let next_tick = tick_interval.saturating_sub(last_tick.elapsed());
        let wait = if asleep {
            Duration::from_millis(500)
        } else if window.has_active_animations() {
            Duration::from_millis(16)
        } else if let Some(t) = next_anim {
            t.min(next_tick).max(Duration::from_millis(4))
        } else {
            next_tick
                .min(Duration::from_millis(250))
                .max(Duration::from_millis(4))
        };

        let wait = touch
            .release_wait()
            .map_or(wait, |remaining| wait.min(remaining));
        let timeout_ms = wait.as_micros().div_ceil(1000).min(1000) as libc::c_int;
        if let Some(fd) = touch.raw_fd() {
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            unsafe {
                libc::poll(&mut pfd, 1, timeout_ms);
            }
        } else {
            std::thread::sleep(wait);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader() -> ResistiveTouch {
        let mut reader = ResistiveTouch::open(Path::new("/dev/null"), Path::new("/dev/null"));
        reader.cal = TouchCalibration::default();
        reader
    }

    fn gesture(touch: &mut ResistiveTouch, ys: &[i32]) -> Vec<TouchAction> {
        let mut out = vec![];
        touch.process_kernel_event(0, EV_KEY, BTN_TOUCH, 1, &mut out);
        touch.process_kernel_event(0, EV_ABS, ABS_X, 2400, &mut out);
        for &y in ys {
            touch.process_kernel_event(0, EV_ABS, ABS_Y, y, &mut out);
            touch.process_kernel_event(0, EV_SYN, SYN_REPORT, 0, &mut out);
        }
        touch.process_kernel_event(20_000, EV_KEY, BTN_TOUCH, 0, &mut out);
        touch.process_kernel_event(20_000, EV_SYN, SYN_REPORT, 0, &mut out);
        touch.finish(&mut out);
        out
    }

    #[test]
    fn tap_rejects_bad_first_point_jitter_and_lift_spike() {
        use TouchAction::*;
        let events = gesture(&mut reader(), &[2450, 2010, 2011, 2020, 2010, 3200]);
        assert_eq!(events, [Down(135., 198.), Up(135., 198.)]);
    }

    #[test]
    fn stationary_taps_can_omit_axes_but_conflicting_pair_is_not_a_click() {
        use TouchAction::*;
        let mut touch = reader();
        let tap = [Down(135., 198.), Up(135., 198.)];
        assert_eq!(gesture(&mut touch, &[2010]), tap);
        let mut out = vec![];
        for value in [1, 0] {
            touch.process_kernel_event(0, EV_KEY, BTN_TOUCH, value, &mut out);
            touch.process_kernel_event(
                if value == 1 { 0 } else { 20_000 },
                EV_SYN,
                SYN_REPORT,
                0,
                &mut out,
            );
        }
        touch.finish(&mut out);
        assert_eq!(out, tap);
        assert!(gesture(&mut touch, &[2010, 2900]).is_empty());
    }

    #[test]
    fn noisy_start_cannot_reverse_swipes() {
        for (samples, expected) in [
            (
                vec![
                    2900, 2010, 2011, 2010, 2011, 2010, 2011, 2010, 2110, 2210, 2310, 2410, 2510,
                    2610, 2710, 2810, 2910, 3010, 3110, 3210,
                ],
                1,
            ),
            (
                vec![
                    1100, 2600, 2601, 2600, 2601, 2600, 2601, 2600, 2450, 2300, 2150, 2000, 1850,
                    1700, 1550, 1400, 1250,
                ],
                -1,
            ),
        ] {
            let mut swipe = SwipeTracker::default();
            let mut pages = vec![];
            for action in gesture(&mut reader(), &samples) {
                match action {
                    TouchAction::Down(x, y) => swipe.on_down(x, y),
                    TouchAction::Move(x, y) => pages.extend(swipe.on_move(x, y, true)),
                    TouchAction::Up(x, y) => pages.extend(swipe.on_up(x, y, true).1),
                    TouchAction::Cancel => panic!("unexpected cancellation"),
                }
            }
            assert_eq!(pages, [expected]);
        }
    }

    #[test]
    fn dropped_frame_forgets_pending_contact() {
        let mut touch = reader();
        let mut out = vec![];
        touch.sample((10., 10.), &mut out);
        touch.process_kernel_event(0, EV_SYN, SYN_DROPPED, 0, &mut out);
        touch.process_kernel_event(0, EV_SYN, SYN_REPORT, 0, &mut out);
        touch.process_kernel_event(0, EV_KEY, BTN_TOUCH, 0, &mut out);
        touch.process_kernel_event(0, EV_SYN, SYN_REPORT, 0, &mut out);
        assert!(out.is_empty());
        assert_eq!(gesture(&mut touch, &[2010, 2011, 2010]).len(), 2);
    }

    #[test]
    fn panel_bursts_reject_bad_start_and_lift() {
        let mut touch = reader();
        let mut out = vec![];
        // Portrait coordinates from two noisy edges of recorded dock taps.
        for point in [
            (132., 277.),
            (129., 371.),
            (126., 350.),
            (121., 348.),
            (120., 459.),
            (125., 457.),
            (124., 456.),
            (127., 456.),
            (124., 394.),
            (125., 351.),
            (125., 305.),
            (125., 330.),
        ] {
            touch.sample(point, &mut out);
        }
        assert_eq!(out, [TouchAction::Down(124., 456.)]);
    }

    #[test]
    fn bridge_contact_bounce_but_split_queued_taps() {
        let mut touch = reader();
        let mut out = vec![];
        for start in [0, 34_000, 250_000] {
            touch.process_kernel_event(start, EV_KEY, BTN_TOUCH, 1, &mut out);
            touch.process_kernel_event(start, EV_ABS, ABS_X, 2400, &mut out);
            for y in 2010..2018 {
                touch.process_kernel_event(start, EV_ABS, ABS_Y, y, &mut out);
                touch.process_kernel_event(start, EV_SYN, SYN_REPORT, 0, &mut out);
            }
            touch.process_kernel_event(start, EV_KEY, BTN_TOUCH, 0, &mut out);
            touch.process_kernel_event(start, EV_SYN, SYN_REPORT, 0, &mut out);
        }
        assert!(touch.release_wait().is_some());
        touch.finish(&mut out);
        use TouchAction::*;
        assert!(matches!(
            out.as_slice(),
            [Down(..), Up(..), Down(..), Up(..)]
        ));
    }

    #[test]
    fn single_report_bounce_is_not_a_tap() {
        let mut touch = reader();
        let mut out = vec![];
        touch.sample((52., 200.), &mut out);
        touch.process_kernel_event(50, EV_SYN, SYN_REPORT, 0, &mut out);
        touch.finish(&mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn portrait_touch_mapping_matches_stock_fb_orientation() {
        let cal = TouchCalibration::default();
        // When calibration yields (fb_x=479, fb_y=0), portrait must be top-left (0, 0).
        let cal_identity = TouchCalibration {
            a: [1, 0, 0, 0, 1, 0, 1],
            fb_w: 480,
            fb_h: 272,
        };
        assert_eq!(cal_identity.map_to_portrait(479, 0), (0.0, 0.0));
        assert_eq!(cal_identity.map_to_portrait(479, 271), (271.0, 0.0));
        assert_eq!(cal_identity.map_to_portrait(0, 0), (0.0, 479.0));
        assert_eq!(cal_identity.map_to_portrait(0, 271), (271.0, 479.0));
        // Sanity check factory calibration stays within bounds for typical 12-bit ADC center (2048, 2048).
        let (cx, cy) = cal.map_to_portrait(2048, 2048);
        assert!((0.0..=271.0).contains(&cx));
        assert!((0.0..=479.0).contains(&cy));
    }

    #[test]
    fn swipe_tracker_distinguishes_swipe_tap_and_vertical_scroll() {
        let mut st = SwipeTracker::default();
        // Horizontal swipe left -> next screen (+1)
        st.on_down(200.0, 200.0);
        assert_eq!(st.on_move(175.0, 202.0, true), None);
        assert_eq!(st.on_move(140.0, 205.0, true), Some(1));
        assert_eq!(st.on_up(120.0, 205.0, true), (true, None));

        // Horizontal swipe right -> prev screen (-1)
        st.on_down(60.0, 220.0);
        assert_eq!(st.on_move(120.0, 225.0, true), Some(-1));
        assert_eq!(st.on_up(140.0, 225.0, true), (true, None));

        // Vertical scroll must NOT trigger swipe
        st.on_down(140.0, 180.0);
        assert_eq!(st.on_move(145.0, 290.0, true), None);
        assert_eq!(st.on_up(148.0, 320.0, true), (false, None));

        // Short tap must NOT trigger swipe
        st.on_down(100.0, 150.0);
        assert_eq!(st.on_up(104.0, 152.0, true), (false, None));

        // Dock-area drag must NOT trigger workspace swipe
        st.on_down(200.0, 445.0);
        assert_eq!(st.on_move(100.0, 445.0, true), None);
    }
}
