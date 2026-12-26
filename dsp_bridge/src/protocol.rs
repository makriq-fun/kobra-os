//! Schema-driven Klipper wire protocol adapter for the Kobra 2 Pro R528 DSP.
//!
//! The factory DSP (`dsp0A.bin`, based on Klipper `v0.9.1-616-g28f60f7e`) has
//! two classes of incompatibilities with modern upstream Klipper (`v0.14.0+`):
//!
//! 1. **Hardware metadata inaccuracies in the factory dictionary** (inherited
//!    from STM32F446 when Anycubic ported Klipper to Allwinner R528):
//!    - `CLOCK_FREQ` reports `180000000`, whereas the DSP timer runs at
//!      **200 MHz** (`FUN_3201a850(us) = us * 200`, matching `/app/app`).
//!    - `enumerations.pin` reports 16 pins/port (`PA0..PH15`), whereas the DSP
//!      GPIO HAL (`FUN_3200f2d0`, bank table `0x32004130`) uses **32 pins/port**
//!      (`PA0..PG31`, `max=0xdf`, GPADC `PB13=45->ch0`, `PB14=46->ch1`).
//!    - STM32 `RESERVE_PINS_crystal` / `RESERVE_PINS_USB` do not apply to R528.
//!
//! 2. **Wire-format differences between `28f60f7e` and Klipper `v0.14.0`**:
//!    - Response `config` (ID 72): DSP sends
//!      `config is_config=%c crc=%u move_count=%hu is_shutdown=%c`;
//!      Klipper `v0.14.0` expects
//!      `config is_config=%c crc=%u is_shutdown=%c move_count=%hu`.
//!    - Command `config_stepper` (ID 42): Klipper `v0.14.0` sends
//!      `config_stepper oid=%c step_pin=%c dir_pin=%c invert_step=%c step_pulse_ticks=%u`;
//!      DSP expects
//!      `config_stepper oid=%c step_pin=%c dir_pin=%c invert_step=%c` with a fixed
//!      2 us step pulse (`STEP_DELAY=2`, 400 ticks at 200 MHz).
//!
//! All other commands and responses (including `query_analog_in` /
//! `analog_in_state`, for which Klipper `v0.14.0` retains built-in backwards
//! compatibility, plus `queue_step`, `tmcuart_send`, `endstop_home`, `trsync_*`,
//! `queue_digital_out`, `shutdown`, etc.) pass through bit-for-bit unchanged.
//! Capabilities the stock DSP does not safely implement (`STEPPER_STEP_BOTH_EDGE`,
//! `config_pwm_out`, and in-RAM `reset` -> `0x004006a0` which invalidates D-cache
//! without writeback and resets `sunxi_msgbox` behind Linux) are honestly left
//! unadvertised.
//!
//! The adapter also checks TMC UART register reads (`tmcuart_response`) against
//! the request it saw (`tmcuart_send`) to count and log replies corrupted by
//! the DSP's software UART while forwarding them unchanged so Klipper retries
//! immediately in `tmc_uart.py`; see [`crate::tmcuart`].

use std::collections::VecDeque;

use crate::error::{Error, Result};
use crate::klipper::{
    check_frame, decode_byte, decode_short, decode_string, decode_uint, encode_frame, encode_uint,
    MESSAGE_MAX, MESSAGE_MIN, MESSAGE_SEQ_MASK, MESSAGE_SYNC, MESSAGE_TRAILER_SIZE, RESP_IDENTIFY,
};

/// Maximum `step_pulse_ticks` compatible with the DSP's fixed 2 us step pulse
/// (`STEP_DELAY=2` at 200 MHz = 400 ticks).
pub const MAX_DSP_STEP_PULSE_TICKS: u32 = 400;

/// Real R528 DSP timer clock frequency in Hz.
pub const DSP_CLOCK_FREQ_HZ: u32 = 200_000_000;

/// Advertised Klipper `RECEIVE_WINDOW` for the stock R528 DSP (`dsp0A.bin`).
///
/// The stock dictionary omits `RECEIVE_WINDOW`, causing Klipper `serialqueue`
/// to burst up to `MAX_PENDING_BLOCKS` (12 frames / ~768 bytes) in flight.
/// Because stock `dsp0A.bin` dumps both full 4 KiB KBUF rings via `printf`
/// (`FUN_32009818`, ~35-45 ms stall per frame) on every out-of-sequence NAK,
/// a 12-frame retransmit cascades into `MCU 'mcu' shutdown: Timer too close`.
/// Capping in-flight data to 192 bytes (standard Klipper serial MCU window,
/// <= 3 frames) keeps throughput >128 KB/s at 1 ms RTT while preventing large
/// retransmit cascades and bounding DSP `rx_queue` heap allocations.
pub const DSP_RECEIVE_WINDOW: u32 = 192;

/// Default TMC2209 bit-bang UART baud rate for R528 DSP (`-O0` firmware).
///
/// Upstream Klipper v0.14.0 defaults to 40 kbaud (25 us/bit), which collides
/// with concurrent stepper timer ISRs at high step rates (>10 ksteps/s).
/// Meanwhile 9000 baud (111.11 us/bit) is an exact 1:3 harmonic of 30 mm/s
/// homing steps & endstop polling (333.33 us), causing phase-locked IFCNT
/// read failures during G28. Using 14400 baud (69.44 us/bit) avoids that
/// harmonic, cuts frame air-time by 38%, keeps a 2.8x jitter margin over
/// 40 kbaud, and is natively supported by TMC2209 auto-baud.
pub const DEFAULT_TMCUART_BAUD: u32 = 14_400;

const CMD_IDENTIFY: u32 = 1;
const STOCK_CONFIG_RESP: &str = "config is_config=%c crc=%u move_count=%hu is_shutdown=%c";
const MODERN_CONFIG_RESP: &str = "config is_config=%c crc=%u is_shutdown=%c move_count=%hu";
const STOCK_STEPPER_CMD: &str = "config_stepper oid=%c step_pin=%c dir_pin=%c invert_step=%c";
const MODERN_STEPPER_CMD: &str =
    "config_stepper oid=%c step_pin=%c dir_pin=%c invert_step=%c step_pulse_ticks=%u";
const STOCK_TMCUART_CMD: &str =
    "config_tmcuart oid=%c rx_pin=%u pull_up=%c tx_pin=%u bit_time=%u";
const TMCUART_SEND_CMD: &str = "tmcuart_send oid=%c write=%*s read=%c";
const TMCUART_RESPONSE: &str = "tmcuart_response oid=%c read=%*s";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtocolOptions {
    /// Minimum `bit_time` ticks enforced on `config_tmcuart` (0 = passthrough).
    pub tmcuart_min_bit_time: u32,
    /// When true, advertise `reset` in V14R528 mode and intercept it cleanly
    /// without forwarding the broken in-RAM DSP jump (`0x004006a0`) to the DSP,
    /// allowing the host supervisor to perform a safe SoC reboot on `FIRMWARE_RESTART`.
    pub reset_via_host: bool,
}

impl Default for ProtocolOptions {
    fn default() -> Self {
        Self {
            tmcuart_min_bit_time: DSP_CLOCK_FREQ_HZ / DEFAULT_TMCUART_BAUD,
            reset_via_host: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompatMode {
    /// R528 hardware dictionary fixes + Klipper v0.14.0 wire translation.
    V14R528,
    /// R528 hardware dictionary fixes only (for legacy Klipper 28f60f7e).
    LegacyR528,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParamType {
    VarInt,
    Bytes,
}

#[derive(Clone, Debug)]
struct MessageSchema {
    params: Vec<ParamType>,
}

/// Cursor-based byte buffer that avoids O(N) `Vec::remove(0)` shifts.
struct StreamBuf {
    data: Vec<u8>,
    head: usize,
}

impl StreamBuf {
    fn new(cap: usize) -> Self {
        Self {
            data: Vec::with_capacity(cap),
            head: 0,
        }
    }

    fn extend(&mut self, bytes: &[u8]) {
        if self.head == self.data.len() {
            self.data.clear();
            self.head = 0;
        } else if self.head >= 256 {
            self.data.drain(..self.head);
            self.head = 0;
        }
        self.data.extend_from_slice(bytes);
    }

    fn slice(&self) -> &[u8] {
        &self.data[self.head..]
    }

    fn is_empty(&self) -> bool {
        self.head >= self.data.len()
    }

    fn consume(&mut self, n: usize) {
        self.head += n;
        if self.head >= self.data.len() {
            self.data.clear();
            self.head = 0;
        }
    }

    fn clear(&mut self) {
        self.data.clear();
        self.head = 0;
    }
}

/// Result of translating a host -> DSP byte chunk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostEvents {
    /// True if the host sent a Klipper `reset` command to soft-reboot the DSP.
    pub saw_reset: bool,
}

/// Bidirectional, multi-message Klipper frame translator.
pub struct ProtocolAdapter {
    mode: CompatMode,
    opts: ProtocolOptions,
    patched_zlib: Vec<u8>,
    host_cmds: Vec<Option<MessageSchema>>,
    dsp_resps: Vec<Option<MessageSchema>>,
    cmd_config_stepper: u32,
    cmd_config_tmcuart: Option<u32>,
    cmd_tmcuart_send: Option<u32>,
    resp_tmcuart: Option<u32>,
    /// Register of the outstanding TMC read per tmcuart oid.
    tmcuart_pending: [Option<u8>; 256],
    tmcuart_corrupted: u64,
    cmd_emergency_stop: Option<u32>,
    cmd_reset: u32,
    resp_config: u32,
    host_buf: StreamBuf,
    dsp_buf: StreamBuf,
    last_identify_req: Option<(usize, usize)>,
}

impl ProtocolAdapter {
    /// Validate the live factory DSP dictionary and construct a translator with default options.
    pub fn from_dictionary(raw_json: &str, mode: CompatMode) -> Result<Self> {
        Self::from_dictionary_with_options(raw_json, mode, ProtocolOptions::default())
    }

    /// Validate the live factory DSP dictionary and construct a translator with explicit options.
    pub fn from_dictionary_with_options(
        raw_json: &str,
        mode: CompatMode,
        opts: ProtocolOptions,
    ) -> Result<Self> {
        Self::build(raw_json, mode, opts, false)
    }

    // Only the socket model can execute a DSP reset without rebooting Linux.
    pub(crate) fn for_simulator(raw_json: &str, mode: CompatMode) -> Result<Self> {
        Self::build(raw_json, mode, ProtocolOptions::default(), true)
    }

    fn build(
        raw_json: &str,
        mode: CompatMode,
        opts: ProtocolOptions,
        simulated: bool,
    ) -> Result<Self> {
        let mut val: serde_json::Value = serde_json::from_str(raw_json)
            .map_err(|_| Error::protocol("invalid dictionary JSON"))?;

        validate_stock_r528_dictionary(&val)?;

        let dsp_resps = build_schema_table(
            val["responses"]
                .as_object()
                .ok_or_else(|| Error::protocol("dictionary missing responses"))?,
        )?;

        let cmd_config_stepper = find_exact_id(&val, "commands", STOCK_STEPPER_CMD)?;
        let cmd_config_tmcuart = find_exact_id(&val, "commands", STOCK_TMCUART_CMD).ok();
        let cmd_tmcuart_send = find_exact_id(&val, "commands", TMCUART_SEND_CMD).ok();
        let resp_tmcuart = find_exact_id(&val, "responses", TMCUART_RESPONSE).ok();
        let cmd_emergency_stop = find_name_id(&val, "commands", "emergency_stop").ok();
        let cmd_reset = find_name_id(&val, "commands", "reset")?;
        let resp_config = find_exact_id(&val, "responses", STOCK_CONFIG_RESP)?;

        // Apply hardware-accurate R528 corrections.
        let config = val["config"]
            .as_object_mut()
            .ok_or_else(|| Error::protocol("dictionary missing config object"))?;
        config.insert(
            "CLOCK_FREQ".to_string(),
            serde_json::json!(DSP_CLOCK_FREQ_HZ),
        );
        config.insert(
            "RECEIVE_WINDOW".to_string(),
            serde_json::json!(DSP_RECEIVE_WINDOW),
        );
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

        // Apply v0.14.0 protocol schema declarations when enabled.
        if mode == CompatMode::V14R528 {
            let resps = val["responses"]
                .as_object_mut()
                .ok_or_else(|| Error::protocol("dictionary missing responses object"))?;
            let config_id = resps
                .remove(STOCK_CONFIG_RESP)
                .ok_or_else(|| Error::protocol("missing stock config response"))?;
            resps.insert(MODERN_CONFIG_RESP.to_string(), config_id);

            let cmds = val["commands"]
                .as_object_mut()
                .ok_or_else(|| Error::protocol("dictionary missing commands object"))?;
            let stepper_id = cmds
                .remove(STOCK_STEPPER_CMD)
                .ok_or_else(|| Error::protocol("missing stock config_stepper command"))?;
            cmds.insert(MODERN_STEPPER_CMD.to_string(), stepper_id);
            // Stock dsp0A.bin `reset` (ID 34 -> FUN_3200ee00 -> 0x004006a0) jumps
            // back to _ResetVector in DRAM using `dii` (D-cache invalidate without
            // writeback) without reloading `.data`/heap and re-initializes the SoC
            // MSGBOX hardware while Linux sunxi-msgbox holds the channel, causing
            // nondeterministic DSP lockups on real R528 silicon.
            // Only advertise `reset` when `reset_via_host` is enabled, in which case
            // we intercept it and never forward it to the DSP.
            if !opts.reset_via_host && !simulated {
                cmds.remove("reset");
            }
        }

        let host_cmds = build_schema_table(
            val["commands"]
                .as_object()
                .ok_or_else(|| Error::protocol("dictionary missing commands"))?,
        )?;

        let patched_json = serde_json::to_vec(&val)
            .map_err(|_| Error::protocol("failed to serialize patched dictionary JSON"))?;
        let patched_zlib = miniz_oxide::deflate::compress_to_vec_zlib(&patched_json, 9);
        crate::log_info!(
            "protocol: mode={mode:?} patched dictionary ({} JSON -> {} zlib bytes, CLOCK_FREQ=200MHz, RECEIVE_WINDOW={}, PA0..PG31, tmcuart_min_bit_time={}, reset_via_host={})",
            patched_json.len(),
            patched_zlib.len(),
            DSP_RECEIVE_WINDOW,
            opts.tmcuart_min_bit_time,
            opts.reset_via_host
        );

        Ok(Self {
            mode,
            opts,
            patched_zlib,
            host_cmds,
            dsp_resps,
            cmd_config_stepper,
            cmd_config_tmcuart,
            cmd_tmcuart_send,
            resp_tmcuart,
            tmcuart_pending: [None; 256],
            tmcuart_corrupted: 0,
            cmd_emergency_stop,
            cmd_reset,
            resp_config,
            host_buf: StreamBuf::new(256),
            dsp_buf: StreamBuf::new(256),
            last_identify_req: None,
        })
    }

    pub fn mode(&self) -> CompatMode {
        self.mode
    }

    pub fn options(&self) -> ProtocolOptions {
        self.opts
    }

    pub fn emergency_stop_id(&self) -> Option<u32> {
        self.cmd_emergency_stop
    }

    /// Corrupted TMC UART read replies observed since start.
    pub fn tmcuart_corrupted(&self) -> u64 {
        self.tmcuart_corrupted
    }

    pub fn patched_zlib(&self) -> &[u8] {
        &self.patched_zlib
    }

    /// Clear transient framing state when Klipper disconnects/reconnects or
    /// after a DSP reset.
    pub fn reset_session_buffers(&mut self) {
        self.host_buf.clear();
        self.dsp_buf.clear();
        self.last_identify_req = None;
        self.tmcuart_pending = [None; 256];
    }

    /// Translate Host -> DSP bytes, appending output bytes to `out`.
    pub fn process_host(
        &mut self,
        incoming: &[u8],
        out: &mut VecDeque<u8>,
    ) -> Result<HostEvents> {
        self.host_buf.extend(incoming);
        let mut events = HostEvents::default();
        while !self.host_buf.is_empty() {
            let slice = self.host_buf.slice();
            if slice[0] == MESSAGE_SYNC {
                // Klipper prepends a leading `0x7e` sync byte on retransmit.
                // Stock `dsp0A.bin` (`0x32009df0`) folds a leading `0x7e` into
                // the next frame (`expected = len + 1`), which overflows `64`
                // on max-size frames, resets `expected = 0`, and triggers an
                // 8 KiB ring hex-dump (`-ERR length`, ~40 ms DSP stall).
                // Strip redundant leading `0x7e` bytes whenever a valid Klipper
                // frame immediately follows them.
                let syncs = slice.iter().take_while(|&&b| b == MESSAGE_SYNC).count();
                let rest = &slice[syncs..];
                if rest.is_empty() {
                    if syncs > 1 {
                        self.host_buf.consume(syncs - 1);
                    }
                    break;
                }
                let header_possible = (MESSAGE_MIN..=MESSAGE_MAX).contains(&(rest[0] as usize))
                    && (rest.len() < 2 || (rest[1] & !MESSAGE_SEQ_MASK) == crate::klipper::MESSAGE_DEST);
                if header_possible {
                    match check_frame(rest) {
                        0 => break,
                        n if n > 0 => {
                            self.host_buf.consume(syncs);
                            continue;
                        }
                        _ => {}
                    }
                }
            }
            match check_frame(slice) {
                0 => break,
                -1 => {
                    out.push_back(slice[0]);
                    self.host_buf.consume(1);
                }
                n => {
                    let len = n as usize;
                    let frame = self.host_buf.slice()[..len].to_vec();
                    self.host_buf.consume(len);
                    let (rewritten, frame_events) = self.translate_host_frame(&frame)?;
                    events.saw_reset |= frame_events.saw_reset;
                    match rewritten {
                        Some(new_frame) => out.extend(new_frame),
                        None => out.extend(frame),
                    }
                }
            }
        }
        Ok(events)
    }

    /// Translate DSP -> Host bytes, appending output bytes to `out`.
    pub fn process_dsp(&mut self, incoming: &[u8], out: &mut VecDeque<u8>) {
        self.dsp_buf.extend(incoming);
        while !self.dsp_buf.is_empty() {
            match check_frame(self.dsp_buf.slice()) {
                0 => break,
                -1 => {
                    out.push_back(self.dsp_buf.slice()[0]);
                    self.dsp_buf.consume(1);
                }
                n => {
                    let len = n as usize;
                    let frame = self.dsp_buf.slice()[..len].to_vec();
                    self.dsp_buf.consume(len);
                    match self.translate_dsp_frame(&frame) {
                        Some(new_frame) => out.extend(new_frame),
                        None => out.extend(frame),
                    }
                }
            }
        }
    }

    fn translate_host_frame(&mut self, frame: &[u8]) -> Result<(Option<Vec<u8>>, HostEvents)> {
        let mut events = HostEvents::default();
        if frame.len() <= MESSAGE_MIN {
            return Ok((None, events));
        }
        let payload = &frame[2..frame.len() - MESSAGE_TRAILER_SIZE];
        let mut pos = 0;
        let mut out_payload = Vec::with_capacity(payload.len());
        let mut modified = false;

        while pos < payload.len() {
            let msg_start = pos;
            let Ok(id) = decode_uint(payload, &mut pos) else {
                // Unparseable payload: pass frame verbatim so DSP handles error.
                return Ok((None, events));
            };
            let Some(schema) = self.host_cmds.get(id as usize).and_then(|s| s.as_ref()) else {
                return Ok((None, events));
            };

            if id == CMD_IDENTIFY {
                if let (Ok(off), Ok(cnt)) =
                    (decode_uint(payload, &mut pos), decode_byte(payload, &mut pos))
                {
                    self.last_identify_req = Some((off as usize, cnt as usize));
                    out_payload.extend_from_slice(&payload[msg_start..pos]);
                    continue;
                }
                return Ok((None, events));
            }

            if id == self.cmd_reset {
                events.saw_reset = true;
                if self.opts.reset_via_host {
                    // Intercept and drop broken in-RAM DSP reset; host supervisor
                    // handles clean SoC reboot after safe transport teardown.
                    modified = true;
                } else {
                    out_payload.extend_from_slice(&payload[msg_start..pos]);
                }
                continue;
            }

            if self.opts.tmcuart_min_bit_time > 0 && Some(id) == self.cmd_config_tmcuart {
                let oid = decode_byte(payload, &mut pos)?;
                let rx_pin = decode_uint(payload, &mut pos)?;
                let pull_up = decode_byte(payload, &mut pos)?;
                let tx_pin = decode_uint(payload, &mut pos)?;
                let bit_time = decode_uint(payload, &mut pos)?;
                if bit_time < self.opts.tmcuart_min_bit_time {
                    let new_bt = self.opts.tmcuart_min_bit_time;
                    crate::log_info!(
                        "protocol: tune config_tmcuart oid={oid} rx={rx_pin} tx={tx_pin} bit_time {bit_time} -> {new_bt} (~{} baud)",
                        DSP_CLOCK_FREQ_HZ / new_bt
                    );
                    encode_uint(id, &mut out_payload);
                    encode_uint(u32::from(oid), &mut out_payload);
                    encode_uint(rx_pin, &mut out_payload);
                    encode_uint(u32::from(pull_up), &mut out_payload);
                    encode_uint(tx_pin, &mut out_payload);
                    encode_uint(new_bt, &mut out_payload);
                    modified = true;
                } else {
                    out_payload.extend_from_slice(&payload[msg_start..pos]);
                }
                continue;
            }

            if Some(id) == self.cmd_tmcuart_send {
                let (Ok(oid), Ok(write), Ok(read)) = (
                    decode_byte(payload, &mut pos),
                    decode_string(payload, &mut pos),
                    decode_byte(payload, &mut pos),
                ) else {
                    return Ok((None, events));
                };
                self.tmcuart_pending[usize::from(oid)] = if read > 0 {
                    crate::tmcuart::read_request_register(&write)
                } else {
                    None
                };
                out_payload.extend_from_slice(&payload[msg_start..pos]);
                continue;
            }

            if self.mode == CompatMode::V14R528 && id == self.cmd_config_stepper {
                let oid = decode_byte(payload, &mut pos)?;
                let step_pin = decode_byte(payload, &mut pos)?;
                let dir_pin = decode_byte(payload, &mut pos)?;
                let invert_step_raw = decode_uint(payload, &mut pos)?;
                let step_pulse_ticks = decode_uint(payload, &mut pos)?;

                if invert_step_raw > 1 {
                    return Err(Error::protocol(format!(
                        "config_stepper oid={oid}: unsupported invert_step={invert_step_raw} (DSP does not support step_both_edge)"
                    )));
                }
                if step_pulse_ticks > MAX_DSP_STEP_PULSE_TICKS {
                    return Err(Error::protocol(format!(
                        "config_stepper oid={oid}: step_pulse_ticks={step_pulse_ticks} exceeds DSP fixed 2us ({MAX_DSP_STEP_PULSE_TICKS} ticks)"
                    )));
                }
                crate::log_debug!(
                    "protocol: translate config_stepper oid={oid} step={step_pin} dir={dir_pin} inv={invert_step_raw} pulse_ticks={step_pulse_ticks} -> 4-arg DSP format"
                );
                encode_uint(id, &mut out_payload);
                encode_uint(u32::from(oid), &mut out_payload);
                encode_uint(u32::from(step_pin), &mut out_payload);
                encode_uint(u32::from(dir_pin), &mut out_payload);
                encode_uint(invert_step_raw, &mut out_payload);
                modified = true;
                continue;
            }

            if skip_params(payload, &mut pos, &schema.params).is_err() {
                return Ok((None, events));
            }
            out_payload.extend_from_slice(&payload[msg_start..pos]);
        }

        if !modified {
            return Ok((None, events));
        }
        if out_payload.is_empty() {
            // Frame contained only intercepted command(s) (e.g. host-handled `reset`).
            return Ok((Some(Vec::new()), events));
        }
        if MESSAGE_MIN + out_payload.len() > MESSAGE_MAX {
            return Err(Error::protocol(
                "translated host frame exceeds Klipper MESSAGE_MAX",
            ));
        }
        Ok((
            Some(encode_frame(frame[1] & MESSAGE_SEQ_MASK, &out_payload)),
            events,
        ))
    }

    fn translate_dsp_frame(&mut self, frame: &[u8]) -> Option<Vec<u8>> {
        if frame.len() <= MESSAGE_MIN {
            return None;
        }
        let payload = &frame[2..frame.len() - MESSAGE_TRAILER_SIZE];
        let mut pos = 0;
        let mut out_payload = Vec::with_capacity(payload.len());
        let mut modified = false;

        while pos < payload.len() {
            let msg_start = pos;
            let id = decode_uint(payload, &mut pos).ok()?;
            let schema = self.dsp_resps.get(id as usize).and_then(|s| s.as_ref())?;

            if id == u32::from(RESP_IDENTIFY) {
                let offset = decode_uint(payload, &mut pos).ok()? as usize;
                let _orig_data = decode_string(payload, &mut pos).ok()?;
                let count = match self.last_identify_req {
                    Some((req_off, req_cnt)) if req_off == offset => req_cnt.min(40),
                    _ => 40,
                };
                let slice = if offset < self.patched_zlib.len() {
                    let end = (offset + count).min(self.patched_zlib.len());
                    &self.patched_zlib[offset..end]
                } else {
                    &[]
                };
                encode_uint(id, &mut out_payload);
                encode_uint(offset as u32, &mut out_payload);
                out_payload.push(slice.len() as u8);
                out_payload.extend_from_slice(slice);
                modified = true;
                continue;
            }

            if Some(id) == self.resp_tmcuart {
                let oid = decode_byte(payload, &mut pos).ok()?;
                let read = decode_string(payload, &mut pos).ok()?;
                let slot = &mut self.tmcuart_pending[usize::from(oid)];
                if let Some(reg) = *slot {
                    *slot = None;
                    if crate::tmcuart::decode_read_reply(reg, &read).is_none() {
                        // Forward corrupted replies unchanged instead of dropping
                        // them: dropping forces Klipper's `RetryAsyncCommand` into
                        // a 0.5 s/retry, 5 s timeout loop (only 10 attempts, which
                        // `TMCErrorCheck` does not retry), whereas forwarding lets
                        // `tmc_uart.py` detect the bad CRC and retry in ~11 ms.
                        self.tmcuart_corrupted += 1;
                        let n = self.tmcuart_corrupted;
                        if n <= 20 {
                            let hex = format_hex(&read);
                            crate::log_warn!(
                                "protocol: corrupted tmcuart_response oid={oid} reg={reg:#04x} len={} raw={hex} ({n} total)",
                                read.len()
                            );
                        } else if n.is_multiple_of(100) {
                            crate::log_warn!(
                                "protocol: corrupted tmcuart_response oid={oid} reg={reg:#04x} ({n} total)"
                            );
                        }
                    }
                }
                out_payload.extend_from_slice(&payload[msg_start..pos]);
                continue;
            }

            if self.mode == CompatMode::V14R528 && id == self.resp_config {
                let is_config = decode_byte(payload, &mut pos).ok()?;
                let crc = decode_uint(payload, &mut pos).ok()?;
                let move_count = decode_short(payload, &mut pos).ok()?;
                let is_shutdown = decode_byte(payload, &mut pos).ok()?;
                encode_uint(id, &mut out_payload);
                encode_uint(u32::from(is_config), &mut out_payload);
                encode_uint(crc, &mut out_payload);
                encode_uint(u32::from(is_shutdown), &mut out_payload);
                encode_uint(u32::from(move_count), &mut out_payload);
                modified = true;
                continue;
            }

            skip_params(payload, &mut pos, &schema.params).ok()?;
            out_payload.extend_from_slice(&payload[msg_start..pos]);
        }

        if !modified || MESSAGE_MIN + out_payload.len() > MESSAGE_MAX {
            return None;
        }
        if out_payload.is_empty() {
            // Drop the frame completely instead of emitting a 5-byte empty
            // frame (`len == MESSAGE_MIN`). Klipper's `serialqueue.c` treats
            // a duplicate 5-byte ACK carrying the current `last_ack_seq` as a
            // NAK and immediately fast-retransmits all in-flight blocks, which
            // on stock `dsp0A.bin` triggers 8 KiB ring hex-dumps (~40 ms DSP
            // stall per frame) and cascades into `Timer too close`. Every
            // command accepted by `dsp0A.bin` already sends its own real 5-byte
            // ACK (`0x3200cb28`), so dropping an empty response frame never
            // loses a sequence acknowledgement.
            return Some(Vec::new());
        }
        Some(encode_frame(frame[1] & MESSAGE_SEQ_MASK, &out_payload))
    }
}

fn validate_stock_r528_dictionary(val: &serde_json::Value) -> Result<()> {
    let version = val["version"]
        .as_str()
        .ok_or_else(|| Error::protocol("dictionary missing version"))?;
    if !version.starts_with("v0.9.1-616-g28f60f7e") {
        return Err(Error::protocol(format!(
            "unexpected DSP dictionary version for R528 adapter: {version}"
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
    Ok(())
}

fn find_exact_id(val: &serde_json::Value, section: &str, exact_fmt: &str) -> Result<u32> {
    let map = val[section]
        .as_object()
        .ok_or_else(|| Error::protocol(format!("dictionary missing {section}")))?;
    let id = map
        .get(exact_fmt)
        .and_then(|v| v.as_u64())
        .ok_or_else(|| Error::protocol(format!("dictionary lacks '{exact_fmt}'")))?;
    u32::try_from(id).map_err(|_| Error::protocol("message id out of range"))
}

fn find_name_id(val: &serde_json::Value, section: &str, name: &str) -> Result<u32> {
    let map = val[section]
        .as_object()
        .ok_or_else(|| Error::protocol(format!("dictionary missing {section}")))?;
    for (fmt, id) in map {
        if fmt.split_whitespace().next() == Some(name) {
            let id = id
                .as_u64()
                .ok_or_else(|| Error::protocol("non-integer message id"))?;
            return u32::try_from(id).map_err(|_| Error::protocol("message id out of range"));
        }
    }
    Err(Error::protocol(format!("dictionary lacks {name}")))
}

fn build_schema_table(
    entries: &serde_json::Map<String, serde_json::Value>,
) -> Result<Vec<Option<MessageSchema>>> {
    let mut table: Vec<Option<MessageSchema>> = Vec::new();
    for (fmt, id_val) in entries {
        let id = id_val
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .filter(|&v| v < 256)
            .ok_or_else(|| Error::protocol(format!("invalid message id for {fmt}")))?;
        let mut params = Vec::new();
        for tok in fmt.split_whitespace().skip(1) {
            let (_, spec) = tok
                .split_once('=')
                .ok_or_else(|| Error::protocol(format!("malformed format token {tok}")))?;
            let pt = match spec {
                "%u" | "%i" | "%hu" | "%hi" | "%c" => ParamType::VarInt,
                "%*s" | "%.*s" | "%s" => ParamType::Bytes,
                other => {
                    return Err(Error::protocol(format!(
                        "unsupported Klipper format specifier {other} in {fmt}"
                    )));
                }
            };
            params.push(pt);
        }
        if table.len() <= id {
            table.resize(id + 1, None);
        }
        table[id] = Some(MessageSchema { params });
    }
    Ok(table)
}

fn skip_params(data: &[u8], pos: &mut usize, params: &[ParamType]) -> Result<()> {
    for &pt in params {
        match pt {
            ParamType::VarInt => {
                let _ = decode_uint(data, pos)?;
            }
            ParamType::Bytes => {
                let len = *data
                    .get(*pos)
                    .ok_or_else(|| Error::protocol("truncated string length"))?
                    as usize;
                *pos += 1;
                if *pos + len > data.len() {
                    return Err(Error::protocol("truncated string payload"));
                }
                *pos += len;
            }
        }
    }
    Ok(())
}

fn format_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_STOCK_DICT: &str = r#"{
        "version": "v0.9.1-616-g28f60f7e-dirty-20220408_035823-fluiddpi",
        "commands": {
            "identify offset=%u count=%c": 1,
            "allocate_oids count=%c": 18,
            "config_digital_out oid=%c pin=%u value=%c default_value=%c max_duration=%u": 21,
            "reset_step_clock oid=%c clock=%u": 25,
            "reset": 34,
            "emergency_stop": 36,
            "get_clock": 40,
            "config_stepper oid=%c step_pin=%c dir_pin=%c invert_step=%c": 42,
            "get_config": 59,
            "config_tmcuart oid=%c rx_pin=%u pull_up=%c tx_pin=%u bit_time=%u": 61,
            "tmcuart_send oid=%c write=%*s read=%c": 41
        },
        "responses": {
            "identify_response offset=%u data=%.*s": 0,
            "clock clock=%u": 71,
            "config is_config=%c crc=%u move_count=%hu is_shutdown=%c": 72,
            "tmcuart_response oid=%c read=%*s": 86
        },
        "config": {
            "CLOCK_FREQ": 180000000,
            "MCU": "stm32f446xx",
            "ADC_MAX": 4095,
            "STEP_DELAY": 2,
            "RESERVE_PINS_USB": "PA11,PA12",
            "RESERVE_PINS_crystal": "PH0,PH1"
        },
        "enumerations": {
            "pin": {
                "ADC_TEMPERATURE": 254,
                "PA0": [0, 16],
                "PB0": [16, 16],
                "PG0": [96, 16],
                "PH0": [112, 16]
            }
        }
    }"#;

    #[test]
    fn v14_dictionary_applies_r528_and_protocol_schemas() {
        let adapter =
            ProtocolAdapter::from_dictionary(SAMPLE_STOCK_DICT, CompatMode::V14R528).unwrap();
        let raw =
            miniz_oxide::inflate::decompress_to_vec_zlib(adapter.patched_zlib()).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(v["config"]["CLOCK_FREQ"], 200_000_000);
        assert_eq!(v["config"]["RECEIVE_WINDOW"], DSP_RECEIVE_WINDOW);
        assert!(v["config"].get("RESERVE_PINS_USB").is_none());
        assert!(v["config"].get("RESERVE_PINS_crystal").is_none());
        assert_eq!(v["enumerations"]["pin"]["PB0"], serde_json::json!([32, 32]));
        assert_eq!(v["enumerations"]["pin"]["PG0"], serde_json::json!([192, 32]));
        assert!(v["enumerations"]["pin"].get("PH0").is_none());
        assert_eq!(v["responses"][MODERN_CONFIG_RESP], 72);
        assert!(v["responses"].get(STOCK_CONFIG_RESP).is_none());
        assert_eq!(v["commands"][MODERN_STEPPER_CMD], 42);
        assert!(v["commands"].get(STOCK_STEPPER_CMD).is_none());
        // Must not fabricate unsupported features or advertise unsafe in-RAM reset.
        assert!(v["config"].get("STEPPER_STEP_BOTH_EDGE").is_none());
        assert!(v["config"].get("STEPPER_BOTH_EDGE").is_none());
        assert!(v["commands"].get("reset").is_none());
    }

    #[test]
    fn translates_packed_config_stepper_and_preserves_siblings() {
        let mut adapter =
            ProtocolAdapter::from_dictionary(SAMPLE_STOCK_DICT, CompatMode::V14R528).unwrap();
        // Pack allocate_oids(10) + config_stepper(oid=1, step=129, dir=128, inv=0, pulse=20) + reset_step_clock(oid=1, clock=0)
        let mut payload = Vec::new();
        payload.extend_from_slice(&[18, 10]);
        encode_uint(42, &mut payload);
        encode_uint(1, &mut payload);
        encode_uint(129, &mut payload); // PE1
        encode_uint(128, &mut payload); // PE0
        encode_uint(0, &mut payload);
        encode_uint(20, &mut payload); // 100ns at 200MHz (TMC2209 default)
        encode_uint(25, &mut payload);
        encode_uint(1, &mut payload);
        encode_uint(0, &mut payload);

        let frame = encode_frame(5, &payload);
        let mut out = VecDeque::new();
        let ev = adapter.process_host(&frame, &mut out).unwrap();
        assert!(!ev.saw_reset);

        let out_bytes: Vec<u8> = out.into_iter().collect();
        assert_eq!(check_frame(&out_bytes), out_bytes.len() as isize);
        assert_eq!(out_bytes[1] & MESSAGE_SEQ_MASK, 5);
        let got_payload = &out_bytes[2..out_bytes.len() - MESSAGE_TRAILER_SIZE];

        let mut expected = Vec::new();
        expected.extend_from_slice(&[18, 10]);
        encode_uint(42, &mut expected);
        encode_uint(1, &mut expected);
        encode_uint(129, &mut expected);
        encode_uint(128, &mut expected);
        encode_uint(0, &mut expected);
        encode_uint(25, &mut expected);
        encode_uint(1, &mut expected);
        encode_uint(0, &mut expected);
        assert_eq!(got_payload, expected.as_slice());
    }

    #[test]
    fn rejects_unsupported_stepper_both_edge_and_excessive_pulse() {
        let mut adapter =
            ProtocolAdapter::from_dictionary(SAMPLE_STOCK_DICT, CompatMode::V14R528).unwrap();

        // invert_step = -1 (0xff) must be rejected.
        let mut p1 = Vec::new();
        encode_uint(42, &mut p1);
        encode_uint(0, &mut p1);
        encode_uint(129, &mut p1);
        encode_uint(128, &mut p1);
        encode_uint(0xffff_ffff, &mut p1);
        encode_uint(0, &mut p1);
        let mut out = VecDeque::new();
        assert!(adapter.process_host(&encode_frame(1, &p1), &mut out).is_err());

        // step_pulse_ticks = 2000 (10us > 2us) must be rejected.
        let mut p2 = Vec::new();
        encode_uint(42, &mut p2);
        encode_uint(0, &mut p2);
        encode_uint(129, &mut p2);
        encode_uint(128, &mut p2);
        encode_uint(0, &mut p2);
        encode_uint(2000, &mut p2);
        assert!(adapter.process_host(&encode_frame(2, &p2), &mut out).is_err());
    }

    #[test]
    fn translates_config_response_field_order_even_when_packed() {
        let mut adapter =
            ProtocolAdapter::from_dictionary(SAMPLE_STOCK_DICT, CompatMode::V14R528).unwrap();
        // Pack clock(123456) + DSP config(is_config=1, crc=0xdeadbeef, move_count=2048, is_shutdown=0)
        let mut payload = Vec::new();
        encode_uint(71, &mut payload);
        encode_uint(123_456, &mut payload);
        encode_uint(72, &mut payload);
        encode_uint(1, &mut payload);
        encode_uint(0xdead_beef, &mut payload);
        encode_uint(2048, &mut payload);
        encode_uint(0, &mut payload);

        let frame = encode_frame(9, &payload);
        let mut out = VecDeque::new();
        adapter.process_dsp(&frame, &mut out);
        let out_bytes: Vec<u8> = out.into_iter().collect();
        assert_eq!(check_frame(&out_bytes), out_bytes.len() as isize);
        assert_eq!(out_bytes[1] & MESSAGE_SEQ_MASK, 9);

        let p = &out_bytes[2..out_bytes.len() - MESSAGE_TRAILER_SIZE];
        let mut pos = 0;
        assert_eq!(decode_uint(p, &mut pos).unwrap(), 71);
        assert_eq!(decode_uint(p, &mut pos).unwrap(), 123_456);
        assert_eq!(decode_uint(p, &mut pos).unwrap(), 72);
        assert_eq!(decode_byte(p, &mut pos).unwrap(), 1); // is_config
        assert_eq!(decode_uint(p, &mut pos).unwrap(), 0xdead_beef); // crc
        assert_eq!(decode_byte(p, &mut pos).unwrap(), 0); // is_shutdown (swapped!)
        assert_eq!(decode_short(p, &mut pos).unwrap(), 2048); // move_count (swapped!)
        assert_eq!(pos, p.len());
    }

    #[test]
    fn rewrites_identify_chunks_even_beyond_raw_dsp_length() {
        let mut adapter =
            ProtocolAdapter::from_dictionary(SAMPLE_STOCK_DICT, CompatMode::V14R528).unwrap();
        let total = adapter.patched_zlib().len();
        let mut collected = Vec::new();
        let mut offset = 0usize;
        let mut seq = 0u8;
        loop {
            let mut req = vec![1];
            encode_uint(offset as u32, &mut req);
            req.push(40);
            let mut host_out = VecDeque::new();
            adapter
                .process_host(&encode_frame(seq, &req), &mut host_out)
                .unwrap();

            // Simulate DSP returning empty past a much shorter raw blob.
            let mut dsp_resp = vec![RESP_IDENTIFY];
            encode_uint(offset as u32, &mut dsp_resp);
            dsp_resp.push(0); // empty from DSP!
            let mut dsp_out = VecDeque::new();
            adapter.process_dsp(&encode_frame((seq + 1) & 0x0f, &dsp_resp), &mut dsp_out);
            let frame: Vec<u8> = dsp_out.into_iter().collect();
            let payload = &frame[2..frame.len() - MESSAGE_TRAILER_SIZE];
            let mut pos = 1;
            assert_eq!(decode_uint(payload, &mut pos).unwrap() as usize, offset);
            let chunk = decode_string(payload, &mut pos).unwrap();
            if chunk.is_empty() {
                break;
            }
            collected.extend_from_slice(&chunk);
            offset += chunk.len();
            seq = (seq + 1) & 0x0f;
        }
        assert_eq!(collected.len(), total);
        assert_eq!(collected.as_slice(), adapter.patched_zlib());
    }

    #[test]
    fn detects_host_reset_command() {
        let mut adapter =
            ProtocolAdapter::from_dictionary(SAMPLE_STOCK_DICT, CompatMode::LegacyR528).unwrap();
        let mut out = VecDeque::new();
        let ev = adapter.process_host(&encode_frame(3, &[34]), &mut out).unwrap();
        assert!(ev.saw_reset);
    }

    #[test]
    fn tunes_config_tmcuart_bit_time_for_r528_dsp() {
        let mut adapter =
            ProtocolAdapter::from_dictionary(SAMPLE_STOCK_DICT, CompatMode::V14R528).unwrap();
        // Klipper v0.14.0 sends bit_time = 5000 (40 kbaud at 200 MHz).
        let mut payload = Vec::new();
        encode_uint(61, &mut payload);
        encode_uint(4, &mut payload); // oid
        encode_uint(133, &mut payload); // PE5 rx_pin
        encode_uint(0, &mut payload); // pull_up
        encode_uint(132, &mut payload); // PE4 tx_pin
        encode_uint(5000, &mut payload); // 40 kbaud

        let frame = encode_frame(7, &payload);
        let mut out = VecDeque::new();
        adapter.process_host(&frame, &mut out).unwrap();
        let out_bytes: Vec<u8> = out.into_iter().collect();
        assert_eq!(check_frame(&out_bytes), out_bytes.len() as isize);
        let p = &out_bytes[2..out_bytes.len() - MESSAGE_TRAILER_SIZE];
        let mut pos = 0;
        assert_eq!(decode_uint(p, &mut pos).unwrap(), 61);
        assert_eq!(decode_byte(p, &mut pos).unwrap(), 4);
        assert_eq!(decode_uint(p, &mut pos).unwrap(), 133);
        assert_eq!(decode_byte(p, &mut pos).unwrap(), 0);
        assert_eq!(decode_uint(p, &mut pos).unwrap(), 132);
        assert_eq!(decode_uint(p, &mut pos).unwrap(), DSP_CLOCK_FREQ_HZ / DEFAULT_TMCUART_BAUD);
        assert_eq!(pos, p.len());
    }

    #[test]
    fn reset_via_host_advertises_and_intercepts_without_forwarding() {
        let opts = ProtocolOptions {
            tmcuart_min_bit_time: 22_222,
            reset_via_host: true,
        };
        let mut adapter =
            ProtocolAdapter::from_dictionary_with_options(SAMPLE_STOCK_DICT, CompatMode::V14R528, opts)
                .unwrap();
        let raw = miniz_oxide::inflate::decompress_to_vec_zlib(adapter.patched_zlib()).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(v["commands"]["reset"], 34);

        let mut out = VecDeque::new();
        let ev = adapter.process_host(&encode_frame(4, &[34]), &mut out).unwrap();
        assert!(ev.saw_reset);
        // Must NOT emit the broken in-RAM DSP reset frame to the DSP!
        assert!(out.is_empty());
    }

    // Klipper v0.14.0 `_encode_read(0xf5, 0, 0x6f)` and the matching reply.
    const TMC_READ_DRV_STATUS: [u8; 5] = [0xea, 0x03, 0xe8, 0xad, 0xe1];
    const TMC_REPLY_DRV_STATUS: [u8; 10] = [0x0a, 0xfa, 0xef, 0x2d, 0xc0, 0x00, 0x02, 0x08, 0x20, 0xe8];

    fn tmcuart_send(adapter: &mut ProtocolAdapter, oid: u8, write: &[u8], read: u8) {
        let mut payload = Vec::new();
        encode_uint(41, &mut payload);
        encode_uint(u32::from(oid), &mut payload);
        payload.push(write.len() as u8);
        payload.extend_from_slice(write);
        encode_uint(u32::from(read), &mut payload);
        let frame = encode_frame(2, &payload);
        let mut out = VecDeque::new();
        adapter.process_host(&frame, &mut out).unwrap();
        // Requests always reach the DSP unchanged.
        assert_eq!(out.into_iter().collect::<Vec<u8>>(), frame);
    }

    fn tmcuart_reply(adapter: &mut ProtocolAdapter, oid: u8, read: &[u8], extra_clock: bool) -> Vec<u8> {
        let mut payload = Vec::new();
        if extra_clock {
            encode_uint(71, &mut payload);
            encode_uint(123_456, &mut payload);
        }
        encode_uint(86, &mut payload);
        encode_uint(u32::from(oid), &mut payload);
        payload.push(read.len() as u8);
        payload.extend_from_slice(read);
        let mut out = VecDeque::new();
        adapter.process_dsp(&encode_frame(3, &payload), &mut out);
        out.into_iter().collect()
    }

    #[test]
    fn passes_valid_tmcuart_read_reply() {
        let mut adapter =
            ProtocolAdapter::from_dictionary(SAMPLE_STOCK_DICT, CompatMode::V14R528).unwrap();
        tmcuart_send(&mut adapter, 4, &TMC_READ_DRV_STATUS, 10);
        let out = tmcuart_reply(&mut adapter, 4, &TMC_REPLY_DRV_STATUS, false);
        let mut payload = vec![86, 4, 10];
        payload.extend_from_slice(&TMC_REPLY_DRV_STATUS);
        assert_eq!(out, encode_frame(3, &payload));
        assert_eq!(adapter.tmcuart_corrupted(), 0);
    }

    #[test]
    fn forwards_corrupted_tmcuart_read_reply_and_counts_it() {
        let mut adapter =
            ProtocolAdapter::from_dictionary(SAMPLE_STOCK_DICT, CompatMode::V14R528).unwrap();
        tmcuart_send(&mut adapter, 4, &TMC_READ_DRV_STATUS, 10);
        let mut bad = TMC_REPLY_DRV_STATUS;
        bad[5] ^= 0x10;

        // Forward corrupted reply unchanged so Klipper sees the bad CRC in ~11 ms
        // instead of hitting RetryAsyncCommand's 0.5 s / 5 s timeout.
        let out = tmcuart_reply(&mut adapter, 4, &bad, false);
        let mut expected_bad = vec![86, 4, 10];
        expected_bad.extend_from_slice(&bad);
        assert_eq!(out, encode_frame(3, &expected_bad));

        // Real 5-byte DSP ACKs/NAKs still pass through untouched.
        let mut real_ack_out = VecDeque::new();
        let real_ack = encode_frame(3, &[]);
        adapter.process_dsp(&real_ack, &mut real_ack_out);
        assert_eq!(real_ack_out.into_iter().collect::<Vec<u8>>(), real_ack);

        // Multi-message frame with an empty corrupted reply also forwards intact.
        tmcuart_send(&mut adapter, 4, &TMC_READ_DRV_STATUS, 10);
        let out = tmcuart_reply(&mut adapter, 4, &[], true);
        let mut expected_multi = Vec::new();
        encode_uint(71, &mut expected_multi);
        encode_uint(123_456, &mut expected_multi);
        expected_multi.extend_from_slice(&[86, 4, 0]);
        assert_eq!(out, encode_frame(3, &expected_multi));
        assert_eq!(adapter.tmcuart_corrupted(), 2);

        // Klipper's immediate retry gets a good reply through without incrementing.
        tmcuart_send(&mut adapter, 4, &TMC_READ_DRV_STATUS, 10);
        let out = tmcuart_reply(&mut adapter, 4, &TMC_REPLY_DRV_STATUS, false);
        assert_eq!(check_frame(&out), out.len() as isize);
        assert!(out.len() > MESSAGE_MIN);
        assert_eq!(adapter.tmcuart_corrupted(), 2);
    }

    #[test]
    fn strips_retransmit_leading_sync_before_valid_frames() {
        let mut adapter =
            ProtocolAdapter::from_dictionary(SAMPLE_STOCK_DICT, CompatMode::V14R528).unwrap();
        // Max-size 64-byte frame (59-byte payload) that triggers dsp0A.bin's
        // `expected = len + 1 > 64` bug if preceded by Klipper's retransmit 0x7e.
        let max_payload = vec![40u8; MESSAGE_MAX - MESSAGE_MIN];
        let max_frame = encode_frame(6, &max_payload);
        assert_eq!(max_frame.len(), MESSAGE_MAX);

        let mut retransmit = vec![MESSAGE_SYNC];
        retransmit.extend_from_slice(&max_frame);
        let mut out = VecDeque::new();
        adapter.process_host(&retransmit, &mut out).unwrap();
        assert_eq!(out.into_iter().collect::<Vec<u8>>(), max_frame);

        // Also handle split delivery (leading 0x7e in one read, frame in next)
        // and multiple leading 0x7e bytes.
        let small = encode_frame(7, &[40]);
        let mut out = VecDeque::new();
        adapter.process_host(&[MESSAGE_SYNC, MESSAGE_SYNC], &mut out).unwrap();
        assert!(out.is_empty());
        adapter.process_host(&small[..3], &mut out).unwrap();
        assert!(out.is_empty());
        adapter.process_host(&small[3..], &mut out).unwrap();
        assert_eq!(out.into_iter().collect::<Vec<u8>>(), small);
    }

    #[test]
    fn leaves_tmcuart_write_replies_and_unknown_oids_alone() {
        let mut adapter =
            ProtocolAdapter::from_dictionary(SAMPLE_STOCK_DICT, CompatMode::V14R528).unwrap();
        // A register write expects no data back.
        tmcuart_send(&mut adapter, 4, &[0xea, 0x03, 0xe8, 0x3d, 0xc0, 0, 2, 8, 0x20, 0xf2], 0);
        let out = tmcuart_reply(&mut adapter, 4, &[], false);
        assert_eq!(out, encode_frame(3, &[86, 4, 0]));
        // No request seen for this oid: nothing to check against.
        let out = tmcuart_reply(&mut adapter, 5, &[1, 2, 3], false);
        assert_eq!(out, encode_frame(3, &[86, 5, 3, 1, 2, 3]));
        assert_eq!(adapter.tmcuart_corrupted(), 0);
    }

}
