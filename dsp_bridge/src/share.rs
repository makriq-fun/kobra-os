//! Safe wrapper around `/dev/dsp_debug` and the 4 KiB share-space pages.
//!
//! The application maps descriptor base1 read/write and base0 read-only.  It then exchanges the two ring physical addresses and a
//! state word in the last 12 bytes of the page (`0xff4`, `0xff8`, `0xffc`).
//! This module reproduces that sequence and exposes only offset-based access.

use std::ffi::CString;
use std::io;
use std::os::fd::AsRawFd;
use std::ptr;

use crate::error::{Error, Result};
use crate::ffi::{
    self, cvt, cvt_ptr, OffT, RawFd, DSP_DEBUG_GET_INFO, DSP_DEBUG_SET_INFO, MAP_SHARED, O_CLOEXEC,
    O_RDWR, PROT_READ, PROT_WRITE,
};
use crate::log_warn;

pub const PAGE_SIZE: usize = 0x1000;
pub const SHARE_INFO_WORDS: usize = 13;
pub const BOOTSTRAP_DSP_ADDR: usize = 0xff4;
pub const BOOTSTRAP_ARM_ADDR: usize = 0xff8;
pub const BOOTSTRAP_STATE: usize = 0xffc;

#[derive(Clone, Copy, Debug)]
pub struct ShareInfo {
    pub words: [u32; SHARE_INFO_WORDS],
}

impl ShareInfo {
    pub fn base0(&self) -> u32 {
        self.words[0]
    }
    pub fn size0(&self) -> u32 {
        self.words[1]
    }
    pub fn base1(&self) -> u32 {
        self.words[2]
    }
    pub fn size1(&self) -> u32 {
        self.words[3]
    }
    pub fn base2(&self) -> u32 {
        self.words[4]
    }
    pub fn size2(&self) -> u32 {
        self.words[5]
    }
}

pub struct ShareSpace {
    fd: RawFd,
    page_rw: *mut u8,
    page_ro: *const u8,
    first_info: ShareInfo,
    second_info: ShareInfo,
    restore: Option<ShareInfo>,
}

// The mapping is process-wide and accessed by one bridge thread at a time.
unsafe impl Send for ShareSpace {}

impl ShareSpace {
    pub fn open() -> Result<Self> {
        let path = CString::new("/dev/dsp_debug").unwrap();
        // Match the factory app: O_SYNC | O_NONBLOCK | O_RDWR.
        let flags = 0x101802 | O_CLOEXEC;
        let fd = unsafe { ffi::open(path.as_ptr(), flags) };
        if fd < 0 {
            return Err(Error::Io(io::Error::last_os_error()));
        }
        crate::log_debug!("share: opened fd={fd} flags=0x{flags:x}");
        let mut space = Self {
            fd,
            restore: None,
            page_rw: ptr::null_mut(),
            page_ro: ptr::null(),
            first_info: ShareInfo {
                words: [0; SHARE_INFO_WORDS],
            },
            second_info: ShareInfo {
                words: [0; SHARE_INFO_WORDS],
            },
        };
        let original = space.get_info()?;
        space.restore = Some(original);
        space.first_info = original;
        space.select_page(original, 2)?;
        space.page_rw = map_page(fd, PROT_READ | PROT_WRITE)
            .map_err(|e| Error::protocol(format!("mmap base1 RW: {e}")))?;
        space.second_info = space.get_info()?;
        space.select_page(space.second_info, 0)?;
        space.page_ro =
            map_page(fd, PROT_READ).map_err(|e| Error::protocol(format!("mmap base0 RO: {e}")))?;
        space.restore_selector()?;
        Ok(space)
    }

    fn get_info(&self) -> Result<ShareInfo> {
        let mut words = [0u32; SHARE_INFO_WORDS];
        unsafe {
            cvt(ffi::ioctl(self.fd, DSP_DEBUG_GET_INFO, words.as_mut_ptr()))?;
        }
        Ok(ShareInfo { words })
    }

    fn select_page(&self, mut info: ShareInfo, base_word: usize) -> Result<()> {
        let base = info.words[base_word];
        if base == 0
            || base as usize % PAGE_SIZE != 0
            || info.words[base_word + 1] < PAGE_SIZE as u32
        {
            return Err(Error::protocol("invalid share-page descriptor"));
        }
        info.words[6] = base;
        crate::log_info!("dsp_debug SET_INFO word6=0x{base:08x}; mmap len=4096 offset=0");
        self.set_info(info)
    }

    fn set_info(&self, info: ShareInfo) -> Result<()> {
        unsafe {
            cvt(ffi::ioctl(self.fd, DSP_DEBUG_SET_INFO, info.words.as_ptr()))?;
        }
        Ok(())
    }

    fn restore_selector(&mut self) -> Result<()> {
        if let Some(info) = self.restore {
            self.set_info(info)?;
            self.restore = None;
        }
        Ok(())
    }

    /// Map the share page read-only and copy one page.  Does not call
    /// ioctl(3), so it is safe while the factory application is running.
    pub fn read_page_only() -> Result<Vec<u8>> {
        let path = CString::new("/dev/dsp_debug").unwrap();
        let fd = unsafe { ffi::open(path.as_ptr(), O_RDWR | O_CLOEXEC) };
        if fd < 0 {
            return Err(Error::Io(io::Error::last_os_error()));
        }
        let mut info = [0u32; SHARE_INFO_WORDS];
        let rc = unsafe { ffi::ioctl(fd, DSP_DEBUG_GET_INFO, info.as_mut_ptr()) };
        if rc < 0 {
            let e = io::Error::last_os_error();
            unsafe {
                let _ = ffi::close(fd);
            }
            return Err(e.into());
        }
        let ptr = map_page(fd, PROT_READ);
        let ptr = match ptr {
            Ok(p) => p as *const u8,
            Err(e) => {
                unsafe {
                    let _ = ffi::close(fd);
                }
                return Err(e.into());
            }
        };
        let mut out = vec![0u8; PAGE_SIZE];
        unsafe {
            ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), PAGE_SIZE);
            let _ = ffi::munmap(ptr as *mut _, PAGE_SIZE);
            let _ = ffi::close(fd);
        }
        Ok(out)
    }

    /// Read the 0x34-byte descriptor without mmap or ioctl(3).  Safe to call
    /// while the factory application is running.
    pub fn read_info_only() -> Result<ShareInfo> {
        let path = CString::new("/dev/dsp_debug").unwrap();
        let fd = unsafe { ffi::open(path.as_ptr(), O_RDWR | O_CLOEXEC) };
        if fd < 0 {
            return Err(Error::Io(io::Error::last_os_error()));
        }
        let mut info = [0u32; SHARE_INFO_WORDS];
        let rc = unsafe { ffi::ioctl(fd, DSP_DEBUG_GET_INFO, info.as_mut_ptr()) };
        unsafe {
            let _ = ffi::close(fd);
        }
        cvt(rc)?;
        Ok(ShareInfo { words: info })
    }

    /// Validate the mapping of the already selected RO page without touching it.
    pub fn verify_stock_ro_mapping() -> Result<()> {
        crate::dsp::DspTransport::check_platform()?;
        if std::fs::read_to_string("/proc/sys/kernel/osrelease")?.trim() != "5.4.61-ab619"
            || !crate::proc::app_running()?
        {
            return Err(Error::invalid(
                "expected the reviewed kernel and running factory app",
            ));
        }
        let info = Self::read_info_only()?;
        if info.base0() != 0x42100000
            || info.size0() != PAGE_SIZE as u32
            || info.words[6] != info.base0()
        {
            return Err(Error::protocol("factory read-only page is not selected"));
        }
        let file = std::fs::File::open("/dev/dsp_debug")?;
        let page = map_page(file.as_raw_fd(), PROT_READ)?;
        let range = format!("{:08x}-{:08x}", page as usize, page as usize + PAGE_SIZE);
        let maps = std::fs::read_to_string("/proc/self/maps");
        unsafe { cvt(ffi::munmap(page.cast(), PAGE_SIZE))? };
        let maps = maps?;
        let expected = format!("{range} r--s {:08x} ", info.base0());
        let mapping = maps
            .lines()
            .find(|line| line.starts_with(&expected) && line.ends_with(" /dev/dsp_debug"))
            .ok_or_else(|| {
                Error::protocol("unexpected read-only VMA; selector may have changed")
            })?;
        if Self::read_info_only()?.words != info.words {
            return Err(Error::protocol(
                "DSP_DEBUG descriptor changed during the check",
            ));
        }
        println!("mmap/munmap verified without touching the page: {mapping}");
        Ok(())
    }

    pub fn first_info(&self) -> ShareInfo {
        self.first_info
    }
    pub fn second_info(&self) -> ShareInfo {
        self.second_info
    }
    pub fn fd(&self) -> RawFd {
        self.fd
    }
    pub fn page_rw(&self) -> *mut u8 {
        self.page_rw
    }
    pub fn page_ro(&self) -> *const u8 {
        self.page_ro
    }

    pub(crate) fn writable_bootstrap(&self) -> (u32, u32, u32) {
        unsafe { load_bootstrap(self.page_rw) }
    }

    pub fn read_bootstrap(&self) -> (u32, u32, u32) {
        unsafe { load_bootstrap(self.page_ro) }
    }

    pub fn write_bootstrap(&mut self, dsp_addr: u32, arm_addr: u32, state: u32) {
        unsafe {
            publish_bootstrap(self.page_rw, dsp_addr, arm_addr, state);
        }
    }

    /// The factory app uses state=2 when the page already contains a live
    /// session and state=1 for a cold start.
    pub fn next_state(&self) -> u32 {
        let (_, _, state) = unsafe { load_bootstrap(self.page_rw) };
        if state == 1 || state == 2 {
            2
        } else {
            1
        }
    }

    pub fn dump(&self) {
        crate::log_info!(
            "share: first_info base=0x{:08x}+0x{:x}, base1=0x{:08x}+0x{:x}, base2=0x{:08x}+0x{:x}, extra={:08x?}",
            self.first_info.base0(),
            self.first_info.size0(),
            self.first_info.base1(),
            self.first_info.size1(),
            self.first_info.base2(),
            self.first_info.size2(),
            &self.first_info.words[6..]
        );
        crate::log_info!(
            "share: second_info base=0x{:08x}+0x{:x}, base1=0x{:08x}+0x{:x}, base2=0x{:08x}+0x{:x}",
            self.second_info.base0(),
            self.second_info.size0(),
            self.second_info.base1(),
            self.second_info.size1(),
            self.second_info.base2(),
            self.second_info.size2()
        );
        let (dsp, arm, state) = self.read_bootstrap();
        crate::log_info!(
            "share: bootstrap dsp=0x{:08x} arm=0x{:08x} state={}",
            dsp,
            arm,
            state
        );
        if state > 3 {
            log_warn!("share: unexpected bootstrap state {state}");
        }
    }
}

impl Drop for ShareSpace {
    fn drop(&mut self) {
        if let Err(e) = self.restore_selector() {
            crate::log_warn!("dsp_debug: restoring selector failed: {e}");
        }
        unsafe {
            if !self.page_rw.is_null() {
                let _ = ffi::munmap(self.page_rw as *mut _, PAGE_SIZE);
            }
            if !self.page_ro.is_null() {
                let _ = ffi::munmap(self.page_ro as *mut _, PAGE_SIZE);
            }
            if self.fd >= 0 {
                let _ = ffi::close(self.fd);
            }
        }
    }
}

fn map_page(fd: RawFd, protection: ffi::c_int) -> Result<*mut u8> {
    Ok(unsafe {
        cvt_ptr(ffi::mmap(
            ptr::null_mut(),
            PAGE_SIZE,
            protection,
            MAP_SHARED,
            fd,
            0 as OffT,
        ))?
    }
    .cast())
}

pub(crate) unsafe fn load_bootstrap(page: *const u8) -> (u32, u32, u32) {
    use std::sync::atomic::{fence, Ordering};
    let read = |offset| u32::from_le(unsafe { ptr::read_volatile(page.add(offset).cast::<u32>()) });
    let state = read(BOOTSTRAP_STATE);
    fence(Ordering::Acquire);
    (read(BOOTSTRAP_DSP_ADDR), read(BOOTSTRAP_ARM_ADDR), state)
}

pub(crate) unsafe fn publish_bootstrap(page: *mut u8, dsp_addr: u32, arm_addr: u32, state: u32) {
    use std::sync::atomic::{fence, Ordering};
    let write = |offset, value: u32| unsafe {
        ptr::write_volatile(page.add(offset).cast::<u32>(), value.to_le())
    };
    write(BOOTSTRAP_DSP_ADDR, dsp_addr);
    write(BOOTSTRAP_ARM_ADDR, arm_addr);
    fence(Ordering::Release);
    write(BOOTSTRAP_STATE, state);
    fence(Ordering::SeqCst);
}
