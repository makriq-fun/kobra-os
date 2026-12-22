//! Klipper serial-protocol helpers.
//!
//! The DSP speaks the stock Klipper MCU protocol:
//! `[len][seq][payload][crc_hi][crc_lo][0x7e]`, CRC16-CCITT, 5..64 bytes.
//! Nothing here is specific to the vendor; the same code is used by the
//! diagnostic client and by the frame monitor in the bridge.

use std::collections::VecDeque;

use crate::error::{Error, Result};
use crate::ffi::RawFd;

pub const MESSAGE_MIN: usize = 5;
pub const MESSAGE_MAX: usize = 64;
pub const MESSAGE_SYNC: u8 = 0x7e;
pub const MESSAGE_DEST: u8 = 0x10;
pub const MESSAGE_SEQ_MASK: u8 = 0x0f;
pub const MESSAGE_TRAILER_CRC: usize = 3;
pub const MESSAGE_TRAILER_SIZE: usize = 3;

pub fn crc16_ccitt(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xffff;
    for &byte in data {
        let mut data = byte as u16;
        data ^= crc & 0xff;
        data ^= (data & 0x0f) << 4;
        crc = ((data << 8) | (crc >> 8)) ^ (data >> 4) ^ (data << 3);
    }
    crc
}

pub fn encode_frame(seq: u8, payload: &[u8]) -> Vec<u8> {
    let len = MESSAGE_MIN + payload.len();
    debug_assert!(len <= MESSAGE_MAX);
    let mut out = Vec::with_capacity(len);
    out.push(len as u8);
    out.push((seq & MESSAGE_SEQ_MASK) | MESSAGE_DEST);
    out.extend_from_slice(payload);
    let crc = crc16_ccitt(&out);
    out.push((crc >> 8) as u8);
    out.push((crc & 0xff) as u8);
    out.push(MESSAGE_SYNC);
    out
}

/// Check a candidate frame exactly as Klipper's `MessageParser.check_packet`.
pub fn check_frame(buf: &[u8]) -> isize {
    if buf.len() < MESSAGE_MIN {
        return 0;
    }
    let len = buf[0] as usize;
    if !(MESSAGE_MIN..=MESSAGE_MAX).contains(&len) {
        return -1;
    }
    if (buf[1] & !MESSAGE_SEQ_MASK) != MESSAGE_DEST {
        return -1;
    }
    if buf.len() < len {
        return 0;
    }
    if buf[len - 1] != MESSAGE_SYNC {
        return -1;
    }
    let got = u16::from_be_bytes([buf[len - 3], buf[len - 2]]);
    if crc16_ccitt(&buf[..len - MESSAGE_TRAILER_SIZE]) != got {
        return -1;
    }
    len as isize
}

/// If `buf` begins with a complete valid Klipper frame, return the largest byte
/// prefix `<= max_len` consisting solely of complete Klipper frames (possibly
/// `0` if even the first frame exceeds `max_len`). Returns `None` if `buf` does
/// not start with a complete valid Klipper frame.
pub fn framed_prefix_len(buf: &[u8], max_len: usize) -> Option<usize> {
    let first = check_frame(buf);
    if first <= 0 {
        return None;
    }
    let mut pos = 0usize;
    while pos < buf.len() {
        let n = check_frame(&buf[pos..]);
        if n <= 0 {
            break;
        }
        let next = pos + n as usize;
        if next > max_len {
            break;
        }
        pos = next;
    }
    Some(pos)
}

#[derive(Default)]
pub struct FrameParser {
    buf: Vec<u8>,
}

impl FrameParser {
    pub fn new() -> Self {
        Self {
            buf: Vec::with_capacity(256),
        }
    }

    pub fn feed(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        let mut consumed = 0;
        while consumed < self.buf.len() {
            let tail = &self.buf[consumed..];
            // Reject invalid headers before waiting for a full candidate.
            if !(MESSAGE_MIN..=MESSAGE_MAX).contains(&(tail[0] as usize)) {
                consumed += 1;
                continue;
            }
            if tail.len() >= 2 && tail[1] & !MESSAGE_SEQ_MASK != MESSAGE_DEST {
                consumed += 1;
                continue;
            }
            match check_frame(tail) {
                0 => break,
                -1 => consumed += 1,
                n => {
                    let len = n as usize;
                    out.push(tail[..len].to_vec());
                    consumed += len;
                }
            }
        }
        self.buf.drain(..consumed);
        out
    }

    pub fn buffered(&self) -> usize {
        self.buf.len()
    }
}

pub fn encode_uint(value: u32, out: &mut Vec<u8>) {
    // Klipper's encoder avoids emitting a single byte in the signed range
    // 0x60..0x7f, so the exact thresholds matter for values such as
    // identify offsets above 95.
    if value >= 0x0c00_0000 {
        out.push(((value >> 28) & 0x7f) as u8 | 0x80);
    }
    if value >= 0x0018_0000 {
        out.push(((value >> 21) & 0x7f) as u8 | 0x80);
    }
    if value >= 0x0000_3000 {
        out.push(((value >> 14) & 0x7f) as u8 | 0x80);
    }
    if value >= 0x0000_0060 {
        out.push(((value >> 7) & 0x7f) as u8 | 0x80);
    }
    out.push((value & 0x7f) as u8);
}

pub fn decode_uint(data: &[u8], pos: &mut usize) -> Result<u32> {
    let first = *data
        .get(*pos)
        .ok_or_else(|| Error::protocol("truncated varint"))?;
    let mut value = u32::from(first & 0x7f);
    if first & 0x60 == 0x60 {
        value |= !0x7f;
    }
    for count in 0..5 {
        let c = *data
            .get(*pos)
            .ok_or_else(|| Error::protocol("truncated varint"))?;
        *pos += 1;
        if count != 0 {
            value = (value << 7) | u32::from(c & 0x7f);
        }
        if c & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(Error::protocol("varint too long"))
}

pub fn decode_byte(data: &[u8], pos: &mut usize) -> Result<u8> {
    u8::try_from(decode_uint(data, pos)?).map_err(|_| Error::protocol("byte out of range"))
}

pub fn decode_short(data: &[u8], pos: &mut usize) -> Result<u16> {
    u16::try_from(decode_uint(data, pos)?).map_err(|_| Error::protocol("short out of range"))
}

pub fn decode_string(data: &[u8], pos: &mut usize) -> Result<Vec<u8>> {
    if *pos >= data.len() {
        return Err(Error::protocol("truncated string length"));
    }
    let len = data[*pos] as usize;
    *pos += 1;
    if *pos + len > data.len() {
        return Err(Error::protocol("truncated string"));
    }
    let s = data[*pos..*pos + len].to_vec();
    *pos += len;
    Ok(s)
}

/// Find a command or response id in a parsed Klipper JSON dictionary.
pub fn lookup_id_in_value(value: &serde_json::Value, name: &str) -> Option<u8> {
    ["commands", "responses"].iter().find_map(|section| {
        value[section].as_object()?.iter().find_map(|(format, id)| {
            if format.split_whitespace().next()? != name {
                return None;
            }
            u8::try_from(id.as_u64()?).ok().filter(|id| *id < 128)
        })
    })
}

/// Find a command or response id in a raw Klipper JSON dictionary string.
pub fn lookup_id(dictionary: &str, name: &str) -> Option<u8> {
    let value: serde_json::Value = serde_json::from_str(dictionary).ok()?;
    lookup_id_in_value(&value, name)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LinkStats {
    pub bytes_to_dsp: u64,
    pub bytes_from_dsp: u64,
    pub frames_to_dsp: u64,
    pub frames_from_dsp: u64,
    pub crc_errors: u64,
    pub doorbells: u64,
}

pub trait Link {
    fn send(&mut self, data: &[u8]) -> Result<usize>;
    fn recv(&mut self, out: &mut [u8]) -> Result<usize>;
    fn wait_event(&mut self, timeout_ms: i32) -> Result<bool>;
    fn fd(&self) -> Option<RawFd> {
        None
    }
    fn stats(&self) -> LinkStats {
        LinkStats::default()
    }
    /// Optional liveness check for a real DSP transport.
    fn check_health(&mut self) -> Result<()> {
        Ok(())
    }
    /// True when the DSP bootstrap page indicates a cold reboot (`0xa5a5a5a5`).
    fn bootstrap_is_cold(&self) -> bool {
        false
    }
    /// Re-establish shared ring pointers after a host-requested DSP `reset`.
    fn rehandshake_after_reset(&mut self) -> Result<()> {
        Err(Error::unsupported("link does not support DSP reset re-handshake"))
    }
}

pub struct KlipperClient<L: Link> {
    link: L,
    seq: u8,
    pending_trailing_ack: Option<u8>,
    frame_buf: VecDeque<Vec<u8>>,
    parser: FrameParser,
    dictionary: String,
    dictionary_json: Option<serde_json::Value>,
}

pub struct Uptime {
    pub high: u32,
    pub clock: u32,
}

pub const RESP_IDENTIFY: u8 = 0;
pub const RESP_UPTIME: u8 = 70;
pub const RESP_CLOCK: u8 = 71;
pub const RESP_CONFIG: u8 = 72;

impl<L: Link> KlipperClient<L> {
    pub fn new(link: L) -> Self {
        Self {
            link,
            seq: 0,
            pending_trailing_ack: None,
            frame_buf: VecDeque::new(),
            parser: FrameParser::new(),
            dictionary: String::new(),
            dictionary_json: None,
        }
    }

    pub fn link(&self) -> &L {
        &self.link
    }
    pub fn link_mut(&mut self) -> &mut L {
        &mut self.link
    }
    pub fn dictionary(&self) -> &str {
        &self.dictionary
    }

    fn send_frame(&mut self, frame: &[u8], deadline: u64) -> Result<()> {
        let mut off = 0;
        while off < frame.len() {
            if crate::time::now_ms() >= deadline {
                return Err(Error::timeout("link stalled while sending"));
            }
            let n = self.link.send(&frame[off..])?;
            if n == 0 {
                self.link.wait_event(2)?;
            }
            off += n;
        }
        Ok(())
    }

    fn pump(&mut self) -> Result<usize> {
        let mut buf = [0u8; 256];
        let n = self.link.recv(&mut buf)?;
        if n == 0 {
            return Ok(0);
        }
        for frame in self.parser.feed(&buf[..n]) {
            self.frame_buf.push_back(frame);
        }
        Ok(n)
    }

    /// Wait for the next complete frame (any message).
    pub fn next_frame(&mut self, timeout_ms: i32) -> Result<Option<Vec<u8>>> {
        let deadline = crate::time::now_ms() + timeout_ms.max(0) as u64;
        loop {
            if let Some(f) = self.frame_buf.pop_front() {
                return Ok(Some(f));
            }
            self.pump()?;
            if !self.frame_buf.is_empty() {
                continue;
            }
            if crate::time::now_ms() >= deadline {
                return Ok(None);
            }
            let _ = self.link.wait_event(2)?;
        }
    }

    /// Wait for a response with `response_id`, discarding unrelated frames.
    pub fn request(&mut self, payload: &[u8], response_id: u8, timeout_ms: i32) -> Result<Vec<u8>> {
        self.exchange(payload, Some(response_id), timeout_ms)
    }

    fn exchange(
        &mut self,
        payload: &[u8],
        response_id: Option<u8>,
        timeout_ms: i32,
    ) -> Result<Vec<u8>> {
        if payload.len() > MESSAGE_MAX - MESSAGE_MIN {
            return Err(Error::invalid("Klipper payload exceeds 59 bytes"));
        }
        let deadline = crate::time::now_ms() + timeout_ms.max(0) as u64;
        let next = (self.seq + 1) & MESSAGE_SEQ_MASK;
        let frame = encode_frame(self.seq, payload);
        let mut acknowledged = false;
        let mut attempts = 0u32;
        let mut last_replies: Vec<Vec<u8>> = Vec::new();
        while crate::time::now_ms() < deadline {
            if !acknowledged {
                attempts += 1;
                self.send_frame(&frame, deadline)?;
            }
            let until = if acknowledged {
                deadline
            } else {
                deadline.min(crate::time::now_ms() + 100)
            };
            while crate::time::now_ms() < until {
                let remain = until.saturating_sub(crate::time::now_ms()) as i32;
                let Some(reply) = self.next_frame(remain)? else {
                    break;
                };
                if last_replies.len() >= 8 {
                    last_replies.remove(0);
                }
                last_replies.push(reply.clone());
                let seq = reply[1] & MESSAGE_SEQ_MASK;
                if !acknowledged && reply.len() == MESSAGE_MIN && seq == self.seq {
                    if self.pending_trailing_ack == Some(self.seq) {
                        // Consume the trailing 5-byte ACK sent by Klipper MCU after
                        // the previous command's response frame (`FUN_3200cb28`).
                        self.pending_trailing_ack = None;
                        continue;
                    }
                    break; // NAK: receiver still expects this sequence.
                }
                if !acknowledged && reply.len() == MESSAGE_MIN && seq != next {
                    // Resynchronize sequence if the MCU expects a different seq on NAK.
                    crate::log_info!(
                        "klipper: resync seq {} -> {} after NAK {:02x?}",
                        self.seq,
                        seq,
                        reply
                    );
                    self.seq = seq;
                    self.pending_trailing_ack = None;
                    return self.exchange(payload, response_id, timeout_ms);
                }
                if seq != next {
                    continue;
                }
                if !acknowledged {
                    self.seq = next;
                    acknowledged = true;
                }
                if response_id.is_none()
                    || (reply.len() > MESSAGE_MIN && Some(reply[2]) == response_id)
                {
                    // If we returned on a data response before seeing the 5-byte ACK
                    // for `next`, remember to ignore that trailing ACK on the next call.
                    self.pending_trailing_ack = if reply.len() > MESSAGE_MIN {
                        Some(next)
                    } else {
                        None
                    };
                    return Ok(reply);
                }
                if reply.len() == MESSAGE_MIN {
                    self.pending_trailing_ack = None;
                }
            }
        }
        crate::log_warn!(
            "klipper: timeout payload={:02x?} seq={} next={} ack={} attempts={} last_replies={:02x?}",
            payload,
            self.seq,
            next,
            acknowledged,
            attempts,
            last_replies
        );
        Err(Error::timeout(format!(
            "no Klipper response for {:?}",
            payload.first()
        )))
    }

    pub fn raw_send(&mut self, payload: &[u8]) -> Result<()> {
        self.exchange(payload, None, 1000).map(|_| ())
    }

    pub fn identify(&mut self, timeout_ms: i32) -> Result<()> {
        self.identify_bounded(timeout_ms, 30_000)
    }

    pub(crate) fn identify_bounded(&mut self, timeout_ms: i32, budget_ms: u64) -> Result<()> {
        let deadline = crate::time::now_ms().saturating_add(budget_ms);
        let mut dictionary = Vec::new();
        let mut offset = 0usize;
        loop {
            let mut payload = vec![1]; // Klipper's bootstrap ID is fixed.
            encode_uint(offset as u32, &mut payload);
            payload.push(40);
            let remaining = deadline.saturating_sub(crate::time::now_ms());
            if remaining == 0 {
                return Err(Error::timeout("identify exceeded the total deadline"));
            }
            let frame = self.request(
                &payload,
                RESP_IDENTIFY,
                remaining.min(timeout_ms.max(0) as u64) as i32,
            )?;
            let frame = &frame[..frame.len() - MESSAGE_TRAILER_SIZE];
            let mut pos = 3;
            let got_off = decode_uint(&frame, &mut pos)? as usize;
            if got_off != offset {
                return Err(Error::protocol(format!(
                    "identify offset mismatch: got {} want {}",
                    got_off, offset
                )));
            }
            let data = decode_string(&frame, &mut pos)?;
            if data.len() > 40 || pos != frame.len() {
                return Err(Error::protocol("malformed identify response"));
            }
            if data.is_empty() {
                break;
            }
            dictionary.extend_from_slice(&data);
            offset += data.len();
            if offset > 64 * 1024 {
                return Err(Error::protocol("identify dictionary too large"));
            }
        }
        let json =
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&dictionary, 1024 * 1024)
                .map_err(|_| Error::protocol("invalid or oversized zlib identify dictionary"))?;
        let dictionary =
            String::from_utf8(json).map_err(|_| Error::protocol("non-UTF-8 dictionary"))?;
        let value: serde_json::Value = serde_json::from_str(&dictionary)
            .map_err(|_| Error::protocol("invalid dictionary JSON"))?;
        if !value["commands"].is_object() || !value["responses"].is_object() {
            return Err(Error::protocol("missing Klipper command/response table"));
        }
        self.dictionary = dictionary;
        self.dictionary_json = Some(value);
        crate::log_info!(
            "klipper: dictionary {} compressed bytes, {} JSON bytes, version={}",
            offset,
            self.dictionary.len(),
            self.dictionary_json
                .as_ref()
                .and_then(|v| v["version"].as_str())
                .unwrap_or("?")
        );
        Ok(())
    }

    fn id(&self, name: &str) -> Result<u8> {
        let value = self
            .dictionary_json
            .as_ref()
            .ok_or_else(|| Error::protocol("identify must run before command lookup"))?;
        lookup_id_in_value(value, name)
            .ok_or_else(|| Error::protocol(format!("Klipper dictionary lacks {name}")))
    }

    pub fn get_uptime(&mut self, timeout_ms: i32) -> Result<Uptime> {
        let id = self.id("get_uptime")?;
        let frame = self.request(&[id], self.id("uptime")?, timeout_ms)?;
        let frame = &frame[..frame.len() - MESSAGE_TRAILER_SIZE];
        let mut pos = 3; // skip len,seq,id
        let high = decode_uint(&frame, &mut pos)?;
        let clock = decode_uint(&frame, &mut pos)?;
        Ok(Uptime { high, clock })
    }

    pub fn get_clock(&mut self, timeout_ms: i32) -> Result<u32> {
        let id = self.id("get_clock")?;
        let frame = self.request(&[id], self.id("clock")?, timeout_ms)?;
        let frame = &frame[..frame.len() - MESSAGE_TRAILER_SIZE];
        let mut pos = 3;
        decode_uint(&frame, &mut pos)
    }

    pub fn get_config(&mut self, timeout_ms: i32) -> Result<ConfigInfo> {
        let id = self.id("get_config")?;
        let frame = self.request(&[id], self.id("config")?, timeout_ms)?;
        let frame = &frame[..frame.len() - MESSAGE_TRAILER_SIZE];
        let mut pos = 3;
        let is_config = decode_byte(&frame, &mut pos)?;
        let crc = decode_uint(&frame, &mut pos)?;
        let move_count = decode_short(&frame, &mut pos)?;
        let is_shutdown = decode_byte(&frame, &mut pos)?;
        Ok(ConfigInfo {
            is_config,
            crc,
            move_count,
            is_shutdown,
        })
    }

    pub fn reset(&mut self) -> Result<()> {
        let id = self.id("reset")?;
        // A reset can complete before the MCU sends an ACK. Do not retry it.
        self.send_frame(&encode_frame(self.seq, &[id]), crate::time::now_ms() + 1000)
    }

    pub fn finalize_config(&mut self, crc: u32, timeout_ms: i32) -> Result<ConfigInfo> {
        let alloc = self.id("allocate_oids")?;
        self.raw_send(&[alloc, 0])?;
        let fin = self.id("finalize_config")?;
        let mut payload = vec![fin];
        encode_uint(crc, &mut payload);
        self.raw_send(&payload)?;
        // The firmware emits `starting` asynchronously; poll config.
        std::thread::sleep(std::time::Duration::from_millis(50));
        self.get_config(timeout_ms)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ConfigInfo {
    pub is_config: u8,
    pub crc: u32,
    pub move_count: u16,
    pub is_shutdown: u8,
}

pub fn dictionary_version(dictionary: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(dictionary).ok()?;
    val["version"].as_str().map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_klipper_reference() {
        // Generated with Klipper 28f60f7e msgproto.MessageParser.encode().
        assert_eq!(
            encode_frame(1, &[1, 0, 40]),
            vec![0x08, 0x11, 0x01, 0x00, 0x28, 0x42, 0x24, 0x7e]
        );
        assert_eq!(
            encode_frame(3, &[40]),
            vec![0x06, 0x13, 0x28, 0xfd, 0x59, 0x7e]
        );
        assert_eq!(
            encode_frame(7, &[12]),
            vec![0x06, 0x17, 0x0c, 0xfd, 0x1f, 0x7e]
        );
        let frame = encode_frame(1, &[1, 0, 40]);
        assert!(check_frame(&frame) == frame.len() as isize);
    }

    #[test]
    fn parser_resynchronizes_after_garbage() {
        let mut p = FrameParser::new();
        let good = encode_frame(3, &[40]);
        let mut stream = vec![0x00, 0xff, 0x7e];
        stream.extend_from_slice(&good);
        let frames = p.feed(&stream);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0], good);
    }

    #[test]
    fn varint_roundtrip() {
        for v in [0u32, 1, 0x5f, 0x60, 0x7f, 0x80, 0x3fff, 0x4000, 0xffff_ffff] {
            let mut out = Vec::new();
            encode_uint(v, &mut out);
            let mut pos = 0;
            assert_eq!(decode_uint(&out, &mut pos).unwrap(), v);
            assert_eq!(pos, out.len());
        }
        let mut out = Vec::new();
        encode_uint(0x60, &mut out);
        assert_eq!(out, vec![0x80, 0x60]);
        out.clear();
        encode_uint(120, &mut out);
        assert_eq!(out, vec![0x80, 0x78]);
    }

    #[test]
    fn lookup_finds_command() {
        let d = r#"{"commands": {"get_uptime": 12, "identify offset=%u count=%c": 1}}"#;
        assert_eq!(lookup_id(d, "get_uptime"), Some(12));
        assert_eq!(lookup_id(d, "identify"), Some(1));
        assert_eq!(lookup_id(d, "missing"), None);
    }

    #[test]
    fn trailing_ack_after_response_does_not_trigger_retransmit_storm() {
        // Models the physical DSP's FUN_3200cb34 behavior: every valid command
        // emits its response frame followed by a 5-byte ACK with the same next seq.
        struct TrailingAckLink {
            parser: FrameParser,
            out: VecDeque<u8>,
            sent_frames: usize,
            expected_seq: u8,
            dict: Vec<u8>,
        }
        impl Link for TrailingAckLink {
            fn send(&mut self, data: &[u8]) -> Result<usize> {
                for f in self.parser.feed(data) {
                    self.sent_frames += 1;
                    let seq = f[1] & MESSAGE_SEQ_MASK;
                    if seq != self.expected_seq {
                        self.out.extend(encode_frame(self.expected_seq, &[]));
                        continue;
                    }
                    self.expected_seq = (self.expected_seq + 1) & MESSAGE_SEQ_MASK;
                    let payload = &f[2..f.len() - MESSAGE_TRAILER_SIZE];
                    assert_eq!(payload[0], 1);
                    let mut pos = 1;
                    let off = decode_uint(payload, &mut pos).unwrap() as usize;
                    let cnt = payload[pos] as usize;
                    let end = (off + cnt).min(self.dict.len());
                    let chunk = &self.dict[off..end];
                    let mut body = vec![RESP_IDENTIFY];
                    encode_uint(off as u32, &mut body);
                    body.push(chunk.len() as u8);
                    body.extend_from_slice(chunk);
                    // Data response followed immediately by a trailing 5-byte ACK.
                    self.out.extend(encode_frame(self.expected_seq, &body));
                    self.out.extend(encode_frame(self.expected_seq, &[]));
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
        }
        let json = format!(
            r#"{{"version":"test","commands":{{"identify offset=%u count=%c":1,"padding":"{}"}},"responses":{{"identify_response offset=%u data=%.*s":0}}}}"#,
            "x".repeat(600)
        );
        let dict = miniz_oxide::deflate::compress_to_vec_zlib(json.as_bytes(), 0);
        let expected_chunks = (dict.len() + 39) / 40 + 1;
        let link = TrailingAckLink {
            parser: FrameParser::new(),
            out: VecDeque::new(),
            sent_frames: 0,
            expected_seq: 0,
            dict,
        };
        let mut client = KlipperClient::new(link);
        client.identify_bounded(250, 5000).unwrap();
        assert_eq!(client.dictionary(), json);
        assert_eq!(client.link().sent_frames, expected_chunks);
    }

    #[test]
    fn framed_prefix_len_respects_frame_boundaries_and_interior_sync() {
        let f1 = encode_frame(1, &[40]);
        let f2 = encode_frame(2, &[17, MESSAGE_SYNC, 0x22, MESSAGE_SYNC, 0x33]);
        let mut combined = Vec::new();
        combined.extend_from_slice(&f1);
        combined.extend_from_slice(&f2);

        // Full buffer returns both frames.
        assert_eq!(framed_prefix_len(&combined, combined.len()), Some(combined.len()));
        // Clamping mid-second-frame (even past interior 0x7e bytes) returns only f1.
        assert_eq!(framed_prefix_len(&combined, f1.len() + 4), Some(f1.len()));
        // Clamping smaller than f1 returns Some(0), never a partial frame.
        assert_eq!(framed_prefix_len(&combined, f1.len() - 1), Some(0));
        // Partial leading frame returns None.
        assert_eq!(framed_prefix_len(&f2[..4], 64), None);
        // Leading non-frame sync byte returns None.
        let mut with_sync = vec![MESSAGE_SYNC];
        with_sync.extend_from_slice(&f1);
        assert_eq!(framed_prefix_len(&with_sync, with_sync.len()), None);
    }
}
