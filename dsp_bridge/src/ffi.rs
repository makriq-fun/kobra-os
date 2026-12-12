//! Minimal libc FFI used by the bridge.
//!
//! This is the only module besides `ring` that contains raw pointer work.
//! Everything above it works with safe wrappers.

#![allow(non_camel_case_types)]

pub use core::ffi::c_int;
use core::ffi::{c_char, c_ulong, c_void};

pub type RawFd = c_int;
pub type OffT = i64;

pub const PROT_READ: c_int = 0x1;
pub const PROT_WRITE: c_int = 0x2;
pub const MAP_SHARED: c_int = 0x01;

pub const O_RDWR: c_int = 0x2;
pub const O_NOCTTY: c_int = 0x100;
pub const O_NONBLOCK: c_int = 0x800;
pub const O_CLOEXEC: c_int = 0x80000;
#[cfg(target_arch = "arm")]
pub const O_NOFOLLOW: c_int = 0x8000;
#[cfg(not(target_arch = "arm"))]
pub const O_NOFOLLOW: c_int = 0x20000;

pub const F_GETFL: c_int = 3;
pub const F_SETFL: c_int = 4;

pub const POLLIN: i16 = 0x001;
pub const POLLOUT: i16 = 0x004;
pub const POLLERR: i16 = 0x008;
pub const POLLHUP: i16 = 0x010;
pub const POLLNVAL: i16 = 0x020;

pub const TCSANOW: c_int = 0;

pub const LOCK_EX: c_int = 2;
pub const LOCK_NB: c_int = 4;

pub const SIGINT: c_int = 2;
pub const SIGTERM: c_int = 15;
pub const SIGHUP: c_int = 1;
pub const SIGKILL: c_int = 9;
pub const PRIO_PROCESS: c_int = 0;

pub const EAGAIN: i32 = 11;
pub const EINTR: i32 = 4;
pub const EIO: i32 = 5;
pub const EBUSY: i32 = 16;
pub const EEXIST: i32 = 17;
pub const EWOULDBLOCK: i32 = 11;

/// `/dev/dsp_debug` ioctls: read/write the 0x34-byte share-space descriptor.
pub const DSP_DEBUG_GET_INFO: c_ulong = 1;
pub const DSP_DEBUG_SET_INFO: c_ulong = 3;

/// kbuf manager ioctls.
pub const KBUF_CREATE_BUF: c_ulong = 0x100;
pub const KBUF_DESTROY_BUF: c_ulong = 0x200;
pub const KBUF_GET_BUF: c_ulong = 0x300;

/// Linux rpmsg chrdev: `_IOW(0xb5, 1, struct rpmsg_endpoint_info)`.
pub const RPMSG_CREATE_EPT_IOCTL: c_ulong = 0x4028_b501;

/// Linux watchdog ioctls (`<linux/watchdog.h>`).
pub const WDIOC_KEEPALIVE: c_ulong = 0x8004_5705;
pub const WDIOC_SETTIMEOUT: c_ulong = 0xc004_5706;
pub const WDIOC_GETTIMEOUT: c_ulong = 0x8004_5707;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PollFd {
    pub fd: c_int,
    pub events: i16,
    pub revents: i16,
}

#[repr(C, align(8))]
pub struct Termios([u8; 128]);

impl Termios {
    pub fn zeroed() -> Self {
        Termios([0u8; 128])
    }
}

pub type SignalHandler = extern "C" fn(c_int);

extern "C" {
    pub fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    pub fn close(fd: c_int) -> c_int;
    pub fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    pub fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    pub fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    #[cfg_attr(
        all(target_pointer_width = "32", target_env = "gnu"),
        link_name = "mmap64"
    )]
    pub fn mmap(
        addr: *mut c_void,
        length: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        offset: OffT,
    ) -> *mut c_void;
    pub fn munmap(addr: *mut c_void, length: usize) -> c_int;
    pub fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    pub fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    pub fn posix_openpt(flags: c_int) -> c_int;
    pub fn grantpt(fd: c_int) -> c_int;
    pub fn unlockpt(fd: c_int) -> c_int;
    pub fn ptsname_r(fd: c_int, buf: *mut c_char, buflen: usize) -> c_int;
    pub fn tcgetattr(fd: c_int, termios_p: *mut Termios) -> c_int;
    pub fn tcsetattr(fd: c_int, optional_actions: c_int, termios_p: *const Termios) -> c_int;
    pub fn cfmakeraw(termios_p: *mut Termios);
    pub fn flock(fd: c_int, operation: c_int) -> c_int;
    pub fn getpid() -> c_int;
    pub fn kill(pid: c_int, sig: c_int) -> c_int;
    pub fn signal(signum: c_int, handler: SignalHandler) -> usize;
    pub fn usleep(usec: u32) -> c_int;
    pub fn setpriority(which: c_int, who: u32, prio: c_int) -> c_int;
}

pub const MAP_FAILED: *mut c_void = -1isize as *mut c_void;

/// Convert a raw fd operation result to an `io::Result`.
pub fn cvt(ret: c_int) -> std::io::Result<c_int> {
    if ret < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(ret)
    }
}

pub fn cvt_isize(ret: isize) -> std::io::Result<usize> {
    if ret < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(ret as usize)
    }
}

pub fn cvt_ptr<T>(ret: *mut T) -> std::io::Result<*mut T> {
    if ret as usize == MAP_FAILED as usize {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(ret)
    }
}

pub fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}
