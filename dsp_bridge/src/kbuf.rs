//! Safe wrapper for the vendor `kbuf` uncached buffer allocator.
//!
//! The factory app creates a 16 KiB buffer named `test`, then maps it and uses
//! the first 4 KiB page as ArmBuf and the second as DspBuf.  The physical
//! address returned by CREATE_BUF is published to the DSP through the
//! `/dev/dsp_debug` bootstrap page.

use std::ffi::CString;
use std::io;
use std::ptr;

use crate::error::{Error, Result};
use crate::ffi::{
    self, cvt, cvt_ptr, OffT, KBUF_CREATE_BUF, KBUF_DESTROY_BUF, MAP_SHARED, O_CLOEXEC,
    O_RDWR, PROT_READ, PROT_WRITE,
};

pub const KBUF_DATA_LEN: usize = 0x40;

#[repr(C)]
pub struct KbufData {
    pub name: [u8; 32],
    pub len: u32,
    pub typ: u32,
    pub minor: i32,
    pub va: u32,
    pub pa: u32,
    pub mgr_fd: i32,
    pub map_fd: i32,
    pub virt: *mut u8,
}

impl Default for KbufData {
    fn default() -> Self {
        Self {
            name: [0; 32],
            len: 0,
            typ: 0,
            minor: -1,
            va: 0,
            pa: 0,
            mgr_fd: -1,
            map_fd: -1,
            virt: ptr::null_mut(),
        }
    }
}

pub struct Kbuf {
    data: KbufData,
    name: String,
    mapped: bool,
}

unsafe impl Send for Kbuf {}

impl Kbuf {
    pub fn create(name: &str, len: u32, typ: u32) -> Result<Self> {
        if name.len() >= 32 {
            return Err(Error::invalid("kbuf name must be shorter than 32 bytes"));
        }
        let mgr_path = CString::new("/dev/kbuf-mgr-0").unwrap();
        let mgr_fd = unsafe { ffi::open(mgr_path.as_ptr(), O_RDWR | O_CLOEXEC) };
        if mgr_fd < 0 {
            return Err(Error::Io(io::Error::last_os_error()));
        }

        let mut data = KbufData::default();
        data.name[..name.len()].copy_from_slice(name.as_bytes());
        data.len = len;
        data.typ = typ;
        data.mgr_fd = mgr_fd;

        unsafe {
            cvt(ffi::ioctl(
                mgr_fd,
                KBUF_CREATE_BUF,
                &mut data as *mut KbufData,
            ))?;
        }

        let map_path = format!("/dev/kbuf-map-{}-{}", data.minor, name);
        let cpath = CString::new(map_path.clone()).unwrap();
        let map_fd = unsafe { ffi::open(cpath.as_ptr(), O_RDWR | O_CLOEXEC) };
        if map_fd < 0 {
            let err = io::Error::last_os_error();
            unsafe {
                let _ = ffi::close(mgr_fd);
            }
            return Err(Error::Io(err));
        }
        data.map_fd = map_fd;

        let virt = unsafe {
            cvt_ptr(ffi::mmap(
                ptr::null_mut(),
                len as usize,
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                map_fd,
                0 as OffT,
            ))?
        } as *mut u8;
        data.virt = virt;

        crate::log_info!(
            "kbuf: name={} len=0x{:x} type={} minor={} pa=0x{:08x} va=0x{:08x} virt={:p}",
            name,
            len,
            typ,
            data.minor,
            data.pa,
            data.va,
            virt
        );

        Ok(Self {
            data,
            name: name.to_string(),
            mapped: true,
        })
    }

    pub fn ptr(&self) -> *mut u8 {
        self.data.virt
    }
    pub fn len(&self) -> usize {
        self.data.len as usize
    }
    pub fn pa(&self) -> u32 {
        self.data.pa
    }
    pub fn minor(&self) -> i32 {
        self.data.minor
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn data(&self) -> &KbufData {
        &self.data
    }

    /// Re-open an existing kbuf by name/minor (diagnostics only).
    pub fn open_existing(name: &str, minor: i32, len: u32) -> Result<Self> {
        let map_path = format!("/dev/kbuf-map-{}-{}", minor, name);
        let cpath = CString::new(map_path).unwrap();
        let map_fd = unsafe { ffi::open(cpath.as_ptr(), O_RDWR | O_CLOEXEC) };
        if map_fd < 0 {
            return Err(Error::Io(io::Error::last_os_error()));
        }
        let virt = unsafe {
            cvt_ptr(ffi::mmap(
                ptr::null_mut(),
                len as usize,
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                map_fd,
                0 as OffT,
            ))?
        } as *mut u8;
        let mut data = KbufData::default();
        data.map_fd = map_fd;
        data.len = len;
        data.minor = minor;
        data.virt = virt;
        Ok(Self {
            data,
            name: name.to_string(),
            mapped: true,
        })
    }
}

impl Drop for Kbuf {
    fn drop(&mut self) {
        if !self.mapped {
            return;
        }
        unsafe {
            if !self.data.virt.is_null() {
                let _ = ffi::munmap(self.data.virt as *mut _, self.data.len as usize);
                self.data.virt = ptr::null_mut();
            }
            if self.data.map_fd >= 0 {
                let _ = ffi::close(self.data.map_fd);
                self.data.map_fd = -1;
            }
            if self.data.mgr_fd >= 0 {
                // Best effort.  The vendor driver expects the same descriptor
                // that was used for CREATE_BUF.
                let rc = ffi::ioctl(
                    self.data.mgr_fd,
                    KBUF_DESTROY_BUF,
                    &mut self.data as *mut KbufData,
                );
                if rc < 0 {
                    crate::log_warn!(
                        "kbuf: DESTROY_BUF failed: {}",
                        io::Error::last_os_error()
                    );
                }
                let _ = ffi::close(self.data.mgr_fd);
                self.data.mgr_fd = -1;
            }
        }
        self.mapped = false;
    }
}
