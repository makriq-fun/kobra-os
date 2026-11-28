//! Locate and stop the factory `/app/app` process.
//!
//! The factory process owns the DSP rings, the rpmsg endpoint and
//! `/dev/watchdog`.  The bridge refuses to start unless that process is gone
//! (or the operator explicitly requests a takeover).

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::ffi::{self, SIGKILL, SIGTERM};

#[derive(Clone, Debug)]
pub struct ProcessInfo {
    pub pid: i32,
    pub comm: String,
    pub exe: String,
}

pub fn stock_apps() -> Vec<ProcessInfo> {
    let mut out = Vec::new();
    let dir = match fs::read_dir("/proc") {
        Ok(d) => d,
        Err(_) => return out,
    };
    for entry in dir.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(pid) = name.parse::<i32>() else {
            continue;
        };
        let base = entry.path();
        let comm = fs::read_to_string(base.join("comm"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let exe = fs::read_link(base.join("exe"))
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        // Match the factory application by its executable path.  A bare
        // "app" comm is not enough: other services may use it.
        if exe == "/app/app" || (comm == "app" && exe.starts_with("/app/")) {
            out.push(ProcessInfo { pid, comm, exe });
        }
    }
    out
}

pub fn app_running() -> bool {
    !stock_apps().is_empty()
}

/// SIGTERM, wait, then SIGKILL.  Returns after the processes disappear or the
/// timeout expires.
pub fn stop_stock_apps(timeout: Duration) -> Result<()> {
    let procs = stock_apps();
    if procs.is_empty() {
        return Ok(());
    }
    for p in &procs {
        crate::log_warn!(
            "proc: stopping factory process pid={} comm={} exe={}",
            p.pid,
            p.comm,
            p.exe
        );
        unsafe {
            let _ = ffi::kill(p.pid, SIGTERM);
        }
    }
    let start = Instant::now();
    while app_running() {
        if start.elapsed() > timeout {
            for p in stock_apps() {
                crate::log_warn!("proc: SIGKILL pid={}", p.pid);
                unsafe {
                    let _ = ffi::kill(p.pid, SIGKILL);
                }
            }
            thread::sleep(Duration::from_millis(200));
            if app_running() {
                return Err(Error::busy("factory app did not exit"));
            }
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    crate::log_info!("proc: factory app stopped");
    Ok(())
}

pub fn path_exists(path: &str) -> bool {
    Path::new(path).exists()
}
