//! High-level DSP transport: share page + kbuf rings + rpmsg doorbell.

use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::ffi::RawFd;
use crate::kbuf::Kbuf;
use crate::klipper::{Link, LinkStats};
use crate::ring::SharedRing;
use crate::rpmsg::RpmsgEndpoint;
use crate::share::ShareSpace;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddrSource {
    /// Publish the physical address returned by the kbuf allocator.
    Kbuf,
    /// Publish the DT share-space address reported by `/dev/dsp_debug`.
    Info,
}

#[derive(Clone, Debug)]
pub struct DspConfig {
    pub kbuf_name: String,
    pub kbuf_len: u32,
    pub kbuf_type: u32,
    pub rpmsg_name: String,
    pub rpmsg_src: u32,
    pub rpmsg_dst: u32,
    pub addr_source: AddrSource,
    pub handshake_timeout: Duration,
    pub expect_state: u32,
    pub poll_ms: i32,
    pub skip_handshake: bool,
}

impl Default for DspConfig {
    fn default() -> Self {
        Self {
            kbuf_name: "test".to_string(),
            kbuf_len: 0x4000,
            kbuf_type: 1,
            rpmsg_name: "msgbox_demo".to_string(),
            rpmsg_src: 3,
            rpmsg_dst: 0xffff_ffff,
            addr_source: AddrSource::Info,
            handshake_timeout: Duration::from_millis(3000),
            expect_state: 1,
            poll_ms: 5,
            skip_handshake: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Doorbell {
    pub raw: u32,
    pub low: u16,
    pub high: u16,
}

impl Doorbell {
    pub fn indices(arm_write: u32, dsp_read: u32) -> u32 {
        (arm_write << 16) | dsp_read
    }

    pub fn from_raw(raw: u32) -> Self {
        Self {
            raw,
            low: raw as u16,
            high: (raw >> 16) as u16,
        }
    }
}

pub struct DspTransport {
    config: DspConfig,
    rpmsg: RpmsgEndpoint,
    share: ShareSpace,
    kbuf: Kbuf,
    arm: SharedRing,
    dsp: SharedRing,
    arm_pa: u32,
    dsp_pa: u32,
    last_doorbell: Option<Doorbell>,
    stats: LinkStats,
    handshake_ok: bool,
}

impl DspTransport {
    pub(crate) fn check_platform() -> Result<()> {
        if cfg!(all(target_arch = "arm", target_endian = "little")) {
            Ok(())
        } else {
            Err(Error::unsupported(
                "hardware transport requires an ARM32 LE build; use simulate locally",
            ))
        }
    }

    pub fn open(config: DspConfig) -> Result<Self> {
        Self::check_platform()?;
        if crate::proc::app_running()? {
            return Err(Error::busy("factory app still owns the DSP"));
        }
        RpmsgEndpoint::ensure_absent(&config.rpmsg_name)?;
        if config.kbuf_len < 0x2000 {
            return Err(Error::invalid("kbuf must be at least 8 KiB"));
        }

        let mut share = ShareSpace::open()?;
        share.dump();

        let kbuf = Kbuf::create(&config.kbuf_name, config.kbuf_len, config.kbuf_type)?;
        if kbuf.len() < 0x2000 {
            return Err(Error::invalid("mapped kbuf is too small"));
        }

        let arm = unsafe { SharedRing::new(kbuf.ptr()) };
        let dsp = unsafe { SharedRing::new(kbuf.ptr().add(0x1000)) };

        let info_pa = share.first_info().base1();
        if kbuf.pa() != 0 && kbuf.pa() != info_pa {
            crate::log_warn!(
                "dsp: kbuf pa 0x{:08x} differs from dsp_debug info base1 0x{:08x}",
                kbuf.pa(),
                info_pa
            );
        }

        let arm_pa = match config.addr_source {
            AddrSource::Kbuf => kbuf.pa(),
            AddrSource::Info => info_pa,
        };
        let dsp_pa = arm_pa
            .checked_add(0x1000)
            .filter(|_| arm_pa != 0 && arm_pa % 0x1000 == 0)
            .ok_or_else(|| Error::protocol("invalid DSP ring physical address"))?;
        let rpmsg = RpmsgEndpoint::create(&config.rpmsg_name, config.rpmsg_src, config.rpmsg_dst)?;
        crate::log_info!(
            "dsp: addressing arm=0x{:08x} dsp=0x{:08x} source={:?}",
            arm_pa,
            dsp_pa,
            config.addr_source
        );

        arm.init(0x00c, 0x00c, 1);
        let state = share.next_state();
        share.write_bootstrap(dsp_pa, arm_pa, state);
        crate::log_info!("dsp: bootstrap state={} (cold=1, warm=2)", state);

        let mut transport = Self {
            config,
            share,
            kbuf,
            rpmsg,
            arm,
            dsp,
            arm_pa,
            dsp_pa,
            last_doorbell: None,
            stats: LinkStats::default(),
            handshake_ok: false,
        };
        if transport.config.skip_handshake {
            crate::log_warn!("dsp: handshake skipped by configuration");
        } else {
            transport.wait_handshake()?;
        }
        Ok(transport)
    }

    pub fn config(&self) -> &DspConfig {
        &self.config
    }
    pub fn share(&self) -> &ShareSpace {
        &self.share
    }
    pub fn kbuf(&self) -> &Kbuf {
        &self.kbuf
    }
    pub fn rpmsg(&self) -> &RpmsgEndpoint {
        &self.rpmsg
    }
    pub fn arm(&self) -> &SharedRing {
        &self.arm
    }
    pub fn dsp(&self) -> &SharedRing {
        &self.dsp
    }
    pub fn arm_pa(&self) -> u32 {
        self.arm_pa
    }
    pub fn dsp_pa(&self) -> u32 {
        self.dsp_pa
    }
    pub fn last_doorbell(&self) -> Option<Doorbell> {
        self.last_doorbell
    }
    pub fn handshake_ok(&self) -> bool {
        self.handshake_ok
    }
    pub fn rpmsg_fd(&self) -> RawFd {
        self.rpmsg.fd()
    }

    fn wait_handshake(&mut self) -> Result<()> {
        let start = Instant::now();
        let mut next_log = 0u64;
        loop {
            let h = self.dsp.header();
            if h.state == self.config.expect_state {
                self.dsp.validate()?;
                self.handshake_ok = true;
                crate::log_info!(
                    "dsp: handshake ok after {} ms (dsp read=0x{:x} write=0x{:x} state={})",
                    start.elapsed().as_millis(),
                    h.read,
                    h.write,
                    h.state
                );
                self.arm.dump("arm");
                self.dsp.dump("dsp");
                return Ok(());
            }
            if start.elapsed() > self.config.handshake_timeout {
                let (b_dsp, b_arm, b_state) = self.share.read_bootstrap();
                return Err(Error::timeout(format!(
                    "DSP handshake state={} expected={} (bootstrap dsp=0x{:08x} arm=0x{:08x} state={})",
                    h.state, self.config.expect_state, b_dsp, b_arm, b_state
                )));
            }
            // Drain any early doorbell so it cannot block the endpoint.
            if let Some(v) = self.rpmsg.try_recv()? {
                self.last_doorbell = Some(Doorbell::from_raw(v));
                crate::log_debug!(
                    "dsp: early doorbell 0x{:08x} (low=0x{:x} high=0x{:x})",
                    v,
                    v as u16,
                    (v >> 16) as u16
                );
            }
            let elapsed = start.elapsed().as_millis() as u64;
            if elapsed >= next_log {
                crate::log_debug!(
                    "dsp: waiting handshake dsp state={} read=0x{:x} write=0x{:x}",
                    h.state,
                    h.read,
                    h.write
                );
                next_log = elapsed + 500;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn send_doorbell(&self) -> Result<()> {
        let read = self.dsp.read_index();
        let write = self.arm.write_index();
        let raw = Doorbell::indices(write, read);
        self.rpmsg.send(raw)?;
        crate::log_trace!(
            "dsp: doorbell arm_write=0x{:x} dsp_read=0x{:x} raw=0x{:08x}",
            write,
            read,
            raw
        );
        Ok(())
    }

    pub fn poll_doorbell(&mut self, timeout_ms: i32) -> Result<bool> {
        if let Some(v) = self.rpmsg.recv_timeout(timeout_ms)? {
            let d = Doorbell::from_raw(v);
            self.last_doorbell = Some(d);
            self.stats.doorbells += 1;
            crate::log_trace!(
                "dsp: doorbell 0x{:08x} (low=0x{:x} high=0x{:x})",
                v,
                d.low,
                d.high
            );
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn write(&mut self, data: &[u8]) -> Result<usize> {
        let n = self.arm.write(data)?;
        if n > 0 {
            self.stats.bytes_to_dsp += n as u64;
            self.send_doorbell()?;
        }
        Ok(n)
    }

    pub fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        let n = self.dsp.read(out)?;
        if n > 0 {
            self.stats.bytes_from_dsp += n as u64;
            // Acknowledge consumption so the DSP can reuse the ring.
            self.send_doorbell()?;
        }
        Ok(n)
    }

    /// Send one byte stream as a sequence of ring writes, waiting for space.
    pub fn write_all(&mut self, data: &[u8], timeout: Duration) -> Result<()> {
        let mut off = 0;
        let start = Instant::now();
        while off < data.len() {
            let n = self.write(&data[off..])?;
            if n == 0 {
                if start.elapsed() > timeout {
                    return Err(Error::timeout("DSP ring full"));
                }
                // The DSP advances the read index; a short wait is enough.
                self.poll_doorbell(1)?;
                continue;
            }
            off += n;
        }
        Ok(())
    }

    /// Re-establish the ring handshake after a DSP reset.
    pub fn rehandshake(&mut self) -> Result<()> {
        crate::log_warn!("dsp: re-initialising ring handshake");
        self.arm.init(0x00c, 0x00c, 1);
        let state = self.share.next_state();
        self.share.write_bootstrap(self.dsp_pa, self.arm_pa, state);
        self.handshake_ok = false;
        self.wait_handshake()
    }

    pub fn health(&self) -> Health {
        let arm = self.arm.header();
        let dsp = self.dsp.header();
        Health {
            arm,
            dsp,
            handshake: self.handshake_ok,
        }
    }

    pub fn dump(&self) {
        self.arm.dump("arm");
        self.dsp.dump("dsp");
        self.share.dump();
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Health {
    pub arm: crate::ring::RingHeader,
    pub dsp: crate::ring::RingHeader,
    pub handshake: bool,
}

impl Link for DspTransport {
    fn send(&mut self, data: &[u8]) -> Result<usize> {
        self.stats.frames_to_dsp += 1;
        self.write(data)
    }

    fn recv(&mut self, out: &mut [u8]) -> Result<usize> {
        let n = self.read(out)?;
        if n > 0 {
            self.stats.frames_from_dsp += 1;
        }
        Ok(n)
    }

    fn wait_event(&mut self, timeout_ms: i32) -> Result<bool> {
        self.poll_doorbell(timeout_ms)
    }

    fn fd(&self) -> Option<RawFd> {
        Some(self.rpmsg.fd())
    }

    fn stats(&self) -> LinkStats {
        self.stats
    }

    fn check_health(&mut self) -> Result<()> {
        if self.handshake_ok && self.dsp.state() != self.config.expect_state {
            return Err(Error::protocol(
                "DSP left the negotiated state; restart the host session",
            ));
        }
        self.arm.validate()?;
        self.dsp.validate()
    }
}
