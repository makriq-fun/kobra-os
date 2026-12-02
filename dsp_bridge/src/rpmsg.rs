//! Linux rpmsg endpoint used as the DSP doorbell.
//!
//! The factory DSP exposes an endpoint named `msgbox_demo`.  Doorbells are
//! exactly four bytes: two little-endian u16 indices packed into a u32.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::ffi::{
    self, PollFd, RawFd, O_NONBLOCK, POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT,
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

pub struct RpmsgEndpoint {
    endpoint: File,
    _control: File,
    name: String,
}

impl RpmsgEndpoint {
    pub(crate) fn ensure_no_endpoints() -> Result<()> {
        for item in fs::read_dir("/sys/class/rpmsg")? {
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
        let control = open("/dev/rpmsg_ctrl0")?;
        Self::ensure_no_endpoints()?;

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
            if let Some(path) = find_endpoint_dev(name)? {
                match open(&path) {
                    Ok(endpoint) => {
                        crate::log_info!("RPMSG_OPEN_RETURNED node={path}");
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

fn open(path: &str) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
}

fn find_endpoint_dev(name: &str) -> Result<Option<String>> {
    let mut device = None;
    for entry in fs::read_dir("/sys/class/rpmsg")? {
        let entry = entry?;
        let file_name = entry.file_name();
        let file_name = file_name.to_string_lossy();
        if !is_endpoint_class(&file_name) {
            continue;
        }
        let bytes = match fs::read(entry.path().join("name")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let end = bytes
            .iter()
            .position(|&b| b == 0 || b == b'\n')
            .unwrap_or(bytes.len());
        if &bytes[..end] == name.as_bytes() {
            if device.is_some() {
                return Err(Error::busy("ambiguous rpmsg endpoint name"));
            }
            device = Some(format!("/dev/{file_name}"));
        }
    }
    Ok(device)
}

fn is_endpoint_class(name: &str) -> bool {
    name.strip_prefix("rpmsg")
        .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_digit()))
}
