//! Hardware watchdog ownership.
//!
//! The factory app owns `/dev/watchdog` (16 s timeout on this board).  Once
//! the bridge takes over, it must feed the watchdog or the board resets.  A
//! hang or a crash of the bridge therefore becomes a controlled printer reset
//! instead of a silent half-alive DSP session.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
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

    /// Try to open the watchdog for a bounded amount of time.  This is used
    /// right after stopping the factory app: its descriptor may take a moment
    /// to disappear.
    pub fn take_over(disarm_on_drop: bool, timeout: Duration) -> Result<Self> {
        let start = Instant::now();
        loop {
            match Self::open(disarm_on_drop) {
                Ok(w) => return Ok(w),
                Err(Error::Io(e)) if e.raw_os_error() == Some(crate::ffi::EBUSY) => {
                    if start.elapsed() > timeout {
                        return Err(Error::busy(
                            "watchdog is still held by the factory app; reboot into test mode",
                        ));
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(e),
            }
        }
    }

    pub fn feed(&mut self) {
        if self.last_feed.elapsed() < Duration::from_millis(1000) {
            return;
        }
        // Any write refreshes the timer.  Keep the payload tiny.
        if let Err(e) = self.file.write_all(b"\0") {
            crate::log_error!("watchdog: feed failed: {e}");
        }
        self.last_feed = Instant::now();
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        if self.disarm_on_drop {
            // Magic close: disable the watchdog before releasing the fd.
            let _ = self.file.write_all(b"V");
            crate::log_info!("watchdog: disarmed on exit");
        } else {
            crate::log_warn!(
                "watchdog: released armed; board will reset unless the kernel takes over"
            );
        }
    }
}


/// Background feeder for long diagnostic operations (identify, config).
pub struct WatchdogFeeder {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl WatchdogFeeder {
    pub fn spawn(wd: Arc<Mutex<Watchdog>>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let handle = thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                if let Ok(mut guard) = wd.lock() {
                    guard.feed();
                }
                thread::sleep(Duration::from_millis(500));
            }
        });
        Self {
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for WatchdogFeeder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
