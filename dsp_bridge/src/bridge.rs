//! Single-threaded PTY <-> DSP byte pump with Klipper v0.14.0 protocol
//! adaptation, seamless Klipper reconnect, and DSP soft-reset recovery.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::dsp::{DspConfig, DspTransport};
use crate::error::{Error, Result};
use crate::ffi::{self, PollFd, POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT};
use crate::host::HostIo;
use crate::klipper::{
    check_frame, encode_frame, encode_uint, framed_prefix_len, KlipperClient, Link, LinkStats,
    MESSAGE_DEST, MESSAGE_MAX, MESSAGE_MIN, MESSAGE_SEQ_MASK, MESSAGE_SYNC,
};
use crate::lock::InstanceLock;
use crate::proc;
use crate::protocol::{CompatMode, ProtocolAdapter, ProtocolOptions};
use crate::pty::PtyLink;
use crate::qualify::verify_one_shot_guard;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconnectPolicy {
    /// Exit immediately when Klipper closes the PTY.
    ExitOnDisconnect,
    /// Wait up to `Duration` for Klipper to reopen the PTY.
    Grace(Duration),
    /// Keep the DSP transport and PTY alive across Klipper restarts until SIGTERM.
    Persist,
}

#[derive(Clone, Debug)]
pub struct BridgeConfig {
    pub pty_link: String,
    pub compat: Option<CompatMode>,
    pub protocol_opts: ProtocolOptions,
    /// When set, intercept Klipper `reset` (`FIRMWARE_RESTART`) without sending
    /// the broken in-RAM DSP reset, send `emergency_stop` to DSP, cleanly close
    /// transport, and write a marker file at this path for the supervisor to
    /// perform a safe SoC reboot.
    pub reset_signal_file: Option<String>,
    pub one_shot_guard: bool,
    pub reconnect: ReconnectPolicy,
    pub max_spill: usize,
    pub lock_path: String,
    pub dsp: DspConfig,
}

impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            pty_link: "/tmp/klipper-pty".to_string(),
            compat: Some(CompatMode::V14R528),
            protocol_opts: ProtocolOptions::default(),
            reset_signal_file: None,
            one_shot_guard: false,
            reconnect: ReconnectPolicy::Persist,
            max_spill: 64 * 1024,
            lock_path: "/tmp/dsp_bridge.lock".to_string(),
            dsp: DspConfig::default(),
        }
    }
}

pub struct Bridge {
    host: HostIo,
    dsp: DspTransport,
    adapter: Option<ProtocolAdapter>,
    cfg: BridgeConfig,
    _pty_link: PtyLink,
    _lock: InstanceLock,
}

impl Bridge {
    pub fn open(cfg: BridgeConfig) -> Result<Self> {
        if cfg.max_spill == 0 {
            return Err(Error::invalid("spill limit must be positive"));
        }
        DspTransport::check_platform()?;
        if cfg.one_shot_guard {
            verify_one_shot_guard(false)?;
        }
        install_signal_handlers();
        let lock = InstanceLock::acquire(&cfg.lock_path)?;
        if proc::app_running()? {
            return Err(Error::busy("factory app still owns the DSP"));
        }

        let mut dsp = DspTransport::open(cfg.dsp.clone())?;
        let adapter = if let Some(mode) = cfg.compat {
            let mut client = KlipperClient::new(&mut dsp);
            client.identify_bounded(250, 12_000)?;
            // Drain any trailing 5-byte ACK emitted after the final identify chunk.
            while client.next_frame(20)?.is_some() {}
            let mut opts = cfg.protocol_opts;
            if cfg.reset_signal_file.is_some() {
                opts.reset_via_host = true;
            }
            Some(ProtocolAdapter::from_dictionary_with_options(
                client.dictionary(),
                mode,
                opts,
            )?)
        } else {
            None
        };

        let host = HostIo::open_pty()?;
        let pty_link = PtyLink::create(&cfg.pty_link, host.slave_path())?;
        println!("PTY_READY {}", host.slave_path());
        use std::io::Write;
        let _ = io::stdout().flush();

        Ok(Self {
            _lock: lock,
            host,
            dsp,
            adapter,
            cfg,
            _pty_link: pty_link,
        })
    }

    pub fn run(mut self) -> Result<()> {
        let mut reset_triggered = false;
        let reset_via_host = self.cfg.reset_signal_file.is_some();
        let res = pump_with_adapter_inner(
            &mut self.host,
            &mut self.dsp,
            self.cfg.max_spill,
            self.cfg.reconnect,
            &STOP,
            self.adapter.take(),
            reset_via_host,
            &mut reset_triggered,
            || Ok(()),
        );
        let stats = self.dsp.stats();
        crate::log_info!(
            "bridge stopped res={res:?} reset_triggered={reset_triggered} bytes_to_dsp={} bytes_from_dsp={} frames_to_dsp={} frames_from_dsp={} doorbells={}",
            stats.bytes_to_dsp,
            stats.bytes_from_dsp,
            stats.frames_to_dsp,
            stats.frames_from_dsp,
            stats.doorbells
        );
        if res.is_err() {
            self.dsp.dump();
            crate::log_info!("bridge last_doorbell={:?}", self.dsp.last_doorbell());
        }
        // Allow any in-flight DSP doorbell IRQ to drain before single-owner RPMsg release.
        thread::sleep(Duration::from_millis(150));
        crate::log_info!("TRANSPORT_CLOSE_BEGIN");
        drop(self.dsp);
        crate::log_info!("TRANSPORT_CLOSE_RETURNED");
        if reset_triggered {
            if let Some(ref sig_path) = self.cfg.reset_signal_file {
                let tmp = format!("{sig_path}.tmp");
                let _ = std::fs::write(&tmp, b"firmware_restart\n");
                let _ = std::fs::rename(&tmp, sig_path);
                crate::log_info!("bridge: wrote host reset signal to {sig_path}");
            }
        }
        match res {
            Ok(_) => Ok(()),
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(()),
            Err(e) => Err(e),
        }
    }
}

/// Run the production byte pump with a software or hardware link.
pub fn run_loop_generic<L: Link>(
    host: &mut HostIo,
    dsp: &mut L,
    max_spill: usize,
    stop: Arc<AtomicBool>,
) -> Result<LinkStats> {
    pump_with_adapter(
        host,
        dsp,
        max_spill,
        ReconnectPolicy::ExitOnDisconnect,
        &stop,
        None,
        || Ok(()),
    )
}

/// Run the byte pump with an explicit reconnect policy and optional protocol adapter.
pub fn run_loop_configured<L: Link>(
    host: &mut HostIo,
    dsp: &mut L,
    max_spill: usize,
    reconnect: ReconnectPolicy,
    adapter: Option<ProtocolAdapter>,
    stop: Arc<AtomicBool>,
) -> Result<LinkStats> {
    pump_with_adapter(host, dsp, max_spill, reconnect, &stop, adapter, || Ok(()))
}

pub(crate) fn pump_with_adapter<L: Link>(
    host: &mut HostIo,
    dsp: &mut L,
    limit: usize,
    reconnect: ReconnectPolicy,
    stop: &AtomicBool,
    adapter: Option<ProtocolAdapter>,
    on_tick: impl FnMut() -> Result<()>,
) -> Result<LinkStats> {
    let mut ignored = false;
    pump_with_adapter_inner(
        host,
        dsp,
        limit,
        reconnect,
        stop,
        adapter,
        false,
        &mut ignored,
        on_tick,
    )
}

#[allow(clippy::too_many_arguments)]
fn pump_with_adapter_inner<L: Link>(
    host: &mut HostIo,
    dsp: &mut L,
    limit: usize,
    reconnect: ReconnectPolicy,
    stop: &AtomicBool,
    mut adapter: Option<ProtocolAdapter>,
    reset_via_host: bool,
    reset_triggered: &mut bool,
    mut on_tick: impl FnMut() -> Result<()>,
) -> Result<LinkStats> {
    if limit == 0 {
        return Err(Error::invalid("spill limit must be positive"));
    }
    let mut to_dsp = VecDeque::new();
    let mut to_host = VecDeque::new();
    let mut buffer = [0u8; 4096];
    let mut seen_host = false;
    let mut disconnect: Option<Instant> = None;
    let mut reset_pending = false;
    const STALL: Duration = Duration::from_secs(5);
    const PARTIAL_FLUSH: Duration = Duration::from_millis(20);
    let mut stalled = [None, None];
    let mut partial_since: Option<Instant> = None;
    let mut reply_deadline = Instant::now();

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
        // A short KBUF write may leave a complete frame queued without
        // another host event. Retry before Klipper's retransmit deadline.
        // Also poll for a missing reply doorbell after sending. Back off
        // when idle so we do not wake the CPU every millisecond forever.
        let timeout = if to_dsp.is_empty() && Instant::now() >= reply_deadline {
            10
        } else {
            1
        };
        let rc = unsafe { ffi::poll(fds.as_mut_ptr(), fds.len() as _, timeout) };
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
                Ok(0) => {}
                Ok(n) => {
                    if disconnect.is_some() {
                        let s = dsp.stats();
                        crate::log_info!(
                            "bridge: Klipper reconnected on PTY (to_dsp={} from_dsp={} doorbells={})",
                            s.frames_to_dsp,
                            s.frames_from_dsp,
                            s.doorbells
                        );
                    }
                    seen_host = true;
                    disconnect = None;
                    if let Some(ad) = adapter.as_mut() {
                        let ev = ad.process_host(&buffer[..n], &mut to_dsp)?;
                        if ev.saw_reset {
                            crate::log_info!("bridge: observed host reset command");
                            reset_pending = true;
                        }
                    } else {
                        to_dsp.extend(&buffer[..n]);
                    }
                }
                Err(e) if e.is_eio() => disconnected = true,
                Err(e) if e.is_eagain() || e.is_interrupted() => {}
                Err(e) => return Err(e),
            }
        }

        // Handle host-intercepted `reset` (`FIRMWARE_RESTART`): never forward
        // the broken in-RAM DSP reset jump; instead force DSP hardware shutdown
        // (`emergency_stop`) and exit cleanly so supervisor can reboot the SoC.
        if reset_pending && reset_via_host {
            crate::log_info!("bridge: intercepting FIRMWARE_RESTART -> sending emergency_stop and closing transport for safe SoC reboot");
            if let Some(estop_id) = adapter.as_ref().and_then(|ad| ad.emergency_stop_id()) {
                let mut payload = Vec::new();
                encode_uint(estop_id, &mut payload);
                let frame = encode_frame(0, &payload);
                let _ = dsp.send(&frame);
                thread::sleep(Duration::from_millis(50));
            }
            *reset_triggered = true;
            return Ok(dsp.stats());
        }

        // Flush any queued reset frame before handling disconnect or DSP reboot.
        if reset_pending && !to_dsp.is_empty() {
            let _ = drain_framed(&mut to_dsp, &mut partial_since, Duration::ZERO, |bytes| {
                dsp.send(bytes)
            })?;
        }
        if reset_pending && to_dsp.is_empty() {
            reset_pending = false;
            to_host.clear();
            stalled = [None, None];
            partial_since = None;
            if let Some(ad) = adapter.as_mut() {
                ad.reset_session_buffers();
            }
            dsp.rehandshake_after_reset()?;
            crate::log_info!("bridge: DSP re-handshake after reset complete");
            continue;
        }

        if disconnected {
            if seen_host {
                match reconnect {
                    ReconnectPolicy::ExitOnDisconnect => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "Klipper disconnected",
                        )
                        .into());
                    }
                    ReconnectPolicy::Grace(grace) => {
                        let since = disconnect.get_or_insert_with(Instant::now);
                        if since.elapsed() >= grace || !to_dsp.is_empty() || !to_host.is_empty() {
                            return Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "Klipper disconnected",
                            )
                            .into());
                        }
                    }
                    ReconnectPolicy::Persist => {
                        if disconnect.is_none() {
                            let s = dsp.stats();
                            crate::log_info!(
                                "bridge: Klipper closed PTY; keeping DSP link open for reconnect (to_dsp={} from_dsp={} doorbells={})",
                                s.frames_to_dsp,
                                s.frames_from_dsp,
                                s.doorbells
                            );
                            disconnect = Some(Instant::now());
                            to_dsp.clear();
                            to_host.clear();
                            stalled = [None, None];
                            partial_since = None;
                            if let Some(ad) = adapter.as_mut() {
                                ad.reset_session_buffers();
                            }
                        }
                        // Drain unsolicited DSP traffic so DspBuf never fills while idle.
                        if dsp.bootstrap_is_cold() {
                            dsp.rehandshake_after_reset()?;
                        } else {
                            dsp.check_health()?;
                            let _ = dsp.recv(&mut buffer)?;
                        }
                    }
                }
            } else {
                // Waiting for initial Klipper open; keep DSP link healthy.
                dsp.check_health()?;
                let _ = dsp.recv(&mut buffer)?;
            }
            on_tick()?;
            // PTY HUP is level-triggered when no slave fd is open.
            thread::sleep(Duration::from_millis(10));
            continue;
        }

        if let Some(since) = disconnect {
            if let ReconnectPolicy::Grace(grace) = reconnect {
                if since.elapsed() >= grace {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "Klipper did not reconnect within grace period",
                    )
                    .into());
                }
            }
            dsp.check_health()?;
            let _ = dsp.recv(&mut buffer)?;
            on_tick()?;
            thread::sleep(Duration::from_millis(10));
            continue;
        }

        dsp.check_health()?;
        // Poll indices even when a doorbell was coalesced or lost.
        if to_host.len() < limit {
            let room = buffer.len().min(limit - to_host.len());
            let n = dsp.recv(&mut buffer[..room])?;
            if n != 0 {
                reply_deadline = Instant::now();
                if let Some(ad) = adapter.as_mut() {
                    ad.process_dsp(&buffer[..n], &mut to_host);
                } else {
                    to_host.extend(&buffer[..n]);
                }
            }
        }
        let sent = drain_framed(&mut to_dsp, &mut partial_since, PARTIAL_FLUSH, |bytes| {
            dsp.send(bytes)
        })?;
        if sent {
            reply_deadline = Instant::now() + Duration::from_millis(25);
        }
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
    let incomplete_frame = (MESSAGE_MIN..=MESSAGE_MAX).contains(&(slice[0] as usize))
        && (slice.len() < 2 || (slice[1] & !MESSAGE_SEQ_MASK) == MESSAGE_DEST)
        && check_frame(slice) == 0;
    let flush_len = if let Some(framed) = framed_prefix_len(slice, slice.len()) {
        *partial_since = None;
        framed
    } else if incomplete_frame {
        if slice.len() >= MESSAGE_MAX
            || partial_since
                .get_or_insert_with(Instant::now)
                .elapsed()
                >= partial_flush
        {
            *partial_since = None;
            slice.len()
        } else {
            return Ok(false);
        }
    } else if let Some(last_sync) = slice.iter().rposition(|&b| b == MESSAGE_SYNC) {
        *partial_since = None;
        last_sync + 1
    } else if slice.len() >= MESSAGE_MAX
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drain_framed_does_not_split_incomplete_frame_containing_sync_byte() {
        let f1 = encode_frame(1, &[40]);
        let f2 = encode_frame(2, &[17, MESSAGE_SYNC, 0x01, 0x02, 0x03]);
        assert!(f2[2..f2.len() - 1].contains(&MESSAGE_SYNC));

        // Queue holds complete f1 + partial f2 cut right after the interior 0x7e.
        let mut queue = VecDeque::new();
        queue.extend(&f1);
        queue.extend(&f2[..5]);
        let mut partial_since = None;
        let mut written = Vec::new();
        assert!(drain_framed(&mut queue, &mut partial_since, Duration::from_millis(50), |b| {
            written.extend_from_slice(b);
            Ok(b.len())
        })
        .unwrap());
        assert_eq!(written, f1);
        assert_eq!(queue.iter().copied().collect::<Vec<_>>(), f2[..5]);

        // Second call must hold the partial f2 instead of flushing at interior 0x7e.
        written.clear();
        assert!(!drain_framed(&mut queue, &mut partial_since, Duration::from_millis(50), |b| {
            written.extend_from_slice(b);
            Ok(b.len())
        })
        .unwrap());
        assert!(written.is_empty());

        // Completing f2 flushes the whole frame cleanly.
        queue.extend(&f2[5..]);
        assert!(drain_framed(&mut queue, &mut partial_since, Duration::from_millis(50), |b| {
            written.extend_from_slice(b);
            Ok(b.len())
        })
        .unwrap());
        assert_eq!(written, f2);
        assert!(queue.is_empty());
    }
}
