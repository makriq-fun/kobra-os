//! PTY pair creation and raw byte I/O.
//!
//! Klipper opens the slave path as an ordinary serial device.  The bridge
//! owns the master and keeps it non-blocking.

use std::io;

use crate::error::{Error, Result};
use crate::ffi::{
    self, c_int, PollFd, RawFd, Termios, F_GETFL, F_SETFL, O_CLOEXEC, O_NOCTTY, O_NONBLOCK, O_RDWR,
    POLLIN, POLLOUT, TCSANOW,
};

pub struct Pty {
    master: RawFd,
    slave_path: String,
}

unsafe impl Send for Pty {}

impl Pty {
    pub fn open() -> Result<Self> {
        let master = unsafe { ffi::posix_openpt(O_RDWR | O_NOCTTY | O_CLOEXEC) };
        if master < 0 {
            return Err(Error::Io(io::Error::last_os_error()));
        }
        let fail = |e: io::Error| {
            unsafe {
                let _ = ffi::close(master);
            }
            Error::Io(e)
        };
        if unsafe { ffi::grantpt(master) } < 0 {
            return Err(fail(io::Error::last_os_error()));
        }
        if unsafe { ffi::unlockpt(master) } < 0 {
            return Err(fail(io::Error::last_os_error()));
        }

        let mut name = [0u8; 128];
        let rc = unsafe {
            ffi::ptsname_r(
                master,
                name.as_mut_ptr() as *mut core::ffi::c_char,
                name.len(),
            )
        };
        if rc != 0 {
            return Err(fail(io::Error::from_raw_os_error(rc)));
        }
        let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        let slave_path = String::from_utf8_lossy(&name[..end]).to_string();
        if slave_path.is_empty() {
            return Err(fail(io::Error::new(
                io::ErrorKind::NotFound,
                "empty ptsname",
            )));
        }

        let mut t = Termios::zeroed();
        if unsafe { ffi::tcgetattr(master, &mut t) } < 0 {
            return Err(fail(io::Error::last_os_error()));
        }
        unsafe { ffi::cfmakeraw(&mut t) };
        if unsafe { ffi::tcsetattr(master, TCSANOW, &t) } < 0 {
            return Err(fail(io::Error::last_os_error()));
        }

        let flags = unsafe { ffi::fcntl(master, F_GETFL) };
        if flags < 0 {
            return Err(fail(io::Error::last_os_error()));
        }
        if unsafe { ffi::fcntl(master, F_SETFL, flags | O_NONBLOCK) } < 0 {
            return Err(fail(io::Error::last_os_error()));
        }

        crate::log_info!("pty: master fd {} slave {}", master, slave_path);
        Ok(Self { master, slave_path })
    }

    pub fn fd(&self) -> RawFd {
        self.master
    }
    pub fn slave_path(&self) -> &str {
        &self.slave_path
    }

    pub fn read(&self, buf: &mut [u8]) -> Result<usize> {
        let n = unsafe {
            ffi::read(
                self.master,
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                buf.len(),
            )
        };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(crate::ffi::EAGAIN) {
                return Ok(0);
            }
            return Err(Error::Io(e));
        }
        Ok(n as usize)
    }

    /// Write as much as possible without blocking.  Returns 0 on EAGAIN.
    pub fn try_write(&self, buf: &[u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = unsafe {
            ffi::write(
                self.master,
                buf.as_ptr() as *const core::ffi::c_void,
                buf.len(),
            )
        };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(crate::ffi::EAGAIN) {
                return Ok(0);
            }
            return Err(Error::Io(e));
        }
        Ok(n as usize)
    }

    pub fn wait_writable(&self, timeout_ms: c_int) -> Result<bool> {
        let mut fds = [PollFd {
            fd: self.master,
            events: POLLOUT,
            revents: 0,
        }];
        let rc = unsafe { ffi::poll(fds.as_mut_ptr(), 1, timeout_ms) };
        if rc < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(crate::ffi::EINTR) {
                return Ok(false);
            }
            return Err(Error::Io(e));
        }
        Ok(rc > 0 && (fds[0].revents & POLLOUT) != 0)
    }

    pub fn poll_events(&self, timeout_ms: c_int, want_write: bool) -> Result<(bool, bool)> {
        let mut events = POLLIN;
        if want_write {
            events |= POLLOUT;
        }
        let mut fds = [PollFd {
            fd: self.master,
            events,
            revents: 0,
        }];
        let rc = unsafe { ffi::poll(fds.as_mut_ptr(), 1, timeout_ms) };
        if rc < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(crate::ffi::EINTR) {
                return Ok((false, false));
            }
            return Err(Error::Io(e));
        }
        if rc == 0 {
            return Ok((false, false));
        }
        let revents = fds[0].revents;
        Ok((
            revents & (POLLIN | crate::ffi::POLLHUP | crate::ffi::POLLERR) != 0,
            revents & POLLOUT != 0,
        ))
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        unsafe {
            if self.master >= 0 {
                let _ = ffi::close(self.master);
            }
        }
    }
}

/// A symlink created by this process. Refuse to overwrite an existing path.
pub struct PtyLink {
    path: String,
    target: String,
}

impl PtyLink {
    pub fn create(path: &str, target: &str) -> io::Result<Self> {
        std::os::unix::fs::symlink(target, path)?;
        Ok(Self {
            path: path.into(),
            target: target.into(),
        })
    }
}

impl Drop for PtyLink {
    fn drop(&mut self) {
        if std::fs::read_link(&self.path)
            .is_ok_and(|path| path == std::path::Path::new(&self.target))
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
