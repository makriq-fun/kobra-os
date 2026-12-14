//! Slicer previews are decoded on the file worker, never on the display thread.
//!
//! One worker thread at nice 15 renders toolpaths (see `toolpath`) and falls back
//! to the slicer's embedded thumbnail. Results go to a small PNG cache on the data
//! partition so a restart does not re-parse every file. The large preview of the
//! opened file jumps the queue.
use crate::toolpath::{Filament, LARGE_SIDE, SIDE};
use base64::prelude::{Engine as _, BASE64_STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::collections::VecDeque;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::Duration;

type Pixels = SharedPixelBuffer<Rgba8Pixel>;
/// What the worker produced: the image, if any, and what the slicer recorded.
#[derive(Clone, Debug, Default)]
struct Rendered {
    pixels: Option<Pixels>,
    filament: Filament,
}

type Slot = OnceLock<Rendered>;

#[derive(Clone, Debug)]
pub struct Preview {
    slot: Arc<Slot>,
    path: Option<PathBuf>,
}

impl Preview {
    pub(crate) fn wait(&self) {
        self.slot.wait();
    }

    pub fn pixels(&self) -> Option<Pixels> {
        self.slot.get()?.pixels.clone()
    }

    /// Filament colour from the G-code, for a swatch next to the material.
    pub fn colour(&self) -> Option<[u8; 3]> {
        self.slot.get()?.filament.colour
    }

    /// Material name from the G-code (`filament_type`), for files without metadata.
    pub fn material(&self) -> Option<String> {
        self.slot.get()?.filament.material.clone()
    }

    pub fn ready(&self) -> bool {
        self.slot.get().is_some()
    }

    pub fn same_source(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.slot, &other.slot)
    }

    /// Queues a 150 px render of the same file ahead of list thumbnails. Keep the
    /// returned value while the details page is open; dropping it cancels the job.
    /// Returns `None` for previews that came from Moonraker without a local file.
    pub fn detail(&self) -> Option<Preview> {
        Some(enqueue(self.path.clone()?, LARGE_SIDE, true))
    }
}

static PRINT_ACTIVE: AtomicBool = AtomicBool::new(false);
static CACHE_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Bump when the renderer output changes so stale cache entries are not reused.
const RENDER_VERSION: u32 = 4;
/// List thumbnails take 3–10 KiB, details previews 7–30 KiB: at most ~12 MiB on UDISK.
const CACHE_ENTRIES: usize = 400;

/// Hold G-code previews while a print runs or the print state is unknown.
/// Parsing a large file competes with Klipper for CPU and storage.
pub fn set_print_active(active: bool) {
    PRINT_ACTIVE.store(active, Ordering::Relaxed);
}

/// Enables the on-disk preview cache. Call once at startup; later calls are ignored.
pub fn set_cache_dir(dir: PathBuf) {
    let _ = CACHE_DIR.set(dir);
}

pub(crate) fn schedule(path: PathBuf) -> Preview {
    enqueue(path, SIDE, false)
}

type Job = (PathBuf, usize, Weak<Slot>);

struct Queue {
    jobs: Mutex<VecDeque<Job>>,
    ready: Condvar,
}

// One low-priority worker for both storage sources. Dropped previews leave no work.
fn enqueue(path: PathBuf, side: usize, urgent: bool) -> Preview {
    static QUEUE: OnceLock<Arc<Queue>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let queue = Arc::new(Queue { jobs: Mutex::default(), ready: Condvar::new() });
        let worker = queue.clone();
        std::thread::spawn(move || {
            // Linux nice applies to the calling thread only.
            unsafe {
                libc::nice(15);
            }
            if let Some(dir) = CACHE_DIR.get() {
                prune(dir);
            }
            loop {
                let (path, side, slot) = {
                    let mut jobs = worker.jobs.lock().unwrap();
                    loop {
                        jobs.retain(|(_, _, slot)| slot.strong_count() > 0);
                        if let Some(job) = jobs.pop_front() {
                            break job;
                        }
                        jobs = worker.ready.wait(jobs).unwrap();
                    }
                };
                while PRINT_ACTIVE.load(Ordering::Relaxed) && slot.strong_count() > 0 {
                    std::thread::sleep(Duration::from_secs(1));
                }
                if slot.strong_count() == 0 {
                    continue;
                }
                let pixels = cached_render(&path, side);
                if let Some(slot) = slot.upgrade() {
                    let _ = slot.set(pixels);
                }
            }
        });
        queue
    });
    let slot = Arc::new(Slot::new());
    let job = (path.clone(), side, Arc::downgrade(&slot));
    let mut jobs = queue.jobs.lock().unwrap();
    if urgent {
        jobs.push_front(job);
    } else {
        jobs.push_back(job);
    }
    drop(jobs);
    queue.ready.notify_one();
    Preview { slot, path: Some(path) }
}

fn render(path: &Path, side: usize) -> Rendered {
    let toolpath = File::open(path)
        .ok()
        .and_then(|f| crate::toolpath::render(BufReader::with_capacity(65536, f), side));
    match toolpath {
        Some(r) => Rendered {
            pixels: Some(Pixels::clone_from_slice(&r.rgba, side as u32, side as u32)),
            filament: r.filament,
        },
        None => Rendered { pixels: embedded(path, side), filament: Filament::default() },
    }
}

fn cache_key(path: &Path, side: usize) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    // FNV-1a keeps the key stable across builds, unlike DefaultHasher.
    struct Fnv(u64);
    impl Hasher for Fnv {
        fn finish(&self) -> u64 {
            self.0
        }
        fn write(&mut self, bytes: &[u8]) {
            for b in bytes {
                self.0 = (self.0 ^ *b as u64).wrapping_mul(0x100000001b3);
            }
        }
    }
    let mut h = Fnv(0xcbf29ce484222325);
    (path, meta.len(), mtime.as_nanos(), side, RENDER_VERSION).hash(&mut h);
    Some(format!("{:016x}-{side}.png", h.finish()))
}

fn cached_render(path: &Path, side: usize) -> Rendered {
    let Some(file) = CACHE_DIR.get().zip(cache_key(path, side)).map(|(dir, key)| dir.join(key)) else {
        return render(path, side);
    };
    if let Ok(bytes) = std::fs::read(&file) {
        // An empty entry records that the file has no preview at all.
        if bytes.is_empty() {
            return Rendered::default();
        }
        if let Some(rendered) = read_png(&bytes, side) {
            return rendered;
        }
    }
    let rendered = render(path, side);
    let bytes = write_png(&rendered);
    if let Some(dir) = file.parent() {
        let tmp = file.with_extension("tmp");
        let _ = std::fs::create_dir_all(dir)
            .and_then(|_| std::fs::write(&tmp, bytes))
            .and_then(|_| std::fs::rename(&tmp, &file));
    }
    rendered
}

fn write_png(rendered: &Rendered) -> Vec<u8> {
    let Some(pixels) = &rendered.pixels else { return Vec::new() };
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, pixels.width(), pixels.height());
    enc.set_color(png::ColorType::Rgba);
    enc.set_compression(png::Compression::Fast);
    if let Some([r, g, b]) = rendered.filament.colour {
        let _ = enc.add_text_chunk("filament".into(), format!("#{r:02X}{g:02X}{b:02X}"));
    }
    if let Some(material) = &rendered.filament.material {
        let _ = enc.add_text_chunk("material".into(), material.clone());
    }
    let ok = enc.write_header().and_then(|mut w| w.write_image_data(pixels.as_bytes())).is_ok();
    if ok { out } else { Vec::new() }
}

fn read_png(bytes: &[u8], side: usize) -> Option<Rendered> {
    let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info().ok()?;
    let info = reader.info();
    let text = |key: &str| info.uncompressed_latin1_text.iter().find(|t| t.keyword == key).map(|t| t.text.as_str());
    let filament = Filament {
        colour: text("filament").and_then(crate::toolpath::parse_colour),
        material: text("material").and_then(crate::toolpath::parse_material),
    };
    if info.color_type != png::ColorType::Rgba
        || info.bit_depth != png::BitDepth::Eight
        || info.width.max(info.height) > side as u32
    {
        return None;
    }
    let mut buf = vec![0; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut buf).ok()?;
    buf.truncate(frame.buffer_size());
    Some(Rendered { pixels: Some(Pixels::clone_from_slice(&buf, frame.width, frame.height)), filament })
}

/// Keeps the newest `CACHE_ENTRIES` files; runs once per start on the worker.
fn prune(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<_> = entries
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() <= CACHE_ENTRIES {
        return;
    }
    files.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in &files[CACHE_ENTRIES..] {
        let _ = std::fs::remove_file(path);
    }
}

const MAX_BYTES: usize = 256 * 1024;

pub(crate) fn remote(bytes: &[u8]) -> Option<Preview> {
    let pixels = Some(decode(bytes, SIDE)?);
    Some(Preview { slot: Arc::new(OnceLock::from(Rendered { pixels, filament: Filament::default() })), path: None })
}

/// Repaints a slicer thumbnail in the theme ramp so it matches our own renders:
/// a flat backdrop (Cura, Anycubic) becomes transparent and the model's
/// brightness range is stretched over the same graphite-to-accent scale.
fn stylize(img: &mut image::RgbaImage) {
    let (w, h) = img.dimensions();
    if w < 4 || h < 4 {
        return;
    }
    let corners = [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)].map(|(x, y)| img.get_pixel(x, y).0);
    let dist = |a: [u8; 4], b: [u8; 4]| (0..3).map(|i| a[i].abs_diff(b[i]) as u32).sum::<u32>();
    let backdrop = corners
        .iter()
        .all(|c| c[3] > 200 && dist(*c, corners[0]) < 40)
        .then_some(corners[0]);
    let luma = |p: [u8; 4]| (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0;
    for p in img.pixels_mut() {
        if backdrop.is_some_and(|b| dist(p.0, b) < 36) {
            p.0[3] = 0;
        }
    }
    let (lo, hi) = img
        .pixels()
        .filter(|p| p.0[3] > 0)
        .fold((1f32, 0f32), |(lo, hi), p| (lo.min(luma(p.0)), hi.max(luma(p.0))));
    let span = (hi - lo).max(0.15);
    for p in img.pixels_mut() {
        if p.0[3] == 0 {
            continue;
        }
        let c = crate::toolpath::ramp(0.3 + (luma(p.0) - lo) / span * 0.95);
        p.0 = [c[0] as u8, c[1] as u8, c[2] as u8, p.0[3]];
    }
}

fn decode(bytes: &[u8], side: usize) -> Option<Pixels> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let format = image::guess_format(bytes).ok()?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
        return None;
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(8 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let img = if img.width().max(img.height()) > side as u32 {
        img.thumbnail(side as u32, side as u32)
    } else {
        img
    };
    let mut rgba = img.into_rgba8();
    stylize(&mut rgba);
    Some(Pixels::clone_from_slice(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
    ))
}

fn embedded(path: &Path, side: usize) -> Option<Pixels> {
    let file = File::open(path).ok()?;
    read_header(BufReader::new(file.take(512 * 1024)), side)
}

fn read_header(reader: impl BufRead, side: usize) -> Option<Pixels> {
    let mut blocks = Vec::new();
    let mut current = None;
    for line in reader.split(b'\n') {
        let line = line.ok()?;
        let line = String::from_utf8_lossy(&line);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(comment) = line.strip_prefix(';') else {
            break;
        };
        let mut words = comment.split_ascii_whitespace();
        let Some(first) = words.next() else { continue };
        if matches!(
            first,
            "thumbnail" | "thumbnail_JPG" | "thumbnail_PNG" | "thumbnail_JPEG"
        ) {
            match words.next() {
                Some("begin") => {
                    let width = words
                        .next()
                        .and_then(|s| s.split_once('x'))
                        .and_then(|(w, _)| w.parse::<u32>().ok())
                        .unwrap_or_default();
                    current = Some((width.abs_diff(side as u32), String::new()));
                }
                Some("end") => {
                    if let Some(block) = current.take() {
                        blocks.push(block);
                    }
                }
                _ => {}
            }
        } else if let Some((_, data)) = &mut current {
            data.push_str(first);
        }
    }
    blocks.sort_by_key(|(score, _)| *score);
    blocks
        .into_iter()
        .find_map(|(_, data)| decode(&BASE64_STANDARD.decode(data).ok()?, side))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupted_block_does_not_hide_valid_fallback() {
        let mut png = Vec::new();
        let mut enc = png::Encoder::new(&mut png, 1, 1);
        enc.set_color(png::ColorType::Rgba);
        enc.write_header()
            .unwrap()
            .write_image_data(&[12, 34, 56, 255])
            .unwrap();
        let header=format!("; thumbnail begin 112x112 3\n; ???\n; thumbnail end\n; thumbnail begin 1x1 0\n; {}\n; thumbnail end\nG90\n",BASE64_STANDARD.encode(png));
        assert_eq!(
            read_header(header.as_bytes(), SIDE).unwrap().as_bytes(),
            &[12, 34, 56, 255]
        );
    }

    #[test]
    fn cache_round_trip_keeps_pixels_and_key_tracks_size() {
        let px = Pixels::clone_from_slice(&[1, 2, 3, 255, 4, 5, 6, 0, 7, 8, 9, 128, 0, 0, 0, 0], 2, 2);
        let filament = Filament { colour: Some([0xF2, 0x75, 0x4E]), material: Some("PETG".into()) };
        let rendered = Rendered { pixels: Some(px.clone()), filament };
        let back = read_png(&write_png(&rendered), SIDE).unwrap();
        assert_eq!(back.pixels.unwrap().as_bytes(), px.as_bytes());
        assert_eq!(back.filament, rendered.filament);
        assert!(read_png(&write_png(&rendered), 1).is_none());
        assert!(write_png(&Rendered::default()).is_empty());
        let dir = std::env::temp_dir().join(format!("kobra-preview-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.gcode");
        std::fs::write(&file, "G1 X1 E1\n").unwrap();
        let small = cache_key(&file, SIDE).unwrap();
        assert_ne!(small, cache_key(&file, LARGE_SIDE).unwrap());
        std::fs::write(&file, "G1 X1 E1\nG1 X2 E2\n").unwrap();
        assert_ne!(small, cache_key(&file, SIDE).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
