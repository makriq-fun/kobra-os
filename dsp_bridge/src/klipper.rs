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

#[derive(Default)]
pub struct FrameParser {
    buf: Vec<u8>,
}

impl FrameParser {
    pub fn new() -> Self {
        Self { buf: Vec::with_capacity(256) }
    }

    pub fn feed(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            if self.buf.len() < 2 {
                break;
            }
            let len = self.buf[0] as usize;
            if !(MESSAGE_MIN..=MESSAGE_MAX).contains(&len) {
                self.buf.remove(0);
                continue;
            }
            if self.buf.len() < len {
                break;
            }
            if check_frame(&self.buf[..len]) <= 0 {
                self.buf.remove(0);
                continue;
            }
            let frame: Vec<u8> = self.buf.drain(..len).collect();
            out.push(frame);
        }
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
    let mut value: u32 = 0;
    let mut count = 0;
    loop {
        if *pos >= data.len() {
            return Err(Error::protocol("truncated varint"));
        }
        let c = data[*pos];
        *pos += 1;
        value = (value << 7) | (c & 0x7f) as u32;
        count += 1;
        if c & 0x80 == 0 {
            break;
        }
        if count >= 5 {
            return Err(Error::protocol("varint too long"));
        }
    }
    Ok(value)
}

pub fn decode_byte(data: &[u8], pos: &mut usize) -> Result<u8> {
    Ok(decode_uint(data, pos)? as u8)
}

pub fn decode_short(data: &[u8], pos: &mut usize) -> Result<u16> {
    Ok(decode_uint(data, pos)? as u16)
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

/// Find a command or response id in the Klipper JSON dictionary.
pub fn lookup_id(dictionary: &str, name: &str) -> Option<u8> {
    let exact = format!("\"{name}\"");
    let prefix = format!("\"{name} ");
    let start = dictionary
        .find(&exact)
        .or_else(|| dictionary.find(&prefix))?;
    let rest = &dictionary[start..];
    let colon = rest.find(':')?;
    let mut digits = rest[colon + 1..].trim_start();
    if let Some(stripped) = digits.strip_prefix('-') {
        digits = stripped;
    }
    let n: u32 = digits
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()?;
    if n <= u8::MAX as u32 {
        Some(n as u8)
    } else {
        None
    }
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
}

pub struct KlipperClient<L: Link> {
    link: L,
    seq: u8,
    frame_buf: VecDeque<Vec<u8>>,
    parser: FrameParser,
    dictionary: String,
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
            seq: 1,
            frame_buf: VecDeque::new(),
            parser: FrameParser::new(),
            dictionary: String::new(),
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

    fn next_seq(&mut self) -> u8 {
        let s = self.seq;
        self.seq = (self.seq + 1) & MESSAGE_SEQ_MASK;
        if self.seq == 0 {
            self.seq = 1;
        }
        s
    }

    fn send_payload(&mut self, payload: &[u8]) -> Result<()> {
        let frame = encode_frame(self.next_seq(), payload);
        let mut off = 0;
        while off < frame.len() {
            let n = self.link.send(&frame[off..])?;
            if n == 0 {
                if !self.link.wait_event(10)? {
                    return Err(Error::timeout("link stalled while sending"));
                }
            } else {
                off += n;
            }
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
    pub fn request(
        &mut self,
        payload: &[u8],
        response_id: u8,
        timeout_ms: i32,
    ) -> Result<Vec<u8>> {
        self.send_payload(payload)?;
        let deadline = crate::time::now_ms() + timeout_ms.max(0) as u64;
        loop {
            let remain = deadline.saturating_sub(crate::time::now_ms()) as i32;
            if remain == 0 {
                return Err(Error::timeout(format!(
                    "no response id {} for {:?}",
                    response_id,
                    payload.first().copied()
                )));
            }
            if let Some(frame) = self.next_frame(remain)? {
                if frame.len() == MESSAGE_MIN {
                    // Plain ack/nak: not a data response.
                    continue;
                }
                if frame.len() > 2 && frame[2] == response_id {
                    return Ok(frame);
                }
                crate::log_debug!("klipper: ignoring frame id={}", frame.get(2).copied().unwrap_or(0));
            }
        }
    }

    pub fn raw_send(&mut self, payload: &[u8]) -> Result<()> {
        self.send_payload(payload)
    }

    pub fn identify(&mut self, timeout_ms: i32) -> Result<()> {
        let mut dictionary = Vec::new();
        let mut offset = 0usize;
        let cmd = lookup_id(
            "{\"identify offset=%u count=%c\": 1}",
            "identify",
        )
        .unwrap_or(1);
        loop {
            let mut payload = vec![cmd];
            encode_uint(offset as u32, &mut payload);
            payload.push(40);
            let frame = self.request(&payload, RESP_IDENTIFY, timeout_ms)?;
            // `frame` starts at length; payload begins at index 2.
            let mut pos = 2;
            let id = frame[pos];
            let _ = id;
            pos += 1;
            let got_off = decode_uint(&frame, &mut pos)? as usize;
            if got_off != offset {
                return Err(Error::protocol(format!(
                    "identify offset mismatch: got {} want {}",
                    got_off, offset
                )));
            }
            let data = decode_string(&frame, &mut pos)?;
            if data.is_empty() {
                break;
            }
            dictionary.extend_from_slice(&data);
            offset += data.len();
            if offset > 64 * 1024 {
                return Err(Error::protocol("identify dictionary too large"));
            }
        }
        self.dictionary = String::from_utf8_lossy(&dictionary).to_string();
        crate::log_info!(
            "klipper: dictionary {} bytes, version={}",
            self.dictionary.len(),
            dictionary_version(&self.dictionary).unwrap_or("?")
        );
        Ok(())
    }

    pub fn get_uptime(&mut self, timeout_ms: i32) -> Result<Uptime> {
        let id = lookup_id(&self.dictionary, "get_uptime").unwrap_or(12);
        let frame = self.request(&[id], RESP_UPTIME, timeout_ms)?;
        let mut pos = 3; // skip len,seq,id
        let high = decode_uint(&frame, &mut pos)?;
        let clock = decode_uint(&frame, &mut pos)?;
        Ok(Uptime { high, clock })
    }

    pub fn get_clock(&mut self, timeout_ms: i32) -> Result<u32> {
        let id = lookup_id(&self.dictionary, "get_clock").unwrap_or(40);
        let frame = self.request(&[id], RESP_CLOCK, timeout_ms)?;
        let mut pos = 3;
        decode_uint(&frame, &mut pos)
    }

    pub fn get_config(&mut self, timeout_ms: i32) -> Result<ConfigInfo> {
        let id = lookup_id(&self.dictionary, "get_config").unwrap_or(59);
        let frame = self.request(&[id], RESP_CONFIG, timeout_ms)?;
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
        let id = lookup_id(&self.dictionary, "reset").unwrap_or(34);
        self.raw_send(&[id])
    }

    pub fn finalize_config(&mut self, crc: u32, timeout_ms: i32) -> Result<ConfigInfo> {
        let alloc = lookup_id(&self.dictionary, "allocate_oids").unwrap_or(18);
        self.raw_send(&[alloc, 0])?;
        let fin = lookup_id(&self.dictionary, "finalize_config").unwrap_or(2);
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

pub fn dictionary_version(dictionary: &str) -> Option<&str> {
    // The dictionary is JSON; find `"version": "..."` without a JSON parser.
    let key = "\"version\"";
    let start = dictionary.find(key)?;
    let rest = &dictionary[start + key.len()..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(&rest[..end])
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
}
