//! Shared-memory ring buffer with the factory wire layout.
//!
//! A ring occupies one 4 KiB page.  Bytes `0x00c..0x0ff4` are payload.  The
//! last twelve bytes are three u32 fields:
//!
//! ```text
//! +0xff4  read  index (consumer)
//! +0xff8  write index (producer)
//! +0xffc  state (1 or 2 when the owner is alive)
//! ```
//!
//! Indices are absolute offsets in `0x00c..0x0ff4`; they wrap to `0x00c`.
//! One byte is kept free so that `read == write` always means "empty".
//!
//! All header accesses use volatile reads/writes and an ARM `DMB` barrier
//! (`atomic::fence(SeqCst)`) at publish/consume points.

use core::ptr;
use core::sync::atomic::{fence, Ordering};

pub const PAGE_SIZE: usize = 0x1000;
pub const DATA_START: usize = 0x00c;
pub const DATA_END: usize = 0x0ff4;
pub const DATA_LEN: usize = DATA_END - DATA_START;
pub const HDR_READ: usize = 0x0ff4;
pub const HDR_WRITE: usize = 0x0ff8;
pub const HDR_STATE: usize = 0x0ffc;

#[derive(Clone, Copy, Debug, Default)]
pub struct RingHeader {
    pub read: u32,
    pub write: u32,
    pub state: u32,
}

/// A view over one ring page.  The pointer must be page-aligned and remain
/// valid for the lifetime of the object.
pub struct SharedRing {
    base: *mut u8,
}

unsafe impl Send for SharedRing {}

impl SharedRing {
    /// # Safety
    /// `base` must point to a writable, page-aligned 4 KiB region that is
    /// shared with the DSP and lives at least as long as this object.
    pub unsafe fn new(base: *mut u8) -> Self {
        debug_assert_eq!(base as usize & (PAGE_SIZE - 1), 0);
        Self { base }
    }

    pub fn base(&self) -> *mut u8 {
        self.base
    }

    fn load_u32(&self, off: usize) -> u32 {
        unsafe { ptr::read_volatile(self.base.add(off) as *const u32) }
    }

    fn store_u32(&self, off: usize, value: u32) {
        unsafe { ptr::write_volatile(self.base.add(off) as *mut u32, value) }
    }

    pub fn header(&self) -> RingHeader {
        let read = self.load_u32(HDR_READ);
        let write = self.load_u32(HDR_WRITE);
        let state = self.load_u32(HDR_STATE);
        RingHeader { read, write, state }
    }

    pub fn read_index(&self) -> u32 {
        normalize(self.load_u32(HDR_READ))
    }

    pub fn write_index(&self) -> u32 {
        normalize(self.load_u32(HDR_WRITE))
    }

    pub fn state(&self) -> u32 {
        self.load_u32(HDR_STATE)
    }

    pub fn set_state(&self, state: u32) {
        fence(Ordering::SeqCst);
        self.store_u32(HDR_STATE, state);
        fence(Ordering::SeqCst);
    }

    pub fn set_read_index(&self, index: u32) {
        fence(Ordering::SeqCst);
        self.store_u32(HDR_READ, normalize(index));
        fence(Ordering::SeqCst);
    }

    pub fn set_write_index(&self, index: u32) {
        fence(Ordering::SeqCst);
        self.store_u32(HDR_WRITE, normalize(index));
        fence(Ordering::SeqCst);
    }

    pub fn init(&self, read: u32, write: u32, state: u32) {
        // Data is not cleared: the first frame overwrites it before the
        // producer publishes the new write index.
        self.store_u32(HDR_READ, normalize(read));
        self.store_u32(HDR_WRITE, normalize(write));
        fence(Ordering::SeqCst);
        self.store_u32(HDR_STATE, state);
        fence(Ordering::SeqCst);
    }

    pub fn available(&self) -> usize {
        let read = self.read_index();
        let write = self.write_index();
        distance(write, read)
    }

    pub fn free(&self) -> usize {
        let read = self.read_index();
        let write = self.write_index();
        if read == write {
            DATA_LEN
        } else {
            distance(read, write)
        }
    }

    /// Copy as much of `data` as fits.  Returns the number of bytes accepted.
    /// A full ring leaves one byte unused, so an empty and a full ring are
    /// distinguishable.
    pub fn write(&self, data: &[u8]) -> usize {
        if data.is_empty() {
            return 0;
        }
        let free = self.free();
        if free <= 1 {
            return 0;
        }
        let n = core::cmp::min(data.len(), free - 1);
        let start = self.write_index();
        let end = advance(start, n);
        fence(Ordering::Acquire);

        if end > start {
            unsafe {
                ptr::copy_nonoverlapping(
                    data.as_ptr(),
                    self.base.add(DATA_START + (start as usize - DATA_START)),
                    n,
                );
            }
        } else {
            let first = DATA_END - start as usize;
            unsafe {
                ptr::copy_nonoverlapping(
                    data.as_ptr(),
                    self.base.add(start as usize),
                    first,
                );
                ptr::copy_nonoverlapping(
                    data.as_ptr().add(first),
                    self.base.add(DATA_START),
                    n - first,
                );
            }
        }

        fence(Ordering::Release);
        self.store_u32(HDR_WRITE, end);
        fence(Ordering::SeqCst);
        n
    }

    /// Copy up to `out.len()` available bytes.  Returns the number consumed.
    pub fn read(&self, out: &mut [u8]) -> usize {
        if out.is_empty() {
            return 0;
        }
        let avail = self.available();
        if avail == 0 {
            return 0;
        }
        let n = core::cmp::min(out.len(), avail);
        let start = self.read_index();
        let end = advance(start, n);
        fence(Ordering::Acquire);

        if end > start {
            unsafe {
                ptr::copy_nonoverlapping(
                    self.base.add(start as usize),
                    out.as_mut_ptr(),
                    n,
                );
            }
        } else {
            let first = DATA_END - start as usize;
            unsafe {
                ptr::copy_nonoverlapping(
                    self.base.add(start as usize),
                    out.as_mut_ptr(),
                    first,
                );
                ptr::copy_nonoverlapping(
                    self.base.add(DATA_START),
                    out.as_mut_ptr().add(first),
                    n - first,
                );
            }
        }

        fence(Ordering::Release);
        self.store_u32(HDR_READ, end);
        fence(Ordering::SeqCst);
        n
    }

    pub fn dump(&self, name: &str) {
        let h = self.header();
        crate::log_info!(
            "ring {}: read=0x{:x} write=0x{:x} state={} avail={} free={}",
            name,
            h.read,
            h.write,
            h.state,
            self.available(),
            self.free()
        );
    }
}

fn normalize(index: u32) -> u32 {
    let i = index as usize;
    if i >= DATA_START && i < DATA_END {
        index
    } else {
        // A corrupt or freshly zeroed header is treated as an empty ring at
        // the canonical start.  Callers log the raw header separately.
        DATA_START as u32
    }
}

fn advance(index: u32, n: usize) -> u32 {
    let rel = (index as usize - DATA_START + n) % DATA_LEN;
    (DATA_START + rel) as u32
}

fn distance(from: u32, to: u32) -> usize {
    let f = from as usize;
    let t = to as usize;
    if f >= t {
        f - t
    } else {
        f + DATA_LEN - t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(4096))]
    struct Page([u8; PAGE_SIZE]);

    fn page() -> Page {
        Page([0u8; PAGE_SIZE])
    }

    #[test]
    fn empty_ring_has_full_free_space() {
        let mut p = page();
        let r = unsafe { SharedRing::new(p.0.as_mut_ptr()) };
        r.init(DATA_START as u32, DATA_START as u32, 1);
        assert_eq!(r.available(), 0);
        assert_eq!(r.free(), DATA_LEN);
        let mut out = [0u8; 8];
        assert_eq!(r.read(&mut out), 0);
    }

    #[test]
    fn write_read_roundtrip() {
        let mut p = page();
        let r = unsafe { SharedRing::new(p.0.as_mut_ptr()) };
        r.init(DATA_START as u32, DATA_START as u32, 1);
        let data: Vec<u8> = (0..1000).map(|i| (i % 251) as u8).collect();
        assert_eq!(r.write(&data), data.len());
        assert_eq!(r.available(), data.len());
        let mut out = vec![0u8; data.len()];
        assert_eq!(r.read(&mut out), data.len());
        assert_eq!(out, data);
        assert_eq!(r.available(), 0);
    }

    #[test]
    fn wrap_around_preserves_bytes() {
        let mut p = page();
        let r = unsafe { SharedRing::new(p.0.as_mut_ptr()) };
        r.init(DATA_START as u32, DATA_START as u32, 1);
        let first = vec![0xAAu8; DATA_LEN - 100];
        assert_eq!(r.write(&first), first.len());
        let mut sink = vec![0u8; first.len()];
        assert_eq!(r.read(&mut sink), first.len());
        assert_eq!(sink, first);
        let second = vec![0x55u8; 200];
        assert_eq!(r.write(&second), second.len());
        let mut out = vec![0u8; 200];
        assert_eq!(r.read(&mut out), 200);
        assert_eq!(out, second);
    }

    #[test]
    fn full_ring_reserves_one_byte() {
        let mut p = page();
        let r = unsafe { SharedRing::new(p.0.as_mut_ptr()) };
        r.init(DATA_START as u32, DATA_START as u32, 1);
        let data = vec![1u8; DATA_LEN];
        assert_eq!(r.write(&data), DATA_LEN - 1);
        assert_eq!(r.write(&data), 0);
        let mut out = vec![0u8; DATA_LEN];
        assert_eq!(r.read(&mut out), DATA_LEN - 1);
    }

    #[test]
    fn corrupt_header_is_normalized() {
        let mut p = page();
        let r = unsafe { SharedRing::new(p.0.as_mut_ptr()) };
        r.init(0, 0, 0);
        assert_eq!(r.read_index(), DATA_START as u32);
        assert_eq!(r.write_index(), DATA_START as u32);
    }
}
