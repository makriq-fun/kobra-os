//! The PTY <-> DSP pump.
//!
//! This is a single-threaded poll loop.  No async runtime, no allocation in
//! the byte-copy path except for the bounded spill queues.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::dsp::{DspConfig, DspTransport};
use crate::error::{Error, Result};
use crate::ffi::{self, PollFd, POLLERR, POLLHUP, POLLIN, POLLOUT};
use crate::host::HostIo;
use crate::klipper::{FrameParser, Link, LinkStats};
use crate::lock::InstanceLock;
use crate::proc;
use crate::pty::link_pty;
use crate::watchdog::Watchdog;

pub static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_sig: ffi::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

pub fn install_signal_handlers() {
    unsafe {
        ffi::signal(ffi::SIGINT, on_signal);
        ffi::signal(ffi::SIGTERM, on_signal);
        ffi::signal(ffi::SIGHUP, on_signal);
    }
}

#[derive(Clone, Debug)]
pub struct BridgeConfig {
    pub pty_link: Option<String>,
    pub tcp_bind: Option<String>,
    pub takeover: bool,
    pub no_watchdog: bool,
    pub disarm_on_exit: bool,
    pub reconnect_grace: Duration,
    pub max_spill: usize,
    pub lock_path: String,
    pub dsp: DspConfig,
}

impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            pty_link: Some("/tmp/klipper-pty".to_string()),
            tcp_bind: None,
            takeover: false,
            no_watchdog: false,
            disarm_on_exit: false,
            reconnect_grace: Duration::from_secs(0),
            max_spill: 64 * 1024,
            lock_path: "/tmp/dsp_bridge.lock".to_string(),
            dsp: DspConfig::default(),
        }
    }
}

pub struct Bridge {
    _lock: InstanceLock,
    host: HostIo,
    dsp: DspTransport,
    watchdog: Option<Watchdog>,
    cfg: BridgeConfig,
    link_path: Option<String>,
    host_parser: FrameParser,
    dsp_parser: FrameParser,
    to_dsp: VecDeque<u8>,
    to_host: VecDeque<u8>,
    seen_host: bool,
    host_frames: u64,
    dsp_frames: u64,
    invalid_host: u64,
    invalid_dsp: u64,
}

impl Bridge {
    pub fn open(cfg: BridgeConfig) -> Result<Self> {
        install_signal_handlers();
        let lock = InstanceLock::acquire(&cfg.lock_path)?;

        if proc::app_running() {
            if cfg.takeover {
                proc::stop_stock_apps(Duration::from_secs(8))?;
            } else {
                return Err(Error::busy(
                    "factory /app/app is running; stop it or pass --takeover",
                ));
            }
        }

        let watchdog = if cfg.no_watchdog {
            crate::log_warn!("watchdog: disabled by --no-watchdog");
            None
        } else {
            Some(Watchdog::take_over(
                cfg.disarm_on_exit,
                Duration::from_secs(10),
            )?)
        };

        let link_path = cfg.pty_link.clone();
        let host = if let Some(bind) = &cfg.tcp_bind {
            HostIo::open_tcp(bind)?
        } else {
            HostIo::open_pty()?
        };

        crate::log_info!("bridge: opening DSP transport");
        let dsp = DspTransport::open(cfg.dsp.clone())?;

        if let (Some(link), Some(slave)) = (&cfg.pty_link, host.slave_path()) {
            if let Err(e) = link_pty(link, slave) {
                crate::log_warn!("pty: cannot create link {link}: {e}");
            } else {
                crate::log_info!("pty: {link} -> {slave}");
            }
        }
        if let Some(path) = host.slave_path() {
            println!("PTY_READY {path}");
            use std::io::Write;
            let _ = std::io::stdout().flush();
        }

        Ok(Self {
            _lock: lock,
            host,
            dsp,
            watchdog,
            cfg,
            link_path,
            host_parser: FrameParser::new(),
            dsp_parser: FrameParser::new(),
            to_dsp: VecDeque::with_capacity(4096),
            to_host: VecDeque::with_capacity(4096),
            seen_host: false,
            host_frames: 0,
            dsp_frames: 0,
            invalid_host: 0,
            invalid_dsp: 0,
        })
    }

    pub fn run(mut self) -> Result<()> {
        crate::log_info!("bridge: running (Ctrl-C to stop)");
        let mut host_buf = [0u8; 4096];
        let mut dsp_buf = [0u8; 4096];
        let mut last_stats = Instant::now();
        let mut last_empty_log = Instant::now();

        while !STOP.load(Ordering::SeqCst) {
            let host_fd = self.host.fd();
            let dsp_fd = self.dsp.rpmsg_fd();
            let mut events = POLLIN;
            if !self.to_host.is_empty() {
                events |= POLLOUT;
            }
            let mut fds = [
                PollFd {
                    fd: host_fd,
                    events,
                    revents: 0,
                },
                PollFd {
                    fd: dsp_fd,
                    events: POLLIN,
                    revents: 0,
                },
            ];
            let rc = unsafe { ffi::poll(fds.as_mut_ptr(), 2, 10) };
            if rc < 0 {
                let e = io::Error::last_os_error();
                if e.raw_os_error() == Some(ffi::EINTR) {
                    continue;
                }
                return Err(Error::Io(e));
            }

            let host_revents = fds[0].revents;
            let dsp_revents = fds[1].revents;

            if host_revents & (POLLIN | POLLHUP | POLLERR) != 0 {
                match self.host.read(&mut host_buf) {
                    Ok(0) => {
                        if self.seen_host {
                            self.handle_host_loss()?;
                        } else if last_empty_log.elapsed() > Duration::from_secs(5) {
                            crate::log_debug!("bridge: waiting for Klipper on host fd");
                            last_empty_log = Instant::now();
                        }
                    }
                    Ok(n) => {
                        self.seen_host = true;
                        for frame in self.host_parser.feed(&host_buf[..n]) {
                            self.host_frames += 1;
                            crate::log_trace!(
                                "host->dsp frame len={} id={}",
                                frame.len(),
                                frame.get(2).copied().unwrap_or(0)
                            );
                        }
                        self.to_dsp.extend(&host_buf[..n]);
                    }
                    Err(e) if e.is_eio() => {
                        if self.seen_host {
                            self.handle_host_loss()?;
                        }
                    }
                    Err(e) if e.is_eagain() || e.is_interrupted() => {}
                    Err(e) => return Err(e),
                }
            }

            if dsp_revents & (POLLIN | POLLERR | POLLHUP) != 0 {
                let _ = self.dsp.poll_doorbell(0)?;
            }

            // Always drain the response ring: a doorbell can be coalesced or
            // lost, the header is authoritative.
            loop {
                match self.dsp.read(&mut dsp_buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        for frame in self.dsp_parser.feed(&dsp_buf[..n]) {
                            self.dsp_frames += 1;
                            crate::log_trace!(
                                "dsp->host frame len={} id={}",
                                frame.len(),
                                frame.get(2).copied().unwrap_or(0)
                            );
                        }
                        self.to_host.extend(&dsp_buf[..n]);
                    }
                    Err(e) if e.is_eagain() => break,
                    Err(e) => return Err(e),
                }
            }

            // Host -> DSP.
            while !self.to_dsp.is_empty() {
                let (a, b) = self.to_dsp.as_slices();
                let chunk = if a.is_empty() { b } else { a };
                let n = self.dsp.write(chunk)?;
                if n == 0 {
                    break;
                }
                self.to_dsp.drain(..n);
            }

            // DSP -> host.
            while !self.to_host.is_empty() {
                let (a, b) = self.to_host.as_slices();
                let chunk = if a.is_empty() { b } else { a };
                let n = self.host.write(chunk)?;
                if n == 0 {
                    break;
                }
                self.to_host.drain(..n);
            }

            if self.to_dsp.len() > self.cfg.max_spill {
                return Err(Error::protocol(format!(
                    "host->DSP spill exceeded {} bytes; Klipper is not being serviced",
                    self.cfg.max_spill
                )));
            }
            if self.to_host.len() > self.cfg.max_spill {
                return Err(Error::protocol(format!(
                    "DSP->host spill exceeded {} bytes; host is not reading",
                    self.cfg.max_spill
                )));
            }

            self.dsp.check_health()?;

            if let Some(wd) = self.watchdog.as_mut() {
                wd.feed();
            }

            if last_stats.elapsed() > Duration::from_secs(5) {
                let st = self.dsp.stats();
                crate::log_info!(
                    "stats: host_frames={} dsp_frames={} host->dsp={}B dsp->host={}B doorbells={} spill(d2h={} h2d={})",
                    self.host_frames,
                    self.dsp_frames,
                    st.bytes_to_dsp,
                    st.bytes_from_dsp,
                    st.doorbells,
                    self.to_host.len(),
                    self.to_dsp.len()
                );
                last_stats = Instant::now();
            }
        }

        crate::log_info!("bridge: stop requested");
        Ok(())
    }

    fn handle_host_loss(&mut self) -> Result<()> {
        crate::log_warn!(
            "bridge: host disconnected ({} frames seen), DSP is no longer serviced",
            self.host_frames
        );
        if self.cfg.reconnect_grace.is_zero() {
            return Err(Error::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Klipper closed the PTY",
            )));
        }
        let start = Instant::now();
        let mut buf = [0u8; 256];
        while start.elapsed() < self.cfg.reconnect_grace {
            if STOP.load(Ordering::SeqCst) {
                return Ok(());
            }
            match self.host.read(&mut buf) {
                Ok(0) => {}
                Ok(n) => {
                    crate::log_info!("bridge: host reconnected, {n} bytes buffered");
                    self.seen_host = true;
                    self.to_dsp.extend(&buf[..n]);
                    return Ok(());
                }
                Err(e) if e.is_eio() || e.is_eagain() || e.is_interrupted() => {}
                Err(e) => return Err(e),
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(Error::Io(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Klipper did not reconnect within grace period",
        )))
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        if let Some(path) = &self.link_path {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Run a bridge against an arbitrary `Link`; used by the test harness.
pub fn run_loop_generic<L: Link>(
    host: &mut HostIo,
    dsp: &mut L,
    max_spill: usize,
    stop: Arc<AtomicBool>,
) -> Result<LinkStats> {
    let mut to_dsp: VecDeque<u8> = VecDeque::new();
    let mut to_host: VecDeque<u8> = VecDeque::new();
    let mut hb = [0u8; 4096];
    let mut db = [0u8; 4096];
    while !stop.load(Ordering::SeqCst) {
        let mut fds = [
            PollFd {
                fd: host.fd(),
                events: POLLIN,
                revents: 0,
            },
            PollFd {
                fd: dsp.fd().unwrap_or(-1),
                events: POLLIN,
                revents: 0,
            },
        ];
        let rc = unsafe { ffi::poll(fds.as_mut_ptr(), 2, 10) };
        if rc < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(ffi::EINTR) {
                continue;
            }
            return Err(Error::Io(e));
        }
        if fds[0].revents & (POLLIN | POLLHUP | POLLERR) != 0 {
            match host.read(&mut hb) {
                Ok(0) => {}
                Ok(n) => to_dsp.extend(&hb[..n]),
                Err(e) if e.is_eio() => return Ok(dsp.stats()),
                Err(e) if e.is_eagain() || e.is_interrupted() => {}
                Err(e) => return Err(e),
            }
        }
        if fds[1].revents & POLLIN != 0 {
            let _ = dsp.wait_event(0)?;
        }
        loop {
            let n = dsp.recv(&mut db)?;
            if n == 0 {
                break;
            }
            to_host.extend(&db[..n]);
        }
        while !to_dsp.is_empty() {
            let (a, b) = to_dsp.as_slices();
            let chunk = if a.is_empty() { b } else { a };
            let n = dsp.send(chunk)?;
            if n == 0 {
                break;
            }
            to_dsp.drain(..n);
        }
        while !to_host.is_empty() {
            let (a, b) = to_host.as_slices();
            let chunk = if a.is_empty() { b } else { a };
            let n = host.write(chunk)?;
            if n == 0 {
                break;
            }
            to_host.drain(..n);
        }
        if to_dsp.len() > max_spill || to_host.len() > max_spill {
            return Err(Error::protocol("spill limit exceeded"));
        }
        dsp.check_health()?;
    }
    Ok(dsp.stats())
}
