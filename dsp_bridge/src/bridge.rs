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
use crate::ffi::{self, PollFd, POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT};
use crate::host::HostIo;
use crate::klipper::{IdentifyRewriter, Link, LinkStats, MESSAGE_SYNC};
use crate::lock::InstanceLock;
use crate::proc;
use crate::pty::PtyLink;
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
    host: HostIo,
    dsp: DspTransport,
    watchdog: Option<Watchdog>,
    cfg: BridgeConfig,
    _pty_link: Option<PtyLink>,
    _lock: InstanceLock,
}

impl Bridge {
    pub fn open(cfg: BridgeConfig) -> Result<Self> {
        if cfg.max_spill == 0 {
            return Err(Error::invalid("spill limit must be positive"));
        }
        DspTransport::check_platform()?;
        install_signal_handlers();
        let lock = InstanceLock::acquire(&cfg.lock_path)?;

        if cfg.takeover || proc::app_running()? {
            return Err(Error::busy(
                "factory app takeover is unsafe; exclusive ownership is required",
            ));
        }
        let host = if let Some(bind) = &cfg.tcp_bind {
            HostIo::open_tcp(bind)?
        } else {
            HostIo::open_pty()?
        };
        let pty_link = match (&cfg.pty_link, host.slave_path()) {
            (Some(link), Some(slave)) => Some(PtyLink::create(link, slave)?),
            _ => None,
        };

        let dsp = DspTransport::open(cfg.dsp.clone())?;
        let watchdog = if cfg.no_watchdog {
            crate::log_warn!("watchdog: disabled by --no-watchdog");
            None
        } else {
            Some(Watchdog::take_over(
                cfg.disarm_on_exit,
                Duration::from_secs(10),
            )?)
        };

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
            _pty_link: pty_link,
        })
    }

    pub fn run(mut self) -> Result<()> {
        let watchdog = &mut self.watchdog;
        pump(
            &mut self.host,
            &mut self.dsp,
            self.cfg.max_spill,
            self.cfg.reconnect_grace,
            &STOP,
            || {
                if let Some(watchdog) = watchdog {
                    watchdog.feed()?;
                }
                Ok(())
            },
        )?;
        Ok(())
    }
}

/// Run the production byte pump with a software or hardware link.
pub fn run_loop_generic<L: Link>(
    host: &mut HostIo,
    dsp: &mut L,
    max_spill: usize,
    stop: Arc<AtomicBool>,
) -> Result<LinkStats> {
    pump(host, dsp, max_spill, Duration::ZERO, &stop, || Ok(()))
}

pub(crate) fn pump<L: Link>(
    host: &mut HostIo,
    dsp: &mut L,
    limit: usize,
    reconnect_grace: Duration,
    stop: &AtomicBool,
    on_tick: impl FnMut() -> Result<()>,
) -> Result<LinkStats> {
    pump_with_rewriter(host, dsp, limit, reconnect_grace, stop, None, on_tick)
}

pub(crate) fn pump_with_rewriter<L: Link>(
    host: &mut HostIo,
    dsp: &mut L,
    limit: usize,
    reconnect_grace: Duration,
    stop: &AtomicBool,
    mut rewriter: Option<IdentifyRewriter>,
    mut on_tick: impl FnMut() -> Result<()>,
) -> Result<LinkStats> {
    if limit == 0 {
        return Err(Error::invalid("spill limit must be positive"));
    }
    let mut to_dsp = VecDeque::new();
    let mut to_host = VecDeque::new();
    let mut buffer = [0u8; 4096];
    let mut seen_host = false;
    let mut disconnect = None;
    const STALL: Duration = Duration::from_secs(5);
    const PARTIAL_FLUSH: Duration = Duration::from_millis(20);
    let mut stalled = [None, None];
    let mut partial_since: Option<Instant> = None;

    while !stop.load(Ordering::Relaxed) {
        let mut fds = [
            PollFd {
                fd: host.fd(),
                events: (if to_dsp.len() < limit { POLLIN } else { 0 })
                    | (if to_host.is_empty() { 0 } else { POLLOUT }),
                revents: 0,
            },
            PollFd {
                fd: dsp.fd().unwrap_or(-1),
                events: POLLIN,
                revents: 0,
            },
        ];
        let rc = unsafe { ffi::poll(fds.as_mut_ptr(), fds.len() as _, 10) };
        if rc < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
        let host_events = fds[0].revents;
        let dsp_events = fds[1].revents;
        if host_events & POLLNVAL != 0 || dsp_events & (POLLERR | POLLHUP | POLLNVAL) != 0 {
            return Err(Error::protocol("transport descriptor closed or failed"));
        }
        if dsp_events & POLLIN != 0 {
            dsp.wait_event(0)?;
        }

        let mut disconnected = host_events & (POLLHUP | POLLERR) != 0;
        if host_events & POLLIN != 0 && to_dsp.len() < limit {
            let room = buffer.len().min(limit - to_dsp.len());
            match host.read(&mut buffer[..room]) {
                Ok(0) if host.slave_path().is_none() => disconnected = true,
                Ok(0) => {}
                Ok(n) => {
                    seen_host = true;
                    disconnect = None;
                    if let Some(rw) = rewriter.as_mut() {
                        rw.observe_host(&buffer[..n]);
                    }
                    to_dsp.extend(&buffer[..n]);
                }
                Err(e) if e.is_eio() => disconnected = true,
                Err(e) if e.is_eagain() || e.is_interrupted() => {}
                Err(e) => return Err(e),
            }
        }

        if disconnected {
            if seen_host || host.slave_path().is_none() {
                let since = disconnect.get_or_insert_with(Instant::now);
                if since.elapsed() >= reconnect_grace || !to_dsp.is_empty() || !to_host.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "Klipper disconnected",
                    )
                    .into());
                }
            } else {
                on_tick()?;
            }
            // PTY HUP is level-triggered before the first slave open.
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }

        if let Some(since) = disconnect {
            if since.elapsed() >= reconnect_grace {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Klipper did not reconnect within grace period",
                )
                .into());
            }
            continue;
        }
        dsp.check_health()?;
        // Poll indices even when a doorbell was coalesced or lost.
        if to_host.len() < limit {
            let room = buffer.len().min(limit - to_host.len());
            let n = dsp.recv(&mut buffer[..room])?;
            if n != 0 {
                if let Some(rw) = rewriter.as_mut() {
                    rw.process_dsp(&buffer[..n], &mut to_host);
                } else {
                    to_host.extend(&buffer[..n]);
                }
            }
        }
        let sent = drain_framed(&mut to_dsp, &mut partial_since, PARTIAL_FLUSH, |bytes| {
            dsp.send(bytes)
        })?;
        let received = drain(&mut to_host, |bytes| host.write(bytes))?;
        for (index, (empty, progress)) in
            [(to_dsp.is_empty(), sent), (to_host.is_empty(), received)]
                .into_iter()
                .enumerate()
        {
            if empty || progress {
                stalled[index] = None;
            } else if stalled[index].get_or_insert_with(Instant::now).elapsed() >= STALL {
                return Err(Error::timeout("bridge queue made no progress for 5s"));
            }
        }
        on_tick()?;
    }
    Ok(dsp.stats())
}

fn drain(queue: &mut VecDeque<u8>, mut write: impl FnMut(&[u8]) -> Result<usize>) -> Result<bool> {
    let (a, b) = queue.as_slices();
    let chunk = if a.is_empty() { b } else { a };
    if chunk.is_empty() {
        return Ok(false);
    }
    let n = write(chunk)?;
    if n > chunk.len() {
        return Err(Error::protocol("write count exceeds supplied buffer"));
    }
    queue.drain(..n);
    Ok(n != 0)
}

/// Prefer flushing complete Klipper frames ending on `MESSAGE_SYNC` (`0x7e`),
/// matching the factory DSP's `FUN_32009d58` check (`buf[len - 1] == '~'`).
/// Falls back to flushing partial data if it exceeds a frame or waits longer
/// than `partial_flush`.
fn drain_framed(
    queue: &mut VecDeque<u8>,
    partial_since: &mut Option<Instant>,
    partial_flush: Duration,
    mut write: impl FnMut(&[u8]) -> Result<usize>,
) -> Result<bool> {
    if queue.is_empty() {
        *partial_since = None;
        return Ok(false);
    }
    let slice = queue.make_contiguous();
    let flush_len = if let Some(last_sync) = slice.iter().rposition(|&b| b == MESSAGE_SYNC) {
        *partial_since = None;
        last_sync + 1
    } else if slice.len() >= 64
        || partial_since
            .get_or_insert_with(Instant::now)
            .elapsed()
            >= partial_flush
    {
        *partial_since = None;
        slice.len()
    } else {
        return Ok(false);
    };
    let n = write(&slice[..flush_len])?;
    if n > flush_len {
        return Err(Error::protocol("write count exceeds supplied buffer"));
    }
    queue.drain(..n);
    Ok(n != 0)
}
