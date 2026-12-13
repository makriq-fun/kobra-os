//! Transport bridge between the factory Klipper-compatible DSP and an
//! upstream Klipper host (`v0.14.0+`).
//!
//! Layers:
//! - `dsp` / `ring` / `kbuf` / `share` / `rpmsg`: hardware DSP ring transport
//! - `klipper`: Klipper framing, CRC16-CCITT, VLQ encoding, and diagnostic client
//! - `protocol`: schema-driven R528 + Klipper v0.14.0 wire protocol adapter
//! - `tmcuart`: TMC2209 UART frame checks for corrupted DSP register reads
//! - `bridge`: single-threaded PTY <-> DSP pump with reconnect & reset handling

pub mod bridge;
pub mod dsp;
pub mod error;
pub mod ffi;
pub mod host;
pub mod kbuf;
pub mod klipper;
pub mod kmsg;
pub mod lock;
pub mod log;
pub mod proc;
pub mod protocol;
pub mod pty;
pub mod qualify;
pub mod ring;
pub mod rpmsg;
pub mod share;
pub mod sim;
pub mod stock_observe;
pub mod time;
pub mod tmcuart;
pub mod watchdog;

pub use error::{Error, Result};
