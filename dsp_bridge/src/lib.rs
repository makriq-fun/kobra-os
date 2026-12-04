//! Transport bridge between the factory Klipper-compatible DSP and a stock
//! Klipper host.
//!
//! The public surface is intentionally small: `dsp` owns the hardware
//! transport, `klipper` contains the wire protocol, and `bridge` runs the
//! PTY pump.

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
pub mod pty;
pub mod ring;
pub mod rpmsg;
pub mod share;
pub mod stock_observe;
pub mod time;
pub mod watchdog;

pub use error::{Error, Result};
pub mod qualify;
pub mod sim;
