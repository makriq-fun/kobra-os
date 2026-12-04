//! Passive capture of new frames in the 3.1.5 factory app's KBUF.

use std::fs;
use std::sync::atomic::{fence, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::dsp::DspTransport;
use crate::error::{Error, Result};
use crate::kbuf::Kbuf;
use crate::klipper::{decode_uint, FrameParser, MESSAGE_SEQ_MASK, MESSAGE_TRAILER_SIZE};
use crate::proc::stock_apps;
use crate::ring::{DATA_END, DATA_LEN, DATA_START, HDR_STATE, HDR_WRITE, PAGE_SIZE};

const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";
const STOCK_KERNEL: &str = "5.4.61-ab619";
// IDs in the dictionary extracted from the factory DSP for this kernel/image.
const GET_CLOCK: u8 = 40;
const CLOCK: u32 = 71;

struct Observer {
    base: *const u8,
    cursor: usize,
    parser: FrameParser,
    frames: u64,
    bytes: u64,
}

impl Observer {
    fn new(base: *const u8) -> Result<Self> {
        let mut reader = Self {
            base,
            cursor: 0,
            parser: FrameParser::new(),
            frames: 0,
            bytes: 0,
        };
        reader.cursor = reader.producer()?;
        Ok(reader)
    }

    fn word(&self, offset: usize) -> u32 {
        u32::from_le(unsafe { self.base.add(offset).cast::<u32>().read_volatile() })
    }

    fn producer(&self) -> Result<usize> {
        let state = self.word(HDR_STATE);
        let index = self.word(HDR_WRITE) as usize;
        if state != 1 || !(DATA_START..DATA_END).contains(&index) {
            return Err(Error::protocol(format!(
                "unexpected factory KBUF footer state={state} write=0x{index:x}"
            )));
        }
        Ok(index)
    }

    fn sample(&mut self, data: &mut [u8; DATA_LEN]) -> Result<Vec<Vec<u8>>> {
        let end = self.producer()?;
        let mut cursor = self.cursor;
        let mut n = 0;
        fence(Ordering::Acquire);
        while cursor != end {
            data[n] = unsafe { self.base.add(cursor).read_volatile() };
            cursor += 1;
            if cursor == DATA_END {
                cursor = DATA_START;
            }
            n += 1;
        }
        fence(Ordering::SeqCst);
        if self.producer()? != end {
            // Retry on a subsequent sample if the producer changed mid-copy.
            return Ok(Vec::new());
        }
        self.cursor = end;
        self.bytes += n as u64;
        let frames = self.parser.feed(&data[..n]);
        self.frames += frames.len() as u64;
        Ok(frames)
    }
}

pub fn capture(seconds: u64) -> Result<()> {
    if !(1..=15).contains(&seconds) {
        return Err(Error::invalid("expected stock-observe SECONDS (1..15)"));
    }
    DspTransport::check_platform()?;
    if fs::read_to_string("/proc/sys/kernel/osrelease")?.trim() != STOCK_KERNEL
        || fs::read("/etc/rc.local")? != fs::read("/rom/etc/rc.local")?
    {
        return Err(Error::invalid(
            "stock-observe requires the reviewed stock boot",
        ));
    }
    let boot = fs::read_to_string(BOOT_ID)?;
    let apps = stock_apps()?;
    let [app] = apps.as_slice() else {
        return Err(Error::busy("expected exactly one factory app"));
    };
    let mem = Kbuf::observe_stock(app.pid)?;
    let mut arm = Observer::new(mem.base())?;
    let mut dsp = Observer::new(unsafe { mem.base().add(PAGE_SIZE) })?;
    println!(
        "stock KBUF boot={} pid={} dma=0x{:08x} arm_write=0x{:x} dsp_write=0x{:x}",
        boot.trim(),
        app.pid,
        mem.dma_addr(),
        arm.cursor,
        dsp.cursor
    );

    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut buf = [0; DATA_LEN];
    let mut requests = 0;
    let mut clocks = 0;
    let mut first_clock = None;
    let mut last_clock = None;
    while Instant::now() < deadline {
        for frame in arm.sample(&mut buf)? {
            if frame[2..frame.len() - MESSAGE_TRAILER_SIZE] == [GET_CLOCK] {
                requests += 1;
                println!("ARM get_clock seq={}", frame[1] & MESSAGE_SEQ_MASK);
            }
        }
        for frame in dsp.sample(&mut buf)? {
            let payload = &frame[2..frame.len() - MESSAGE_TRAILER_SIZE];
            let mut pos = 0;
            if decode_uint(payload, &mut pos).ok() == Some(CLOCK) {
                if let Ok(clock) = decode_uint(payload, &mut pos) {
                    if pos == payload.len() {
                        clocks += 1;
                        first_clock.get_or_insert(clock);
                        last_clock = Some(clock);
                        println!(
                            "DSP clock seq={} ticks={clock}",
                            frame[1] & MESSAGE_SEQ_MASK
                        );
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    mem.release()?;
    if fs::read_to_string(BOOT_ID)? != boot
        || !matches!(stock_apps()?.as_slice(), [current] if current.pid == app.pid)
    {
        return Err(Error::busy("factory owner changed during observation"));
    }
    println!(
        "stock KBUF ARM bytes={} valid_frames={} clock_requests={requests}; DSP bytes={} valid_frames={} clock_responses={clocks}",
        arm.bytes, arm.frames, dsp.bytes, dsp.frames
    );
    if arm.frames == 0 || dsp.frames == 0 {
        return Err(Error::protocol("no CRC-valid traffic in both directions"));
    }
    if let Some((first, last)) = first_clock.zip(last_clock) {
        let delta: u32 = last.wrapping_sub(first);
        if delta > 0 && delta < 1 << 31 {
            println!("DSP clock advanced {delta} ticks");
        }
    }
    Ok(())
}
