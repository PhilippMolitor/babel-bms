//! Which feature uses which pin, as chosen in the setup app (`PINS`).
//!
//! A new board has every feature off. Giving a feature its pins switches it
//! on; the tables of what each board offers and the checks are in the
//! `board-pins` crate. A part built into the board has fixed pins and is
//! switched on by giving its feature exactly those. Pins are handed out once, at start-up, so new pins
//! save and restart the board. Taking pins away mostly doesn't: CAN and the
//! UART stop, and the light goes dark.

use core::cell::Cell;

use bms_console::{CanUpdate, Pins, PinsStatus, PinsUpdate, Reply};
use board_pins::{Feature, Hold};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use esp_hal::gpio::{AnyPin, Input, InputConfig, Level, Output, OutputConfig, OutputSignal};

use crate::board::PINS as BOARD;
use crate::console;
use crate::log::{info, warn};
use crate::storage::STORAGE;

/// The pins in use since start-up.
static RUNNING: Mutex<CriticalSectionRawMutex, Cell<Option<Pins>>> = Mutex::new(Cell::new(None));
/// `PINS` commands from the console, handled by [`settings_task`].
static UPDATES: Channel<CriticalSectionRawMutex, PinsUpdate, 2> = Channel::new();

/// Reads the pins from flash, before anything takes one.
pub async fn load() -> Pins {
    let pins = match STORAGE.lock().await.as_mut() {
        Some(s) => s.load_pins(),
        // Nothing can be saved: nothing is switched on either.
        None => Pins::default(),
    };
    let pins = match pins.check(&BOARD) {
        Ok(()) => pins,
        // Saved by firmware for another board.
        Err(e) => {
            warn!("saved pins: {}; every feature stays off", e);
            Pins::default()
        }
    };
    RUNNING.lock(|r| r.set(Some(pins)));
    pins
}

/// A pin [`load`] returned, for the one feature it belongs to.
pub fn take(gpio: u8) -> AnyPin<'static> {
    // Safety: `Pins::check` made sure that the pin exists on this board and
    // that one feature has it, or it is one a built-in part needs held,
    // which `check` gives to nobody. `main` hands each feature its pins once, and
    // touches no other pins than the board's own BOOT and USB, which
    // `check` refuses. The display takes its pins again for every try,
    // after dropping the last one's.
    unsafe { AnyPin::steal(gpio) }
}

/// Sends the debug log to its pin, or to none. The chip's ROM starts UART0
/// on the board's usual log pin.
pub fn route_log(pin: Option<u8>) {
    if pin == Some(BOARD.log) {
        return;
    }
    // An input until another feature sets it up.
    let _ = Input::new(take(BOARD.log), InputConfig::default());
    if let Some(gpio) = pin {
        let out = Output::new(take(gpio), Level::High, OutputConfig::default());
        OutputSignal::U0TXD.connect_to(&out.into_peripheral_output());
    }
}

/// Powers the built-in parts that are on, or takes them out of standby,
/// before anything talks to them. Until the next restart: a part switched
/// off without one keeps its power.
pub fn hold(pins: &Pins) {
    for h in BOARD.holds(pins) {
        let level = match h {
            Hold::Low(_) => Level::Low,
            Hold::High(_) => Level::High,
        };
        // The pin keeps its level: esp-hal resets nothing when this goes.
        let _ = Output::new(take(h.gpio()), level, OutputConfig::default());
    }
}

/// Queues a `PINS` command; `Err` when the queue is full.
pub fn command(update: PinsUpdate) -> Result<(), ()> {
    UPDATES.try_send(update).map_err(|_| ())
}

/// Answers and applies `PINS` commands.
#[embassy_executor::task]
pub async fn settings_task(mut saved: Pins) {
    loop {
        let update = UPDATES.receive().await;
        let next = update.apply(saved);
        if let Err(e) = next.check(&BOARD) {
            console::reply(Reply::error(&bms_console::MsgWriter::format(format_args!(
                "{e}"
            ))));
            continue;
        }
        if next != saved {
            let ok = match STORAGE.lock().await.as_mut() {
                Some(s) => s.save_pins(&next),
                None => false,
            };
            if !ok {
                console::reply(Reply::error("saving the pins failed"));
                continue;
            }
            // A feature without pins is off, in its own settings too.
            let lost = |f| saved.get(f).is_some() && next.get(f).is_none();
            if lost(Feature::Can) {
                crate::can::command(CanUpdate {
                    enabled: Some(false),
                    ..Default::default()
                });
            }
            if lost(Feature::Uart) {
                crate::link::use_bluetooth().await;
            }
            crate::led::set_on(next.light);
            saved = next;
        }
        let restart = RUNNING
            .lock(|r| r.get())
            .is_some_and(|r| next.needs_restart(&r));
        console::reply(Reply::Pins(PinsStatus {
            pins: next,
            restart,
        }));
        if restart {
            info!("pins changed, restarting");
            crate::boot::restart_for_settings().await
        }
    }
}
