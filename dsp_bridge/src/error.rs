use std::fmt;
use std::io;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Protocol(String),
    Timeout(String),
    Invalid(String),
    Busy(String),
    Unsupported(String),
}

impl Error {
    pub fn protocol<S: Into<String>>(s: S) -> Self {
        Error::Protocol(s.into())
    }
    pub fn timeout<S: Into<String>>(s: S) -> Self {
        Error::Timeout(s.into())
    }
    pub fn invalid<S: Into<String>>(s: S) -> Self {
        Error::Invalid(s.into())
    }
    pub fn busy<S: Into<String>>(s: S) -> Self {
        Error::Busy(s.into())
    }
    pub fn unsupported<S: Into<String>>(s: S) -> Self {
        Error::Unsupported(s.into())
    }
    pub fn is_eagain(&self) -> bool {
        matches!(self, Error::Io(e) if e.raw_os_error() == Some(crate::ffi::EAGAIN))
    }
    pub fn is_interrupted(&self) -> bool {
        matches!(self, Error::Io(e) if e.raw_os_error() == Some(crate::ffi::EINTR))
    }
    pub fn is_eio(&self) -> bool {
        matches!(self, Error::Io(e) if e.raw_os_error() == Some(crate::ffi::EIO))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io: {e}"),
            Error::Protocol(s) => write!(f, "protocol: {s}"),
            Error::Timeout(s) => write!(f, "timeout: {s}"),
            Error::Invalid(s) => write!(f, "invalid: {s}"),
            Error::Busy(s) => write!(f, "busy: {s}"),
            Error::Unsupported(s) => write!(f, "unsupported: {s}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
