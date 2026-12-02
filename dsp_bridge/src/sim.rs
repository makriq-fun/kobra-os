//! Local DSP transport model. Only a Unix socket and the host PTY are opened.
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use crate::bridge::{install_signal_handlers, pump, STOP};
use crate::dsp::Doorbell;
use crate::error::{Error, Result};
use crate::ffi::RawFd;
use crate::host::HostIo;
use crate::klipper::{KlipperClient, Link, LinkStats};
use crate::ring::{SharedRing, DATA_START, PAGE_SIZE};

#[repr(align(4096))]
struct Page([u8; PAGE_SIZE]);

struct SimLink {
    peer: UnixStream,
    arm: SharedRing,
    dsp: SharedRing,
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

        // Model the initial ownership transition. The two words represent
        // physical page tokens in the synthetic address space.
        arm.init(DATA_START as u32, DATA_START as u32, 1);
        let mut bootstrap = Page([0; PAGE_SIZE]);
        unsafe {
            crate::share::publish_bootstrap(bootstrap.0.as_mut_ptr(), 0x2000, 0x1000, 1);
        }
        let published = unsafe { crate::share::load_bootstrap(bootstrap.0.as_ptr()) };
        if published != (0x2000, 0x1000, 1) || arm.header().state != 1 {
            return Err(Error::protocol("simulated bootstrap failed"));
        }
        dsp.init(DATA_START as u32, DATA_START as u32, 1);
        Ok(Self {
            peer,
            arm,
            dsp,
            _pages: pages,
            stats: LinkStats::default(),
            drop_doorbells,
        })
    }

    fn notify(&mut self) {
        if !self.drop_doorbells {
            let doorbell = Doorbell::indices(self.arm.write_index(), self.dsp.read_index());
            self.stats.doorbells += u64::from(doorbell != 0);
        }
    }

    fn advance_peer(&mut self) -> Result<()> {
        // Limit each peer transfer so the full PTY path sees fragmented ring traffic.
        let mut chunk = [0; 127];
        let pending = self.arm.peek(&mut chunk)?;
        if pending != 0 {
            match self.peer.write(&chunk[..pending]) {
                Ok(0) => return Err(Error::protocol("simulated DSP stopped accepting bytes")),
                Ok(n) => self.arm.consume(n)?,
                Err(error) if retryable(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let room = chunk.len().min(self.dsp.free() - 1);
        if room != 0 {
            match self.peer.read(&mut chunk[..room]) {
                Ok(0) => return Err(Error::protocol("simulated DSP closed its socket")),
                Ok(n) => {
                    self.dsp.write(&chunk[..n])?;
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
        let count = self.arm.write(data)?;
        if count != 0 {
            self.notify();
            self.stats.bytes_to_dsp += count as u64;
        }
        self.advance_peer()?;
        Ok(count)
    }

    fn recv(&mut self, data: &mut [u8]) -> Result<usize> {
        self.advance_peer()?;
        let count = self.dsp.read(data)?;
        if count != 0 {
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
        Ok(self.dsp.available() != 0)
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

pub fn run(socket: &Path, drop_doorbells: bool) -> Result<()> {
    install_signal_handlers();
    let mut host = HostIo::open_pty()?;
    let mut link = SimLink::open(socket, drop_doorbells)?;
    println!("PTY_READY {}", host.slave_path().unwrap());
    io::stdout().flush()?;
    pump(
        &mut host,
        &mut link,
        65536,
        Duration::ZERO,
        &STOP,
        || Ok(()),
    )?;
    Ok(())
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
        assert_eq!(
            link.arm.read_index(),
            DATA_START as u32 + (6200 % crate::ring::DATA_LEN) as u32
        );
        assert_eq!(link.arm.header().read, link.arm.header().write);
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
