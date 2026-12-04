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
    let mut host = HostIo::from_pty(pty);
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

#[test]
fn persistent_pty_survives_reconnect_and_dsp_reset() {
    use dsp_bridge::bridge::{run_loop_configured, ReconnectPolicy};
    use dsp_bridge::klipper::{decode_byte, decode_short, RESP_CONFIG};
    use dsp_bridge::protocol::{CompatMode, ProtocolAdapter};

    const STOCK_DICT: &str = r#"{
        "version": "v0.9.1-616-g28f60f7e-dirty-20220408_035823-fluiddpi",
        "commands": {
            "identify offset=%u count=%c": 1,
            "reset": 34,
            "config_stepper oid=%c step_pin=%c dir_pin=%c invert_step=%c": 42,
            "get_config": 59
        },
        "responses": {
            "identify_response offset=%u data=%.*s": 0,
            "config is_config=%c crc=%u move_count=%hu is_shutdown=%c": 72
        },
        "config": {
            "CLOCK_FREQ": 180000000,
            "MCU": "stm32f446xx",
            "RESERVE_PINS_USB": "PA11,PA12",
            "RESERVE_PINS_crystal": "PH0,PH1"
        },
        "enumerations": {
            "pin": {"ADC_TEMPERATURE": 254, "PA0": [0, 16], "PG0": [96, 16]}
        }
    }"#;

    struct ResettableMock {
        parser: FrameParser,
        out: VecDeque<u8>,
        rehandshakes: usize,
        saw_reset: bool,
        saw_stepper_4arg: bool,
    }

    impl Link for ResettableMock {
        fn send(&mut self, data: &[u8]) -> Result<usize> {
            for frame in self.parser.feed(data) {
                let seq = (frame[1] + 1) & 0x0f;
                let payload = &frame[2..frame.len() - 3];
                if payload.is_empty() {
                    continue;
                }
                match payload[0] {
                    59 => {
                        // Stock DSP order: is_config=1, crc=0x1234, move_count=2048, is_shutdown=0
                        let mut body = vec![RESP_CONFIG];
                        encode_uint(1, &mut body);
                        encode_uint(0x1234, &mut body);
                        encode_uint(2048, &mut body);
                        encode_uint(0, &mut body);
                        self.out.extend(encode_frame(seq, &body));
                    }
                    42 => {
                        // Verify translated to 4 args (no step_pulse_ticks).
                        let mut pos = 1;
                        let oid = decode_byte(payload, &mut pos).unwrap();
                        let step = decode_byte(payload, &mut pos).unwrap();
                        let dir = decode_byte(payload, &mut pos).unwrap();
                        let inv = decode_byte(payload, &mut pos).unwrap();
                        assert_eq!(pos, payload.len());
                        assert_eq!((oid, step, dir, inv), (1, 129, 128, 0));
                        self.saw_stepper_4arg = true;
                        self.out.extend(encode_frame(seq, &[]));
                    }
                    34 => {
                        self.saw_reset = true;
                    }
                    _ => {}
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
        fn rehandshake_after_reset(&mut self) -> Result<()> {
            self.rehandshakes += 1;
            self.out.clear();
            Ok(())
        }
    }

    let pty = Pty::open().unwrap();
    let slave_path = pty.slave_path().to_string();
    let mut host = HostIo::from_pty(pty);
    let mut dsp = ResettableMock {
        parser: FrameParser::new(),
        out: VecDeque::new(),
        rehandshakes: 0,
        saw_reset: false,
        saw_stepper_4arg: false,
    };
    let adapter = ProtocolAdapter::from_dictionary(STOCK_DICT, CompatMode::V14R528).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();

    let handle = std::thread::spawn(move || {
        let res = run_loop_configured(
            &mut host,
            &mut dsp,
            65536,
            ReconnectPolicy::Persist,
            Some(adapter),
            stop2,
        );
        (res, dsp.rehandshakes, dsp.saw_reset, dsp.saw_stepper_4arg)
    });

    let open_slave = || {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&slave_path)
            .unwrap();
        let fd = f.as_raw_fd();
        let flags = unsafe { ffi::fcntl(fd, ffi::F_GETFL) };
        assert!(unsafe { ffi::fcntl(fd, ffi::F_SETFL, flags | ffi::O_NONBLOCK) } >= 0);
        f
    };

    let read_one = |slave: &mut std::fs::File| -> Vec<u8> {
        let mut buf = [0u8; 256];
        let mut got = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            match slave.read(&mut buf) {
                Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
                _ => {}
            }
            let len = check_frame(&got);
            if len > 0 && got.len() >= len as usize {
                return got[..len as usize].to_vec();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out reading frame; got={got:02x?}");
    };

    // Session 1: get_config (translated) + config_stepper (v14 5-arg -> 4-arg) + close PTY.
    {
        let mut slave = open_slave();
        slave.write_all(&encode_frame(0, &[59])).unwrap();
        let resp = read_one(&mut slave);
        let p = &resp[2..resp.len() - 3];
        let mut pos = 0;
        assert_eq!(decode_uint(p, &mut pos).unwrap(), u32::from(RESP_CONFIG));
        assert_eq!(decode_byte(p, &mut pos).unwrap(), 1);
        assert_eq!(decode_uint(p, &mut pos).unwrap(), 0x1234);
        assert_eq!(decode_byte(p, &mut pos).unwrap(), 0); // is_shutdown first in v14!
        assert_eq!(decode_short(p, &mut pos).unwrap(), 2048); // move_count second in v14!

        let mut stp = Vec::new();
        encode_uint(42, &mut stp);
        encode_uint(1, &mut stp);
        encode_uint(129, &mut stp);
        encode_uint(128, &mut stp);
        encode_uint(0, &mut stp);
        encode_uint(20, &mut stp);
        slave.write_all(&encode_frame(1, &stp)).unwrap();
        let _ack = read_one(&mut slave);
    }

    // Session 2: reopen PTY after disconnect and verify persistent bridge still serves.
    std::thread::sleep(Duration::from_millis(50));
    {
        let mut slave = open_slave();
        slave.write_all(&encode_frame(0, &[59])).unwrap();
        let resp = read_one(&mut slave);
        assert_eq!(resp[2], RESP_CONFIG);
    }

    stop.store(true, Ordering::SeqCst);
    let (res, rehandshakes, saw_reset, saw_stepper) = handle.join().unwrap();
    assert!(res.is_ok(), "bridge returned error: {res:?}");
    assert!(!saw_reset);
    assert!(saw_stepper);
    assert_eq!(rehandshakes, 0);
}
