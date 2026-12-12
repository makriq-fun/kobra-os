//! Autonomous process supervisor, hardware watchdog owner, Wi-Fi/USB manager,
//! and IPC control server for Anycubic Kobra 2 Pro (Trigorilla Spe A / R528).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dsp_bridge::ffi;
use dsp_bridge::watchdog::Watchdog;

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_sig: ffi::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn install_signals() {
    unsafe {
        ffi::signal(ffi::SIGINT, on_signal);
        ffi::signal(ffi::SIGTERM, on_signal);
        ffi::signal(ffi::SIGHUP, on_signal);
    }
}

fn log_msg(msg: &str) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    eprintln!("[{ts}] kobra-supervisor: {msg}");
}

/// Power-cut-safe atomic file write: write temp -> fsync file -> rename -> fsync dir.
fn atomic_write(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = File::create(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    if let Some(parent) = path.parent() {
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

fn read_trimmed(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn rotate_log_if_large(path: &Path, max_bytes: u64) {
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() > max_bytes {
            let prev = PathBuf::from(format!("{}.1", path.display()));
            let _ = fs::rename(path, prev);
        }
    }
}

#[derive(Clone, Debug)]
struct Config {
    bundle: PathBuf,
    data: PathBuf,
    run: PathBuf,
    state: PathBuf,
    slot: String,
    use_wdt: bool,
    use_wifi: bool,
    use_ui: bool,
    boot_timeout_secs: u64,
    tmcuart_baud: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bundle: PathBuf::from("/mnt/UDISK/kobra-os/slots/a"),
            data: PathBuf::from("/mnt/UDISK/kobra-os/data"),
            run: PathBuf::from("/tmp/kobra-klipper"),
            state: PathBuf::from("/etc/kobra-boot/state"),
            slot: "a".to_string(),
            use_wdt: true,
            use_wifi: true,
            use_ui: true,
            boot_timeout_secs: 70,
            tmcuart_baud: dsp_bridge::protocol::DEFAULT_TMCUART_BAUD,
        }
    }
}

struct ManagedProc {
    child: Option<Child>,
    enabled: bool,
    started_at: Option<Instant>,
    restart_after: Option<Instant>,
    backoff_secs: u64,
    restarts: u32,
}

impl ManagedProc {
    fn new(_name: &'static str, enabled: bool) -> Self {
        Self {
            child: None,
            enabled,
            started_at: None,
            restart_after: None,
            backoff_secs: 1,
            restarts: 0,
        }
    }

    fn pid(&self) -> u32 {
        self.child.as_ref().map(|c| c.id()).unwrap_or(0)
    }

    fn is_running(&self) -> bool {
        self.child.is_some()
    }

    fn uptime_secs(&self) -> u64 {
        self.started_at.map(|t| t.elapsed().as_secs()).unwrap_or(0)
    }

    fn stop(&mut self, wait_ms: u64) {
        if let Some(mut child) = self.child.take() {
            let pid = child.id() as ffi::c_int;
            unsafe {
                let _ = ffi::kill(pid, ffi::SIGTERM);
            }
            let deadline = Instant::now() + Duration::from_millis(wait_ms);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = child.try_wait() {
                    self.started_at = None;
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        self.started_at = None;
    }

    /// Check if process exited. Returns `Some(exit_code_or_signal)` if it exited.
    fn poll_exit(&mut self) -> Option<i32> {
        let child = self.child.as_mut()?;
        match child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code().unwrap_or(-1);
                self.child = None;
                let ran_secs = self.uptime_secs();
                self.started_at = None;
                if ran_secs > 30 {
                    self.backoff_secs = 1;
                } else {
                    self.backoff_secs = (self.backoff_secs * 2).min(10);
                }
                Some(code)
            }
            Ok(None) => None,
            Err(_) => {
                self.child = None;
                self.started_at = None;
                Some(-1)
            }
        }
    }
}

struct UsbState {
    mounted: bool,
    device: Option<String>,
    ejected_device: Option<String>,
    update_package: Option<String>,
    mount_point: PathBuf,
    last_scan: Instant,
}

impl UsbState {
    fn new() -> Self {
        Self {
            mounted: false,
            device: None,
            ejected_device: None,
            update_package: None,
            mount_point: PathBuf::from("/mnt/exUDISK"),
            last_scan: Instant::now() - Duration::from_secs(10),
        }
    }

    fn poll(&mut self) {
        if self.last_scan.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.last_scan = Instant::now();

        let candidates = ["/dev/sda1", "/dev/sda", "/dev/sdb1", "/dev/sdb"];
        let present: Option<&str> = candidates
            .iter()
            .copied()
            .find(|dev| Path::new(dev).exists());

        // Clear ejected lock once the stick is physically removed.
        if present.is_none() {
            self.ejected_device = None;
            if self.mounted {
                let _ = Command::new("/bin/umount")
                    .args(["-l", self.mount_point.to_str().unwrap_or("/mnt/exUDISK")])
                    .status();
                self.mounted = false;
                self.device = None;
                self.update_package = None;
                log_msg("usb: device removed, unmounted /mnt/exUDISK");
            }
            return;
        }

        let dev = present.unwrap();
        if self.mounted {
            // Verify still mounted and device still present.
            if self.device.as_deref() == Some(dev) && is_mounted(&self.mount_point) {
                self.refresh_update_package();
                return;
            }
            self.mounted = false;
            self.device = None;
            self.update_package = None;
        }

        if self.ejected_device.as_deref() == Some(dev) {
            return;
        }

        let _ = fs::create_dir_all(&self.mount_point);
        if try_mount_usb(dev, &self.mount_point) {
            self.mounted = true;
            self.device = Some(dev.to_string());
            self.refresh_update_package();
            log_msg(&format!(
                "usb: mounted {dev} on {} (update={:?})",
                self.mount_point.display(),
                self.update_package
            ));
        }
    }

    fn refresh_update_package(&mut self) {
        let pkg = self.mount_point.join("kobra-fw-update.tar.gz");
        self.update_package = if pkg.is_file() {
            Some(pkg.to_string_lossy().into_owned())
        } else {
            None
        };
    }

    fn eject(&mut self) -> Result<(), String> {
        let _ = Command::new("/bin/sync").status();
        if self.mounted {
            let status = Command::new("/bin/umount")
                .arg(&self.mount_point)
                .status()
                .map_err(|e| e.to_string())?;
            if !status.success() {
                let _ = Command::new("/bin/umount")
                    .arg("-l")
                    .arg(&self.mount_point)
                    .status();
            }
            self.ejected_device = self.device.clone();
            self.mounted = false;
            self.device = None;
            self.update_package = None;
            log_msg("usb: safely ejected /mnt/exUDISK");
        }
        Ok(())
    }
}

fn is_mounted(mp: &Path) -> bool {
    let target = mp.to_string_lossy();
    fs::read_to_string("/proc/mounts")
        .map(|s| s.lines().any(|l| l.split_whitespace().nth(1) == Some(target.as_ref())))
        .unwrap_or(false)
}

fn try_mount_usb(dev: &str, mp: &Path) -> bool {
    let mp_str = mp.to_str().unwrap_or("/mnt/exUDISK");
    for fstype in ["vfat", "exfat", "ext4"] {
        let opts = match fstype {
            "vfat" => "rw,noatime,iocharset=utf8,shortname=mixed",
            "exfat" => "rw,noatime",
            _ => "rw,noatime",
        };
        if let Ok(st) = Command::new("/bin/mount")
            .args(["-t", fstype, "-o", opts, dev, mp_str])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            if st.success() {
                return true;
            }
        }
    }
    if Path::new("/usr/bin/ntfs-3g").exists() {
        if let Ok(st) = Command::new("/usr/bin/ntfs-3g")
            .args([dev, mp_str, "-o", "rw,noatime,nosuid,nodev"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            if st.success() {
                return true;
            }
        }
    }
    false
}

/// Import saved Wi-Fi credentials on first boot from `/etc/kobra-rescue/wpa.conf`
/// or stock `/user/wlan_entry` (32-byte header + 50x133-byte entries).
fn ensure_wpa_conf(wpa_conf: &Path, ctrl_dir: &Path) {
    if wpa_conf.is_file() {
        return;
    }
    let mut out = format!(
        "ctrl_interface={}\nupdate_config=1\ndisable_scan_offload=1\n",
        ctrl_dir.display()
    );
    let mut imported = false;

    // 1. Prefer existing rescue wpa.conf if it has a network={} block.
    if let Ok(rescue) = fs::read_to_string("/etc/kobra-rescue/wpa.conf") {
        if let Some(idx) = rescue.find("network={") {
            out.push('\n');
            out.push_str(&rescue[idx..]);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            imported = true;
            log_msg("wifi: imported network profile from /etc/kobra-rescue/wpa.conf");
        }
    }

    // 2. Fallback: extract non-empty SSID/PSK records from factory /user/wlan_entry.
    if !imported {
        if let Ok(raw) = fs::read("/user/wlan_entry") {
            if raw.len() >= 32 + 133 {
                let mut offset = 32;
                while offset + 133 <= raw.len() {
                    let rec = &raw[offset..offset + 133];
                    offset += 133;
                    let ssid_bytes = rec[..65].split(|&b| b == 0).next().unwrap_or(&[]);
                    let psk_bytes = rec[65..130].split(|&b| b == 0).next().unwrap_or(&[]);
                    if let (Ok(ssid), Ok(psk)) = (
                        std::str::from_utf8(ssid_bytes),
                        std::str::from_utf8(psk_bytes),
                    ) {
                        let ssid = ssid.trim();
                        let psk = psk.trim();
                        if !ssid.is_empty() && ssid.is_ascii() {
                            if psk.is_empty() {
                                out.push_str(&format!(
                                    "\nnetwork={{\n    ssid=\"{}\"\n    key_mgmt=NONE\n}}\n",
                                    ssid.replace('"', "\\\"")
                                ));
                            } else {
                                out.push_str(&format!(
                                    "\nnetwork={{\n    ssid=\"{}\"\n    psk=\"{}\"\n}}\n",
                                    ssid.replace('"', "\\\""),
                                    psk.replace('"', "\\\"")
                                ));
                            }
                            imported = true;
                        }
                    }
                }
                if imported {
                    log_msg("wifi: imported saved credentials from /user/wlan_entry");
                }
            }
        }
    }

    let _ = atomic_write(wpa_conf, &out);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(wpa_conf, fs::Permissions::from_mode(0o600));
    }
}

fn ensure_wlan0_driver() -> bool {
    if Path::new("/sys/class/net/wlan0").is_dir() {
        return true;
    }
    let module = Path::new("/rom/lib/modules/5.4.61/8723du.ko");
    if !Path::new("/sys/module/8723du").is_dir() {
        log_msg("wifi: loading RTL8723DU kernel module");
        let result = File::open(module).and_then(|file| {
            // Tina's kmodloader insmod resolves module names in its configured tree.
            // Load the known factory module by file descriptor.
            let result = unsafe {
                libc::syscall(libc::SYS_finit_module, file.as_raw_fd(), c"".as_ptr(), 0)
            };
            if result == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
        if let Err(e) = result {
            log_msg(&format!("wifi: could not load {}: {e}", module.display()));
        }
    }
    Path::new("/sys/class/net/wlan0").is_dir()
}

fn init_data_dirs(cfg: &Config) -> std::io::Result<()> {
    for sub in [
        "config",
        "gcodes",
        "logs",
        "database",
        "comms",
        "tmp/client_body",
        "tmp/proxy",
        "tmp/fastcgi",
        "tmp/uwsgi",
        "tmp/scgi",
    ] {
        fs::create_dir_all(cfg.data.join(sub))?;
    }
    fs::create_dir_all(&cfg.run)?;

    // Ensure legacy .kobra-klipper/data points to unified data dir if it does not exist.
    let legacy = Path::new("/mnt/UDISK/.kobra-klipper/data");
    if !legacy.exists() && cfg.data != legacy {
        if let Some(p) = legacy.parent() {
            let _ = fs::create_dir_all(p);
        }
        let _ = std::os::unix::fs::symlink(&cfg.data, legacy);
    }

    let printer_cfg = cfg.data.join("config/printer.cfg");
    if !printer_cfg.is_file() {
        atomic_write(&printer_cfg, &fs::read_to_string(cfg.bundle.join("configs/kobra2pro.cfg"))?)?;
    }
    let mr_cfg = cfg.data.join("config/moonraker.conf");
    if !mr_cfg.is_file() {
        atomic_write(&mr_cfg, &fs::read_to_string(cfg.bundle.join("configs/moonraker.conf"))?)?;
    }

    // Always render fresh nginx.conf into tmpfs run dir pointing at the active bundle slot.
    let nginx_tmpl = fs::read_to_string(cfg.bundle.join("configs/nginx.conf"))?;
    let nginx_rendered = nginx_tmpl
        .replace("@BUNDLE@", &cfg.bundle.to_string_lossy())
        .replace("@DATA@", &cfg.data.to_string_lossy())
        .replace("@RUN@", &cfg.run.to_string_lossy());
    fs::write(cfg.run.join("nginx.conf"), nginx_rendered)?;

    for log_name in ["dsp_bridge.log", "klippy.log", "moonraker.log", "atelier.log"] {
        rotate_log_if_large(&cfg.data.join("logs").join(log_name), 1024 * 1024);
    }

    Ok(())
}

fn set_child_nice(cmd: &mut Command, nice: ffi::c_int) {
    unsafe {
        cmd.pre_exec(move || {
            let _ = ffi::setpriority(ffi::PRIO_PROCESS, 0, nice);
            Ok(())
        });
    }
}

fn service_nice(name: &str) -> ffi::c_int {
    match name {
        "dsp_bridge" => -15,
        "klipper_mcu" => -12,
        "klipper" => -5,
        "webcam" => 10,
        _ => 0,
    }
}

fn stop_unused_stock_services() {
    for svc in ["/etc/init.d/tinatest", "/etc/init.d/mtp"] {
        if Path::new(svc).is_file() {
            let _ = Command::new(svc)
                .arg("stop")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

fn open_log(path: &Path) -> Stdio {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null())
}

fn find_usb_webcam() -> Option<PathBuf> {
    fs::read_dir("/sys/class/video4linux")
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let number = name.to_str()?.strip_prefix("video")?.parse::<u32>().ok()?;
            let sysfs = entry.path();
            let driver = fs::read_link(sysfs.join("device/driver")).ok()?;
            // UVC exposes both the capture node (index 0) and a metadata node.
            if driver.file_name()? != "uvcvideo" || read_trimmed(&sysfs.join("index")) != "0" {
                return None;
            }
            let device = Path::new("/dev").join(name);
            fs::metadata(&device)
                .is_ok_and(|meta| meta.file_type().is_char_device())
                .then_some((number, device))
        })
        .min_by_key(|(number, _)| *number)
        .map(|(_, device)| device)
}

fn connect_klipper(sock_path: &Path) -> std::io::Result<UnixStream> {
    let path = sock_path.as_os_str().as_bytes();
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if path.len() >= addr.sun_path.len() || path.contains(&0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid Klipper socket path",
        ));
    }
    addr.sun_family = libc::AF_UNIX as _;
    for (dest, &byte) in addr.sun_path.iter_mut().zip(path) {
        *dest = byte as _;
    }
    // A stopped Klipper can leave its listening queue full. Bound the
    // connection step as well as reads so the watchdog loop stays responsive.
    let fd = unsafe {
        libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, 0)
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let result = unsafe {
        libc::connect(
            fd.as_raw_fd(),
            (&addr as *const libc::sockaddr_un).cast(),
            std::mem::size_of_val(&addr) as libc::socklen_t,
        )
    };
    if result < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let stream = UnixStream::from(fd);
    stream.set_nonblocking(false)?;
    Ok(stream)
}

fn query_klipper(sock_path: &Path, request: &[u8]) -> Option<serde_json::Value> {
    let mut stream = connect_klipper(sock_path).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(800)));
    stream.write_all(request).ok()?;
    let mut buf = Vec::with_capacity(512);
    let mut tmp = [0u8; 256];
    loop {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.iter().position(|&b| b == 0x03) {
            buf.truncate(pos);
            break;
        }
        if buf.len() > 8192 {
            break;
        }
    }
    let mut response: serde_json::Value = serde_json::from_slice(&buf).ok()?;
    Some(response.get_mut("result")?.take())
}

// kobra-boot starts the supervisor at -5. Restore normal priority for
// HTTP and display workloads before they spawn threads or workers.
// Stay under the normal scheduler. Unprivileged launches still work.
fn service_command(path: PathBuf, nice: i32) -> Command {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new(path);
    unsafe {
        command.pre_exec(move || {
            libc::setpriority(libc::PRIO_PROCESS, 0, nice);
            Ok(())
        });
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_klipper_listen_queue_does_not_block_supervisor() {
        let path = std::env::temp_dir().join(format!("kobra-klipper-queue-{}", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
        let _queued = connect_klipper(&path).unwrap();
        let result = connect_klipper(&path);
        fs::remove_file(&path).unwrap();
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }
}

fn klipper_ready(sock_path: &Path) -> bool {
    query_klipper(sock_path, b"{\"id\":1,\"method\":\"info\"}\x03")
        .is_some_and(|result| result["state"] == "ready")
}

fn printer_idle(sock_path: &Path) -> bool {
    let mut request = br#"{"id":1,"method":"objects/query","params":{"objects":{"print_stats":["state"],"extruder":["target"],"heater_bed":["target"]}}}"#.to_vec();
    request.push(0x03);
    query_klipper(sock_path, &request).is_some_and(|result| {
        let status = &result["status"];
        matches!(
            status["print_stats"]["state"].as_str(),
            Some("standby" | "complete" | "cancelled" | "error")
        ) && status["extruder"]["target"].as_f64() == Some(0.0)
            && status["heater_bed"]["target"].as_f64() == Some(0.0)
    })
}

fn moonraker_ready() -> bool {
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], 7125));
    let timeout = Duration::from_millis(400);
    let result = (|| -> std::io::Result<bool> {
        let mut stream = TcpStream::connect_timeout(&address, timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.write_all(b"GET /server/info HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
        let mut response = String::new();
        stream.take(8192).read_to_string(&mut response)?;
        let Some((headers, body)) = response.split_once("\r\n\r\n") else {
            return Ok(false);
        };
        Ok(headers.lines().next().is_some_and(|line| line.contains(" 200 "))
            && serde_json::from_str::<serde_json::Value>(body)
                .is_ok_and(|value| value["result"]["klippy_state"] == "ready"))
    })();
    result.unwrap_or(false)
}

struct Supervisor {
    cfg: Config,
    wdt: Option<Watchdog>,
    procs: HashMap<&'static str, ManagedProc>,
    usb: UsbState,
    webcam_device: Option<PathBuf>,
    boot_started: Instant,
    boot_healthy: bool,
    dsp_fault: Option<String>,
    wifi_ctrl_dir: PathBuf,
    wifi_enabled: bool,
    pending_action: Option<PendingAction>,
}

#[derive(Clone, Debug)]
enum PendingAction {
    Reboot(String),
    SwitchStock,
    Rollback,
    Update(String),
}

impl Supervisor {
    fn new(cfg: Config) -> Self {
        let mut procs = HashMap::new();
        procs.insert("dsp_bridge", ManagedProc::new("dsp_bridge", true));
        procs.insert("klipper_mcu", ManagedProc::new("klipper_mcu", true));
        procs.insert("klipper", ManagedProc::new("klipper", true));
        procs.insert("moonraker", ManagedProc::new("moonraker", true));
        procs.insert("nginx", ManagedProc::new("nginx", true));
        procs.insert("webcam", ManagedProc::new("webcam", false));
        procs.insert("atelier", ManagedProc::new("atelier", cfg.use_ui));
        procs.insert("wpa_supplicant", ManagedProc::new("wpa_supplicant", cfg.use_wifi));
        procs.insert("udhcpc", ManagedProc::new("udhcpc", cfg.use_wifi));

        let wifi_enabled = cfg.use_wifi
            && read_trimmed(&cfg.data.join("config/wifi_disabled")) != "1";

        Self {
            cfg,
            wdt: None,
            procs,
            usb: UsbState::new(),
            webcam_device: None,
            boot_started: Instant::now(),
            boot_healthy: false,
            dsp_fault: None,
            wifi_ctrl_dir: PathBuf::from("/tmp/kobra-wifi"),
            wifi_enabled,
            pending_action: None,
        }
    }

    fn arm_watchdog(&mut self) -> bool {
        if !self.cfg.use_wdt {
            return true;
        }
        match Watchdog::take_over(false, Duration::from_secs(3)) {
            Ok(mut w) => {
                let actual = w.set_timeout(16).unwrap_or(16);
                let _ = w.ping_now();
                log_msg(&format!("watchdog armed: timeout={actual}s"));
                self.wdt = Some(w);
            }
            Err(e) => {
                log_msg(&format!("WARNING: could not arm /dev/watchdog: {e}"));
            }
        }
        self.wdt.is_some()
    }

    fn feed_wdt(&mut self) {
        if let Some(ref mut w) = self.wdt {
            let _ = w.feed();
        }
    }

    fn poll_webcam(&mut self) {
        let device = find_usb_webcam();
        let webcam = self.procs.get_mut("webcam").unwrap();
        if device != self.webcam_device {
            // Reap through poll_exit so V4L2 teardown cannot block the watchdog loop.
            if let Some(child) = webcam.child.as_mut() {
                let _ = child.kill();
            }
            webcam.enabled = device.is_some();
            webcam.restart_after = device.as_ref().map(|_| Instant::now());
            webcam.backoff_secs = 1;
            self.webcam_device = device;
        }

        // A camera that fails negotiation can keep retrying inside µStreamer.
        // Bound its log in tmpfs without replacing the open file.
        let log = self.cfg.run.join("webcam.log");
        if fs::metadata(&log).is_ok_and(|meta| meta.len() >= 64 * 1024) {
            let _ = OpenOptions::new().write(true).truncate(true).open(log);
        }
    }

    fn spawn_service(&mut self, name: &'static str) -> bool {
        let log_dir = self.cfg.data.join("logs");
        let run_dir = &self.cfg.run;
        let bundle = &self.cfg.bundle;
        let data = &self.cfg.data;

        let mut cmd = match name {
            "dsp_bridge" => {
                let _ = fs::remove_file(run_dir.join("mcu.pty"));
                let _ = fs::remove_file(run_dir.join("reset-requested"));
                let mut c = service_command(bundle.join("bin/dsp_bridge"), -5);
                c.args([
                    "run",
                    "--pty-link",
                    &run_dir.join("mcu.pty").to_string_lossy(),
                    "--compat",
                    "v14",
                    "--tmcuart-baud",
                    &self.cfg.tmcuart_baud.to_string(),
                    "--reset-signal-file",
                    &run_dir.join("reset-requested").to_string_lossy(),
                ])
                .stdin(Stdio::null())
                .stdout(open_log(&log_dir.join("dsp_bridge.log")))
                .stderr(open_log(&log_dir.join("dsp_bridge.log")));
                c
            }
            "klipper_mcu" => {
                let pty = run_dir.join("host_mcu.pty");
                let _ = fs::remove_file(&pty);
                let mut c = service_command(bundle.join("bin/klipper-mcu-armhf"), -5);
                c.args(["-I", &pty.to_string_lossy()])
                    .stdin(Stdio::null())
                    .stdout(open_log(&run_dir.join("klipper_mcu.log")))
                    .stderr(open_log(&run_dir.join("klipper_mcu.log")));
                c
            }
            "klipper" => {
                let _ = fs::remove_file(run_dir.join("klippy.sock"));
                let _ = fs::remove_file(run_dir.join("gcode.pty"));
                let mut c = service_command(bundle.join("bin/python-armhf"), -5);
                c.args([
                    bundle.join("klipper/klippy/klippy.py").to_string_lossy().as_ref(),
                    data.join("config/printer.cfg").to_string_lossy().as_ref(),
                    "-a",
                    run_dir.join("klippy.sock").to_string_lossy().as_ref(),
                    "-l",
                    log_dir.join("klippy.log").to_string_lossy().as_ref(),
                    "-I",
                    run_dir.join("gcode.pty").to_string_lossy().as_ref(),
                ])
                .stdin(Stdio::null())
                .stdout(open_log(&run_dir.join("klippy.stdout")))
                .stderr(open_log(&run_dir.join("klippy.stdout")));
                c
            }
            "moonraker" => {
                let shims = bundle.join("bin/shims");
                let path_env = format!(
                    "{}:/sbin:/bin:/usr/sbin:/usr/bin",
                    shims.to_string_lossy()
                );
                let mut c = service_command(bundle.join("bin/python-armhf"), 0);
                c.env("PATH", path_env)
                    .env("KOBRA_SUPERVISOR_SOCK", run_dir.join("supervisor.sock"))
                    .args([
                        bundle
                            .join("moonraker/moonraker/moonraker.py")
                            .to_string_lossy()
                            .as_ref(),
                        "-d",
                        data.to_string_lossy().as_ref(),
                        "-c",
                        data.join("config/moonraker.conf").to_string_lossy().as_ref(),
                        "-l",
                        log_dir.join("moonraker.log").to_string_lossy().as_ref(),
                    ])
                    .stdin(Stdio::null())
                    .stdout(open_log(&run_dir.join("moonraker.stdout")))
                    .stderr(open_log(&run_dir.join("moonraker.stdout")));
                c
            }
            "nginx" => {
                let mut c = service_command(bundle.join("bin/nginx-armhf"), 0);
                c.args([
                    "-p",
                    run_dir.to_string_lossy().as_ref(),
                    "-c",
                    run_dir.join("nginx.conf").to_string_lossy().as_ref(),
                ])
                .stdin(Stdio::null())
                .stdout(open_log(&run_dir.join("nginx.stdout")))
                .stderr(open_log(&run_dir.join("nginx.stdout")));
                c
            }
            "webcam" => {
                let Some(device) = &self.webcam_device else {
                    return false;
                };
                let mut c = service_command(bundle.join("bin/ustreamer-armhf"), 0);
                c.arg("--device")
                    .arg(device)
                    .arg("--unix")
                    .arg(run_dir.join("webcam.sock"))
                    .args([
                        "--unix-rm",
                        "--unix-mode=0666",
                        "--resolution=640x480",
                        "--format=MJPEG",
                        "--desired-fps=15",
                        "--workers=1",
                        "--buffers=3",
                        "--device-timeout=5",
                        "--device-error-delay=5",
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(open_log(&run_dir.join("webcam.log")));
                c
            }
            "atelier" => {
                let bin = bundle.join("bin/kobra-ui-atelier");
                if !bin.is_file() {
                    log_msg("atelier binary not present in bundle; skipping");
                    return false;
                }
                let mut c = service_command(bin, 0);
                c.args([
                    "--device",
                    "--moonraker",
                    "http://127.0.0.1:7125",
                    "--supervisor",
                    &run_dir.join("supervisor.sock").to_string_lossy(),
                    "--data",
                    &data.to_string_lossy(),
                    "--wifi-ctrl",
                    &self.wifi_ctrl_dir.to_string_lossy(),
                ])
                .stdin(Stdio::null())
                .stdout(open_log(&run_dir.join("atelier.log")))
                .stderr(open_log(&run_dir.join("atelier.log")));
                c
            }
            "wpa_supplicant" => {
                if !self.wifi_enabled {
                    return false;
                }
                if !ensure_wlan0_driver() {
                    log_msg("wifi: wlan0 interface unavailable (will retry in 3s)");
                    if let Some(p) = self.procs.get_mut("wpa_supplicant") {
                        p.restart_after = Some(Instant::now() + Duration::from_secs(3));
                    }
                    return false;
                }
                let _ = fs::create_dir_all(&self.wifi_ctrl_dir);
                let wpa_conf = data.join("config/wpa_supplicant.conf");
                ensure_wpa_conf(&wpa_conf, &self.wifi_ctrl_dir);
                let _ = Command::new("/sbin/ifconfig").args(["wlan0", "up"]).status();
                let _ = Command::new(bundle.join("bin/ip-armhf"))
                    .args(["link", "set", "wlan0", "up"])
                    .status();
                let mut c = Command::new("/usr/sbin/wpa_supplicant");
                c.args([
                    "-D",
                    "nl80211,wext",
                    "-i",
                    "wlan0",
                    "-c",
                    wpa_conf.to_string_lossy().as_ref(),
                ])
                .stdin(Stdio::null())
                .stdout(open_log(&run_dir.join("wifi.log")))
                .stderr(open_log(&run_dir.join("wifi.log")));
                c
            }
            "udhcpc" => {
                if !self.wifi_enabled || !self.procs["wpa_supplicant"].is_running() {
                    if self.wifi_enabled {
                        if let Some(p) = self.procs.get_mut("udhcpc") {
                            p.restart_after = Some(Instant::now() + Duration::from_secs(3));
                        }
                    }
                    return false;
                }
                let hook = bundle.join("bin/wifi-dhcp-hook");
                let mut c = Command::new("/sbin/udhcpc");
                c.args([
                    "-f",
                    "-i",
                    "wlan0",
                    "-S",
                    "-T",
                    "5",
                    "-s",
                    hook.to_string_lossy().as_ref(),
                    "-p",
                    run_dir.join("udhcpc.pid").to_string_lossy().as_ref(),
                ])
                .stdin(Stdio::null())
                .stdout(open_log(&run_dir.join("wifi.log")))
                .stderr(open_log(&run_dir.join("wifi.log")));
                c
            }
            _ => return false,
        };
        set_child_nice(&mut cmd, service_nice(name));
        let child_res = cmd.spawn();

        match child_res {
            Ok(child) => {
                let pid = child.id();
                if let Some(p) = self.procs.get_mut(name) {
                    p.child = Some(child);
                    p.started_at = Some(Instant::now());
                    p.restart_after = None;
                }
                log_msg(&format!("started {name} (pid={pid})"));
                true
            }
            Err(e) => {
                log_msg(&format!("failed to start {name}: {e}"));
                if let Some(p) = self.procs.get_mut(name) {
                    p.restart_after = Some(Instant::now() + Duration::from_secs(p.backoff_secs));
                }
                false
            }
        }
    }

    fn wait_for_path(&mut self, path: &Path, timeout_secs: u64, proc_name: &'static str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(timeout_secs);
        while Instant::now() < deadline && !STOP.load(Ordering::Relaxed) {
            self.feed_wdt();
            if path.exists() || fs::symlink_metadata(path).is_ok() {
                return true;
            }
            if let Some(p) = self.procs.get_mut(proc_name) {
                if let Some(rc) = p.poll_exit() {
                    log_msg(&format!("{proc_name} exited early (rc={rc}) waiting for {}", path.display()));
                    return false;
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
        false
    }

    fn mark_boot_healthy(&mut self) {
        if self.boot_healthy {
            return;
        }
        let result = (|| -> std::io::Result<()> {
            let state = &self.cfg.state;
            if read_trimmed(&state.join("pending_slot")) == self.cfg.slot {
                let old_active = read_trimmed(&state.join("active_slot"));
                if matches!(old_active.as_str(), "a" | "b") && old_active != self.cfg.slot {
                    atomic_write(&state.join("fallback_slot"), &format!("{old_active}\n"))?;
                }
                atomic_write(&state.join("active_slot"), &format!("{}\n", self.cfg.slot))?;
                fs::remove_file(state.join("pending_slot"))?;
                File::open(state)?.sync_all()?;
            }
            if read_trimmed(&state.join("boot_attempts")) != "0" {
                atomic_write(&state.join("boot_attempts"), "0\n")?;
            }
            let reason = format!("healthy-slot-{}", self.cfg.slot);
            if read_trimmed(&state.join("last_reason")) != reason {
                atomic_write(&state.join("last_reason"), &format!("{reason}\n"))?;
            }
            fs::write(self.cfg.run.join("boot-healthy"), &self.cfg.slot)?;
            Ok(())
        })();
        if let Err(e) = result {
            log_msg(&format!("cannot confirm boot health: {e}"));
            return;
        }
        self.boot_healthy = true;
        if self.cfg.use_wdt {
            stop_unused_stock_services();
        }
        log_msg(&format!(
            "BOOT_HEALTHY slot='{}' ({:.1}s)",
            self.cfg.slot,
            self.boot_started.elapsed().as_secs_f32()
        ));
    }

    fn stop_all_cleanly(&mut self) {
        log_msg("stopping stack in safe teardown order...");
        // Teardown order: HTTP -> Moonraker -> UI -> Klipper -> Host MCU -> DSP Bridge (RPMsg) -> WiFi
        for (name, wait_ms) in [
            ("nginx", 2000),
            ("webcam", 500),
            ("moonraker", 3000),
            ("atelier", 2500),
            ("klipper", 3000),
            ("klipper_mcu", 2000),
            ("dsp_bridge", 6000),
            ("udhcpc", 1000),
            ("wpa_supplicant", 1500),
        ] {
            self.feed_wdt();
            if let Some(p) = self.procs.get_mut(name) {
                p.stop(wait_ms);
            }
        }
        let _ = self.usb.eject();
        let _ = Command::new("/bin/sync").status();
    }

    fn trigger_reboot(&mut self, reason: &str) -> ! {
        log_msg(&format!("triggering safe SoC reboot: {reason}"));
        let _ = atomic_write(&self.cfg.state.join("last_reason"), &format!("{reason}\n"));
        self.stop_all_cleanly();
        let _ = Command::new("/sbin/reboot").spawn();
        // Keep watchdog open without feeding so hardware WDT guarantees reset even if reboot hangs.
        loop {
            thread::sleep(Duration::from_secs(60));
        }
    }

    fn handle_ipc(&mut self, mut stream: UnixStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
            return;
        }
        let req: serde_json::Value = match serde_json::from_str(line.trim()) {
            Ok(v) => v,
            Err(e) => {
                let _ = writeln!(stream, "{{\"ok\":false,\"error\":\"bad json: {e}\"}}");
                return;
            }
        };

        let cmd = req.get("cmd").and_then(|v| v.as_str()).unwrap_or("");
        let resp = match cmd {
            "status" => {
                let mut svcs = serde_json::Map::new();
                for (&name, p) in &self.procs {
                    svcs.insert(
                        name.to_string(),
                        serde_json::json!({
                            "running": p.is_running(),
                            "enabled": p.enabled,
                            "pid": p.pid(),
                            "uptime_sec": p.uptime_secs(),
                            "restarts": p.restarts,
                        }),
                    );
                }
                let version_json: serde_json::Value = fs::read_to_string(self.cfg.bundle.join("version.json"))
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_else(|| serde_json::json!({"version": "unknown"}));

                serde_json::json!({
                    "ok": true,
                    "slot": self.cfg.slot,
                    "active_slot": read_trimmed(&self.cfg.state.join("active_slot")),
                    "fallback_slot": read_trimmed(&self.cfg.state.join("fallback_slot")),
                    "pending_slot": read_trimmed(&self.cfg.state.join("pending_slot")),
                    "mode": read_trimmed(&self.cfg.state.join("mode")),
                    "boot_healthy": self.boot_healthy,
                    "dsp_fault": self.dsp_fault,
                    "wifi_enabled": self.wifi_enabled,
                    "usb_mounted": self.usb.mounted,
                    "usb_device": self.usb.device,
                    "usb_update_package": self.usb.update_package,
                    "webcam_device": self.webcam_device,
                    "version": version_json,
                    "services": svcs,
                })
            }
            "restart" => {
                let svc = req.get("service").and_then(|v| v.as_str()).unwrap_or("");
                match normalize_service_name(svc) {
                    Some("wifi") => {
                        if let Some(p) = self.procs.get_mut("udhcpc") {
                            p.stop(1500);
                        }
                        if let Some(p) = self.procs.get_mut("wpa_supplicant") {
                            p.stop(1500);
                        }
                        if self.wifi_enabled {
                            self.spawn_service("wpa_supplicant");
                            self.spawn_service("udhcpc");
                        }
                        serde_json::json!({"ok": true, "service": "wifi"})
                    }
                    Some(name) if name != "dsp_bridge" => {
                        if let Some(p) = self.procs.get_mut(name) {
                            p.stop(3000);
                            p.enabled = true;
                        }
                        let ok = self.spawn_service(name);
                        serde_json::json!({"ok": ok, "service": name})
                    }
                    _ => serde_json::json!({"ok": false, "error": format!("unsupported service: {svc}")}),
                }
            }
            "start" => {
                let svc = req.get("service").and_then(|v| v.as_str()).unwrap_or("");
                match normalize_service_name(svc) {
                    Some(name) if name != "dsp_bridge" => {
                        let running = self.procs.get(name).map(|p| p.is_running()).unwrap_or(false);
                        if let Some(p) = self.procs.get_mut(name) {
                            p.enabled = true;
                        }
                        let ok = running || self.spawn_service(name);
                        serde_json::json!({"ok": ok, "service": name})
                    }
                    _ => serde_json::json!({"ok": false, "error": format!("unsupported service: {svc}")}),
                }
            }
            "stop" => {
                let svc = req.get("service").and_then(|v| v.as_str()).unwrap_or("");
                match normalize_service_name(svc) {
                    Some(name) if name != "dsp_bridge" => {
                        if let Some(p) = self.procs.get_mut(name) {
                            p.enabled = false;
                            p.stop(3000);
                        }
                        serde_json::json!({"ok": true, "service": name})
                    }
                    _ => serde_json::json!({"ok": false, "error": format!("unsupported service: {svc}")}),
                }
            }
            "wifi_enable" => {
                self.wifi_enabled = true;
                let _ = fs::remove_file(self.cfg.data.join("config/wifi_disabled"));
                for n in ["wpa_supplicant", "udhcpc"] {
                    if let Some(p) = self.procs.get_mut(n) {
                        p.enabled = true;
                    }
                }
                if !self.procs["wpa_supplicant"].is_running() {
                    self.spawn_service("wpa_supplicant");
                }
                if !self.procs["udhcpc"].is_running() {
                    self.spawn_service("udhcpc");
                }
                serde_json::json!({"ok": true, "wifi_enabled": true})
            }
            "wifi_disable" => {
                self.wifi_enabled = false;
                let _ = atomic_write(&self.cfg.data.join("config/wifi_disabled"), "1\n");
                for n in ["udhcpc", "wpa_supplicant"] {
                    if let Some(p) = self.procs.get_mut(n) {
                        p.enabled = false;
                        p.stop(1500);
                    }
                }
                let _ = Command::new(self.cfg.bundle.join("bin/ip-armhf"))
                    .args(["link", "set", "wlan0", "down"])
                    .status();
                serde_json::json!({"ok": true, "wifi_enabled": false})
            }
            "usb_eject" => match self.usb.eject() {
                Ok(()) => serde_json::json!({"ok": true}),
                Err(e) => serde_json::json!({"ok": false, "error": e}),
            },
            "reboot" => {
                self.pending_action = Some(PendingAction::Reboot("ipc-reboot".to_string()));
                serde_json::json!({"ok": true, "action": "rebooting"})
            }
            "switch_stock" => {
                self.pending_action = Some(PendingAction::SwitchStock);
                serde_json::json!({"ok": true, "action": "switching_to_stock"})
            }
            "rollback" => {
                let fb = read_trimmed(&self.cfg.state.join("fallback_slot"));
                if fb.is_empty() || fb == self.cfg.slot {
                    serde_json::json!({"ok": false, "error": "no fallback slot available"})
                } else {
                    self.pending_action = Some(PendingAction::Rollback);
                    serde_json::json!({"ok": true, "action": "rolling_back", "target_slot": fb})
                }
            }
            "update" if !self.boot_healthy || !printer_idle(&self.cfg.run.join("klippy.sock")) => {
                serde_json::json!({"ok": false, "error": "printer must be idle with heater targets off"})
            }
            "update" => {
                let pkg = req
                    .get("path")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .or_else(|| self.usb.update_package.clone());
                match pkg {
                    Some(path) if Path::new(&path).is_file() => {
                        self.pending_action = Some(PendingAction::Update(path.clone()));
                        serde_json::json!({"ok": true, "action": "updating", "path": path})
                    }
                    _ => serde_json::json!({"ok": false, "error": "update package not found"}),
                }
            }
            other => serde_json::json!({"ok": false, "error": format!("unknown cmd: {other}")}),
        };

        let _ = writeln!(stream, "{resp}");
        let _ = stream.flush();
    }

    fn execute_pending_action(&mut self, action: PendingAction) {
        match action {
            PendingAction::Reboot(reason) => {
                self.trigger_reboot(&reason);
            }
            PendingAction::SwitchStock => {
                let _ = atomic_write(&self.cfg.state.join("mode"), "stock\n");
                let _ = atomic_write(&self.cfg.state.join("boot_attempts"), "0\n");
                self.trigger_reboot("switch-stock");
            }
            PendingAction::Rollback => {
                let fb = read_trimmed(&self.cfg.state.join("fallback_slot"));
                if !fb.is_empty() && fb != self.cfg.slot {
                    let cur = self.cfg.slot.clone();
                    let _ = atomic_write(&self.cfg.state.join("active_slot"), &format!("{fb}\n"));
                    let _ = atomic_write(&self.cfg.state.join("fallback_slot"), &format!("{cur}\n"));
                    let _ = fs::remove_file(self.cfg.state.join("pending_slot"));
                    let _ = atomic_write(&self.cfg.state.join("boot_attempts"), "0\n");
                    self.trigger_reboot(&format!("manual-rollback-to-{fb}"));
                }
            }
            PendingAction::Update(pkg_path) => {
                log_msg(&format!("running atomic A/B update from {pkg_path}"));
                let updater = self.cfg.bundle.join("bin/kobra-update");
                let status = Command::new(&updater)
                    .args(["apply", &pkg_path])
                    .spawn()
                    .and_then(|mut child| loop {
                        self.feed_wdt();
                        if let Some(status) = child.try_wait()? {
                            break Ok(status);
                        }
                        thread::sleep(Duration::from_millis(200));
                    });
                match status {
                    Ok(st) if st.success() => {
                        if read_trimmed(&self.cfg.state.join("pending_slot")).is_empty() {
                            log_msg("update complete; current slot already contains this package");
                        } else if printer_idle(&self.cfg.run.join("klippy.sock")) {
                            log_msg("update applied to inactive slot; rebooting into trial boot");
                            self.trigger_reboot("firmware-update-reboot");
                        } else {
                            log_msg("update staged; printer became busy, deferring reboot");
                        }
                    }
                    Ok(st) => {
                        log_msg(&format!("update failed with status {st}"));
                    }
                    Err(e) => {
                        log_msg(&format!("failed to invoke updater {}: {e}", updater.display()));
                    }
                }
            }
        }
    }

    fn run(mut self) -> ExitCode {
        install_signals();
        if let Err(e) = init_data_dirs(&self.cfg) {
            log_msg(&format!("fatal: init_data_dirs failed: {e}"));
            return ExitCode::FAILURE;
        }
        if !self.arm_watchdog() {
            return ExitCode::FAILURE;
        }
        if self.cfg.use_wdt {
            stop_unused_stock_services();
        }

        // Bind control socket early so Atelier and CLI can connect immediately.
        let sock_path = self.cfg.run.join("supervisor.sock");
        let _ = fs::remove_file(&sock_path);
        let listener = match UnixListener::bind(&sock_path) {
            Ok(l) => {
                if let Err(e) = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)) {
                    log_msg(&format!("could not secure {}: {e}", sock_path.display()));
                    return ExitCode::FAILURE;
                }
                let _ = l.set_nonblocking(true);
                Some(l)
            }
            Err(e) => {
                log_msg(&format!("WARNING: could not bind {}: {e}", sock_path.display()));
                None
            }
        };

        // 1. Start Atelier early so user gets immediate dark boot screen feedback.
        if self.cfg.use_ui {
            self.spawn_service("atelier");
        }

        // 2. Start dsp_bridge and wait for PTY_READY.
        if !self.spawn_service("dsp_bridge")
            || !self.wait_for_path(&self.cfg.run.join("mcu.pty"), 15, "dsp_bridge")
        {
            log_msg("FATAL: dsp_bridge failed to publish mcu.pty during boot");
            self.stop_all_cleanly();
            return ExitCode::FAILURE;
        }

        // 3. Start Klipper Linux MCU (for LIS2DW12 SPI accelerometers) and wait for host_mcu.pty.
        if !self.spawn_service("klipper_mcu")
            || !self.wait_for_path(&self.cfg.run.join("host_mcu.pty"), 10, "klipper_mcu")
        {
            log_msg("WARNING: klipper_mcu did not create host_mcu.pty in time");
        }

        // 4. Start Klipper, Moonraker, Nginx, then start Wi-Fi independently of readiness.
        self.spawn_service("klipper");
        self.spawn_service("moonraker");
        self.spawn_service("nginx");
        if self.wifi_enabled {
            self.spawn_service("wpa_supplicant");
            self.spawn_service("udhcpc");
        }

        let mut last_health_check = Instant::now() - Duration::from_secs(5);
        let mut last_webcam_scan = Instant::now();
        let mut missed_klipper_checks = 0;
        let klippy_sock = self.cfg.run.join("klippy.sock");
        let reset_signal = self.cfg.run.join("reset-requested");

        while !STOP.load(Ordering::Relaxed) {
            self.feed_wdt();

            // Accept and process IPC commands (non-blocking).
            if let Some(ref l) = listener {
                while let Ok((stream, _)) = l.accept() {
                    self.handle_ipc(stream);
                }
            }

            if let Some(action) = self.pending_action.take() {
                self.execute_pending_action(action);
            }

            // Check if dsp_bridge intercepted a Klipper `FIRMWARE_RESTART` (`reset`).
            if reset_signal.is_file() {
                let _ = fs::remove_file(&reset_signal);
                self.trigger_reboot("klipper-firmware-restart");
            }

            // Poll USB storage hotplug.
            self.usb.poll();
            if self.boot_healthy && last_webcam_scan.elapsed() >= Duration::from_secs(2) {
                last_webcam_scan = Instant::now();
                self.poll_webcam();
            }

            // Check boot readiness milestone.
            if !self.boot_healthy && last_health_check.elapsed() >= Duration::from_secs(1) {
                last_health_check = Instant::now();
                if klipper_ready(&klippy_sock) && moonraker_ready() {
                    self.mark_boot_healthy();
                }
                if !self.boot_healthy
                    && self.boot_started.elapsed().as_secs() >= self.cfg.boot_timeout_secs
                {
                    log_msg("FATAL: stack did not reach Klipper ready within boot timeout");
                    self.stop_all_cleanly();
                    return ExitCode::FAILURE;
                }
            }
            if self.boot_healthy && last_health_check.elapsed() >= Duration::from_secs(5) {
                last_health_check = Instant::now();
                let klipper = &self.procs["klipper"];
                if klipper.enabled
                    && klipper.is_running()
                    && query_klipper(&klippy_sock, b"{\"id\":1,\"method\":\"info\"}\x03").is_none()
                {
                    missed_klipper_checks += 1;
                    if missed_klipper_checks == 3 {
                        self.trigger_reboot("klipper-unresponsive");
                    }
                } else {
                    missed_klipper_checks = 0;
                }
            }

            // Check child exits and apply per-service fault policy.
            let names = [
                "dsp_bridge",
                "klipper_mcu",
                "klipper",
                "moonraker",
                "nginx",
                "webcam",
                "atelier",
                "wpa_supplicant",
                "udhcpc",
            ];
            let now = Instant::now();
            for name in names {
                let exited = self.procs.get_mut(name).and_then(|p| p.poll_exit());
                if let Some(rc) = exited {
                    if name == "dsp_bridge" {
                        if reset_signal.is_file() {
                            let _ = fs::remove_file(&reset_signal);
                            self.trigger_reboot("klipper-firmware-restart");
                        }
                        log_msg(&format!("CRITICAL: dsp_bridge exited unexpectedly (rc={rc})"));
                        self.dsp_fault = Some(format!("dsp_bridge exited (rc={rc})"));
                        if !self.boot_healthy {
                            self.stop_all_cleanly();
                            return ExitCode::FAILURE;
                        }
                        // Post-boot DSP disconnect: stop klipper cleanly so it doesn't spin,
                        // keep Atelier & Moonraker alive so user sees clear DSP fault + reboot button.
                        if let Some(k) = self.procs.get_mut("klipper") {
                            k.enabled = false;
                            k.stop(2000);
                        }
                        continue;
                    }

                    let (enabled, backoff) = {
                        let p = self.procs.get_mut(name).unwrap();
                        p.restarts = p.restarts.saturating_add(1);
                        if p.enabled {
                            p.restart_after = Some(now + Duration::from_secs(p.backoff_secs));
                        }
                        (p.enabled, p.backoff_secs)
                    };
                    if enabled {
                        log_msg(&format!(
                            "service {name} exited (rc={rc}); restarting in {backoff}s (print unaffected if non-critical)"
                        ));
                    }
                }

                // Trigger scheduled restarts.
                let should_start = self
                    .procs
                    .get(name)
                    .map(|p| {
                        p.enabled
                            && !p.is_running()
                            && p.restart_after.map(|t| now >= t).unwrap_or(false)
                    })
                    .unwrap_or(false);
                if should_start {
                    self.spawn_service(name);
                }
            }

            thread::sleep(Duration::from_millis(200));
        }

        self.stop_all_cleanly();
        let _ = fs::remove_file(&sock_path);
        ExitCode::SUCCESS
    }
}

fn normalize_service_name(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "klipper" | "klippy" => Some("klipper"),
        "klipper_mcu" | "klipper-mcu" | "host_mcu" => Some("klipper_mcu"),
        "moonraker" => Some("moonraker"),
        "nginx" | "mainsail" => Some("nginx"),
        "webcam" | "ustreamer" => Some("webcam"),
        "atelier" | "ui" | "kobra-ui-atelier" => Some("atelier"),
        "wifi" | "wlan" => Some("wifi"),
        "dsp_bridge" => Some("dsp_bridge"),
        _ => None,
    }
}

fn parse_args() -> Result<Config, String> {
    let mut cfg = Config::default();
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--bundle" if i + 1 < args.len() => {
                cfg.bundle = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--data" if i + 1 < args.len() => {
                cfg.data = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--run" if i + 1 < args.len() => {
                cfg.run = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--state" if i + 1 < args.len() => {
                cfg.state = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--slot" if i + 1 < args.len() => {
                cfg.slot = args[i + 1].clone();
                i += 2;
            }
            "--boot-timeout" if i + 1 < args.len() => {
                cfg.boot_timeout_secs = args[i + 1]
                    .parse()
                    .map_err(|_| "invalid --boot-timeout")?;
                i += 2;
            }
            "--tmcuart-baud" if i + 1 < args.len() => {
                cfg.tmcuart_baud = args[i + 1]
                    .parse()
                    .map_err(|_| "invalid --tmcuart-baud")?;
                i += 2;
            }
            "--no-wdt" => {
                cfg.use_wdt = false;
                i += 1;
            }
            "--no-wifi" => {
                cfg.use_wifi = false;
                i += 1;
            }
            "--no-ui" => {
                cfg.use_ui = false;
                i += 1;
            }
            "-h" | "--help" => {
                println!(
                    "kobra-supervisor - Kobra 2 Pro autonomous stack & watchdog supervisor\n\
                     Options: --bundle DIR --data DIR --run DIR --state DIR --slot a|b\n\
                     [--boot-timeout SECS] [--tmcuart-baud N] [--no-wdt] [--no-wifi] [--no-ui]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(cfg)
}

fn main() -> ExitCode {
    match parse_args() {
        Ok(cfg) => Supervisor::new(cfg).run(),
        Err(e) => {
            eprintln!("kobra-supervisor: {e}");
            ExitCode::from(2)
        }
    }
}
