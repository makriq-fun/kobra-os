//! Host-side byte stream: the production PTY or a test-only TCP socket.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::io::AsRawFd;

use crate::error::{Error, Result};
use crate::ffi::RawFd;
use crate::pty::Pty;

pub enum HostIo {
    Pty(Pty),
    Tcp(TcpStream),
}

impl HostIo {
    pub fn open_pty() -> Result<Self> {
        Ok(HostIo::Pty(Pty::open()?))
    }

    pub fn open_tcp(bind: &str) -> Result<Self> {
        let listener = TcpListener::bind(bind)?;
        crate::log_info!("tcp: listening on {bind}, waiting for one client");
        let (stream, peer) = listener.accept()?;
        crate::log_info!("tcp: client {peer}");
        stream.set_nonblocking(true)?;
        Ok(HostIo::Tcp(stream))
    }

    pub fn fd(&self) -> RawFd {
        match self {
            HostIo::Pty(p) => p.fd(),
            HostIo::Tcp(s) => s.as_raw_fd(),
        }
    }

    pub fn slave_path(&self) -> Option<&str> {
        match self {
            HostIo::Pty(p) => Some(p.slave_path()),
            HostIo::Tcp(_) => None,
        }
    }

    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        match self {
            HostIo::Pty(p) => p.read(buf),
            HostIo::Tcp(s) => match s.read(buf) {
                Ok(n) => Ok(n),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(0),
                Err(e) => Err(Error::Io(e)),
            },
        }
    }

    pub fn write(&mut self, buf: &[u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        match self {
            HostIo::Pty(p) => p.try_write(buf),
            HostIo::Tcp(s) => match s.write(buf) {
                Ok(n) => Ok(n),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(0),
                Err(e) => Err(Error::Io(e)),
            },
        }
    }
}
