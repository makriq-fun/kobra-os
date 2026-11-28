use std::io::Write;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Level {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
    Trace = 4,
}

static LEVEL: AtomicU8 = AtomicU8::new(Level::Info as u8);
static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);

pub fn set_level(level: Level) {
    LEVEL.store(level as u8, Ordering::Relaxed);
}

pub fn level() -> Level {
    match LEVEL.load(Ordering::Relaxed) {
        0 => Level::Error,
        1 => Level::Warn,
        2 => Level::Info,
        3 => Level::Debug,
        _ => Level::Trace,
    }
}

fn stamp() -> String {
    let ms = START.elapsed().as_millis();
    format!("{:>8}.{:03}", ms / 1000, ms % 1000)
}

pub fn log_args(level: Level, args: std::fmt::Arguments<'_>) {
    if level > self::level() {
        return;
    }
    let tag = match level {
        Level::Error => "ERR ",
        Level::Warn => "WARN",
        Level::Info => "INFO",
        Level::Debug => "DBG ",
        Level::Trace => "TRC ",
    };
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err, "[{}] {} {}", stamp(), tag, args);
}

#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => { $crate::log::log_args($crate::log::Level::Error, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => { $crate::log::log_args($crate::log::Level::Warn, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => { $crate::log::log_args($crate::log::Level::Info, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! log_debug {
    ($($arg:tt)*) => { $crate::log::log_args($crate::log::Level::Debug, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! log_trace {
    ($($arg:tt)*) => { $crate::log::log_args($crate::log::Level::Trace, format_args!($($arg)*)) };
}
