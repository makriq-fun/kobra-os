//! Slicer previews are decoded on the file worker, never on the display thread.
use crate::toolpath::SIDE;
use base64::prelude::{Engine as _, BASE64_STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, OnceLock, Weak};
use std::time::Duration;

type Pixels = SharedPixelBuffer<Rgba8Pixel>;
type Slot = OnceLock<Option<Pixels>>;

#[derive(Clone, Debug)]
pub struct Preview(Arc<Slot>);

impl Preview {
    pub(crate) fn wait(&self) {
        self.0.wait();
    }

    pub fn pixels(&self) -> Option<Pixels> {
        self.0.get()?.clone()
    }

    pub fn ready(&self) -> bool {
        self.0.get().is_some()
    }

    pub fn same_source(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

static PRINT_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Hold G-code previews while a print runs or the print state is unknown.
/// Parsing a large file competes with Klipper for CPU and storage.
pub fn set_print_active(active: bool) {
    PRINT_ACTIVE.store(active, Ordering::Relaxed);
}

// One low-priority worker for both storage sources. Dropped files leave no queued work.
pub(crate) fn schedule(path: PathBuf) -> Preview {
    type Job = (PathBuf, Weak<Slot>);
    static QUEUE: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::spawn(move || {
            // Linux nice applies to the calling thread only.
            unsafe {
                libc::nice(15);
            }
            for (path, slot) in rx {
                while PRINT_ACTIVE.load(Ordering::Relaxed) && slot.strong_count() > 0 {
                    std::thread::sleep(Duration::from_secs(1));
                }
                if slot.strong_count() == 0 {
                    continue;
                }
                let pixels = File::open(&path)
                    .ok()
                    .and_then(|f| crate::toolpath::render(BufReader::with_capacity(65536, f)))
                    .map(|rgba| Pixels::clone_from_slice(&rgba, SIDE as u32, SIDE as u32))
                    .or_else(|| embedded(&path));
                if let Some(slot) = slot.upgrade() {
                    let _ = slot.set(pixels);
                }
            }
        });
        tx
    });
    let slot = Arc::new(Slot::new());
    let _ = queue.send((path, Arc::downgrade(&slot)));
    Preview(slot)
}

const MAX_BYTES: usize = 256 * 1024;

pub(crate) fn remote(bytes: &[u8]) -> Option<Preview> {
    Some(Preview(Arc::new(OnceLock::from(Some(decode(bytes)?)))))
}

fn decode(bytes: &[u8]) -> Option<Pixels> {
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
    let img = if img.width().max(img.height()) > SIDE as u32 {
        img.thumbnail(SIDE as u32, SIDE as u32)
    } else {
        img
    };
    let rgba = img.into_rgba8();
    Some(Pixels::clone_from_slice(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
    ))
}

fn embedded(path: &Path) -> Option<Pixels> {
    let file = File::open(path).ok()?;
    read_header(BufReader::new(file.take(512 * 1024)))
}

fn read_header(reader: impl BufRead) -> Option<Pixels> {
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
                    current = Some((width.abs_diff(SIDE as u32), String::new()));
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
        .find_map(|(_, data)| decode(&BASE64_STANDARD.decode(data).ok()?))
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
            read_header(header.as_bytes()).unwrap().as_bytes(),
            &[12, 34, 56, 255]
        );
    }
}
