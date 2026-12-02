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

    pub fn open(_config: DspConfig) -> Result<Self> {
        Err(Error::unsupported(
            "hardware session teardown is unqualified; use the staged qualify command",
        ))
    }

    pub(crate) fn publish(config: DspConfig, reviewed_pa: u32) -> Result<Self> {
        Self::check_platform()?;
        if crate::proc::app_running()? {
            return Err(Error::busy("factory app still owns the DSP"));
        }
        RpmsgEndpoint::ensure_absent(&config.rpmsg_name)?;
        let mut share = ShareSpace::open()?;
        let kbuf = Kbuf::create(&config.kbuf_name, config.kbuf_len, config.kbuf_type)?;
        let arm_pa = validate_layout(&share, &kbuf, config.addr_source, Some(reviewed_pa))?;
        let dsp_pa = arm_pa + 0x1000;
        if share.writable_bootstrap().2 != 0 {
            return Err(Error::protocol(
                "first qualification requires cold bootstrap state 0",
            ));
        }
        let arm = unsafe { SharedRing::new(kbuf.ptr()) };
        let dsp = unsafe { SharedRing::new(kbuf.ptr().add(0x1000)) };
        crate::log_info!(
            "opening RPMsg for separate KBUF at 0x{arm_pa:08x}, DSP ring 0x{dsp_pa:08x}"
        );
        let rpmsg = RpmsgEndpoint::create(&config.rpmsg_name, config.rpmsg_src, config.rpmsg_dst)?;
        arm.init(0x00c, 0x00c, 1);
        share.write_bootstrap(dsp_pa, arm_pa, 1);
        Ok(Self {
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
        })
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

    pub(crate) fn wait_handshake(&mut self) -> Result<()> {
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

pub(crate) fn validate_layout(
    share: &ShareSpace,
    kbuf: &Kbuf,
    source: AddrSource,
    verified_pa: Option<u32>,
) -> Result<u32> {
    let info = share.first_info();
    qualify_addresses(
        info.base0(),
        info.base1(),
        kbuf.pa(),
        kbuf.len() as u32,
        source,
        verified_pa,
    )
}

fn qualify_addresses(
    ro: u32,
    rw: u32,
    pa: u32,
    bytes: u32,
    source: AddrSource,
    verified_pa: Option<u32>,
) -> Result<u32> {
    let end = pa
        .checked_add(bytes)
        .filter(|_| pa != 0 && pa % 4096 == 0 && bytes >= 8192 && bytes % 4096 == 0)
        .ok_or_else(|| Error::protocol("invalid or overflowing physical KBUF interval"))?;
    for page in [ro, rw] {
        let page_end = page
            .checked_add(4096)
            .ok_or_else(|| Error::protocol("invalid control page"))?;
        if pa < page_end && page < end {
            return Err(Error::protocol(format!(
                "KBUF [0x{pa:08x},0x{end:08x}) intersects control page 0x{page:08x}"
            )));
        }
    }
    if source == AddrSource::Info {
        return Err(Error::protocol(
            "info[2] is the writable bootstrap page; publishing it as a ring is unsafe",
        ));
    }
    if verified_pa.is_some_and(|expected| expected != pa) {
        return Err(Error::protocol("KBUF PA differs from the reviewed address"));
    }
    Ok(pa)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn address_gate_detects_alias_partial_overlap_and_changed_allocation() {
        let test = |pa, source, expected| {
            qualify_addresses(0x42100000, 0x42101000, pa, 0x4000, source, expected)
        };
        for pa in [0, 0x420ff000, 0x42101000, 0xffffe000] {
            assert!(test(pa, AddrSource::Kbuf, None).is_err());
        }
        assert!(test(0x42102000, AddrSource::Info, None).is_err());
        assert!(test(0x42102000, AddrSource::Kbuf, Some(0x42103000)).is_err());
        assert_eq!(
            test(0x42102000, AddrSource::Kbuf, Some(0x42102000)).unwrap(),
            0x42102000
        );
    }
}
