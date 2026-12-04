//! Hardware watchdog adapter and one-shot safety guard (`/dev/watchdog`).

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::ffi::{self, cvt, WDIOC_GETTIMEOUT, WDIOC_SETTIMEOUT};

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

    pub fn set_timeout(&self, seconds: u32) -> Result<u32> {
        let mut val: ffi::c_int = seconds as ffi::c_int;
        unsafe {
            cvt(ffi::ioctl(self.file.as_raw_fd(), WDIOC_SETTIMEOUT, &mut val))?;
        }
        Ok(val as u32)
    }

    pub fn get_timeout(&self) -> Result<u32> {
        let mut val: ffi::c_int = 0;
        unsafe {
            cvt(ffi::ioctl(self.file.as_raw_fd(), WDIOC_GETTIMEOUT, &mut val))?;
        }
        Ok(val as u32)
    }

    pub fn ping_now(&mut self) -> Result<()> {
        self.file.write_all(b"\0")?;
        self.last_feed = Instant::now();
        Ok(())
    }

    pub fn feed(&mut self) -> Result<()> {
        if self.last_feed.elapsed() >= Duration::from_secs(1) {
            self.ping_now()?;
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

fn uptime_secs() -> Result<u64> {
    let raw = fs::read_to_string("/proc/uptime")?;
    raw.split('.')
        .next()
        .unwrap_or("")
        .parse::<u64>()
        .map_err(|_| Error::invalid("invalid /proc/uptime"))
}

/// Hardware watchdog guard for one-shot rescue trials.
///
/// Arms `/dev/watchdog` with `wdt_timeout_secs` (<= 16s for sunxi_wdt so the
/// kernel does not run a software auto-ping worker) and feeds it every second
/// while the one-shot trial lease and absolute deadline hold.  When the lease
/// or deadline expires, it triggers `/sbin/reboot` and *stops feeding while
/// keeping `/dev/watchdog` open* so that even if `/sbin/reboot` or Linux hangs,
/// the SoC hardware watchdog forces a reset back into stock firmware.
pub fn run_guard(
    state_dir: &str,
    max_uptime_secs: u64,
    startup_grace_secs: u64,
    lease_secs: u64,
    wdt_timeout_secs: u32,
) -> Result<()> {
    if !(5..=16).contains(&wdt_timeout_secs) {
        return Err(Error::invalid("wdt_timeout_secs must be in 5..=16"));
    }
    let boot = fs::read(format!("{state_dir}/boot-id"))?;
    let current = fs::read("/proc/sys/kernel/random/boot_id")?;
    if boot.is_empty() || boot != current {
        return Err(Error::invalid("boot-id mismatch for watchdog guard"));
    }
    if fs::read("/etc/rc.local")? != fs::read("/rom/etc/rc.local")? {
        return Err(Error::invalid("stock rc.local not restored"));
    }
    if crate::proc::app_running()? {
        return Err(Error::busy("factory app is running"));
    }

    let mut wdt = Watchdog::open(false)?;
    let actual = wdt.set_timeout(wdt_timeout_secs)?;
    wdt.ping_now()?;
    let pid = unsafe { ffi::getpid() };
    let _ = fs::write(
        format!("{state_dir}/wdt-armed"),
        format!("timeout={actual} pid={pid}\n"),
    );

    let start = uptime_secs()?;
    let reason: &str = loop {
        thread::sleep(Duration::from_secs(1));
        if fs::metadata(format!("{state_dir}/stop-guard")).is_ok() {
            break "stop-requested";
        }
        let now = match uptime_secs() {
            Ok(v) => v,
            Err(_) => break "uptime-error",
        };
        if now >= max_uptime_secs {
            break "absolute-deadline";
        }
        if fs::read("/etc/rc.local").ok() != fs::read("/rom/etc/rc.local").ok() {
            break "launcher-changed";
        }
        if let Ok(hb_raw) = fs::read_to_string(format!("{state_dir}/heartbeat")) {
            let last = hb_raw.trim().parse::<u64>().unwrap_or(0);
            if now.saturating_sub(last) > lease_secs {
                break "lease-expired";
            }
        } else if now.saturating_sub(start) > startup_grace_secs {
            break "startup-timeout";
        }
        if wdt.ping_now().is_err() {
            break "ping-failed";
        }
    };

    let _ = fs::write(format!("{state_dir}/wdt-exit-reason"), format!("{reason}\n"));
    let _ = Command::new("/sbin/reboot").spawn();
    // Intentionally keep `wdt` open and stop pinging so hardware WDT resets the
    // SoC within `actual` seconds if `/sbin/reboot` or the kernel hangs.
    loop {
        thread::sleep(Duration::from_secs(60));
    }
}
