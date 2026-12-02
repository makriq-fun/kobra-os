//! Staged diagnostics for an already active one-shot maintenance boot.
use std::{fs, io::Read, time::Duration};

use crate::{
    dsp::{validate_layout, AddrSource, DspConfig, DspTransport},
    error::{Error, Result},
    kbuf::Kbuf,
    klipper::{KlipperClient, Link},
    lock::InstanceLock,
    rpmsg::RpmsgEndpoint,
    share::ShareSpace,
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
    let (pa, reference) = match args {
        [stage] if matches!(stage.as_str(), "descriptor" | "mmap" | "kbuf" | "rpmsg") => (None, None),
        [stage, pa] if matches!(stage.as_str(), "handshake" | "identify") => (Some(pa), None),
        [stage, pa, reference] if stage == "queries" => (Some(pa), Some(reference)),
        _ => return Err(Error::invalid("qualify descriptor|mmap|kbuf|rpmsg; qualify handshake|identify REVIEWED_HEX_DMA; qualify queries REVIEWED_HEX_DMA REVIEWED_JSON")),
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
        now.checked_sub(last).is_some_and(|age| age <= 5),
    )?;
    let _lock = InstanceLock::acquire("/tmp/dsp_bridge.lock")?;
    if crate::proc::app_running()? {
        return Err(Error::busy("factory app still owns the DSP"));
    }
    if now > 65 {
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
    let reference = if let Some(path) = reference {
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

    // Keep ownership even when handshake or a diagnostic query fails. Userspace cannot
    // prove the DSP has detached after publication. Reboot may still invoke release.
    crate::log_info!("RPMSG_CREATE_AND_COLD_BOOTSTRAP");
    let mut transport = DspTransport::publish(
        cfg,
        verified.ok_or_else(|| Error::invalid("reviewed DMA address required"))?,
    )?;
    let result = transport.wait_handshake().and_then(|_| {
        if stage == "handshake" {
            return Ok(());
        }
        let mut client = KlipperClient::new(&mut transport);
        client.identify_bounded(250, 12_000)?;
        crate::log_info!("identify.json={}", client.dictionary());
        if let Some(reference) = reference {
            if client.dictionary().as_bytes() != reference {
                return Err(Error::protocol(
                    "DSP dictionary differs from the reviewed copy",
                ));
            }
            let first = client.get_clock(500)?;
            std::thread::sleep(Duration::from_millis(100));
            let second = client.get_clock(500)?;
            if second.wrapping_sub(first) == 0 || second.wrapping_sub(first) >= (1 << 31) {
                return Err(Error::protocol("DSP clock did not advance"));
            }
            crate::log_info!("clock={first}->{second}");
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
    crate::log_info!(
        "qualification result={result:?}; retaining published resources for supervised reset"
    );
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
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
