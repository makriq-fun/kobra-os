//! Vendor kbuf ioctl ABI and ownership of its mapping.
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::ptr;

use crate::error::{Error, Result};
use crate::ffi::{
    self, cvt, cvt_ptr, KBUF_CREATE_BUF, KBUF_DESTROY_BUF, KBUF_GET_BUF, MAP_SHARED, O_CLOEXEC,
    O_NOFOLLOW, PROT_READ, PROT_WRITE,
};

const STOCK_NODE: &str = "/dev/kbuf-map-1-test";
const STOCK_SIZE: u32 = 0x4000;

pub(crate) struct StockKbuf(Kbuf);

impl StockKbuf {
    pub(crate) fn base(&self) -> *const u8 {
        self.0.ptr.cast_const()
    }

    pub(crate) fn dma_addr(&self) -> u32 {
        self.0.dma_addr()
    }

    pub(crate) fn release(self) -> Result<()> {
        self.0.release()
    }
}

const KBUF_DATA_LEN: usize = 0x34;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct KbufData {
    pub name: [u8; 32],
    pub len: u32,
    pub typ: u32,
    pub minor: i32,
    pub va: u32,
    pub dma_addr: u32,
}

const _: () = assert!(size_of::<KbufData>() == KBUF_DATA_LEN);
const _: () = assert!(std::mem::offset_of!(KbufData, minor) == 0x28);
const _: () = assert!(std::mem::offset_of!(KbufData, dma_addr) == 0x30);

impl KbufData {
    fn owns_result(&self, returned: &Self) -> bool {
        self.name == returned.name
            && self.len == returned.len
            && self.typ == returned.typ
            && returned.minor >= 0
    }
}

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
        if typ != 1 || len < 0x2000 || len % 4096 != 0 {
            return Err(Error::invalid(
                "KBUF requires type 1 and at least two aligned pages",
            ));
        }
        let manager = open("/dev/kbuf-mgr-0")?;
        let mut data = KbufData {
            len,
            typ,
            minor: -1,
            ..Default::default()
        };
        data.name[..name.len()].copy_from_slice(name.as_bytes());
        let request = data;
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
        if !request.owns_result(&buf.data) {
            return Err(Error::protocol(
                "KBUF allocation identity not returned; refusing to destroy an unverified object",
            ));
        }
        buf.created = true;
        buf.map()?;
        // The reviewed kernel writes this word immediately after dma_alloc_attrs.
        let marker = u32::from_le(unsafe { ptr::read_volatile(buf.ptr.cast::<u32>()) });
        if marker != 0x1234_5678 {
            return Err(Error::protocol(
                "KBUF mmap did not expose the allocator marker",
            ));
        }
        Ok(buf)
    }

    fn map(&mut self) -> Result<()> {
        let file = open(&format!("/dev/kbuf-map-{}-{}", self.data.minor, self.name))?;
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
        Ok(())
    }

    pub fn ptr(&self) -> *mut u8 {
        self.ptr
    }
    pub fn len(&self) -> usize {
        self.data.len as usize
    }
    pub fn dma_addr(&self) -> u32 {
        self.data.dma_addr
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

    pub(crate) fn observe_stock(pid: i32) -> Result<StockKbuf> {
        let node = fs::symlink_metadata(STOCK_NODE)?;
        if !node.file_type().is_char_device() {
            return Err(Error::protocol("stock KBUF node is not a character device"));
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW | O_CLOEXEC)
            .open(STOCK_NODE)?;
        let opened = file.metadata()?;
        if !opened.file_type().is_char_device()
            || (opened.dev(), opened.ino()) != (node.dev(), node.ino())
        {
            return Err(Error::protocol("stock KBUF device identity changed"));
        }
        let maps = fs::read_to_string(format!("/proc/{pid}/maps"))?;
        if !maps.lines().any(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            if fields.len() != 6
                || fields[5] != STOCK_NODE
                || fields[1] != "rw-s"
                || fields[2] != "00000000"
                || fields[4].parse::<u64>() != Ok(opened.ino())
            {
                return false;
            }
            fields[0].split_once('-').is_some_and(|(lo, hi)| {
                u32::from_str_radix(hi, 16)
                    .ok()
                    .zip(u32::from_str_radix(lo, 16).ok())
                    .is_some_and(|(hi, lo)| hi.checked_sub(lo) == Some(STOCK_SIZE))
            })
        }) {
            return Err(Error::protocol(
                "factory app does not map the expected KBUF node",
            ));
        }

        // The map fd pins the allocation while GET_BUF reads its descriptor.
        // This path has no CREATE or DESTROY and maps with PROT_READ only.
        let manager = OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW | O_CLOEXEC)
            .open("/dev/kbuf-mgr-0")?;
        let mut data = KbufData {
            len: STOCK_SIZE,
            typ: 1,
            minor: 1,
            ..Default::default()
        };
        data.name[..4].copy_from_slice(b"test");
        let request = data;
        unsafe { cvt(ffi::ioctl(manager.as_raw_fd(), KBUF_GET_BUF, &mut data))? };
        if !request.owns_result(&data) || request.minor != data.minor {
            return Err(Error::protocol("unexpected factory KBUF descriptor"));
        }
        let ptr = unsafe {
            cvt_ptr(ffi::mmap(
                ptr::null_mut(),
                STOCK_SIZE as usize,
                PROT_READ,
                MAP_SHARED,
                file.as_raw_fd(),
                0,
            ))?
            .cast()
        };
        Ok(StockKbuf(Self {
            data,
            name: "test".into(),
            manager: None,
            mapping_fd: Some(file),
            ptr,
            created: false,
        }))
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
            let result = unsafe { cvt(ffi::munmap(self.ptr.cast(), self.len())) };
            self.ptr = ptr::null_mut();
            if let Err(error) = result {
                self.created = false;
                return Err(error.into());
            }
        }
        drop(self.mapping_fd.take());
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
            crate::log_warn!("kbuf: cleanup failed: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_requires_an_identifiable_allocation() {
        let request = KbufData {
            len: 0x4000,
            typ: 1,
            minor: -1,
            ..Default::default()
        };
        assert!(!request.owns_result(&request));
        let mut reply = KbufData {
            minor: 2,
            dma_addr: 0x43000000,
            ..request
        };
        assert!(request.owns_result(&reply));
        reply.name[0] = b'x';
        assert!(!request.owns_result(&reply));
    }
}
