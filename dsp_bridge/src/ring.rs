//! Shared-memory ring buffer with the factory asymmetric wire layout.
//!
//! Each direction owns one 4 KiB page (`ArmBuf` for ARM -> DSP, `DspBuf` for
//! DSP -> ARM).  Bytes `0x00c..0x0ff4` are payload (4072 bytes).  The last
//! twelve bytes are three u32 fields written exclusively by the page owner:
//!
//! ```text
//! ArmBuf (ARM-written, DSP-read):
//!   +0x00c..0xff3  payload bytes (ARM -> DSP)
//!   +0xff4         arm_read  (ARM consumer cursor in DspBuf)
//!   +0xff8         arm_write (ARM producer cursor in ArmBuf)
//!   +0xffc         arm_state (1 when alive)
//!
//! DspBuf (DSP-written, ARM-read):
//!   +0x00c..0xff3  payload bytes (DSP -> ARM)
//!   +0xff4         dsp_read  (DSP consumer cursor in ArmBuf)
//!   +0xff8         dsp_write (DSP producer cursor in DspBuf)
//!   +0xffc         dsp_state (1 when alive)
//! ```
//!
//! Indices are absolute offsets in `0x00c..0x0ff4`; they wrap to `0x00c`.
//! One byte is kept free so that `read == write` always means "empty".
//!
//! All header accesses use volatile reads/writes and an ARM `DMB` barrier
//! (`atomic::fence`) at publish/consume points.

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
        fence(Ordering::Acquire);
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

    /// Publish all three footer words with full memory barriers.
    pub fn init(&self, read: u32, write: u32, state: u32) {
        fence(Ordering::SeqCst);
        self.store_u32(HDR_READ, normalize(read));
        self.store_u32(HDR_WRITE, normalize(write));
        fence(Ordering::SeqCst);
        self.store_u32(HDR_STATE, state);
        fence(Ordering::SeqCst);
    }

    /// Update the owner's footer words (`read`, `write`, `state`) after writing
    /// payload bytes or consuming bytes from the peer's page.
    pub fn write_footer(&self, read: u32, write: u32, state: u32) -> Result<()> {
        let read = checked_index(read)?;
        let write = checked_index(write)?;
        fence(Ordering::SeqCst);
        self.store_u32(HDR_READ, read);
        self.store_u32(HDR_WRITE, write);
        self.store_u32(HDR_STATE, state);
        fence(Ordering::SeqCst);
        Ok(())
    }

    /// Free payload bytes currently available between `write_idx` and
    /// `peer_read_idx`, reserving one byte so full and empty remain distinct.
    pub fn available_space(write_idx: u32, peer_read_idx: u32) -> Result<usize> {
        let write = checked_index(write_idx)?;
        let read = checked_index(peer_read_idx)?;
        Ok(DATA_LEN - distance(write, read) - 1)
    }

    /// Copy as many bytes from `data` as fit in this owner-written page between
    /// `write_idx` and the peer's consumer index `peer_read_idx`, reserving one
    /// byte so full and empty remain distinguishable.  Does not write the footer;
    /// callers publish the updated footer after copying.
    pub fn write_bytes(
        &self,
        write_idx: u32,
        peer_read_idx: u32,
        data: &[u8],
    ) -> Result<(usize, u32)> {
        let write = checked_index(write_idx)?;
        let n = data.len().min(Self::available_space(write, peer_read_idx)?);
        if n == 0 {
            return Ok((0, write));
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
        fence(Ordering::Release);
        Ok((n, advance(write, n)))
    }

    /// Copy readable bytes from this peer-written page between `local_read_idx`
    /// and `peer_write_idx`.  Never writes to this page.
    pub fn read_bytes(
        &self,
        local_read_idx: u32,
        peer_write_idx: u32,
        out: &mut [u8],
    ) -> Result<(usize, u32)> {
        let read = checked_index(local_read_idx)?;
        let write = checked_index(peer_write_idx)?;
        fence(Ordering::Acquire);
        let n = out.len().min(distance(write, read));
        if n == 0 {
            return Ok((0, read));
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
        Ok((n, advance(read, n)))
    }

    pub fn validate(&self) -> Result<()> {
        let h = self.header();
        checked_index(h.read)?;
        checked_index(h.write)?;
        Ok(())
    }

    /// Single-page self-loop write (for standalone ring unit/selftest checks).
    pub fn write(&self, data: &[u8]) -> Result<usize> {
        let h = self.header();
        let (n, next_write) = self.write_bytes(h.write, h.read, data)?;
        if n != 0 {
            self.set_write_index(next_write);
        }
        Ok(n)
    }

    /// Single-page self-loop read (for standalone ring unit/selftest checks).
    pub fn read(&self, out: &mut [u8]) -> Result<usize> {
        let h = self.header();
        let (n, next_read) = self.read_bytes(h.read, h.write, out)?;
        if n != 0 {
            self.set_read_index(next_read);
        }
        Ok(n)
    }

    pub fn dump(&self, name: &str) {
        let h = self.header();
        crate::log_info!(
            "ring {}: read=0x{:x} write=0x{:x} state={}",
            name,
            h.read,
            h.write,
            h.state,
        );
    }
}

pub fn checked_index(index: u32) -> Result<u32> {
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
        DATA_START as u32
    }
}

pub fn advance(index: u32, n: usize) -> u32 {
    let rel = (index as usize - DATA_START + n) % DATA_LEN;
    (DATA_START + rel) as u32
}

pub fn distance(from: u32, to: u32) -> usize {
    let f = from as usize;
    let t = to as usize;
    if f >= t {
        f - t
    } else {
        f + DATA_LEN - t
    }
}

/// Update a tracked peer consumer index monotonically toward our producer
/// index `write_idx`, ignoring stale or out-of-range values.
pub fn advance_consumer(write_idx: u32, current_read: u32, candidate: u32) -> u32 {
    if checked_index(candidate).is_err() {
        return current_read;
    }
    if distance(write_idx, candidate) < distance(write_idx, current_read) {
        candidate
    } else {
        current_read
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
    fn write_read_roundtrip() {
        let mut p = page();
        let r = unsafe { SharedRing::new(p.0.as_mut_ptr()) };
        r.init(DATA_START as u32, DATA_START as u32, 1);
        let data: Vec<u8> = (0..1000).map(|i| (i % 251) as u8).collect();
        assert_eq!(r.write(&data).unwrap(), data.len());
        let mut out = vec![0u8; data.len()];
        assert_eq!(r.read(&mut out).unwrap(), data.len());
        assert_eq!(out, data);
        assert_eq!(r.read(&mut out).unwrap(), 0);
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

    #[test]
    fn asymmetric_pages_never_cross_write_and_handle_wrap() {
        let mut arm_mem = page();
        let mut dsp_mem = page();
        let arm = unsafe { SharedRing::new(arm_mem.0.as_mut_ptr()) };
        let dsp = unsafe { SharedRing::new(dsp_mem.0.as_mut_ptr()) };
        arm.init(DATA_START as u32, DATA_START as u32, 1);
        dsp.init(DATA_START as u32, DATA_START as u32, 1);

        let mut arm_write = DATA_START as u32;
        let mut arm_read = DATA_START as u32;
        let mut dsp_write = DATA_START as u32;
        let mut dsp_read = DATA_START as u32;

        for round in 0..200u32 {
            let payload: Vec<u8> = (0..37).map(|i| ((round + i) % 251) as u8).collect();
            // ARM writes to ArmBuf using DSP's read index from DspBuf + 0xff4.
            let (n, next_aw) = arm.write_bytes(arm_write, dsp_read, &payload).unwrap();
            assert_eq!(n, payload.len());
            arm_write = next_aw;
            arm.write_footer(arm_read, arm_write, 1).unwrap();

            // DSP reads from ArmBuf using ARM's write index from ArmBuf + 0xff8.
            let arm_hdr = arm.header();
            let mut rx = vec![0u8; 64];
            let (got, next_dr) = arm.read_bytes(dsp_read, arm_hdr.write, &mut rx).unwrap();
            assert_eq!(&rx[..got], payload.as_slice());
            dsp_read = next_dr;

            // DSP writes reply to DspBuf using ARM's read index from ArmBuf + 0xff4.
            let (wn, next_dw) = dsp.write_bytes(dsp_write, arm_hdr.read, &payload).unwrap();
            assert_eq!(wn, payload.len());
            dsp_write = next_dw;
            dsp.write_footer(dsp_read, dsp_write, 1).unwrap();

            // ARM reads reply from DspBuf (without ever writing to DspBuf!).
            let dsp_before = dsp.header();
            let (rn, next_ar) = dsp
                .read_bytes(arm_read, dsp_before.write, &mut rx)
                .unwrap();
            assert_eq!(&rx[..rn], payload.as_slice());
            arm_read = next_ar;
            arm.write_footer(arm_read, arm_write, 1).unwrap();
            assert_eq!(dsp.header(), dsp_before);
        }
    }

    #[test]
    fn monotonic_consumer_ignores_stale_and_invalid_values() {
        let w = DATA_START as u32 + 200;
        let r0 = DATA_START as u32 + 50;
        let r1 = DATA_START as u32 + 120;
        // Advances from 50 -> 120.
        assert_eq!(advance_consumer(w, r0, r1), r1);
        // Stale 50 does not regress 120.
        assert_eq!(advance_consumer(w, r1, r0), r1);
        // Invalid value ignored.
        assert_eq!(advance_consumer(w, r1, 0), r1);
        assert_eq!(advance_consumer(w, r1, DATA_END as u32), r1);
        // Catching up to write_idx works.
        assert_eq!(advance_consumer(w, r1, w), w);
    }

    #[test]
    fn available_space_matches_empty_full_and_wrapped_ring() {
        let start = DATA_START as u32;
        assert_eq!(SharedRing::available_space(start, start).unwrap(), DATA_LEN - 1);
        assert_eq!(
            SharedRing::available_space(start + 100, start).unwrap(),
            DATA_LEN - 101
        );
        // Wrapped: write < read with 1 byte left (full).
        assert_eq!(
            SharedRing::available_space(start + 9, start + 10).unwrap(),
            0
        );
        // Wrapped across DATA_END: write at DATA_END - 1, read at DATA_START -> full.
        assert_eq!(
            SharedRing::available_space((DATA_END - 1) as u32, start).unwrap(),
            0
        );
    }
}
