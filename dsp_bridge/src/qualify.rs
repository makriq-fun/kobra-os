//! Staged hardware diagnostics and one-shot safety guard checks.

use std::{
    fs,
    io::{Read, Write},
    thread,
    time::Duration,
};

use crate::{
    dsp::{validate_layout, DspConfig, DspTransport},
    error::{Error, Result},
    kbuf::Kbuf,
    klipper::{KlipperClient, Link},
    lock::InstanceLock,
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

/// Verify that we are running inside a valid, hardware-watchdog-protected
/// one-shot maintenance boot with the stock launcher already restored on disk.
pub fn verify_one_shot_guard(mark_attempted: bool) -> Result<String> {
    DspTransport::check_platform()?;
    if fs::read_to_string("/proc/sys/kernel/osrelease")?.trim() != "5.4.61-ab619" {
        return Err(Error::invalid(
            "one-shot guard requires the reviewed vendor kernel 5.4.61-ab619",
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
        now.checked_sub(last).is_some_and(|age| age <= 15),
    )?;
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
            "too late in the boot for a bounded one-shot session",
        ));
    }
    if mark_attempted {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(format!("{STATE}/dsp-attempted"))?;
    }
    Ok(String::from_utf8_lossy(&boot).trim().to_string())
}

pub fn run(args: &[String]) -> Result<()> {
    let (pa, extra) = match args {
        [stage] if matches!(stage.as_str(), "descriptor" | "mmap" | "kbuf" | "rpmsg") => {
            (None, None)
        }
        [stage, secs] if stage == "wdt-test-reset" => (None, Some(secs.as_str())),
        [stage, pa] if matches!(stage.as_str(), "handshake" | "identify") => (Some(pa), None),
        [stage, pa, reference] if stage == "queries" => (Some(pa), Some(reference.as_str())),
        _ => {
            return Err(Error::invalid(
                "qualify descriptor|mmap|kbuf|rpmsg; qualify wdt-test-reset SECONDS; qualify handshake|identify HEX_DMA; qualify queries HEX_DMA REFERENCE_JSON",
            ))
        }
    };
    let verified = pa
        .map(|pa| u32::from_str_radix(pa.strip_prefix("0x").unwrap_or(pa), 16))
        .transpose()
        .map_err(|_| Error::invalid("expected a KBUF DMA address in hex"))?;
    let stage = &args[0];
    let needs_single_shot = !matches!(stage.as_str(), "descriptor" | "wdt-test-reset");
    let boot_id = verify_one_shot_guard(needs_single_shot)?;
    let _lock = InstanceLock::acquire("/tmp/dsp_bridge.lock")?;

    crate::log_info!("qualification stage={stage} boot_id={boot_id}");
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
            return Err(Error::invalid("unexpected size of the reference dictionary"));
        }
        Some(bytes)
    } else {
        None
    };

    let cfg = DspConfig {
        expected_dma: verified,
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
        let layout = validate_layout(info, &kbuf, None);
        crate::log_info!("KBUF_DESTROY_BEGIN");
        kbuf.release()?;
        crate::log_info!("KBUF_DESTROY_RETURNED");
        layout?;
        return Ok(());
    }

    crate::log_info!("RPMSG_CREATE_AND_COLD_BOOTSTRAP");
    let mut transport = DspTransport::publish(cfg)?;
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
    fn bootstrap_is_cold(&self) -> bool {
        (**self).bootstrap_is_cold()
    }
    fn rehandshake_after_reset(&mut self) -> Result<()> {
        (**self).rehandshake_after_reset()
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
