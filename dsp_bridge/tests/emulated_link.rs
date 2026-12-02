use std::collections::VecDeque;

use dsp_bridge::klipper::{
    decode_uint, encode_frame, encode_uint, FrameParser, KlipperClient, Link, LinkStats,
    RESP_CLOCK, RESP_CONFIG, RESP_IDENTIFY, RESP_UPTIME,
};

const DICTIONARY: &str = r#"{
  "version": "emulated",
  "commands": {
    "identify offset=%u count=%c": 1,
    "get_uptime": 12,
    "get_clock": 40,
    "get_config": 59,
    "reset": 34,
    "allocate_oids count=%c": 18,
    "finalize_config crc=%u": 2
  },
  "responses": {
    "identify_response offset=%u data=%.*s": 0,
    "uptime high=%u clock=%u": 70,
    "clock clock=%u": 71,
    "config is_config=%c crc=%u move_count=%hu is_shutdown=%c": 72
  }
}"#;

#[derive(Default)]
struct MockDsp {
    parser: FrameParser,
    out: VecDeque<u8>,
    dictionary: Vec<u8>,
    configured: bool,
}

impl MockDsp {
    fn new() -> Self {
        Self {
            dictionary: miniz_oxide::deflate::compress_to_vec_zlib(DICTIONARY.as_bytes(), 6),
            ..Default::default()
        }
    }

    fn respond(&mut self, seq: u8, payload: &[u8]) {
        if payload.is_empty() {
            return;
        }
        let id = payload[0];
        let body = match id {
            1 => {
                let mut pos = 1;
                let offset = decode_uint(payload, &mut pos).unwrap() as usize;
                let count = payload[pos] as usize;
                let end = (offset + count).min(self.dictionary.len());
                let chunk = self.dictionary[offset..end].to_vec();
                let mut out = vec![RESP_IDENTIFY];
                encode_uint(offset as u32, &mut out);
                out.push(chunk.len() as u8);
                out.extend(chunk);
                out
            }
            12 => {
                let mut out = vec![RESP_UPTIME];
                encode_uint(0x1234, &mut out);
                encode_uint(0x5678, &mut out);
                out
            }
            40 => {
                let mut out = vec![RESP_CLOCK];
                encode_uint(0x9abc, &mut out);
                out
            }
            59 => {
                let mut out = vec![RESP_CONFIG, 1];
                encode_uint(0xdead_beef, &mut out);
                encode_uint(0x1f4, &mut out);
                out.push(0);
                out
            }
            2 => {
                self.configured = true;
                return;
            }
            _ => return,
        };
        let frame = encode_frame((seq + 1) & 0x0f, &body);
        self.out.extend(frame);
    }
}

impl Link for MockDsp {
    fn send(&mut self, data: &[u8]) -> dsp_bridge::error::Result<usize> {
        let frames = self.parser.feed(data);
        for f in frames {
            if f.len() > 3 {
                let seq = f[1];
                let payload = f[2..f.len() - 3].to_vec();
                self.respond(seq, &payload);
            }
        }
        Ok(data.len())
    }

    fn recv(&mut self, out: &mut [u8]) -> dsp_bridge::error::Result<usize> {
        let n = out.len().min(self.out.len());
        for slot in out.iter_mut().take(n) {
            *slot = self.out.pop_front().unwrap();
        }
        Ok(n)
    }

    fn wait_event(&mut self, _timeout_ms: i32) -> dsp_bridge::error::Result<bool> {
        Ok(!self.out.is_empty())
    }

    fn stats(&self) -> LinkStats {
        LinkStats::default()
    }
}

#[test]
fn identify_and_query_responses() {
    let mut client = KlipperClient::new(MockDsp::new());
    client.identify(500).unwrap();
    assert!(client.dictionary().contains("\"get_uptime\""));
    let up = client.get_uptime(500).unwrap();
    assert_eq!(up.high, 0x1234);
    assert_eq!(up.clock, 0x5678);
    assert_eq!(client.get_clock(500).unwrap(), 0x9abc);
    let cfg = client.get_config(500).unwrap();
    assert_eq!(cfg.is_config, 1);
    assert_eq!(cfg.move_count, 500);
    assert_eq!(cfg.is_shutdown, 0);
}
