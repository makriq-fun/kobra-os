use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;

use crate::error::{Error, Result};
use crate::ffi::{self, LOCK_EX, LOCK_NB};

/// Exclusive, non-blocking process lock.
pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    pub fn acquire(path: &str) -> Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(ffi::O_NOFOLLOW)
            .read(true)
            .write(true)
            .open(path)?;
        let rc = unsafe { ffi::flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
        if rc < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(ffi::EWOULDBLOCK) {
                return Err(Error::busy(format!("another instance holds {path}")));
            }
            return Err(Error::Io(e));
        }
        Ok(Self { _file: file })
    }
}
