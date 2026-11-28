//! Safe wrapper around `/dev/dsp_debug` and the 4 KiB share-space pages.
//!
//! The factory application maps the same 4 KiB page twice: once read/write and
//! once read-only.  It then exchanges the two ring physical addresses and a
//! state word in the last 12 bytes of the page (`0xff4`, `0xff8`, `0xffc`).
//! This module reproduces that sequence and exposes only offset-based access.

use std::ffi::CString;
use std::io;
use std::ptr;

use crate::error::{Error, Result};
use crate::ffi::{
    self, cvt, cvt_ptr, OffT, RawFd, DSP_DEBUG_GET_INFO, DSP_DEBUG_SET_INFO, MAP_SHARED,
    O_CLOEXEC, O_RDWR, PROT_READ, PROT_WRITE,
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
}

// The mapping is process-wide and accessed by one bridge thread at a time.
unsafe impl Send for ShareSpace {}

impl ShareSpace {
    pub fn open() -> Result<Self> {
        let path = CString::new("/dev/dsp_debug").unwrap();
        // Match the factory app: O_SYNC | O_NONBLOCK | O_RDWR | O_NOCTTY.
        let flags = 0x101802;
        let fd = unsafe { ffi::open(path.as_ptr(), flags) };
        if fd < 0 {
            return Err(Error::Io(io::Error::last_os_error()));
        }
        crate::log_debug!("share: opened fd={fd} flags=0x{flags:x}");
        let mut info = [0u32; SHARE_INFO_WORDS];

        unsafe {
            cvt(ffi::ioctl(
                fd,
                DSP_DEBUG_GET_INFO,
                info.as_mut_ptr(),
            ))
            .map_err(|e| {
                crate::log_error!("share: ioctl(1) failed: {e}");
                e
            })?;
        }
        let first_info = ShareInfo { words: info };
        crate::log_debug!("share: ioctl(1) ok: {:08x?}", info);

        unsafe {
            cvt(ffi::ioctl(
                fd,
                DSP_DEBUG_SET_INFO,
                info.as_ptr(),
            ))
            .map_err(|e| {
                crate::log_error!("share: ioctl(3) failed: {e}");
                e
            })?;
        }
        crate::log_debug!("share: ioctl(3) ok");
        let page_rw = unsafe {
            cvt_ptr(ffi::mmap(
                ptr::null_mut(),
                PAGE_SIZE,
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                fd,
                0 as OffT,
            ))
            .map_err(|e| {
                crate::log_error!("share: mmap rw failed: {e}");
                Error::Io(e)
            })?
        } as *mut u8;
        crate::log_debug!("share: mmap rw at {:p}", page_rw);

        unsafe {
            cvt(ffi::ioctl(fd, DSP_DEBUG_GET_INFO, info.as_mut_ptr()))
                .map_err(|e| crate::log_error!("share: ioctl(1)#2 failed: {e}"))
                .ok();
        }
        let second_info = ShareInfo { words: info };

        unsafe {
            cvt(ffi::ioctl(
                fd,
                DSP_DEBUG_SET_INFO,
                info.as_ptr(),
            ))
            .map_err(|e| crate::log_error!("share: ioctl(3)#2 failed: {e}"))
            .ok();
        }
        let page_ro = unsafe {
            cvt_ptr(ffi::mmap(
                ptr::null_mut(),
                PAGE_SIZE,
                PROT_READ,
                MAP_SHARED,
                fd,
                0 as OffT,
            ))
            .map_err(|e| {
                crate::log_error!("share: mmap ro failed: {e}");
                Error::Io(e)
            })?
        } as *const u8;
        crate::log_debug!("share: mmap ro at {:p}", page_ro);

        if page_rw == page_ro as *mut u8 {
            crate::log_info!("share: read/write and read-only mappings alias the same page");
        }

        Ok(Self {
            fd,
            page_rw,
            page_ro,
            first_info,
            second_info,
        })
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
            unsafe { let _ = ffi::close(fd); }
            return Err(Error::Io(e));
        }
        let ptr = unsafe {
            cvt_ptr(ffi::mmap(
                ptr::null_mut(),
                PAGE_SIZE,
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                fd,
                0 as OffT,
            ))
        };
        let ptr = match ptr {
            Ok(p) => p as *const u8,
            Err(e) => {
                unsafe { let _ = ffi::close(fd); }
                return Err(Error::Io(e));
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

    pub fn read_bootstrap(&self) -> (u32, u32, u32) {
        let dsp = unsafe { ptr::read_volatile(self.page_ro.add(BOOTSTRAP_DSP_ADDR) as *const u32) };
        let arm = unsafe { ptr::read_volatile(self.page_ro.add(BOOTSTRAP_ARM_ADDR) as *const u32) };
        let state = unsafe { ptr::read_volatile(self.page_ro.add(BOOTSTRAP_STATE) as *const u32) };
        (dsp, arm, state)
    }

    fn read_bootstrap_rw(&self) -> (u32, u32, u32) {
        let dsp = unsafe { ptr::read_volatile(self.page_rw.add(BOOTSTRAP_DSP_ADDR) as *const u32) };
        let arm = unsafe { ptr::read_volatile(self.page_rw.add(BOOTSTRAP_ARM_ADDR) as *const u32) };
        let state = unsafe { ptr::read_volatile(self.page_rw.add(BOOTSTRAP_STATE) as *const u32) };
        (dsp, arm, state)
    }

    pub fn write_bootstrap(&mut self, dsp_addr: u32, arm_addr: u32, state: u32) {
        unsafe {
            ptr::write_volatile(self.page_rw.add(BOOTSTRAP_DSP_ADDR) as *mut u32, dsp_addr);
            ptr::write_volatile(self.page_rw.add(BOOTSTRAP_ARM_ADDR) as *mut u32, arm_addr);
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            ptr::write_volatile(self.page_rw.add(BOOTSTRAP_STATE) as *mut u32, state);
        }
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
    }

    /// The factory app uses state=2 when the page already contains a live
    /// session and state=1 for a cold start.
    pub fn next_state(&self) -> u32 {
        let (_, _, state) = self.read_bootstrap_rw();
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
