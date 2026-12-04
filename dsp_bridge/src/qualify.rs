//! Staged diagnostics and bounded Klipper bridge for an already active one-shot maintenance boot.
use std::{
    fs,
    io::{Read, Write},
    thread,
    time::Duration,
};

use crate::{
    bridge::{install_signal_handlers, pump_with_rewriter, STOP},
    dsp::{validate_layout, AddrSource, DspConfig, DspTransport},
    error::{Error, Result},
    host::HostIo,
    kbuf::Kbuf,
    klipper::{patch_r528_dictionary, IdentifyRewriter, KlipperClient, Link},
    lock::InstanceLock,
    pty::PtyLink,
    rpmsg::RpmsgEndpoint,
    share::ShareSpace,
    watchdog::Watchdog,
};

const STATE: &str = "/tmp/kobra-rescue-once";

fn check_guard(boot: &[u8], current: &[u8], stock: bool, leased: bool) -> Result<()> {
    if boot.is_empty() || boot != current || !stock || !leased {
        return Err(Error::invalid(
            "a current one-shot boot with the restored stock launcher and fresh lease is required",
        ));
    }
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    let (pa, extra) = match args {
        [stage] if matches!(stage.as_str(), "descriptor" | "mmap" | "kbuf" | "rpmsg") => {
            (None, None)
        }
        [stage, secs] if stage == "wdt-test-reset" => (None, Some(secs.as_str())),
        [stage, pa] if matches!(stage.as_str(), "handshake" | "identify") => (Some(pa), None),
        [stage, pa, reference]
            if matches!(stage.as_str(), "queries" | "bridge" | "bridge-r528") =>
        {
            (Some(pa), Some(reference.as_str()))
        }
        _ => {
            return Err(Error::invalid(
                "qualify descriptor|mmap|kbuf|rpmsg; qualify wdt-test-reset SECONDS; qualify handshake|identify REVIEWED_HEX_DMA; qualify queries REVIEWED_HEX_DMA REVIEWED_JSON; qualify bridge|bridge-r528 REVIEWED_HEX_DMA PTY_LINK",
            ))
        }
    };
    let verified = pa
        .map(|pa| u32::from_str_radix(pa.strip_prefix("0x").unwrap_or(pa), 16))
        .transpose()
        .map_err(|_| Error::invalid("expected a reviewed KBUF DMA address in hex"))?;
    DspTransport::check_platform()?;
    if fs::read_to_string("/proc/sys/kernel/osrelease")?.trim() != "5.4.61-ab619" {
        return Err(Error::invalid(
            "qualification requires the reviewed vendor kernel",
        ));
    }
    let boot = fs::read(format!("{STATE}/boot-id"))?;
    let current = fs::read("/proc/sys/kernel/random/boot_id")?;
    let heartbeat = fs::read_to_string(format!("{STATE}/heartbeat"))?;
    let last: u64 = heartbeat
        .trim()
        .parse()
        .map_err(|_| Error::invalid("invalid heartbeat"))?;
    let uptime = fs::read_to_string("/proc/uptime")?;
    let now: u64 = uptime
        .split('.')
        .next()
        .unwrap_or("")
        .parse()
        .map_err(|_| Error::invalid("invalid uptime"))?;
    check_guard(
        &boot,
        &current,
        fs::read("/etc/rc.local")? == fs::read("/rom/etc/rc.local")?,
        now.checked_sub(last).is_some_and(|age| age <= 10),
    )?;
    let _lock = InstanceLock::acquire("/tmp/dsp_bridge.lock")?;
    if crate::proc::app_running()? {
        return Err(Error::busy("factory app still owns the DSP"));
    }
    let max_uptime = fs::read_to_string(format!("{STATE}/max-uptime"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| (60..=7200).contains(&v))
        .unwrap_or(150);
    if now > max_uptime {
        return Err(Error::invalid(
            "too late in the boot for a bounded qualification stage",
        ));
    }
    let stage = &args[0];
    crate::log_info!(
        "qualification stage={stage} boot_id={}",
        String::from_utf8_lossy(&boot).trim()
    );
    if stage == "descriptor" {
        let info = ShareSpace::read_info_only()?;
        crate::log_info!("descriptor={:08x?}", info.words);
        return Ok(());
    }
    if stage == "wdt-test-reset" {
        let secs: u32 = extra
            .unwrap()
            .parse()
            .map_err(|_| Error::invalid("expected timeout seconds in 5..=16"))?;
        if !(5..=16).contains(&secs) {
            return Err(Error::invalid("wdt-test-reset timeout must be in 5..=16"));
        }
        // Hold /dev/watchdog open without pinging to prove hardware SoC reset
        // without calling /sbin/reboot.
        let mut wdt = Watchdog::open(false)?;
        let actual = wdt.set_timeout(secs)?;
        let readback = wdt.get_timeout()?;
        wdt.ping_now()?;
        println!("WDT_TEST_ARMED requested={secs} actual={actual} readback={readback}");
        let _ = std::io::stdout().flush();
        thread::sleep(Duration::from_secs(u64::from(actual) + 30));
        return Err(Error::timeout("hardware watchdog did not reset the SoC"));
    }

    let reference = if stage == "queries" {
        let path = extra.unwrap();
        const MAX_DICTIONARY: u64 = 1024 * 1024;
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(MAX_DICTIONARY + 1)
            .read_to_end(&mut bytes)?;
        if bytes.is_empty() || bytes.len() as u64 > MAX_DICTIONARY {
            return Err(Error::invalid("unexpected size of the reviewed dictionary"));
        }
        Some(bytes)
    } else {
        None
    };

    // Do not retry active steps, even after partial initialization.
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(format!("{STATE}/dsp-attempted"))?;
    let cfg = DspConfig {
        addr_source: AddrSource::Kbuf,
        ..DspConfig::default()
    };
    RpmsgEndpoint::ensure_no_endpoints()?;

    if stage == "rpmsg" {
        crate::log_info!("RPMSG_CREATE; no rings or bootstrap are published");
        let endpoint = RpmsgEndpoint::create(&cfg.rpmsg_name, cfg.rpmsg_src, cfg.rpmsg_dst)?;
        crate::log_info!("RPMSG_CLOSE_BEGIN");
        drop(endpoint);
        crate::log_info!("RPMSG_CLOSE_RETURNED");
        return Ok(());
    }
    if stage == "mmap" {
        let share = ShareSpace::open()?;
        crate::log_info!(
            "mappings rw={:p} ro={:p}; RW words={:08x?}",
            share.page_rw(),
            share.page_ro(),
            share.writable_bootstrap()
        );
        share.dump();
        return Ok(());
    }
    if stage == "kbuf" {
        let info = ShareSpace::read_info_only()?;
        for item in fs::read_dir("/dev")? {
            if item?.file_name().to_string_lossy().starts_with("kbuf-map-") {
                return Err(Error::busy(
                    "existing KBUF mapping device prevents qualification",
                ));
            }
        }
        let kbuf = Kbuf::create(&cfg.kbuf_name, cfg.kbuf_len, cfg.kbuf_type)?;
        crate::log_info!(
            "KBUF dma=0x{:08x} len=0x{:x} minor={} virtual={:p}",
            kbuf.dma_addr(),
            kbuf.len(),
            kbuf.minor(),
            kbuf.ptr()
        );
        let layout = validate_layout(info, &kbuf, cfg.addr_source, None);
        crate::log_info!("KBUF_DESTROY_BEGIN");
        kbuf.release()?;
        crate::log_info!("KBUF_DESTROY_RETURNED");
        layout?;
        return Ok(());
    }

    crate::log_info!("RPMSG_CREATE_AND_COLD_BOOTSTRAP");
    let mut transport = DspTransport::publish(
        cfg,
        verified.ok_or_else(|| Error::invalid("reviewed DMA address required"))?,
    )?;

    if stage == "bridge" || stage == "bridge-r528" {
        let pty_link_path = extra.unwrap();
        transport.wait_handshake()?;
        let rewriter = if stage == "bridge-r528" {
            let mut client = KlipperClient::new(&mut transport);
            client.identify_bounded(250, 12_000)?;
            // Drain any trailing 5-byte ACK frame emitted by DSP after the final identify chunk.
            while client.next_frame(20)?.is_some() {}
            let patched = patch_r528_dictionary(client.dictionary())?;
            Some(IdentifyRewriter::new(patched))
        } else {
            None
        };
        install_signal_handlers();
        let mut host = HostIo::open_pty()?;
        let slave = host
            .slave_path()
            .ok_or_else(|| Error::protocol("missing PTY slave path"))?
            .to_string();
        let _link = PtyLink::create(pty_link_path, &slave)?;
        println!("PTY_READY {slave}");
        let _ = std::io::stdout().flush();
        let pump_res = pump_with_rewriter(
            &mut host,
            &mut transport,
            65536,
            Duration::from_secs(2),
            &STOP,
            rewriter,
            || Ok(()),
        );
        let stats = transport.stats();
        crate::log_info!(
            "bridge stopped res={pump_res:?} bytes_to_dsp={} bytes_from_dsp={} frames_to_dsp={} frames_from_dsp={} doorbells={}",
            stats.bytes_to_dsp,
            stats.bytes_from_dsp,
            stats.frames_to_dsp,
            stats.frames_from_dsp,
            stats.doorbells
        );
        // Allow any in-flight DSP doorbell IRQ to drain before single-owner RPMsg release.
        thread::sleep(Duration::from_millis(150));
        crate::log_info!("TRANSPORT_CLOSE_BEGIN");
        drop(transport);
        crate::log_info!("TRANSPORT_CLOSE_RETURNED");
        return match pump_res {
            Ok(_) => Ok(()),
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(()),
            Err(e) => Err(e),
        };
    }

    let result = transport.wait_handshake().and_then(|_| {
        if stage == "handshake" {
            return Ok(());
        }
        let mut client = KlipperClient::new(&mut transport);
        client.identify_bounded(250, 12_000)?;
        crate::log_info!(
            "identify ok len={} json={}",
            client.dictionary().len(),
            client.dictionary()
        );
        if let Some(reference) = reference {
            if client.dictionary().as_bytes() != reference {
                return Err(Error::protocol(
                    "DSP dictionary differs from the reviewed copy",
                ));
            }
            crate::log_info!("dictionary_exact_match=yes");
            let first = client.get_clock(500)?;
            thread::sleep(Duration::from_millis(100));
            let second = client.get_clock(500)?;
            let delta = second.wrapping_sub(first);
            if delta == 0 || delta >= (1 << 31) {
                return Err(Error::protocol("DSP clock did not advance"));
            }
            crate::log_info!("clock={first}->{second} delta={delta}");
            let uptime = client.get_uptime(500)?;
            crate::log_info!("uptime high={} clock={}", uptime.high, uptime.clock);
            let config = client.get_config(500)?;
            crate::log_info!("config={config:?}");
            if config.is_shutdown != 0 {
                return Err(Error::protocol("DSP reported shutdown"));
            }
        }
        Ok(())
    });
    let stats = transport.stats();
    transport.arm().dump("arm_end");
    transport.dsp().dump("dsp_end");
    crate::log_info!(
        "qualification result={result:?} bytes_to_dsp={} bytes_from_dsp={} doorbells={}",
        stats.bytes_to_dsp,
        stats.bytes_from_dsp,
        stats.doorbells
    );
    // Wait briefly so DSP has no in-flight msgbox IRQ before closing RPMsg.
    thread::sleep(Duration::from_millis(150));
    crate::log_info!("TRANSPORT_CLOSE_BEGIN");
    drop(transport);
    crate::log_info!("TRANSPORT_CLOSE_RETURNED");
    result
}

impl Link for &mut DspTransport {
    fn send(&mut self, data: &[u8]) -> Result<usize> {
        (**self).send(data)
    }
    fn recv(&mut self, data: &mut [u8]) -> Result<usize> {
        (**self).recv(data)
    }
    fn wait_event(&mut self, timeout_ms: i32) -> Result<bool> {
        (**self).wait_event(timeout_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_stock_stale_and_unleased_boots() {
        assert!(check_guard(b"id", b"id", true, true).is_ok());
        assert!(check_guard(b"", b"", true, true).is_err());
        assert!(check_guard(b"a", b"b", true, true).is_err());
        assert!(check_guard(b"a", b"a", false, true).is_err());
        assert!(check_guard(b"a", b"a", true, false).is_err());
    }
}
