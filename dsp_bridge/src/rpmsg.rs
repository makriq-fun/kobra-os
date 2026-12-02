//! Linux rpmsg endpoint used as the DSP doorbell.
//!
//! The factory DSP exposes an endpoint named `msgbox_demo`.  Doorbells are
//! exactly four bytes: two little-endian u16 indices packed into a u32.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::ffi::{
    self, PollFd, RawFd, O_NOFOLLOW, O_NONBLOCK, POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT,
    RPMSG_CREATE_EPT_IOCTL,
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RpmsgEndpointInfo {
    pub name: [u8; 32],
    pub src: u32,
    pub dst: u32,
}

impl Default for RpmsgEndpointInfo {
    fn default() -> Self {
        Self {
            name: [0; 32],
            src: 0,
            dst: 0xffff_ffff,
        }
    }
}

const _: () = assert!(size_of::<RpmsgEndpointInfo>() == 40);
const RPMSG_CLASS: &str = "/sys/class/rpmsg";
const FACTORY_CHANNEL: &str = "/sys/bus/rpmsg/devices/3003000.msgbox.rpmsg_chrdev.3.259";
const CONTROL: &str = "rpmsg_ctrl0";

pub struct RpmsgEndpoint {
    endpoint: File,
    _control: File,
    name: String,
}

impl RpmsgEndpoint {
    pub(crate) fn ensure_no_endpoints() -> Result<()> {
        for item in fs::read_dir(RPMSG_CLASS)? {
            if is_endpoint_class(&item?.file_name().to_string_lossy()) {
                return Err(Error::busy("RPMsg endpoint already exists; refusing reuse"));
            }
        }
        Ok(())
    }

    pub fn create(name: &str, src: u32, dst: u32) -> Result<Self> {
        if name.is_empty() || name.len() >= 32 || name.as_bytes().contains(&0) {
            return Err(Error::invalid("invalid rpmsg endpoint name"));
        }
        Self::ensure_no_endpoints()?;
        let controller = fs::canonicalize(Path::new(RPMSG_CLASS).join(CONTROL))?;
        let channel = fs::canonicalize(FACTORY_CHANNEL)?;
        if controller != channel.join("rpmsg").join(CONTROL) {
            return Err(Error::protocol(
                "rpmsg controller is not the reviewed mailbox channel",
            ));
        }
        let control = open(&verified_node(&controller)?)?;

        let mut info = RpmsgEndpointInfo {
            src,
            dst,
            ..Default::default()
        };
        info.name[..name.len()].copy_from_slice(name.as_bytes());
        unsafe {
            ffi::cvt(ffi::ioctl(
                control.as_raw_fd(),
                RPMSG_CREATE_EPT_IOCTL,
                &mut info,
            ))?;
        }
        crate::log_info!("RPMSG_CREATE_RETURNED name={name}");
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(path) = find_endpoint(&controller, &info)? {
                match verified_node(&path) {
                    Ok(node) => {
                        // The backend can be touched by open itself. Once attempted,
                        // never retry even if it returns an error.
                        let endpoint = open(&node)?;
                        crate::log_info!("RPMSG_OPEN_RETURNED node={}", path.display());
                        return Ok(Self {
                            endpoint,
                            _control: control,
                            name: name.into(),
                        });
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            if Instant::now() >= deadline {
                return Err(Error::timeout(
                    "new rpmsg node did not appear; driver may retain it",
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn fd(&self) -> RawFd {
        self.endpoint.as_raw_fd()
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn created(&self) -> bool {
        true
    }

    pub fn send(&self, value: u32) -> Result<()> {
        let data = value.to_le_bytes();
        let start = Instant::now();
        loop {
            match (&self.endpoint).write(&data) {
                Ok(4) => return Ok(()),
                Ok(_) => return Err(Error::protocol("short rpmsg datagram write")),
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        || error.kind() == io::ErrorKind::Interrupted =>
                {
                    if start.elapsed() >= Duration::from_millis(25) {
                        return Err(Error::timeout("rpmsg doorbell not writable"));
                    }
                    self.poll(POLLOUT, 1)?;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub fn try_recv(&self) -> Result<Option<u32>> {
        self.recv_timeout(0)
    }

    pub fn recv_timeout(&self, timeout_ms: i32) -> Result<Option<u32>> {
        if !self.poll(POLLIN, timeout_ms.max(0))? {
            return Ok(None);
        }
        // An extra byte detects an oversized packet even if the driver truncates.
        let mut data = [0; 5];
        match (&self.endpoint).read(&mut data) {
            Ok(4) => Ok(Some(u32::from_le_bytes(data[..4].try_into().unwrap()))),
            Ok(_) => Err(Error::protocol(
                "rpmsg doorbell datagram must have four bytes",
            )),
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    || error.kind() == io::ErrorKind::Interrupted =>
            {
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }

    fn poll(&self, events: i16, timeout_ms: i32) -> Result<bool> {
        let mut fd = PollFd {
            fd: self.fd(),
            events,
            revents: 0,
        };
        if unsafe { ffi::poll(&mut fd, 1, timeout_ms) } < 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::Interrupted {
                Ok(false)
            } else {
                Err(error.into())
            };
        }
        if fd.revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
            return Err(Error::protocol("rpmsg descriptor closed or failed"));
        }
        Ok(fd.revents & events != 0)
    }
}

fn verified_node(sysfs: &Path) -> io::Result<PathBuf> {
    let node = Path::new("/dev").join(sysfs.file_name().unwrap_or_default());
    let metadata = fs::symlink_metadata(&node)?;
    let expected = fs::read_to_string(sysfs.join("dev"))?;
    let (major, minor) = device_numbers(metadata.rdev());
    if !metadata.file_type().is_char_device() || expected.trim() != format!("{major}:{minor}") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "RPMsg device identity mismatch",
        ));
    }
    Ok(node)
}

fn open(node: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(O_NONBLOCK | O_NOFOLLOW)
        .open(node)
}

fn device_numbers(raw: u64) -> (u64, u64) {
    let major = ((raw >> 8) & 0xfff) | ((raw >> 32) & 0xffff_f000);
    let minor = (raw & 0xff) | ((raw >> 12) & 0xffff_ff00);
    (major, minor)
}

fn endpoint_attributes_match(path: &Path, info: &RpmsgEndpointInfo) -> io::Result<bool> {
    let name = fs::read(path.join("name"))?;
    let name_end = name
        .iter()
        .position(|&b| b == b'\n' || b == 0)
        .unwrap_or(name.len());
    let info_end = info
        .name
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(info.name.len());
    let src = fs::read_to_string(path.join("src"))?;
    let dst = fs::read_to_string(path.join("dst"))?;
    Ok(name[..name_end] == info.name[..info_end]
        && parse_address(&src) == Some(info.src)
        && parse_address(&dst) == Some(info.dst))
}

fn parse_address(value: &str) -> Option<u32> {
    let value = value.trim();
    value
        .parse()
        .ok()
        .or_else(|| value.parse::<i32>().ok().map(|n| n as u32))
}

fn find_endpoint(controller: &Path, info: &RpmsgEndpointInfo) -> Result<Option<PathBuf>> {
    let mut device = None;
    let mut seen = false;
    for entry in fs::read_dir(RPMSG_CLASS)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let file_name = file_name.to_string_lossy();
        if !is_endpoint_class(&file_name) {
            continue;
        }
        let path = fs::canonicalize(entry.path())?;
        if path.parent() != Some(controller) || seen {
            return Err(Error::busy(
                "unexpected RPMsg endpoint owner or extra endpoint",
            ));
        }
        seen = true;
        match endpoint_attributes_match(&path, info) {
            Ok(true) => device = Some(path),
            Ok(false) => return Err(Error::protocol("unexpected RPMsg endpoint tuple")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(device)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_endpoint_identity_parses_kernel_abi() {
        assert_eq!(parse_address("3\n"), Some(3));
        assert_eq!(parse_address("-1\n"), Some(u32::MAX));
        assert_eq!(parse_address("4294967295\n"), Some(u32::MAX));
        assert_eq!(parse_address("msgbox_demo"), None);
        assert_eq!(device_numbers(0xfd01), (253, 1));
        assert_eq!(device_numbers(0x10_fd01), (253, 0x101));
    }
}

fn is_endpoint_class(name: &str) -> bool {
    name.strip_prefix("rpmsg")
        .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_digit()))
}
