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

use crate::error::{Error, Result};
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
        unsafe { u32::from_le(ptr::read_volatile(self.base.add(off) as *const u32)) }
    }

    fn store_u32(&self, off: usize, value: u32) {
        unsafe { ptr::write_volatile(self.base.add(off) as *mut u32, value.to_le()) }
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

    pub fn validate(&self) -> Result<()> {
        self.indices().map(|_| ())
    }

    fn indices(&self) -> Result<(u32, u32)> {
        let read = checked_index(self.load_u32(HDR_READ))?;
        let write = checked_index(self.load_u32(HDR_WRITE))?;
        fence(Ordering::Acquire);
        Ok((read, write))
    }

    /// Copy as much as fits, leaving one byte free to distinguish full from empty.
    pub fn write(&self, data: &[u8]) -> Result<usize> {
        let (read, write) = self.indices()?;
        let n = data.len().min(DATA_LEN - distance(write, read) - 1);
        if n == 0 {
            return Ok(0);
        }
        let first = n.min(DATA_END - write as usize);
        unsafe {
            ptr::copy_nonoverlapping(data.as_ptr(), self.base.add(write as usize), first);
            ptr::copy_nonoverlapping(
                data.as_ptr().add(first),
                self.base.add(DATA_START),
                n - first,
            );
        }
        self.set_write_index(advance(write, n));
        Ok(n)
    }

    /// Copy readable bytes without acknowledging them.
    pub(crate) fn peek(&self, out: &mut [u8]) -> Result<usize> {
        let (read, write) = self.indices()?;
        let n = out.len().min(distance(write, read));
        if n == 0 {
            return Ok(0);
        }
        let first = n.min(DATA_END - read as usize);
        unsafe {
            ptr::copy_nonoverlapping(self.base.add(read as usize), out.as_mut_ptr(), first);
            ptr::copy_nonoverlapping(
                self.base.add(DATA_START),
                out.as_mut_ptr().add(first),
                n - first,
            );
        }
        Ok(n)
    }

    pub(crate) fn consume(&self, n: usize) -> Result<()> {
        let (read, write) = self.indices()?;
        if n > distance(write, read) {
            return Err(Error::protocol("ring consumption exceeds available data"));
        }
        if n != 0 {
            self.set_read_index(advance(read, n));
        }
        Ok(())
    }

    pub fn read(&self, out: &mut [u8]) -> Result<usize> {
        let n = self.peek(out)?;
        if n != 0 {
            self.consume(n)?;
        }
        Ok(n)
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

fn checked_index(index: u32) -> Result<u32> {
    if (DATA_START..DATA_END).contains(&(index as usize)) {
        Ok(index)
    } else {
        Err(Error::protocol(format!("invalid ring index 0x{index:x}")))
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
        assert_eq!(r.read(&mut out).unwrap(), 0);
    }

    #[test]
    fn write_read_roundtrip() {
        let mut p = page();
        let r = unsafe { SharedRing::new(p.0.as_mut_ptr()) };
        r.init(DATA_START as u32, DATA_START as u32, 1);
        let data: Vec<u8> = (0..1000).map(|i| (i % 251) as u8).collect();
        assert_eq!(r.write(&data).unwrap(), data.len());
        assert_eq!(r.available(), data.len());
        let mut out = vec![0u8; data.len()];
        assert_eq!(r.read(&mut out).unwrap(), data.len());
        assert_eq!(out, data);
        assert_eq!(r.available(), 0);
    }

    #[test]
    fn wrap_around_preserves_bytes() {
        let mut p = page();
        let r = unsafe { SharedRing::new(p.0.as_mut_ptr()) };
        r.init(DATA_START as u32, DATA_START as u32, 1);
        let first = vec![0xAAu8; DATA_LEN - 100];
        assert_eq!(r.write(&first).unwrap(), first.len());
        let mut sink = vec![0u8; first.len()];
        assert_eq!(r.read(&mut sink).unwrap(), first.len());
        assert_eq!(sink, first);
        let second = vec![0x55u8; 200];
        assert_eq!(r.write(&second).unwrap(), second.len());
        let mut out = vec![0u8; 200];
        assert_eq!(r.read(&mut out).unwrap(), 200);
        assert_eq!(out, second);
    }

    #[test]
    fn full_ring_reserves_one_byte() {
        let mut p = page();
        let r = unsafe { SharedRing::new(p.0.as_mut_ptr()) };
        r.init(DATA_START as u32, DATA_START as u32, 1);
        let data = vec![1u8; DATA_LEN];
        assert_eq!(r.write(&data).unwrap(), DATA_LEN - 1);
        assert_eq!(r.write(&data).unwrap(), 0);
        let mut out = vec![0u8; DATA_LEN];
        assert_eq!(r.read(&mut out).unwrap(), DATA_LEN - 1);
    }

    #[test]
    fn corrupt_header_is_rejected_without_writing() {
        let mut p = page();
        let r = unsafe { SharedRing::new(p.0.as_mut_ptr()) };
        r.init(DATA_START as u32, DATA_START as u32, 1);
        r.store_u32(HDR_READ, 0);
        assert!(r.write(b"x").is_err());
        assert!(r.read(&mut [0]).is_err());
        assert_eq!(r.header().read, 0);
    }
}
