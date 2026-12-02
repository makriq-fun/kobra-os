//! Hardware watchdog adapter for a separately qualified bridge session.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};

pub struct Watchdog {
    file: File,
    disarm_on_drop: bool,
    last_feed: Instant,
}

impl Watchdog {
    pub fn open(disarm_on_drop: bool) -> Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .open("/dev/watchdog")
            .map_err(Error::Io)?;
        crate::log_info!(
            "watchdog: opened /dev/watchdog (disarm_on_exit={})",
            disarm_on_drop
        );
        Ok(Self {
            file,
            disarm_on_drop,
            last_feed: Instant::now(),
        })
    }

    /// Wait briefly for exclusive device ownership.
    pub fn take_over(disarm_on_drop: bool, timeout: Duration) -> Result<Self> {
        let start = Instant::now();
        loop {
            match Self::open(disarm_on_drop) {
                Ok(w) => return Ok(w),
                Err(Error::Io(e)) if e.raw_os_error() == Some(crate::ffi::EBUSY) => {
                    if start.elapsed() > timeout {
                        return Err(Error::busy("watchdog device remained busy"));
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(e),
            }
        }
    }

    pub fn feed(&mut self) -> Result<()> {
        if self.last_feed.elapsed() >= Duration::from_secs(1) {
            self.file.write_all(b"\0")?;
            self.last_feed = Instant::now();
        }
        Ok(())
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        if self.disarm_on_drop {
            // Magic close: disable the watchdog before releasing the fd.
            if let Err(error) = self.file.write_all(b"V") {
                crate::log_warn!("watchdog: magic-close write failed: {error}");
            }
        } else {
            crate::log_warn!(
                "watchdog: released armed; board will reset unless the kernel takes over"
            );
        }
    }
}
