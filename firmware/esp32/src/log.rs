//! The firmware log, on two outputs.
//!
//! [`info!`], [`warn!`] and [`error!`] take `core::fmt` arguments. Each line
//! goes to the defmt log on UART0 (as before) and into a ring of the latest
//! lines, which the console sends to every link that asked with `LOG on=1`
//! (`console.rs`). So the web app shows the log over USB and over WiFi, with
//! no USB-UART adapter.
//!
//! Debug lines (`defmt::debug!`) stay on UART0 only: they are many, and the
//! console's one echoes commands, PINs included.

use core::cell::RefCell;
use core::fmt;

use bms_console::log::{Level, LogLine, LogRing, MsgWriter};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::Instant;

use crate::console::PerLink;

/// Lines kept for a page that opens later. Each takes about 170 bytes of
/// static RAM, which comes out of the main stack (docs/pitfalls.md).
const KEPT: usize = 40;

static RING: Mutex<CriticalSectionRawMutex, RefCell<LogRing<KEPT>>> =
    Mutex::new(RefCell::new(LogRing::new()));

/// Raised for each link when a line is added (one waiter per link).
pub static NEW: PerLink<Signal<CriticalSectionRawMutex, ()>> =
    PerLink::new(Signal::new(), Signal::new());

/// Logs one line; use the macros.
pub fn push(level: Level, args: fmt::Arguments<'_>) {
    let msg = MsgWriter::format(args);
    match level {
        Level::Info => defmt::info!("{=str}", msg.as_str()),
        Level::Warn => defmt::warn!("{=str}", msg.as_str()),
        Level::Error => defmt::error!("{=str}", msg.as_str()),
    }
    // About 49 days until it wraps; the app shows it as uptime.
    let ms = Instant::now().as_millis() as u32;
    RING.lock(|r| r.borrow_mut().push(LogLine { ms, level, msg }));
    for s in NEW.each() {
        s.signal(());
    }
}

/// The cursor that reads every line still kept.
pub fn oldest() -> u32 {
    RING.lock(|r| r.borrow().oldest())
}

/// The line at `cursor` (see [`LogRing::read`]).
pub fn read(cursor: u32) -> Option<bms_console::log::Read> {
    RING.lock(|r| r.borrow().read(cursor))
}

macro_rules! log_info {
    ($($t:tt)*) => {
        $crate::log::push(bms_console::log::Level::Info, format_args!($($t)*))
    };
}

macro_rules! log_warn {
    ($($t:tt)*) => {
        $crate::log::push(bms_console::log::Level::Warn, format_args!($($t)*))
    };
}

macro_rules! log_error {
    ($($t:tt)*) => {
        $crate::log::push(bms_console::log::Level::Error, format_args!($($t)*))
    };
}

// Renamed on export: a macro_rules `warn` clashes with the `#[warn]` attribute.
pub(crate) use {log_error as error, log_info as info, log_warn as warn};
