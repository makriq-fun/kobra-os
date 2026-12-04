//! Host-side PTY byte stream for Klipper's `serial:` interface.

use crate::error::Result;
use crate::ffi::RawFd;
use crate::pty::Pty;

pub struct HostIo {
    pty: Pty,
}

impl HostIo {
    pub fn open_pty() -> Result<Self> {
        Ok(Self { pty: Pty::open()? })
    }

    pub fn from_pty(pty: Pty) -> Self {
        Self { pty }
    }

    pub fn fd(&self) -> RawFd {
        self.pty.fd()
    }

    pub fn slave_path(&self) -> &str {
        self.pty.slave_path()
    }

    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.pty.read(buf)
    }

    pub fn write(&mut self, buf: &[u8]) -> Result<usize> {
        self.pty.try_write(buf)
    }
}
