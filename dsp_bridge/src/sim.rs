//! Local DSP transport model. Only a Unix socket and the host PTY are opened.
//! Models the exact asymmetric two-page ring ownership used by the physical DSP:
//!   - `arm` page: written exclusively by host (`{arm_read, arm_write, 1}`), read by peer.
//!   - `dsp` page: written exclusively by peer (`{dsp_read, dsp_write, 1}`), read by host.
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use crate::bridge::{install_signal_handlers, pump_with_rewriter, STOP};
use crate::dsp::Doorbell;
use crate::error::{Error, Result};
use crate::ffi::RawFd;
use crate::host::HostIo;
use crate::klipper::{patch_r528_dictionary, IdentifyRewriter, KlipperClient, Link, LinkStats};
use crate::ring::{advance_consumer, distance, SharedRing, DATA_LEN, DATA_START, PAGE_SIZE};

#[repr(align(4096))]
struct Page([u8; PAGE_SIZE]);

struct SimLink {
    peer: UnixStream,
    arm: SharedRing,
    dsp: SharedRing,
    arm_write: u32,
    arm_read: u32,
    dsp_read: u32,
    peer_dsp_write: u32,
    peer_dsp_read: u32,
    _pages: (Box<Page>, Box<Page>),
    stats: LinkStats,
    drop_doorbells: bool,
}

impl SimLink {
    fn open(socket: &Path, drop_doorbells: bool) -> Result<Self> {
        Self::from_stream(UnixStream::connect(socket)?, drop_doorbells)
    }

    fn from_stream(peer: UnixStream, drop_doorbells: bool) -> Result<Self> {
        peer.set_nonblocking(true)?;
        let mut pages = (
            Box::new(Page([0; PAGE_SIZE])),
            Box::new(Page([0; PAGE_SIZE])),
        );
        let arm = unsafe { SharedRing::new(pages.0 .0.as_mut_ptr()) };
        let dsp = unsafe { SharedRing::new(pages.1 .0.as_mut_ptr()) };

        let start = DATA_START as u32;
        // Model the initial ownership transition. The two words represent
        // physical page tokens in the synthetic address space.
        arm.init(start, start, 1);
        let mut bootstrap = Page([0; PAGE_SIZE]);
        unsafe {
            crate::share::publish_bootstrap(bootstrap.0.as_mut_ptr(), 0x2000, 0x1000, 1);
        }
        let published = unsafe { crate::share::load_bootstrap(bootstrap.0.as_ptr()) };
        if published != (0x2000, 0x1000, 1) || arm.header().state != 1 {
            return Err(Error::protocol("simulated bootstrap failed"));
        }
        dsp.init(start, start, 1);
        Ok(Self {
            peer,
            arm,
            dsp,
            arm_write: start,
            arm_read: start,
            dsp_read: start,
            peer_dsp_write: start,
            peer_dsp_read: start,
            _pages: pages,
            stats: LinkStats::default(),
            drop_doorbells,
        })
    }

    fn notify(&mut self) {
        if !self.drop_doorbells {
            let doorbell = Doorbell::indices(self.arm_write, self.arm_read);
            self.stats.doorbells += u64::from(doorbell != 0);
        }
    }

    fn advance_peer(&mut self) -> Result<()> {
        // Limit each peer transfer so the full PTY path sees fragmented ring traffic.
        let mut chunk = [0; 127];
        let arm_hdr = self.arm.header();
        let (pending, _) = self
            .arm
            .read_bytes(self.peer_dsp_read, arm_hdr.write, &mut chunk)?;
        if pending != 0 {
            match self.peer.write(&chunk[..pending]) {
                Ok(0) => return Err(Error::protocol("simulated DSP stopped accepting bytes")),
                Ok(n) => {
                    self.peer_dsp_read = crate::ring::advance(self.peer_dsp_read, n);
                    // Peer writes its own footer only in DspBuf (never ArmBuf).
                    self.dsp
                        .write_footer(self.peer_dsp_read, self.peer_dsp_write, 1)?;
                    if !self.drop_doorbells {
                        self.dsp_read =
                            advance_consumer(self.arm_write, self.dsp_read, self.peer_dsp_read);
                    }
                }
                Err(error) if retryable(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let free = DATA_LEN - distance(self.peer_dsp_write, arm_hdr.read) - 1;
        let room = chunk.len().min(free);
        if room != 0 {
            match self.peer.read(&mut chunk[..room]) {
                Ok(0) => return Err(Error::protocol("simulated DSP closed its socket")),
                Ok(n) => {
                    let (wrote, next_dw) =
                        self.dsp
                            .write_bytes(self.peer_dsp_write, arm_hdr.read, &chunk[..n])?;
                    if wrote != n {
                        return Err(Error::protocol("simulated DSP ring write truncated"));
                    }
                    self.peer_dsp_write = next_dw;
                    self.dsp
                        .write_footer(self.peer_dsp_read, self.peer_dsp_write, 1)?;
                }
                Err(error) if retryable(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

fn retryable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

impl Link for SimLink {
    fn send(&mut self, data: &[u8]) -> Result<usize> {
        let dsp_hdr = self.dsp.header();
        self.dsp_read = advance_consumer(self.arm_write, self.dsp_read, dsp_hdr.read);
        let (count, next_write) = self.arm.write_bytes(self.arm_write, self.dsp_read, data)?;
        if count != 0 {
            self.arm_write = next_write;
            self.arm.write_footer(self.arm_read, self.arm_write, 1)?;
            self.notify();
            self.stats.bytes_to_dsp += count as u64;
        }
        self.advance_peer()?;
        Ok(count)
    }

    fn recv(&mut self, data: &mut [u8]) -> Result<usize> {
        self.advance_peer()?;
        let dsp_hdr = self.dsp.header();
        self.dsp_read = advance_consumer(self.arm_write, self.dsp_read, dsp_hdr.read);
        let (count, next_read) = self.dsp.read_bytes(self.arm_read, dsp_hdr.write, data)?;
        if count != 0 {
            self.arm_read = next_read;
            self.arm.write_footer(self.arm_read, self.arm_write, 1)?;
            self.notify();
            self.stats.bytes_from_dsp += count as u64;
        }
        Ok(count)
    }

    fn wait_event(&mut self, timeout_ms: i32) -> Result<bool> {
        if timeout_ms > 0 {
            std::thread::sleep(Duration::from_millis(timeout_ms as u64));
        }
        self.advance_peer()?;
        Ok(distance(self.dsp.header().write, self.arm_read) != 0)
    }

    fn fd(&self) -> Option<RawFd> {
        (!self.drop_doorbells).then(|| self.peer.as_raw_fd())
    }

    fn stats(&self) -> LinkStats {
        self.stats
    }

    fn check_health(&mut self) -> Result<()> {
        self.arm.validate()?;
        self.dsp.validate()?;
        if self.dsp.state() != 1 {
            return Err(Error::protocol("simulated DSP left the negotiated state"));
        }
        Ok(())
    }
}

pub fn run(socket: &Path, drop_doorbells: bool, patch_r528_dict: bool) -> Result<()> {
    install_signal_handlers();
    let mut host = HostIo::open_pty()?;
    let mut link = SimLink::open(socket, drop_doorbells)?;
    let rewriter = if patch_r528_dict {
        let mut client = KlipperClient::new(&mut link);
        client.identify_bounded(250, 12_000)?;
        while client.next_frame(20)?.is_some() {}
        let patched = patch_r528_dictionary(client.dictionary())?;
        Some(IdentifyRewriter::new(patched))
    } else {
        None
    };
    println!("PTY_READY {}", host.slave_path().unwrap());
    io::stdout().flush()?;
    pump_with_rewriter(
        &mut host,
        &mut link,
        65536,
        Duration::ZERO,
        &STOP,
        rewriter,
        || Ok(()),
    )?;
    Ok(())
}

impl Link for &mut SimLink {
    fn send(&mut self, data: &[u8]) -> Result<usize> {
        (**self).send(data)
    }
    fn recv(&mut self, data: &mut [u8]) -> Result<usize> {
        (**self).recv(data)
    }
    fn wait_event(&mut self, timeout_ms: i32) -> Result<bool> {
        (**self).wait_event(timeout_ms)
    }
    fn fd(&self) -> Option<RawFd> {
        (**self).fd()
    }
    fn stats(&self) -> LinkStats {
        (**self).stats()
    }
    fn check_health(&mut self) -> Result<()> {
        (**self).check_health()
    }
}

pub fn probe(socket: &Path) -> Result<()> {
    let mut client = KlipperClient::new(SimLink::open(socket, true)?);
    client.identify(1000)?;
    client.get_uptime(1000)?;
    client.get_clock(1000)?;
    if client.get_config(1000)?.is_shutdown != 0 {
        return Err(Error::protocol("simulated DSP is shut down"));
    }
    println!("SIM_PROBE_OK");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn lost_doorbells_ring_wraps_and_bytes_arrive_in_order() {
        let (bridge, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut link = SimLink::from_stream(bridge, true).unwrap();
        let mut output = [0; 31];
        for i in 0..200 {
            let input = [i as u8; 31];
            assert_eq!(link.send(&input).unwrap(), input.len());
            peer.read_exact(&mut output).unwrap();
            assert_eq!(output, input);
            peer.write_all(&input).unwrap();
            assert_eq!(link.recv(&mut output).unwrap(), input.len());
            assert_eq!(output, input);
        }
        assert_eq!(link.stats().doorbells, 0);
        let expected = DATA_START as u32 + (6200 % DATA_LEN) as u32;
        // Asymmetric layout: DSP's read index of ArmBuf lives in DspBuf + 0xff4,
        // and ARM's read index of DspBuf lives in ArmBuf + 0xff4.
        assert_eq!(link.dsp.header().read, expected);
        assert_eq!(link.arm.header().write, expected);
        assert_eq!(link.arm.header().read, expected);
        assert_eq!(link.dsp.header().write, expected);
    }

    #[test]
    fn fails_closed_on_reset_or_peer_exit() {
        let (bridge, peer) = UnixStream::pair().unwrap();
        let mut link = SimLink::from_stream(bridge, false).unwrap();
        link.dsp.set_state(0);
        assert!(link.check_health().is_err());
        drop(peer);
        assert!(link.recv(&mut [0]).is_err());
    }
}
