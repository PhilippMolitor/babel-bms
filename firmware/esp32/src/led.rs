//! Status LED and the BOOT button.
//!
//! The ESP32-S3 boards have a WS2812 RGB LED (pin in `board.rs`), driven by
//! the RMT:
//!
//! | LED | Meaning |
//! |---|---|
//! | blue, fast blink | scanning or pairing for the setup app |
//! | yellow, slow blink | paired, connecting to the BMS |
//! | green | connected, data flowing |
//! | short white flash every 3 s | no BMS set up |
//! | red | the BMS is password protected and no PIN worked |
//!
//! While the WiFi hotspot is on, each pattern starts with a short cyan
//! flash; a firmware update over WiFi shows fast purple.
//!
//! The ESP32-C3 SuperMini has a blue LED instead, on a plain pin. It shows
//! the same rhythms in one colour; "connected" and "locked" both light it
//! steadily in colour, so there "locked" is three quick flashes and a pause,
//! and a firmware update over WiFi is a fast flicker.
//!
//! The light can be switched off in the setup app (`pins.rs`), which frees
//! its pin.
//!
//! Holding the BOOT button (GPIO0; GPIO9 on the ESP32-C3) for 3 s forgets
//! the paired BMS. Pairing with another one takes the setup app.

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use crate::log::info;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_hal::gpio::{AnyPin, Input, InputConfig, Pull};

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
#[repr(u8)]
pub enum Status {
    Idle = 0,
    Discovering = 1,
    Connecting = 2,
    Connected = 3,
    Locked = 4,
}

static STATUS: AtomicU8 = AtomicU8::new(Status::Idle as u8);
/// Switched on in the setup app.
static ON: AtomicBool = AtomicBool::new(true);
/// Raised when [`ON`] changes, to go dark at once.
static SWITCHED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static UPDATING: AtomicBool = AtomicBool::new(false);

/// A firmware update over WiFi is being written.
pub fn set_updating(on: bool) {
    UPDATING.store(on, Ordering::Relaxed);
}

/// Switches the light on or off.
pub fn set_on(on: bool) {
    ON.store(on, Ordering::Relaxed);
    SWITCHED.signal(());
}

pub fn set(status: Status) {
    STATUS.store(status as u8, Ordering::Relaxed);
}

fn get() -> Status {
    match STATUS.load(Ordering::Relaxed) {
        1 => Status::Discovering,
        2 => Status::Connecting,
        3 => Status::Connected,
        4 => Status::Locked,
        _ => Status::Idle,
    }
}

/// Kept dim: the LED is bright and sits next to the USB port.
type Rgb = (u8, u8, u8);
const OFF: Rgb = (0, 0, 0);
const BLUE: Rgb = (0, 0, 24);
const YELLOW: Rgb = (20, 12, 0);
const GREEN: Rgb = (0, 18, 0);
const WHITE: Rgb = (12, 12, 12);
const RED: Rgb = (24, 0, 0);
const CYAN: Rgb = (0, 14, 14);
const PURPLE: Rgb = (16, 0, 20);

/// One status pattern: colours and how long each shows (ms), repeated.
type Steps = &'static [(Rgb, u64)];

/// Whether the board's LED shows colours. A one-colour LED shows any
/// colour as on, so the patterns that differ only by colour get their own
/// blink rhythm there.
const RGB: bool = cfg!(not(feature = "esp32c3"));

fn steps(status: Status) -> Steps {
    match status {
        Status::Discovering => &[(BLUE, 125), (OFF, 125)],
        Status::Connecting => &[(YELLOW, 500), (OFF, 500)],
        Status::Connected => &[(GREEN, 1000)],
        // One colour: three quick flashes, then a pause.
        Status::Locked if !RGB => &[
            (RED, 100),
            (OFF, 100),
            (RED, 100),
            (OFF, 100),
            (RED, 100),
            (OFF, 1000),
        ],
        Status::Locked => &[(RED, 1000)],
        Status::Idle => &[(WHITE, 50), (OFF, 2950)],
    }
}

/// A firmware update over WiFi (one colour: a fast flicker).
const UPDATING_STEPS: Steps = if RGB {
    &[(PURPLE, 100), (OFF, 100)]
} else {
    &[(PURPLE, 40), (OFF, 40)]
};

/// Shows the status patterns on `show` forever.
async fn run(mut show: impl FnMut(Rgb)) {
    loop {
        if !ON.load(Ordering::Relaxed) {
            show(OFF);
            SWITCHED.wait().await;
            continue;
        }
        if UPDATING.load(Ordering::Relaxed) {
            for &(c, ms) in UPDATING_STEPS {
                show(c);
                Timer::after_millis(ms).await;
            }
            continue;
        }
        if crate::wifi::on() {
            show(CYAN);
            Timer::after_millis(80).await;
            show(OFF);
            Timer::after_millis(120).await;
        }
        for &(c, ms) in steps(get()) {
            show(c);
            if with_timeout(Duration::from_millis(ms), SWITCHED.wait())
                .await
                .is_ok()
            {
                break;
            }
        }
    }
}

#[cfg(feature = "esp32s3")]
mod ws2812 {
    use esp_hal::gpio::Level;
    use esp_hal::rmt::PulseCode;

    // RMT ticks at 10 MHz: 100 ns per tick.
    const T0H: u16 = 4;
    const T0L: u16 = 8;
    const T1H: u16 = 8;
    const T1L: u16 = 4;

    /// The 24 pulses for one WS2812 pixel (GRB, MSB first).
    pub fn pixel((r, g, b): super::Rgb) -> [PulseCode; 24] {
        let grb = (g as u32) << 16 | (r as u32) << 8 | b as u32;
        core::array::from_fn(|i| {
            if grb & (1 << (23 - i)) != 0 {
                PulseCode::new(Level::High, T1H, Level::Low, T1L)
            } else {
                PulseCode::new(Level::High, T0H, Level::Low, T0L)
            }
        })
    }
}

/// The ESP32-S3 boards' WS2812 RGB LED, driven by the RMT.
#[cfg(feature = "esp32s3")]
#[embassy_executor::task]
pub async fn led_task(
    rmt: esp_hal::peripherals::RMT<'static>,
    ch: esp_hal::peripherals::RMT_CH0<'static>,
    pin: AnyPin<'static>,
) {
    use crate::log::warn;
    use esp_hal::rmt::{Rmt, RmtConfig, TxConfig};
    use esp_hal::time::Rate;

    let rmt = match Rmt::new(rmt, RmtConfig::default()) {
        Ok(r) => r,
        Err(e) => return warn!("LED: RMT init failed: {}", e),
    };
    let config = TxConfig::default().with_tick_rate(Rate::from_mhz(10));
    let mut led = match rmt.tx_channel(ch, config) {
        Ok(c) => c.with_pin(pin),
        Err(e) => return warn!("LED: RMT channel failed: {}", e),
    };
    run(|c| {
        let _ = led.transmit(&ws2812::pixel(c));
    })
    .await
}

/// The ESP32-C3 SuperMini's one-colour LED, lit when its pin is low.
#[cfg(feature = "esp32c3")]
#[embassy_executor::task]
pub async fn led_task(pin: AnyPin<'static>) {
    use esp_hal::gpio::{Level, Output, OutputConfig};

    let mut led = Output::new(pin, Level::High, OutputConfig::default());
    run(|c| led.set_level(if c == OFF { Level::High } else { Level::Low })).await
}

/// How long BOOT must be held to forget the pairing.
const FORGET_HOLD: Duration = Duration::from_secs(3);

/// Watches the BOOT button; a long press asks the BLE task to forget the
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
        }
    }
}
