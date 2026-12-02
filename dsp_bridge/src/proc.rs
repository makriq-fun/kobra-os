//! Detect the factory DSP owner without signalling it.

use std::fs;
use std::path::Path;
#[derive(Clone, Debug)]
pub struct ProcessInfo {
    pub pid: i32,
    pub comm: String,
    pub exe: String,
}

pub fn stock_apps() -> std::io::Result<Vec<ProcessInfo>> {
    let mut out = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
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
    Ok(out)
}

pub fn app_running() -> std::io::Result<bool> {
    Ok(!stock_apps()?.is_empty())
}

pub fn path_exists(path: &str) -> bool {
    Path::new(path).exists()
}
