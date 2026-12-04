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

/// Find a command or response id in the Klipper JSON dictionary.
pub fn lookup_id(dictionary: &str, name: &str) -> Option<u8> {
    let value: serde_json::Value = serde_json::from_str(dictionary).ok()?;
    ["commands", "responses"].iter().find_map(|section| {
        value[section].as_object()?.iter().find_map(|(format, id)| {
            if format.split_whitespace().next()? != name {
                return None;
            }
            u8::try_from(id.as_u64()?).ok().filter(|id| *id < 128)
        })
    })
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
    pending_trailing_ack: Option<u8>,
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
            seq: 0,
            pending_trailing_ack: None,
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
        crate::log_info!(
            "klipper: dictionary {} compressed bytes, {} JSON bytes, version={}",
            offset,
            self.dictionary.len(),
            dictionary_version(&self.dictionary).unwrap_or("?")
        );
        Ok(())
    }

    fn id(&self, name: &str) -> Result<u8> {
        lookup_id(&self.dictionary, name)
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

/// Patch the stock Anycubic Kobra 2 Pro (Trigorilla Spe A / Allwinner R528) DSP
/// identify dictionary so unmodified Klipper 28f60f7e addresses the physical
/// hardware accurately without modifying the DSP binary.
///
/// Verified against `dsp0A.bin` and `/app/app`:
/// - `CLOCK_FREQ`: DSP timer runs at 200 MHz (`FUN_3201a850(us) = us * 200`),
///   matching `/app/app` (`0x4e62b0 = 200000000.0`) and live Klipper clock sync,
///   whereas the inherited STM32F446 dictionary wrongly reports `180000000`.
/// - `enumerations.pin`: DSP GPIO HAL (`FUN_3200f2d0`/`FUN_3200f358`/`FUN_3200f4cc`)
///   uses 32 pins per port (`port = pin >> 5`, `bit = pin & 0x1f`, max `0xdf`,
///   ports PA..PG at `0x02000000..0x02000120`) and `config_analog_in` uses
///   `channel = pin - 0x2d` (`PB13 = 45 -> ch0`, `PB14 = 46 -> ch1`), whereas
///   the STM32F446 dictionary wrongly reports 16 pins per port (`PA0..PH15`).
pub fn patch_r528_dictionary(raw_json: &str) -> Result<Vec<u8>> {
    let mut val: serde_json::Value =
        serde_json::from_str(raw_json).map_err(|_| Error::protocol("invalid dictionary JSON"))?;

    let version = val["version"]
        .as_str()
        .ok_or_else(|| Error::protocol("dictionary missing version"))?;
    if !version.starts_with("v0.9.1-616-g28f60f7e") {
        return Err(Error::protocol(format!(
            "unexpected DSP dictionary version for R528 patch: {version}"
        )));
    }
    if val["config"]["CLOCK_FREQ"].as_u64() != Some(180_000_000) {
        return Err(Error::protocol(
            "expected stock CLOCK_FREQ=180000000 before R528 patch",
        ));
    }
    if val["config"]["MCU"].as_str() != Some("stm32f446xx") {
        return Err(Error::protocol(
            "expected stock MCU=stm32f446xx before R528 patch",
        ));
    }
    if val["enumerations"]["pin"]["PA0"] != serde_json::json!([0, 16])
        || val["enumerations"]["pin"]["PG0"] != serde_json::json!([96, 16])
    {
        return Err(Error::protocol(
            "expected stock 16-pin-per-port enumeration before R528 patch",
        ));
    }

    let config = val["config"]
        .as_object_mut()
        .ok_or_else(|| Error::protocol("dictionary missing config object"))?;
    config.insert("CLOCK_FREQ".to_string(), serde_json::json!(200_000_000));
    config.remove("RESERVE_PINS_crystal");
    config.remove("RESERVE_PINS_USB");

    let enums = val["enumerations"]
        .as_object_mut()
        .ok_or_else(|| Error::protocol("dictionary missing enumerations object"))?;
    enums.insert(
        "pin".to_string(),
        serde_json::json!({
            "ADC_TEMPERATURE": 254,
            "PA0": [0, 32],
            "PB0": [32, 32],
            "PC0": [64, 32],
            "PD0": [96, 32],
            "PE0": [128, 32],
            "PF0": [160, 32],
            "PG0": [192, 32]
        }),
    );

    let patched_json = serde_json::to_vec(&val)
        .map_err(|_| Error::protocol("failed to serialize patched dictionary JSON"))?;
    let patched_zlib = miniz_oxide::deflate::compress_to_vec_zlib(&patched_json, 9);
    crate::log_info!(
        "klipper: patched R528 dictionary ({} JSON bytes -> {} zlib bytes, CLOCK_FREQ=200000000, 32-pin PA..PG)",
        patched_json.len(),
        patched_zlib.len()
    );
    Ok(patched_zlib)
}

/// Transparently rewrites `identify_response` (message ID 0) frames from the
/// DSP so Klipper receives the hardware-accurate R528 dictionary while every
/// other frame passes through bit-for-bit unchanged.
pub struct IdentifyRewriter {
    patched_zlib: Vec<u8>,
    dsp_buf: Vec<u8>,
    host_buf: Vec<u8>,
    last_req: Option<(usize, usize)>,
}

impl IdentifyRewriter {
    pub fn new(patched_zlib: Vec<u8>) -> Self {
        Self {
            patched_zlib,
            dsp_buf: Vec::with_capacity(256),
            host_buf: Vec::with_capacity(256),
            last_req: None,
        }
    }

    pub fn patched_len(&self) -> usize {
        self.patched_zlib.len()
    }

    /// Snoop host -> DSP frames to record the requested `(offset, count)` of
    /// `identify` commands (ID 1). Never alters host -> DSP bytes.
    pub fn observe_host(&mut self, incoming: &[u8]) {
        self.host_buf.extend_from_slice(incoming);
        if self.host_buf.len() > 512 {
            let drain = self.host_buf.len() - 128;
            self.host_buf.drain(..drain);
        }
        while !self.host_buf.is_empty() {
            match check_frame(&self.host_buf) {
                0 => break,
                -1 => {
                    self.host_buf.remove(0);
                }
                n => {
                    let len = n as usize;
                    if len > MESSAGE_MIN {
                        let payload = &self.host_buf[2..len - MESSAGE_TRAILER_SIZE];
                        if payload.first() == Some(&1) {
                            let mut pos = 1;
                            if let (Ok(off), Ok(cnt)) =
                                (decode_uint(payload, &mut pos), decode_byte(payload, &mut pos))
                            {
                                if pos == payload.len() {
                                    self.last_req = Some((off as usize, cnt as usize));
                                }
                            }
                        }
                    }
                    self.host_buf.drain(..len);
                }
            }
        }
    }

    /// Process DSP -> host bytes, rewriting pure `identify_response` frames
    /// and forwarding all other frames and bytes verbatim.
    pub fn process_dsp(&mut self, incoming: &[u8], out: &mut VecDeque<u8>) {
        self.dsp_buf.extend_from_slice(incoming);
        while !self.dsp_buf.is_empty() {
            match check_frame(&self.dsp_buf) {
                0 => break,
                -1 => {
                    out.push_back(self.dsp_buf.remove(0));
                }
                n => {
                    let len = n as usize;
                    if let Some(rewritten) = self.maybe_rewrite_identify(&self.dsp_buf[..len]) {
                        out.extend(rewritten);
                    } else {
                        out.extend(&self.dsp_buf[..len]);
                    }
                    self.dsp_buf.drain(..len);
                }
            }
        }
    }

    fn maybe_rewrite_identify(&self, frame: &[u8]) -> Option<Vec<u8>> {
        if frame.len() <= MESSAGE_MIN {
            return None;
        }
        let payload = &frame[2..frame.len() - MESSAGE_TRAILER_SIZE];
        if payload.first() != Some(&RESP_IDENTIFY) {
            return None;
        }
        let mut pos = 1;
        let offset = decode_uint(payload, &mut pos).ok()? as usize;
        let _orig_data = decode_string(payload, &mut pos).ok()?;
        if pos != payload.len() {
            return None;
        }
        let count = match self.last_req {
            Some((req_off, req_cnt)) if req_off == offset => req_cnt.min(40),
            _ => 40,
        };
        let slice = if offset < self.patched_zlib.len() {
            let end = (offset + count).min(self.patched_zlib.len());
            &self.patched_zlib[offset..end]
        } else {
            &[]
        };
        let mut new_payload = Vec::with_capacity(4 + slice.len());
        new_payload.push(RESP_IDENTIFY);
        encode_uint(offset as u32, &mut new_payload);
        new_payload.push(slice.len() as u8);
        new_payload.extend_from_slice(slice);
        if MESSAGE_MIN + new_payload.len() > MESSAGE_MAX {
            return None;
        }
        Some(encode_frame(frame[1] & MESSAGE_SEQ_MASK, &new_payload))
    }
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
    fn r528_dictionary_patch_and_rewriter_roundtrip() {
        let stock = serde_json::json!({
            "version": "v0.9.1-616-g28f60f7e-dirty-20220408_035823-fluiddpi",
            "commands": {"identify offset=%u count=%c": 1},
            "responses": {"identify_response offset=%u data=%.*s": 0},
            "config": {
                "MCU": "stm32f446xx",
                "CLOCK_FREQ": 180000000,
                "ADC_MAX": 4095,
                "RESERVE_PINS_USB": "PA11,PA12",
                "RESERVE_PINS_crystal": "PH0,PH1"
            },
            "enumerations": {
                "pin": {
                    "ADC_TEMPERATURE": 254,
                    "PA0": [0, 16],
                    "PB0": [16, 16],
                    "PC0": [32, 16],
                    "PD0": [48, 16],
                    "PE0": [64, 16],
                    "PF0": [80, 16],
                    "PG0": [96, 16],
                    "PH0": [112, 16]
                }
            }
        });
        let raw_json = serde_json::to_string(&stock).unwrap();
        let patched_zlib = patch_r528_dictionary(&raw_json).unwrap();
        let decompressed =
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&patched_zlib, 1024 * 1024)
                .unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&decompressed).unwrap();
        assert_eq!(parsed["config"]["CLOCK_FREQ"], 200_000_000);
        assert_eq!(parsed["config"]["ADC_MAX"], 4095);
        assert!(parsed["config"].get("RESERVE_PINS_crystal").is_none());
        assert!(parsed["config"].get("RESERVE_PINS_USB").is_none());
        assert_eq!(parsed["enumerations"]["pin"]["PB0"], serde_json::json!([32, 32]));
        assert_eq!(parsed["enumerations"]["pin"]["PE0"], serde_json::json!([128, 32]));
        assert_eq!(parsed["enumerations"]["pin"]["PG0"], serde_json::json!([192, 32]));
        assert!(parsed["enumerations"]["pin"].get("PH0").is_none());

        // Verify IdentifyRewriter rewrites identify_response frames across fragmented chunks
        // while preserving trailing ACKs and non-identify frames bit-for-bit.
        let mut rw = IdentifyRewriter::new(patched_zlib.clone());
        let mut reassembled = Vec::new();
        let mut offset = 0usize;
        let mut seq = 0u8;
        loop {
            let mut req_payload = vec![1];
            encode_uint(offset as u32, &mut req_payload);
            req_payload.push(40);
            let req_frame = encode_frame(seq, &req_payload);
            rw.observe_host(&req_frame);
            seq = (seq + 1) & MESSAGE_SEQ_MASK;

            // Simulate DSP returning dummy stock bytes + trailing 5-byte ACK.
            let mut resp_payload = vec![RESP_IDENTIFY];
            encode_uint(offset as u32, &mut resp_payload);
            resp_payload.push(4);
            resp_payload.extend_from_slice(b"STCK");
            let resp_frame = encode_frame(seq, &resp_payload);
            let ack_frame = encode_frame(seq, &[]);
            let mut stream = Vec::new();
            stream.extend_from_slice(&resp_frame);
            stream.extend_from_slice(&ack_frame);

            let mut out = VecDeque::new();
            // Feed in odd 7-byte slices to test fragmentation handling.
            for chunk in stream.chunks(7) {
                rw.process_dsp(chunk, &mut out);
            }
            let out_bytes: Vec<u8> = out.into_iter().collect();
            let mut fp = FrameParser::new();
            let frames = fp.feed(&out_bytes);
            assert_eq!(frames.len(), 2);
            assert_eq!(frames[1], ack_frame);
            assert_eq!(frames[0][1], resp_frame[1]);
            let pl = &frames[0][2..frames[0].len() - MESSAGE_TRAILER_SIZE];
            assert_eq!(pl[0], RESP_IDENTIFY);
            let mut pos = 1;
            let got_off = decode_uint(pl, &mut pos).unwrap() as usize;
            assert_eq!(got_off, offset);
            let got_data = decode_string(pl, &mut pos).unwrap();
            assert_eq!(pos, pl.len());
            if got_data.is_empty() {
                break;
            }
            reassembled.extend_from_slice(&got_data);
            offset += got_data.len();
        }
        assert_eq!(reassembled, patched_zlib);

        // Non-identify frames pass through untouched.
        let clock_frame = encode_frame(5, &[RESP_CLOCK, 0x42]);
        let mut out = VecDeque::new();
        rw.process_dsp(&clock_frame, &mut out);
        assert_eq!(out.into_iter().collect::<Vec<u8>>(), clock_frame);
    }

    #[test]
    fn r528_dictionary_patch_rejects_unknown_version() {
        let bad = r#"{"version":"v0.12.0","config":{"MCU":"stm32f446xx","CLOCK_FREQ":180000000},"enumerations":{"pin":{"PA0":[0,16],"PG0":[96,16]}}}"#;
        assert!(patch_r528_dictionary(bad).is_err());
    }
}
