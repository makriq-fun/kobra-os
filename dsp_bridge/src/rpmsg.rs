//! Linux rpmsg endpoint used as the DSP doorbell.
//!
//! The factory DSP exposes an endpoint named `msgbox_demo`.  Doorbells are
//! exactly four bytes: two little-endian u16 indices packed into a u32.

use std::ffi::CString;
use std::fs;
use std::io;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::ffi::{
    self, c_int, PollFd, RawFd, POLLIN, RPMSG_CREATE_EPT_IOCTL, EAGAIN, EEXIST, O_CLOEXEC,
    O_RDWR,
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RpmsgEndpointInfo {
    pub name: [u8; 32],
    pub src: u32,
    pub dst: u32,
}

impl Default for RpmsgEndpointInfo {
    fn default() -> Self {
        Self {
            name: [0; 32],
            src: 0,
            dst: 0xffff_ffff,
        }
    }
}

pub struct RpmsgEndpoint {
    ept_fd: RawFd,
    ctrl_fd: RawFd,
    name: String,
    created: bool,
}

impl RpmsgEndpoint {
    pub fn create(name: &str, src: u32, dst: u32) -> Result<Self> {
        if name.len() >= 32 {
            return Err(Error::invalid("rpmsg endpoint name too long"));
        }
        let ctrl_path = CString::new("/dev/rpmsg_ctrl0").unwrap();
        let ctrl_fd = unsafe { ffi::open(ctrl_path.as_ptr(), O_RDWR | O_CLOEXEC) };
        if ctrl_fd < 0 {
            return Err(Error::Io(io::Error::last_os_error()));
        }

        let mut info = RpmsgEndpointInfo::default();
        info.name[..name.len()].copy_from_slice(name.as_bytes());
        info.src = src;
        info.dst = dst;

        let mut created = true;
        let rc = unsafe {
            ffi::ioctl(
                ctrl_fd,
                RPMSG_CREATE_EPT_IOCTL,
                &mut info as *mut RpmsgEndpointInfo,
            )
        };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(EEXIST) {
                created = false;
                crate::log_warn!("rpmsg: endpoint {name} already exists, reusing it");
            } else {
                unsafe {
                    let _ = ffi::close(ctrl_fd);
                }
                return Err(Error::Io(err));
            }
        }

        // The character device is created asynchronously by the kernel.
        let start = Instant::now();
        let mut last_err = None;
        loop {
            match find_endpoint_dev(name) {
                Ok(Some(dev)) => {
                    let cdev = CString::new(dev.clone()).unwrap();
                    let ept_fd = unsafe { ffi::open(cdev.as_ptr(), O_RDWR | O_CLOEXEC) };
                    if ept_fd >= 0 {
                        crate::log_info!(
                            "rpmsg: endpoint {} at {} (src={} dst=0x{:08x})",
                            name,
                            dev,
                            src,
                            dst
                        );
                        return Ok(Self {
                            ept_fd,
                            ctrl_fd,
                            name: name.to_string(),
                            created,
                        });
                    }
                    last_err = Some(io::Error::last_os_error());
                }
                Ok(None) => {}
                Err(e) => last_err = Some(e),
            }
            if start.elapsed() > Duration::from_secs(2) {
                unsafe {
                    let _ = ffi::close(ctrl_fd);
                }
                return Err(Error::Io(last_err.unwrap_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "rpmsg endpoint not found")
                })));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn fd(&self) -> RawFd {
        self.ept_fd
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn created(&self) -> bool {
        self.created
    }

    pub fn send(&self, value: u32) -> Result<()> {
        let buf = value.to_le_bytes();
        let mut written = 0usize;
        while written < 4 {
            let rc = unsafe {
                ffi::write(
                    self.ept_fd,
                    buf[written..].as_ptr() as *const _,
                    4 - written,
                )
            };
            if rc < 0 {
                let e = io::Error::last_os_error();
                if e.raw_os_error() == Some(EAGAIN) {
                    thread::sleep(Duration::from_millis(1));
                    continue;
                }
                return Err(Error::Io(e));
            }
            written += rc as usize;
        }
        Ok(())
    }

    /// Non-blocking receive.  Returns `None` when no doorbell is pending.
    pub fn try_recv(&self) -> Result<Option<u32>> {
        let mut fds = [PollFd {
            fd: self.ept_fd,
            events: POLLIN,
            revents: 0,
        }];
        let rc = unsafe { ffi::poll(fds.as_mut_ptr(), 1, 0) };
        if rc < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(crate::ffi::EINTR) {
                return Ok(None);
            }
            return Err(Error::Io(e));
        }
        if rc == 0 {
            return Ok(None);
        }
        let mut buf = [0u8; 4];
        let mut got = 0usize;
        while got < 4 {
            let n = unsafe {
                ffi::read(
                    self.ept_fd,
                    buf[got..].as_mut_ptr() as *mut _,
                    4 - got,
                )
            };
            if n < 0 {
                let e = io::Error::last_os_error();
                if e.raw_os_error() == Some(EAGAIN) {
                    return Ok(None);
                }
                return Err(Error::Io(e));
            }
            if n == 0 {
                return Err(Error::protocol("rpmsg EOF"));
            }
            got += n as usize;
        }
        Ok(Some(u32::from_le_bytes(buf)))
    }

    pub fn recv_timeout(&self, timeout_ms: c_int) -> Result<Option<u32>> {
        let mut fds = [PollFd {
            fd: self.ept_fd,
            events: POLLIN,
            revents: 0,
        }];
        let rc = unsafe { ffi::poll(fds.as_mut_ptr(), 1, timeout_ms) };
        if rc < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(crate::ffi::EINTR) {
                return Ok(None);
            }
            return Err(Error::Io(e));
        }
        if rc == 0 {
            return Ok(None);
        }
        self.try_recv()
    }
}

impl Drop for RpmsgEndpoint {
    fn drop(&mut self) {
        unsafe {
            if self.ept_fd >= 0 {
                let _ = ffi::close(self.ept_fd);
            }
            if self.ctrl_fd >= 0 {
                let _ = ffi::close(self.ctrl_fd);
            }
        }
    }
}

fn find_endpoint_dev(name: &str) -> io::Result<Option<String>> {
    let dir = fs::read_dir("/sys/class/rpmsg")?;
    for entry in dir {
        let entry = entry?;
        let fname = entry.file_name();
        let fname = fname.to_string_lossy();
        if !fname.starts_with("rpmsg") {
            continue;
        }
        let path = entry.path().join("name");
        let content = match fs::read(&path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        if content.is_empty() {
            continue;
        }
        let mut end = content.len();
        while end > 0 && (content[end - 1] == 0 || content[end - 1] == b'\n' || content[end - 1] == b' ') {
            end -= 1;
        }
        if &content[..end] == name.as_bytes() {
            return Ok(Some(format!("/dev/{fname}")));
        }
    }
    Ok(None)
}
