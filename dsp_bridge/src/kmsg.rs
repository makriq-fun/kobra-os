//! Bounded, read-only capture of Linux kernel records.

use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::time::{Duration, Instant};

use crate::ffi::{self, PollFd, O_NONBLOCK, POLLHUP, POLLIN, POLLNVAL};
use crate::{Error, Result};

pub fn capture(seconds: u64) -> Result<()> {
    if !(1..=120).contains(&seconds) {
        return Err(Error::invalid(
            "kernel capture duration must be 1..120 seconds",
        ));
    }
    let mut device = OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open("/dev/kmsg")?;
    let mut output = io::stdout().lock();
    let mut buffer = [0; 8192];
    let mut gaps = 0;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let mut fd = PollFd {
            fd: device.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        };
        let timeout = left.as_millis().clamp(1, 250) as i32;
        if unsafe { ffi::poll(&mut fd, 1, timeout) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
        if fd.revents & (POLLHUP | POLLNVAL) != 0 {
            return Err(Error::protocol("kernel log device became unavailable"));
        }
        if fd.revents == 0 {
            continue;
        }
        match device.read(&mut buffer) {
            Ok(0) => return Err(Error::protocol("kernel log ended unexpectedly")),
            Ok(n) => {
                output.write_all(&buffer[..n])?;
                output.flush()?;
            }
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                // /dev/kmsg reports EPIPE if one or more records were overwritten.
                gaps += 1;
                eprintln!("kmsg capture: kernel records overwritten");
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) => {}
            Err(error) => return Err(error.into()),
        }
    }
    if gaps != 0 {
        return Err(Error::protocol("kernel capture contains gaps"));
    }
    Ok(())
}
