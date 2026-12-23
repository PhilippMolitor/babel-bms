//! Status LED and the BOOT button.
//!
//! What the light shows is in the `status-light` crate, the same for every
//! board. Here is only how an LED of each kind is driven: a WS2812 by the
//! RMT, a plain LED by its pin. The board's table (`board-pins`) says which
//! kind it has and where.
//!
//! The light can be switched off in the setup app (`pins.rs`), which frees
//! its pin.
//!
//! A short press of the BOOT button (GPIO0; GPIO9 on the ESP32-C3) silences
//! the alarms (`alarms.rs`). Holding it for 3 s forgets the paired BMS. Pairing with another one takes the setup app.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::log::{info, warn};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, with_timeout};
use esp_hal::gpio::{AnyPin, Input, InputConfig, Level, Output, OutputConfig, Pull};
use esp_hal::peripherals::{RMT, RMT_CH0};
use esp_hal::rmt::{PulseCode, Rmt, RmtConfig, TxConfig};
use esp_hal::time::Rate;
use status_light::{Color, ColorOrder, Kind, State};

pub use status_light::Status;

static STATUS: Mutex<CriticalSectionRawMutex, Status> = Mutex::new(Status::Idle);
/// Switched on in the setup app.
static ON: AtomicBool = AtomicBool::new(true);
static UPDATING: AtomicBool = AtomicBool::new(false);
/// Raised when one of the above changes, to show it at once.
static CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// A firmware update over WiFi is being written.
pub fn set_updating(on: bool) {
    UPDATING.store(on, Ordering::Relaxed);
    CHANGED.signal(());
}

/// Switches the light on or off.
pub fn set_on(on: bool) {
    ON.store(on, Ordering::Relaxed);
    CHANGED.signal(());
}

pub fn set(status: Status) {
    // Said again, it must not start the pattern over.
    if STATUS.lock(|s| core::mem::replace(s, status)) != status {
        CHANGED.signal(());
    }
}

/// Shows the patterns on `show` forever.
async fn run(mut show: impl FnMut(Option<Color>)) {
    loop {
        if !ON.load(Ordering::Relaxed) {
            show(None);
            CHANGED.wait().await;
            continue;
        }
        let state = State {
            status: STATUS.lock(|s| *s),
            hotspot: crate::wifi::on(),
            updating: UPDATING.load(Ordering::Relaxed),
        };
        for step in state.steps() {
            show(step.color);
            let changed = with_timeout(Duration::from_millis(step.ms), CHANGED.wait()).await;
            if changed.is_ok() {
                break;
            }
        }
    }
}

/// Drives the board's light, whatever its kind.
#[embassy_executor::task]
pub async fn led_task(
    kind: Kind,
    pin: AnyPin<'static>,
    rmt: RMT<'static>,
    channel: RMT_CH0<'static>,
) {
    match kind {
        Kind::Rgb(order) => rgb(order, pin, rmt, channel).await,
        Kind::Single { lit_low } => {
            let level = |lit: bool| Level::from(lit != lit_low);
            let mut led = Output::new(pin, level(false), OutputConfig::default());
            run(|c| led.set_level(level(c.is_some()))).await
        }
    }
}

// The RMT ticks at 10 MHz: 100 ns per tick.
const T0H: u16 = 4;
const T0L: u16 = 8;
const T1H: u16 = 8;
const T1L: u16 = 4;

/// The 24 pulses for one WS2812, most significant bit first.
fn pixel([a, b, c]: [u8; 3]) -> [PulseCode; 24] {
    let bits = u32::from_be_bytes([0, a, b, c]);
    core::array::from_fn(|i| {
        if bits & (1 << (23 - i)) != 0 {
            PulseCode::new(Level::High, T1H, Level::Low, T1L)
        } else {
            PulseCode::new(Level::High, T0H, Level::Low, T0L)
        }
    })
}

/// A WS2812, driven by the RMT.
async fn rgb(
    order: ColorOrder,
    pin: AnyPin<'static>,
    rmt: RMT<'static>,
    channel: RMT_CH0<'static>,
) {
    let rmt = match Rmt::new(rmt, RmtConfig::default()) {
        Ok(r) => r,
        Err(e) => return warn!("LED: RMT init failed: {}", e),
    };
    let config = TxConfig::default().with_tick_rate(Rate::from_mhz(10));
    let mut led = match rmt.tx_channel(channel, config) {
        Ok(c) => c.with_pin(pin),
        Err(e) => return warn!("LED: RMT channel failed: {}", e),
    };
    run(|c| {
        let _ = led.transmit(&pixel(order.bytes(c)));
    })
    .await
}

/// How long BOOT must be held to forget the pairing.
const FORGET_HOLD: Duration = Duration::from_secs(3);

/// Watches the BOOT button; a short press silences the alarms, a long one asks the BLE task to forget the
/// pairing.
#[embassy_executor::task]
pub async fn button_task(pin: AnyPin<'static>) {
    let mut button = Input::new(pin, InputConfig::default().with_pull(Pull::Up));
    loop {
        button.wait_for_falling_edge().await;
        let pressed = Instant::now();
        let held = with_timeout(FORGET_HOLD, button.wait_for_rising_edge())
            .await
            .is_err();
        if held && pressed.elapsed() >= FORGET_HOLD {
            info!("BOOT held: forgetting the paired BMS");
            crate::ble::request_forget();
            button.wait_for_high().await;
        } else {
            crate::alarms::silence();
        }
    }
}
