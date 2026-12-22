//! High-level DSP transport: share page + asymmetric kbuf rings + rpmsg doorbell.

use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::ffi::RawFd;
use crate::kbuf::Kbuf;
use crate::klipper::{framed_prefix_len, Link, LinkStats};
use crate::ring::{advance_consumer, checked_index, SharedRing, DATA_START};
use crate::rpmsg::RpmsgEndpoint;
use crate::share::{ShareInfo, ShareSpace};

#[derive(Clone, Debug)]
pub struct DspConfig {
    pub kbuf_name: String,
    pub kbuf_len: u32,
    pub kbuf_type: u32,
    pub rpmsg_name: String,
    pub rpmsg_src: u32,
    pub rpmsg_dst: u32,
    pub expected_dma: Option<u32>,
    pub handshake_timeout: Duration,
    pub expect_state: u32,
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
            expected_dma: None,
            handshake_timeout: Duration::from_millis(3000),
            expect_state: 1,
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
    /// Pack ARM -> DSP doorbell:
    ///   low  16 bits = ARM's read index in DspBuf
    ///   high 16 bits = ARM's write index in ArmBuf
    /// Matches `/app/app` `FUN_000308a8` and DSP `FUN_320095f0`.
    pub fn indices(arm_write: u32, dsp_read: u32) -> u32 {
        (arm_write << 16) | (dsp_read & 0xffff)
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
    /// ARM-owned page (`dma + 0x0000`): ARM writes data and footer `{arm_read, arm_write, 1}`.
    arm: SharedRing,
    /// DSP-owned page (`dma + 0x1000`): DSP writes data and footer `{dsp_read, dsp_write, 1}`.
    /// ARM must never write to this page.
    dsp: SharedRing,
    arm_write: u32,
    arm_read: u32,
    dsp_read: u32,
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

    /// Open a hardware transport session on a clean boot without the factory app.
    pub fn open(config: DspConfig) -> Result<Self> {
        let mut transport = Self::publish(config)?;
        transport.wait_handshake()?;
        Ok(transport)
    }

    pub(crate) fn publish(config: DspConfig) -> Result<Self> {
        Self::check_platform()?;
        if crate::proc::app_running()? {
            return Err(Error::busy("factory app still owns the DSP"));
        }
        RpmsgEndpoint::ensure_no_endpoints()?;
        let mut share = ShareSpace::open()?;
        require_cold_bootstrap(share.writable_bootstrap())?;
        let kbuf = Kbuf::create(&config.kbuf_name, config.kbuf_len, config.kbuf_type)?;
        let arm_pa = validate_layout(share.first_info(), &kbuf, config.expected_dma)?;
        let dsp_pa = arm_pa + 0x1000;
        let arm = unsafe { SharedRing::new(kbuf.ptr()) };
        let dsp = unsafe { SharedRing::new(kbuf.ptr().add(0x1000)) };
        let header = dsp.header();
        if (header.read, header.write, header.state) != (0, 0, 0) {
            return Err(Error::protocol("fresh KBUF has a nonzero DSP ring header"));
        }
        crate::log_info!(
            "opening RPMsg for separate KBUF at 0x{arm_pa:08x}, DSP ring 0x{dsp_pa:08x}"
        );
        let rpmsg = RpmsgEndpoint::create(&config.rpmsg_name, config.rpmsg_src, config.rpmsg_dst)?;
        let start = DATA_START as u32;
        arm.init(start, start, 1);
        share.write_bootstrap(dsp_pa, arm_pa, 1);
        Ok(Self {
            config,
            share,
            kbuf,
            rpmsg,
            arm,
            dsp,
            arm_write: start,
            arm_read: start,
            dsp_read: start,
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

    fn note_doorbell(&mut self, raw: u32) {
        let d = Doorbell::from_raw(raw);
        self.last_doorbell = Some(d);
        self.stats.doorbells += 1;
        // DSP -> ARM doorbell low 16 bits carry DSP's consumer index in ArmBuf.
        self.dsp_read = advance_consumer(self.arm_write, self.dsp_read, u32::from(d.low));
        crate::log_trace!(
            "dsp: doorbell 0x{:08x} (dsp_read=0x{:x} dsp_write=0x{:x}) tracked_dsp_read=0x{:x}",
            raw,
            d.low,
            d.high,
            self.dsp_read
        );
    }

    fn drain_doorbells(&mut self) -> Result<bool> {
        let mut any = false;
        for _ in 0..64 {
            match self.rpmsg.try_recv()? {
                Some(raw) => {
                    self.note_doorbell(raw);
                    any = true;
                }
                None => break,
            }
        }
        Ok(any)
    }

    pub(crate) fn wait_handshake(&mut self) -> Result<()> {
        let start = Instant::now();
        let mut next_log = 0u64;
        loop {
            let h = self.dsp.header();
            if h.state == self.config.expect_state {
                self.dsp.validate()?;
                self.dsp_read = checked_index(h.read)?;
                self.handshake_ok = true;
                let _ = self.drain_doorbells()?;
                // Notify DSP of our initial arm_read/arm_write (0x00c/0x00c) so
                // its cached arm_read register (PTR_DAT_32008ba8) is primed.
                self.send_doorbell()?;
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
                let (b_dsp, b_arm, b_state) = self.share.writable_bootstrap();
                return Err(Error::timeout(format!(
                    "DSP handshake state={} expected={} (bootstrap dsp=0x{:08x} arm=0x{:08x} state={})",
                    h.state, self.config.expect_state, b_dsp, b_arm, b_state
                )));
            }
            // Drain any early doorbell so it cannot block the endpoint.
            if let Some(v) = self.rpmsg.try_recv()? {
                self.note_doorbell(v);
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

    pub fn send_doorbell(&mut self) -> Result<()> {
        let raw = Doorbell::indices(self.arm_write, self.arm_read);
        self.rpmsg.send(raw)?;
        crate::log_trace!(
            "dsp: send doorbell arm_write=0x{:x} arm_read=0x{:x} raw=0x{:08x}",
            self.arm_write,
            self.arm_read,
            raw
        );
        Ok(())
    }

    pub fn poll_doorbell(&mut self, timeout_ms: i32) -> Result<bool> {
        if let Some(v) = self.rpmsg.recv_timeout(timeout_ms)? {
            self.note_doorbell(v);
            self.drain_doorbells()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn write(&mut self, data: &[u8]) -> Result<usize> {
        let _ = self.drain_doorbells()?;
        let dsp_hdr = self.dsp.header();
        if dsp_hdr.state == self.config.expect_state {
            self.dsp_read = advance_consumer(self.arm_write, self.dsp_read, dsp_hdr.read);
        }
        // Stock `dsp0A.bin` (`FUN_32009d58`) rejects any ArmBuf read whose last
        // byte is not `0x7e` (`MESSAGE_SYNC`). When writing framed Klipper data
        // into a nearly full ring, clamp to complete frames so we never leave a
        // truncated frame in ArmBuf.
        let avail = SharedRing::available_space(self.arm_write, self.dsp_read)?;
        let to_write = if avail < data.len() {
            match framed_prefix_len(data, avail) {
                Some(0) => return Ok(0),
                Some(n) => &data[..n],
                None => data,
            }
        } else {
            data
        };
        let (n, next_write) = self.arm.write_bytes(self.arm_write, self.dsp_read, to_write)?;
        if n > 0 {
            self.arm_write = next_write;
            self.arm.write_footer(self.arm_read, self.arm_write, 1)?;
            self.stats.bytes_to_dsp += n as u64;
            self.send_doorbell()?;
        }
        Ok(n)
    }

    pub fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        let _ = self.drain_doorbells()?;
        let h = self.dsp.header();
        if self.handshake_ok && h.state != self.config.expect_state {
            return Err(Error::protocol(format!(
                "DSP left negotiated state (got {}, expected {})",
                h.state, self.config.expect_state
            )));
        }
        self.dsp_read = advance_consumer(self.arm_write, self.dsp_read, h.read);
        let (n, next_read) = self.dsp.read_bytes(self.arm_read, h.write, out)?;
        if n > 0 {
            self.arm_read = next_read;
            self.arm.write_footer(self.arm_read, self.arm_write, 1)?;
            self.stats.bytes_from_dsp += n as u64;
            // Acknowledge consumption via doorbell so DSP updates its cached arm_read.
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
                self.poll_doorbell(1)?;
                continue;
            }
            off += n;
        }
        Ok(())
    }

    /// Wait for the DSP to finish soft-rebooting (`reset` -> `FUN_004006a0` ->
    /// `FUN_3200999c` writing `0xa5a5a5a5` to bootstrap) and re-publish the
    /// existing KBUF rings without closing RPMsg.
    pub fn rehandshake_after_reset(&mut self) -> Result<()> {
        crate::log_info!("dsp: waiting for cold bootstrap marker after reset");
        let start = Instant::now();
        let wait_limit = self.config.handshake_timeout;
        while !self.bootstrap_is_cold() {
            let _ = self.drain_doorbells()?;
            if start.elapsed() > wait_limit {
                return Err(Error::timeout(format!(
                    "DSP did not enter cold bootstrap after reset (bootstrap={:08x?})",
                    self.share.writable_bootstrap()
                )));
            }
            thread::sleep(Duration::from_millis(10));
        }
        crate::log_info!(
            "dsp: cold bootstrap observed after {} ms; re-publishing rings",
            start.elapsed().as_millis()
        );
        let _ = self.drain_doorbells()?;
        let ring_start = DATA_START as u32;
        self.arm_write = ring_start;
        self.arm_read = ring_start;
        self.dsp_read = ring_start;
        self.handshake_ok = false;
        // DSP is parked in FUN_320098c4 waiting for bootstrap != 0xa5a5a5a5 and
        // has not read dsp_pa yet, so clearing DspBuf footer here is race-free.
        self.dsp.init(0, 0, 0);
        self.arm.init(ring_start, ring_start, 1);
        self.share.write_bootstrap(self.dsp_pa, self.arm_pa, 1);
        self.wait_handshake()
    }

    pub fn bootstrap_is_cold(&self) -> bool {
        require_cold_bootstrap(self.share.writable_bootstrap()).is_ok()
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
        let n = self.write(data)?;
        if n > 0 {
            self.stats.frames_to_dsp += 1;
        }
        Ok(n)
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

    fn bootstrap_is_cold(&self) -> bool {
        DspTransport::bootstrap_is_cold(self)
    }

    fn rehandshake_after_reset(&mut self) -> Result<()> {
        DspTransport::rehandshake_after_reset(self)
    }
}

fn require_cold_bootstrap(header: (u32, u32, u32)) -> Result<()> {
    // The pinned DSP startup fills the complete 12-byte footer with 0xa5
    // before waiting for host addresses and state 1.
    const EMPTY: u32 = 0xa5a5a5a5;
    if header != (EMPTY, EMPTY, EMPTY) {
        return Err(Error::protocol(format!(
            "expected the factory cold bootstrap marker; got {header:08x?}"
        )));
    }
    Ok(())
}

pub(crate) fn validate_layout(
    info: ShareInfo,
    kbuf: &Kbuf,
    verified_pa: Option<u32>,
) -> Result<u32> {
    qualify_addresses(
        [
            (info.base0(), info.size0()),
            (info.base1(), info.size1()),
            (info.base2(), info.size2()),
        ],
        kbuf.dma_addr(),
        kbuf.len() as u32,
        verified_pa,
    )
}

fn qualify_addresses(
    regions: [(u32, u32); 3],
    pa: u32,
    bytes: u32,
    verified_pa: Option<u32>,
) -> Result<u32> {
    // Allwinner R528 DSP uncached DDR window is 0x40000000..0x80000000.
    const DSP_DDR_BASE: u32 = 0x4000_0000;
    const DSP_DDR_END: u32 = 0x8000_0000;
    let end = pa
        .checked_add(bytes)
        .filter(|&end| {
            pa >= DSP_DDR_BASE
                && end <= DSP_DDR_END
                && pa % 4096 == 0
                && bytes >= 8192
                && bytes % 4096 == 0
        })
        .ok_or_else(|| Error::protocol("invalid or out-of-window KBUF DMA interval"))?;
    // The pinned board's Device Tree reserves the DSP executable immediately
    // before the DSP_DEBUG share-space.
    for (base, size) in regions.into_iter().chain([(0x42000000, 0x100000)]) {
        let region_end = base
            .checked_add(size)
            .filter(|_| base != 0 && base % 4096 == 0 && size != 0 && size % 4096 == 0)
            .ok_or_else(|| Error::protocol("invalid DSP_DEBUG region"))?;
        if pa < region_end && base < end {
            return Err(Error::protocol(format!(
                "KBUF [0x{pa:08x},0x{end:08x}) intersects DSP reserved region [0x{base:08x},0x{region_end:08x})"
            )));
        }
    }
    if verified_pa.is_some_and(|expected| expected != pa) {
        return Err(Error::protocol(format!(
            "KBUF PA 0x{pa:08x} differs from expected 0x{:08x}",
            verified_pa.unwrap()
        )));
    }
    Ok(pa)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cold_bootstrap_requires_all_three_factory_marker_words() {
        const EMPTY: u32 = 0xa5a5a5a5;
        assert!(require_cold_bootstrap((EMPTY, EMPTY, EMPTY)).is_ok());
        assert!(require_cold_bootstrap((0, 0, 0)).is_err());
        assert!(require_cold_bootstrap((EMPTY, 0x42102000, EMPTY)).is_err());
        assert!(require_cold_bootstrap((0x42102000, 0x42101000, 1)).is_err());
    }
    #[test]
    fn address_gate_detects_alias_partial_overlap_and_changed_allocation() {
        let test = |pa, expected| {
            qualify_addresses(
                [
                    (0x42100000, 0x1000),
                    (0x42101000, 0x1000),
                    (0x42102000, 0xe000),
                ],
                pa,
                0x4000,
                expected,
            )
        };
        for pa in [
            0, 0x3fffc000, 0x42000000, 0x420ff000, 0x42101000, 0x42102000, 0x4210f000, 0x80000000,
            0xffffe000,
        ] {
            assert!(test(pa, None).is_err());
        }
        assert!(test(0x42110000, Some(0x42111000)).is_err());
        assert_eq!(test(0x42110000, Some(0x42110000)).unwrap(), 0x42110000);
        assert_eq!(test(0x4784c000, None).unwrap(), 0x4784c000);
    }
}
