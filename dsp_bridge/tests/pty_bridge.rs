use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::unix::io::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dsp_bridge::bridge::run_loop_generic;
use dsp_bridge::error::Result;
use dsp_bridge::ffi;
use dsp_bridge::host::HostIo;
use dsp_bridge::klipper::{
    check_frame, decode_uint, encode_frame, encode_uint, FrameParser, Link, LinkStats,
    RESP_IDENTIFY,
};
use dsp_bridge::pty::Pty;

const DICTIONARY: &str = r#"{
  "version": "emulated",
  "commands": {"identify offset=%u count=%c": 1},
  "responses": {"identify_response offset=%u data=%.*s": 0}
}"#;

#[derive(Default)]
struct MockDsp {
    parser: FrameParser,
    out: VecDeque<u8>,
}

impl Link for MockDsp {
    fn send(&mut self, data: &[u8]) -> Result<usize> {
        for frame in self.parser.feed(data) {
            if frame.len() < 4 {
                continue;
            }
            let seq = frame[1];
            let payload = &frame[2..frame.len() - 3];
            if payload[0] == 1 {
                let mut pos = 1;
                let offset = decode_uint(payload, &mut pos).unwrap() as usize;
                let count = payload[pos] as usize;
                let bytes = DICTIONARY.as_bytes();
                let end = (offset + count).min(bytes.len());
                let chunk = &bytes[offset..end];
                let mut body = vec![RESP_IDENTIFY];
                encode_uint(offset as u32, &mut body);
                body.push(chunk.len() as u8);
                body.extend_from_slice(chunk);
                self.out.extend(encode_frame(seq & 0x0f, &body));
            }
        }
        Ok(data.len())
    }

    fn recv(&mut self, out: &mut [u8]) -> Result<usize> {
        let n = out.len().min(self.out.len());
        for slot in out.iter_mut().take(n) {
            *slot = self.out.pop_front().unwrap();
        }
        Ok(n)
    }

    fn wait_event(&mut self, _timeout_ms: i32) -> Result<bool> {
        Ok(!self.out.is_empty())
    }

    fn stats(&self) -> LinkStats {
        LinkStats::default()
    }
}

#[test]
fn pty_bridge_roundtrip() {
    let pty = Pty::open().unwrap();
    let slave_path = pty.slave_path().to_string();
    let mut host = HostIo::Pty(pty);
    let mut dsp = MockDsp::default();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();

    let handle = std::thread::spawn(move || {
        run_loop_generic(&mut host, &mut dsp, 65536, stop2)
    });

    let slave = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&slave_path)
        .unwrap();
    let fd = slave.as_raw_fd();
    let flags = unsafe { ffi::fcntl(fd, ffi::F_GETFL) };
    assert!(flags >= 0);
    assert!(unsafe { ffi::fcntl(fd, ffi::F_SETFL, flags | ffi::O_NONBLOCK) } >= 0);
    let mut slave = slave;

    let request = encode_frame(1, &[1, 0, 40]);
    slave.write_all(&request).unwrap();

    let mut buf = [0u8; 512];
    let mut collected = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match slave.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => collected.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => panic!("slave read: {e}"),
        }
        if !collected.is_empty() {
            let len = check_frame(&collected);
            if len > 0 && collected.len() >= len as usize {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!collected.is_empty(), "no response from bridge");
    let len = check_frame(&collected);
    assert!(len > 0, "bad response frame: {:02x?}", collected);
    assert_eq!(collected[2], RESP_IDENTIFY);
    stop.store(true, Ordering::SeqCst);
    let _ = handle.join().unwrap();
}
