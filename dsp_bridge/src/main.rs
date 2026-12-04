use std::process::ExitCode;
use std::time::{Duration, Instant};

use dsp_bridge::dsp::{AddrSource, DspConfig, DspTransport};
use dsp_bridge::error::{Error, Result};
use dsp_bridge::klipper::KlipperClient;
use dsp_bridge::log::Level;
use dsp_bridge::{bridge, ffi, klipper, lock::InstanceLock, log, proc, pty, ring, share};

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Default, Clone)]
struct Opts {
    takeover: bool,
    no_watchdog: bool,
    disarm_on_exit: bool,
    share_only: bool,
    pty_link: Option<String>,
    tcp_bind: Option<String>,
    reconnect_grace_ms: u64,
    max_spill: usize,
    lock_path: String,
    kbuf_name: Option<String>,
    kbuf_len: Option<u32>,
    kbuf_type: Option<u32>,
    rpmsg_name: Option<String>,
    rpmsg_src: Option<u32>,
    rpmsg_dst: Option<u32>,
    addr_source: Option<String>,
    handshake_timeout_ms: Option<u64>,
    expect_state: Option<u32>,
    skip_handshake: bool,
    hold_ms: Option<u64>,
    reset: bool,
    config_crc: Option<u32>,
    save_dictionary: Option<String>,
    iterations: Option<u32>,
    mem_addr: Option<u64>,
    mem_len: Option<usize>,
    share_dump: bool,
    log_level: Option<String>,
    json: bool,
}

fn usage() {
    println!(
        "dsp_bridge {VERSION} - Klipper PTY bridge for the Kobra 2 Pro DSP\n\
\n\
USAGE:\n\
  dsp_bridge qualify descriptor|mmap|kbuf|rpmsg\n\
  dsp_bridge qualify wdt-test-reset SECONDS\n\
  dsp_bridge qualify handshake|identify REVIEWED_HEX_DMA\n\
  dsp_bridge qualify queries REVIEWED_HEX_DMA REVIEWED_JSON\n\
  dsp_bridge qualify bridge|bridge-r528 REVIEWED_HEX_DMA PTY_LINK\n\
  dsp_bridge wdt-guard STATE_DIR MAX_UPTIME STARTUP_GRACE LEASE WDT_TIMEOUT\n\
  dsp_bridge probe --share-only    read the DSP descriptor\n\
  dsp_bridge probe --map-ro        verify the already selected factory RO mapping\n\
  dsp_bridge stock-observe SECONDS  read and decode live factory KBUF traffic\n\
  dsp_bridge kmsg-capture SECONDS  stream read-only kernel records to stdout\n\
  dsp_bridge selftest [options]    run on-target protocol/PTY checks\n\
  dsp_bridge simulate SOCKET [--drop-doorbells] [--patch-r528-dict]\n\
  dsp_bridge sim-probe SOCKET\n\
  dsp_bridge version | help\n\
\n\
Hardware bridge, lowlevel, and active probe are gated pending teardown qualification.\n\
\n\
LEGACY DSP OPTIONS:\n\
  --kbuf-name NAME         kbuf name (default test)\n\
  --kbuf-len N             kbuf length (default 16384)\n\
  --kbuf-type N            kbuf type (default 1)\n\
  --rpmsg-name NAME        rpmsg endpoint (default msgbox_demo)\n\
  --rpmsg-src N            rpmsg source address (default 3)\n\
  --rpmsg-dst N            rpmsg destination (default 0xffffffff)\n\
  --addr-source kbuf|info  ring addresses published to DSP (default info)\n\
  --handshake-timeout-ms N handshake timeout (default 3000)\n\
  --expect-state N         expected DSP ring state (default 1)
  --skip-handshake         initialise rings but do not wait for DSP state\n\
\n\
PROCESS OPTIONS:\n\
  --no-watchdog            do not own /dev/watchdog\n\
  --disarm-on-exit         magic-close the watchdog on clean exit\n\
  --lock PATH              instance lock (default /tmp/dsp_bridge.lock)\n\
\n\
BRIDGE OPTIONS:\n\
  --pty-link PATH          stable symlink to the PTY slave (default /tmp/klipper-pty)\n\
  --tcp-bind ADDR:PORT     test-only: expose raw DSP bytes over TCP\n\
  --reconnect-grace-ms N   wait for Klipper to reopen the PTY (default 0)\n\
  --max-spill N            max queued bytes before abort (default 65536)\n\
\n\
DIAGNOSTIC OPTIONS:\n\
  --share-only             probe: only open /dev/dsp_debug and dump info\n\
  --hold-ms N              keep the transport open and drain events\n\
  --reset                  lowlevel: send the Klipper reset command\n\
  --config-crc N           lowlevel: send finalize_config with this CRC\n\
  --save-dictionary PATH   lowlevel: save the raw identify dictionary\n\
  --iterations N           lowlevel: repeat get_uptime/get_clock N times\n\
  --log-level LEVEL        error|warn|info|debug|trace\n\
  --json                   machine-readable summary where available"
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

fn parse_opts<'a>(args: &mut impl Iterator<Item = &'a String>) -> Result<Opts> {
    let mut o = Opts {
        max_spill: 64 * 1024,
        lock_path: "/tmp/dsp_bridge.lock".to_string(),
        ..Default::default()
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--takeover" => o.takeover = true,
            "--no-watchdog" => o.no_watchdog = true,
            "--disarm-on-exit" => o.disarm_on_exit = true,
            "--share-only" => o.share_only = true,
            "--reset" => o.reset = true,
            "--json" => o.json = true,
            "--share" => o.share_dump = true,
            "--pty-link" => o.pty_link = Some(next_value(args, arg)?),
            "--tcp-bind" => o.tcp_bind = Some(next_value(args, arg)?),
            "--reconnect-grace-ms" => {
                o.reconnect_grace_ms = parse_u64(&next_value(args, arg)?, arg)?
            }
            "--max-spill" => o.max_spill = parse_u64(&next_value(args, arg)?, arg)? as usize,
            "--lock" => o.lock_path = next_value(args, arg)?,
            "--kbuf-name" => o.kbuf_name = Some(next_value(args, arg)?),
            "--kbuf-len" => o.kbuf_len = Some(parse_u32(&next_value(args, arg)?, arg)?),
            "--kbuf-type" => o.kbuf_type = Some(parse_u32(&next_value(args, arg)?, arg)?),
            "--rpmsg-name" => o.rpmsg_name = Some(next_value(args, arg)?),
            "--rpmsg-src" => o.rpmsg_src = Some(parse_u32(&next_value(args, arg)?, arg)?),
            "--rpmsg-dst" => o.rpmsg_dst = Some(parse_u32(&next_value(args, arg)?, arg)?),
            "--addr-source" => o.addr_source = Some(next_value(args, arg)?),
            "--handshake-timeout-ms" => {
                o.handshake_timeout_ms = Some(parse_u64(&next_value(args, arg)?, arg)?)
            }
            "--expect-state" => o.expect_state = Some(parse_u32(&next_value(args, arg)?, arg)?),
            "--skip-handshake" => o.skip_handshake = true,
            "--hold-ms" => o.hold_ms = Some(parse_u64(&next_value(args, arg)?, arg)?),
            "--config-crc" => o.config_crc = Some(parse_u32(&next_value(args, arg)?, arg)?),
            "--save-dictionary" => o.save_dictionary = Some(next_value(args, arg)?),
            "--iterations" => o.iterations = Some(parse_u32(&next_value(args, arg)?, arg)?),
            "--addr" => o.mem_addr = Some(parse_u64(&next_value(args, arg)?, arg)?),
            "--len" => o.mem_len = Some(parse_u64(&next_value(args, arg)?, arg)? as usize),
            "--log-level" => o.log_level = Some(next_value(args, arg)?),
            "-h" | "--help" => {
                usage();
                std::process::exit(0);
            }
            other => {
                return Err(Error::invalid(format!("unknown option {other}")));
            }
        }
    }
    Ok(o)
}

impl Opts {
    fn dsp_config(&self) -> Result<DspConfig> {
        let mut c = DspConfig::default();
        if let Some(v) = &self.kbuf_name {
            c.kbuf_name = v.clone();
        }
        if let Some(v) = self.kbuf_len {
            c.kbuf_len = v;
        }
        if let Some(v) = self.kbuf_type {
            c.kbuf_type = v;
        }
        if let Some(v) = &self.rpmsg_name {
            c.rpmsg_name = v.clone();
        }
        if let Some(v) = self.rpmsg_src {
            c.rpmsg_src = v;
        }
        if let Some(v) = self.rpmsg_dst {
            c.rpmsg_dst = v;
        }
        if let Some(v) = &self.addr_source {
            c.addr_source = match v.as_str() {
                "kbuf" => AddrSource::Kbuf,
                "info" => AddrSource::Info,
                other => {
                    return Err(Error::invalid(format!(
                        "unknown --addr-source {other} (kbuf|info)"
                    )))
                }
            };
        }
        if let Some(v) = self.handshake_timeout_ms {
            c.handshake_timeout = Duration::from_millis(v);
        }
        if let Some(v) = self.expect_state {
            c.expect_state = v;
        }
        c.skip_handshake = self.skip_handshake;
        Ok(c)
    }

    fn bridge_config(&self) -> Result<bridge::BridgeConfig> {
        Ok(bridge::BridgeConfig {
            pty_link: if self.tcp_bind.is_some() {
                None
            } else {
                Some(
                    self.pty_link
                        .clone()
                        .unwrap_or_else(|| "/tmp/klipper-pty".to_string()),
                )
            },
            tcp_bind: self.tcp_bind.clone(),
            takeover: self.takeover,
            no_watchdog: self.no_watchdog,
            disarm_on_exit: self.disarm_on_exit,
            reconnect_grace: Duration::from_millis(self.reconnect_grace_ms),
            max_spill: self.max_spill,
            lock_path: self.lock_path.clone(),
            dsp: self.dsp_config()?,
        })
    }
}

fn set_log_level(opts: &Opts) {
    let level = match opts.log_level.as_deref() {
        Some("error") => Level::Error,
        Some("warn") => Level::Warn,
        Some("info") | None => Level::Info,
        Some("debug") => Level::Debug,
        Some("trace") => Level::Trace,
        Some(other) => {
            eprintln!("bad log level {other}");
            std::process::exit(2);
        }
    };
    log::set_level(level);
}

fn preflight(opts: &Opts) -> Result<()> {
    if opts.takeover || proc::app_running()? {
        return Err(Error::busy(
            "factory app takeover is unsafe; exclusive ownership is required",
        ));
    }
    Ok(())
}

fn cmd_probe(opts: Opts) -> Result<()> {
    set_log_level(&opts);

    if opts.share_only {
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
        return Ok(());
    }

    preflight(&opts)?;
    let _lock = InstanceLock::acquire(&opts.lock_path)?;

    let cfg = opts.dsp_config()?;
    let mut t = DspTransport::open(cfg)?;
    t.dump();
    dsp_bridge::log_info!(
        "probe: kbuf dma=0x{:08x} arm_pa=0x{:08x} dsp_pa=0x{:08x}",
        t.kbuf().dma_addr(),
        t.arm_pa(),
        t.dsp_pa()
    );
    if let Some(ms) = opts.hold_ms {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            let _ = t.poll_doorbell(200)?;
            t.arm().dump("arm");
            t.dsp().dump("dsp");
        }
    }
    Ok(())
}

fn cmd_lowlevel(opts: Opts) -> Result<()> {
    set_log_level(&opts);
    if opts.reset && opts.config_crc.is_some() {
        return Err(Error::invalid(
            "--reset and --config-crc require separate sessions",
        ));
    }
    preflight(&opts)?;
    let _lock = InstanceLock::acquire(&opts.lock_path)?;

    let cfg = opts.dsp_config()?;
    let transport = DspTransport::open(cfg)?;
    let mut client = KlipperClient::new(transport);

    client.identify(3000)?;
    if let Some(path) = &opts.save_dictionary {
        std::fs::write(path, client.dictionary().as_bytes())?;
        dsp_bridge::log_info!("lowlevel: dictionary saved to {path}");
    }

    if opts.reset {
        dsp_bridge::log_warn!("lowlevel: sending reset");
        client.reset()?;
        return Ok(());
    }

    if let Some(crc) = opts.config_crc {
        dsp_bridge::log_warn!("lowlevel: sending finalize_config crc=0x{crc:08x}");
        let info = client.finalize_config(crc, 3000)?;
        dsp_bridge::log_info!(
            "lowlevel: config is_config={} crc=0x{:08x} move_count={} shutdown={}",
            info.is_config,
            info.crc,
            info.move_count,
            info.is_shutdown
        );
    }

    let iterations = opts.iterations.unwrap_or(1).max(1);
    for i in 0..iterations {
        let up = client.get_uptime(2000)?;
        let clock = client.get_clock(2000)?;
        let cfg = client.get_config(2000)?;
        println!(
            "uptime high={} clock={} get_clock={} is_config={} crc=0x{:08x} moves={} shutdown={}",
            up.high, up.clock, clock, cfg.is_config, cfg.crc, cfg.move_count, cfg.is_shutdown
        );
        if i + 1 < iterations {
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    if let Some(ms) = opts.hold_ms {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            if let Some(frame) = client.next_frame(50)? {
                dsp_bridge::log_info!("lowlevel: unsolicited frame {:02x?}", frame);
            }
        }
    }
    Ok(())
}

fn cmd_bridge(opts: Opts) -> Result<()> {
    set_log_level(&opts);
    let cfg = opts.bridge_config()?;
    let bridge = bridge::Bridge::open(cfg)?;
    bridge.run()
}

fn cmd_selftest(opts: Opts) -> Result<()> {
    set_log_level(&opts);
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
    // Vec is not guaranteed 4 KiB aligned; use an aligned box.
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
    let slave = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(ffi::O_NOCTTY)
        .open(pty.slave_path())?;
    use std::os::unix::io::AsRawFd;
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

fn cmd_memdump(opts: Opts) -> Result<()> {
    set_log_level(&opts);
    let (addr, buf) = if opts.share_dump {
        (0x42100000u64, share::ShareSpace::read_page_only()?)
    } else {
        let addr = opts
            .mem_addr
            .ok_or_else(|| Error::invalid("--addr is required"))?;
        let len = opts.mem_len.unwrap_or(0x1000);
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::OpenOptions::new().read(true).open("/dev/mem")?;
        f.seek(SeekFrom::Start(addr))?;
        let mut buf = vec![0u8; len];
        f.read_exact(&mut buf)?;
        (addr, buf)
    };
    for (i, chunk) in buf.chunks(16).enumerate() {
        let mut hex = String::new();
        let mut ascii = String::new();
        for b in chunk {
            hex.push_str(&format!("{:02x} ", b));
            ascii.push(if (0x20..0x7f).contains(b) {
                *b as char
            } else {
                '.'
            });
        }
        println!("{:08x}  {:<48}  {}", addr as usize + i * 16, hex, ascii);
    }
    Ok(())
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    let mut args = argv.iter().skip(1);
    let cmd = match args.next() {
        Some(c) => c.as_str(),
        None => {
            usage();
            return ExitCode::from(2);
        }
    };
    if cmd == "probe" && argv[2..] == ["--map-ro"] {
        return match share::ShareSpace::verify_stock_ro_mapping() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("dsp_bridge: {error}");
                ExitCode::from(1)
            }
        };
    }
    if cmd == "qualify" {
        return match dsp_bridge::qualify::run(&argv[2..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("qualification: {error}");
                ExitCode::from(1)
            }
        };
    }
    if cmd == "wdt-guard" {
        let result = match &argv[2..] {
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
        };
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("wdt-guard: {error}");
                ExitCode::from(1)
            }
        };
    }
    if cmd == "kmsg-capture" || cmd == "stock-observe" {
        let result = match &argv[2..] {
            [seconds] => parse_u64(seconds, "capture duration").and_then(|seconds| {
                if cmd == "kmsg-capture" {
                    dsp_bridge::kmsg::capture(seconds)
                } else {
                    dsp_bridge::stock_observe::capture(seconds)
                }
            }),
            _ => Err(Error::invalid(format!("expected {cmd} SECONDS"))),
        };
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("dsp_bridge: {error}");
                ExitCode::from(1)
            }
        };
    }
    if cmd == "simulate" || cmd == "sim-probe" {
        let result = if cmd == "sim-probe" {
            match &argv[2..] {
                [socket] => dsp_bridge::sim::probe(socket.as_ref()),
                _ => Err(Error::invalid("sim-probe requires a Unix socket path")),
            }
        } else {
            let Some(socket) = argv.get(2) else {
                eprintln!("dsp_bridge: simulation requires a Unix socket path");
                return ExitCode::from(1);
            };
            let mut drop_doorbells = false;
            let mut patch_r528 = false;
            let mut bad_flag = None;
            for flag in &argv[3..] {
                match flag.as_str() {
                    "--drop-doorbells" => drop_doorbells = true,
                    "--patch-r528-dict" => patch_r528 = true,
                    other => {
                        bad_flag = Some(other.to_string());
                        break;
                    }
                }
            }
            if let Some(flag) = bad_flag {
                Err(Error::invalid(format!("unknown simulate flag: {flag}")))
            } else {
                dsp_bridge::sim::run(socket.as_ref(), drop_doorbells, patch_r528)
            }
        };
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("dsp_bridge: {error}");
                ExitCode::from(1)
            }
        };
    }
    let mut rest = argv.iter().skip(2);
    let opts = match parse_opts(&mut rest) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}");
            usage();
            return ExitCode::from(2);
        }
    };
    let result = match cmd {
        "bridge" => cmd_bridge(opts),
        "probe" => cmd_probe(opts),
        "lowlevel" | "dsp-test" => cmd_lowlevel(opts),
        "selftest" => cmd_selftest(opts),
        "memdump" => cmd_memdump(opts),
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
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dsp_bridge: {e}");
            ExitCode::from(1)
        }
    }
}
