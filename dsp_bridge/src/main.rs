use std::process::ExitCode;
use std::time::{Duration, Instant};

use dsp_bridge::bridge::{Bridge, BridgeConfig, ReconnectPolicy};
use dsp_bridge::dsp::DspConfig;
use dsp_bridge::error::{Error, Result};
use dsp_bridge::log::Level;
use dsp_bridge::protocol::{CompatMode, DSP_CLOCK_FREQ_HZ};
use dsp_bridge::{ffi, klipper, log, pty, ring, share};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn usage() {
    println!(
        "dsp_bridge {VERSION} - Klipper PTY & protocol bridge for the Kobra 2 Pro DSP\n\
\n\
USAGE:\n\
  dsp_bridge run [options]\n\
  dsp_bridge wdt-guard STATE_DIR MAX_UPTIME STARTUP_GRACE LEASE WDT_TIMEOUT\n\
  dsp_bridge qualify descriptor|mmap|kbuf|rpmsg\n\
  dsp_bridge qualify wdt-test-reset SECONDS\n\
  dsp_bridge qualify handshake|identify HEX_DMA\n\
  dsp_bridge qualify queries HEX_DMA REFERENCE_JSON\n\
  dsp_bridge probe --share-only | --map-ro\n\
  dsp_bridge stock-observe SECONDS\n\
  dsp_bridge kmsg-capture SECONDS\n\
  dsp_bridge selftest\n\
  dsp_bridge simulate SOCKET [--drop-doorbells] [--compat v14|legacy|raw] [--persist]\n\
  dsp_bridge sim-probe SOCKET\n\
  dsp_bridge version | help\n\
\n\
RUN OPTIONS:\n\
  --pty-link PATH          stable symlink to the PTY slave (default /tmp/klipper-pty)\n\
  --compat v14|legacy|raw  protocol adaptation mode (default v14)\n\
  --tmcuart-baud N         cap TMC2209 bit-bang UART baud (default 14400, 0=passthrough)\n\
  --reset-signal-file PATH intercept Klipper reset (FIRMWARE_RESTART) for safe SoC reboot\n\
  --one-shot-guard         require active one-shot boot + restored stock rc.local\n\
  --expected-dma HEX       optionally pin the expected KBUF DMA physical address\n\
  --exit-on-disconnect     exit when Klipper closes the PTY instead of waiting\n\
  --reconnect-grace-ms N   exit if Klipper does not reopen within N ms\n\
  --max-spill N            max queued bytes before abort (default 65536)\n\
  --lock PATH              instance lock path (default /tmp/dsp_bridge.lock)\n\
  --log-level LEVEL        error|warn|info|debug|trace"
    );
}

fn parse_u32(s: &str, what: &str) -> Result<u32> {
    let s = s.trim();
    let value = if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16)
    } else {
        s.parse::<u32>()
    };
    value.map_err(|_| Error::invalid(format!("bad {what}: {s}")))
}

fn parse_u64(s: &str, what: &str) -> Result<u64> {
    let s = s.trim();
    let value = if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
    } else {
        s.parse::<u64>()
    };
    value.map_err(|_| Error::invalid(format!("bad {what}: {s}")))
}

fn next_value<'a>(args: &mut impl Iterator<Item = &'a String>, flag: &str) -> Result<String> {
    args.next()
        .cloned()
        .ok_or_else(|| Error::invalid(format!("{flag} needs a value")))
}

fn parse_compat(value: &str) -> Result<Option<CompatMode>> {
    match value {
        "v14" => Ok(Some(CompatMode::V14R528)),
        "legacy" => Ok(Some(CompatMode::LegacyR528)),
        "raw" => Ok(None),
        other => Err(Error::invalid(format!(
            "unknown --compat {other} (expected v14|legacy|raw)"
        ))),
    }
}

fn set_log_level(level: Option<&str>) -> Result<()> {
    let level = match level {
        Some("error") => Level::Error,
        Some("warn") => Level::Warn,
        Some("info") | None => Level::Info,
        Some("debug") => Level::Debug,
        Some("trace") => Level::Trace,
        Some(other) => return Err(Error::invalid(format!("bad log level {other}"))),
    };
    log::set_level(level);
    Ok(())
}

fn cmd_run(args: &[String]) -> Result<()> {
    let mut cfg = BridgeConfig::default();
    let mut log_level: Option<String> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--pty-link" => cfg.pty_link = next_value(&mut iter, arg)?,
            "--compat" => cfg.compat = parse_compat(&next_value(&mut iter, arg)?)?,
            "--tmcuart-baud" => {
                let baud = parse_u32(&next_value(&mut iter, arg)?, arg)?;
                cfg.protocol_opts.tmcuart_min_bit_time = if baud == 0 {
                    0
                } else {
                    DSP_CLOCK_FREQ_HZ / baud
                };
            }
            "--reset-signal-file" => {
                cfg.reset_signal_file = Some(next_value(&mut iter, arg)?);
            }
            "--one-shot-guard" => cfg.one_shot_guard = true,
            "--expected-dma" => {
                cfg.dsp.expected_dma = Some(parse_u32(&next_value(&mut iter, arg)?, arg)?)
            }
            "--exit-on-disconnect" => cfg.reconnect = ReconnectPolicy::ExitOnDisconnect,
            "--reconnect-grace-ms" => {
                let ms = parse_u64(&next_value(&mut iter, arg)?, arg)?;
                cfg.reconnect = ReconnectPolicy::Grace(Duration::from_millis(ms));
            }
            "--max-spill" => cfg.max_spill = parse_u64(&next_value(&mut iter, arg)?, arg)? as usize,
            "--lock" => cfg.lock_path = next_value(&mut iter, arg)?,
            "--handshake-timeout-ms" => {
                cfg.dsp.handshake_timeout =
                    Duration::from_millis(parse_u64(&next_value(&mut iter, arg)?, arg)?);
            }
            "--log-level" => log_level = Some(next_value(&mut iter, arg)?),
            "-h" | "--help" => {
                usage();
                return Ok(());
            }
            other => return Err(Error::invalid(format!("unknown run option {other}"))),
        }
    }
    set_log_level(log_level.as_deref())?;
    let bridge = Bridge::open(cfg)?;
    bridge.run()
}

fn cmd_probe(args: &[String]) -> Result<()> {
    match args {
        [flag] if flag == "--share-only" => {
            let info = share::ShareSpace::read_info_only()?;
            println!(
                "info base0=0x{:08x}+0x{:x} base1=0x{:08x}+0x{:x} base2=0x{:08x}+0x{:x} extra={:08x?}",
                info.base0(),
                info.size0(),
                info.base1(),
                info.size1(),
                info.base2(),
                info.size2(),
                &info.words[6..]
            );
            Ok(())
        }
        [flag] if flag == "--map-ro" => share::ShareSpace::verify_stock_ro_mapping(),
        _ => Err(Error::invalid("expected probe --share-only | --map-ro")),
    }
}

fn cmd_simulate(args: &[String]) -> Result<()> {
    let Some(socket) = args.first() else {
        return Err(Error::invalid("simulate requires a Unix socket path"));
    };
    let mut drop_doorbells = false;
    let mut compat: Option<CompatMode> = Some(CompatMode::V14R528);
    let mut persist = false;
    let mut iter = args[1..].iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--drop-doorbells" => drop_doorbells = true,
            "--persist" => persist = true,
            "--compat" => compat = parse_compat(&next_value(&mut iter, arg)?)?,
            "--raw-dict" => compat = None,
            "--patch-r528-dict" => compat = Some(CompatMode::LegacyR528),
            other => return Err(Error::invalid(format!("unknown simulate flag: {other}"))),
        }
    }
    dsp_bridge::sim::run(socket.as_ref(), drop_doorbells, compat, persist)
}

fn cmd_selftest() -> Result<()> {
    let mut failures = 0;
    println!("selftest: ring");
    if !selftest_ring() {
        failures += 1;
    }
    println!("selftest: protocol");
    if !selftest_protocol() {
        failures += 1;
    }
    println!("selftest: mmap offset");
    if let Err(error) = selftest_mmap() {
        eprintln!("  mmap offset: {error}");
        failures += 1;
    } else {
        println!("  mmap offset: ok");
    }
    println!("selftest: pty");
    if !selftest_pty() {
        failures += 1;
    }
    if failures == 0 {
        println!("selftest: PASS");
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "{failures} selftest group(s) failed"
        )))
    }
}

fn selftest_ring() -> bool {
    #[repr(align(4096))]
    struct Aligned([u8; ring::PAGE_SIZE]);
    let mut aligned = Box::new(Aligned([0u8; ring::PAGE_SIZE]));
    let r = unsafe { ring::SharedRing::new(aligned.0.as_mut_ptr()) };
    r.init(ring::DATA_START as u32, ring::DATA_START as u32, 1);
    let data: Vec<u8> = (0..3000).map(|i| (i % 251) as u8).collect();
    let Ok(wrote) = r.write(&data) else {
        return false;
    };
    let mut out = vec![0u8; wrote];
    let Ok(read) = r.read(&mut out) else {
        return false;
    };
    let ok = wrote == data.len() && read == data.len() && out == data;
    println!("  ring roundtrip: {}", if ok { "ok" } else { "FAIL" });
    ok
}

fn selftest_protocol() -> bool {
    let frame = klipper::encode_frame(1, &[1, 0, 40]);
    let ok = klipper::check_frame(&frame) == frame.len() as isize
        && frame[1] == 0x11
        && frame[frame.len() - 1] == 0x7e;
    println!("  frame crc/sync: {}", if ok { "ok" } else { "FAIL" });
    ok
}

fn selftest_mmap() -> Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::FileExt;
    let file = std::fs::File::open("/proc/self/exe")?;
    let mut expected = [0; 32];
    file.read_exact_at(&mut expected, 4096)?;
    let mapping = unsafe {
        ffi::cvt_ptr(ffi::mmap(
            std::ptr::null_mut(),
            4096,
            ffi::PROT_READ,
            ffi::MAP_SHARED,
            file.as_raw_fd(),
            4096,
        ))?
    };
    let matches =
        unsafe { std::slice::from_raw_parts(mapping.cast::<u8>(), expected.len()) } == expected;
    unsafe {
        ffi::cvt(ffi::munmap(mapping, 4096))?;
    }
    if !matches {
        return Err(Error::invalid("mmap returned the wrong file offset"));
    }
    Ok(())
}

fn selftest_pty() -> bool {
    match selftest_pty_inner() {
        Ok(()) => {
            println!("  pty roundtrip: ok");
            true
        }
        Err(e) => {
            println!("  pty roundtrip: FAIL ({e})");
            false
        }
    }
}

fn selftest_pty_inner() -> Result<()> {
    let pty = pty::Pty::open()?;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;
    let slave = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(ffi::O_NOCTTY)
        .open(pty.slave_path())?;
    let sfd = slave.as_raw_fd();
    let flags = unsafe { ffi::fcntl(sfd, ffi::F_GETFL) };
    if flags < 0 {
        return Err(Error::Io(std::io::Error::last_os_error()));
    }
    if unsafe { ffi::fcntl(sfd, ffi::F_SETFL, flags | ffi::O_NONBLOCK) } < 0 {
        return Err(Error::Io(std::io::Error::last_os_error()));
    }
    let mut term = ffi::Termios::zeroed();
    if unsafe { ffi::tcgetattr(sfd, &mut term) } < 0 {
        return Err(Error::Io(std::io::Error::last_os_error()));
    }
    unsafe { ffi::cfmakeraw(&mut term) };
    if unsafe { ffi::tcsetattr(sfd, ffi::TCSANOW, &term) } < 0 {
        return Err(Error::Io(std::io::Error::last_os_error()));
    }

    let payload = b"\x05\x11\x01\x00\x7e";
    let mut off = 0;
    let deadline = Instant::now() + Duration::from_secs(1);
    while off < payload.len() && Instant::now() < deadline {
        let n = pty.try_write(&payload[off..])?;
        if n == 0 {
            std::thread::sleep(Duration::from_millis(5));
        } else {
            off += n;
        }
    }
    if off != payload.len() {
        return Err(Error::invalid("short PTY master write"));
    }

    let mut got = [0u8; 64];
    let mut n = 0;
    let deadline = Instant::now() + Duration::from_secs(1);
    while n < payload.len() && Instant::now() < deadline {
        let rc = unsafe {
            ffi::read(
                sfd,
                got[n..].as_mut_ptr() as *mut core::ffi::c_void,
                got.len() - n,
            )
        };
        if rc < 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() == Some(ffi::EAGAIN) {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            return Err(Error::Io(e));
        }
        if rc == 0 {
            break;
        }
        n += rc as usize;
    }
    if &got[..n] != payload {
        return Err(Error::invalid(format!(
            "PTY payload mismatch got {:02x?}",
            &got[..n]
        )));
    }

    let mut written = 0;
    while written < 2 && Instant::now() < deadline {
        let rc = unsafe {
            ffi::write(
                sfd,
                b"ok"[written..].as_ptr() as *const core::ffi::c_void,
                2 - written,
            )
        };
        if rc < 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() == Some(ffi::EAGAIN) {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            return Err(Error::Io(e));
        }
        written += rc as usize;
    }
    let mut out = [0u8; 8];
    let mut n = 0;
    while n < 2 && Instant::now() < deadline {
        let k = pty.read(&mut out[n..])?;
        if k == 0 {
            std::thread::sleep(Duration::from_millis(5));
        } else {
            n += k;
        }
    }
    if &out[..n] != b"ok" {
        return Err(Error::invalid("PTY slave write not received"));
    }
    Ok(())
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    let Some(cmd) = argv.get(1).map(String::as_str) else {
        usage();
        return ExitCode::from(2);
    };
    let rest = &argv[2..];

    let result = match cmd {
        "run" => cmd_run(rest),
        "wdt-guard" => match rest {
            [state_dir, max_up, grace, lease, wdt_secs] => parse_u64(max_up, "max uptime")
                .and_then(|max_up| {
                    parse_u64(grace, "startup grace").and_then(|grace| {
                        parse_u64(lease, "lease").and_then(|lease| {
                            parse_u32(wdt_secs, "wdt timeout").and_then(|wdt_secs| {
                                dsp_bridge::watchdog::run_guard(
                                    state_dir, max_up, grace, lease, wdt_secs,
                                )
                            })
                        })
                    })
                }),
            _ => Err(Error::invalid(
                "expected wdt-guard STATE_DIR MAX_UPTIME STARTUP_GRACE LEASE WDT_TIMEOUT",
            )),
        },
        "qualify" => dsp_bridge::qualify::run(rest),
        "probe" => cmd_probe(rest),
        "kmsg-capture" => match rest {
            [seconds] => parse_u64(seconds, "capture duration")
                .and_then(dsp_bridge::kmsg::capture),
            _ => Err(Error::invalid("expected kmsg-capture SECONDS")),
        },
        "stock-observe" => match rest {
            [seconds] => parse_u64(seconds, "capture duration")
                .and_then(dsp_bridge::stock_observe::capture),
            _ => Err(Error::invalid("expected stock-observe SECONDS")),
        },
        "simulate" => cmd_simulate(rest),
        "sim-probe" => match rest {
            [socket] => dsp_bridge::sim::probe(socket.as_ref()),
            _ => Err(Error::invalid("sim-probe requires a Unix socket path")),
        },
        "selftest" => cmd_selftest(),
        "version" => {
            println!("dsp_bridge {VERSION}");
            Ok(())
        }
        "help" | "-h" | "--help" => {
            usage();
            Ok(())
        }
        other => Err(Error::invalid(format!("unknown command {other}"))),
    };

    let _ = DspConfig::default(); // keep DspConfig referenced for doc sanity
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("dsp_bridge: {error}");
            ExitCode::from(1)
        }
    }
}
