//! Vendor kbuf ioctl ABI and ownership of its mapping.
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::ptr;

use crate::error::{Error, Result};
use crate::ffi::{
    self, cvt, cvt_ptr, KBUF_CREATE_BUF, KBUF_DESTROY_BUF, MAP_SHARED, O_CLOEXEC, PROT_READ,
    PROT_WRITE,
};

pub const KBUF_DATA_LEN: usize = 0x40;

#[repr(C)]
#[derive(Default)]
pub struct KbufData {
    pub name: [u8; 32],
    pub len: u32,
    pub typ: u32,
    pub minor: i32,
    pub va: u32,
    pub pa: u32,
    pub mgr_fd: i32,
    pub map_fd: i32,
    pub virt: u32,
}

const _: () = assert!(size_of::<KbufData>() == KBUF_DATA_LEN);
const _: () = assert!(std::mem::offset_of!(KbufData, virt) == 0x3c);

pub struct Kbuf {
    data: KbufData,
    name: String,
    manager: Option<File>,
    mapping_fd: Option<File>,
    ptr: *mut u8,
    created: bool,
}

impl Kbuf {
    pub fn create(name: &str, len: u32, typ: u32) -> Result<Self> {
        if name.is_empty()
            || name.len() >= 32
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
        {
            return Err(Error::invalid("invalid kbuf name"));
        }
        let manager = open("/dev/kbuf-mgr-0")?;
        let mut data = KbufData {
            len,
            typ,
            mgr_fd: manager.as_raw_fd(),
            map_fd: -1,
            minor: -1,
            ..Default::default()
        };
        data.name[..name.len()].copy_from_slice(name.as_bytes());
        let manager_fd = manager.as_raw_fd();
        let mut buf = Self {
            data,
            name: name.into(),
            manager: Some(manager),
            mapping_fd: None,
            ptr: ptr::null_mut(),
            created: false,
        };
        unsafe {
            cvt(ffi::ioctl(manager_fd, KBUF_CREATE_BUF, &mut buf.data))?;
        }
        buf.created = true;
        if buf.data.minor < 0 || buf.data.len != len || len < 0x2000 {
            return Err(Error::protocol("invalid kbuf allocation descriptor"));
        }
        buf.map()?;
        Ok(buf)
    }

    fn map(&mut self) -> Result<()> {
        let file = open(&format!("/dev/kbuf-map-{}-{}", self.data.minor, self.name))?;
        self.data.map_fd = file.as_raw_fd();
        self.ptr = unsafe {
            cvt_ptr(ffi::mmap(
                ptr::null_mut(),
                self.len(),
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                file.as_raw_fd(),
                0,
            ))?
            .cast()
        };
        self.mapping_fd = Some(file);
        self.data.virt = self.ptr as usize as u32;
        Ok(())
    }

    pub fn ptr(&self) -> *mut u8 {
        self.ptr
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

    pub fn open_existing(name: &str, minor: i32, len: u32) -> Result<Self> {
        let mut buf = Self {
            data: KbufData {
                minor,
                len,
                mgr_fd: -1,
                map_fd: -1,
                ..Default::default()
            },
            name: name.into(),
            manager: None,
            mapping_fd: None,
            ptr: ptr::null_mut(),
            created: false,
        };
        buf.map()?;
        Ok(buf)
    }
}

fn open(path: &str) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(O_CLOEXEC)
        .open(path)
}

impl Kbuf {
    pub fn release(mut self) -> Result<()> {
        self.cleanup()
    }

    fn cleanup(&mut self) -> Result<()> {
        if !self.ptr.is_null() {
            unsafe {
                ffi::munmap(self.ptr.cast(), self.len());
            }
            self.ptr = ptr::null_mut();
        }
        self.data.virt = 0;
        drop(self.mapping_fd.take());
        self.data.map_fd = 0;
        if self.created {
            self.created = false;
            let manager = self.manager.as_ref().expect("owned kbuf manager");
            unsafe {
                cvt(ffi::ioctl(
                    manager.as_raw_fd(),
                    KBUF_DESTROY_BUF,
                    &mut self.data,
                ))?;
            }
        }
        Ok(())
    }
}

impl Drop for Kbuf {
    fn drop(&mut self) {
        if let Err(error) = self.cleanup() {
            crate::log_warn!("kbuf: DESTROY_BUF failed: {error}");
        }
    }
}
