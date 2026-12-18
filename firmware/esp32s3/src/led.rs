//! Status LED and the BOOT button.
//!
//! Both boards have a WS2812 RGB LED (pin in `board.rs`), driven by the RMT:
//!
//! | LED | Meaning |
//! |---|---|
//! | blue, fast blink | looking for a BMS to pair with |
//! | yellow, slow blink | paired, connecting to the BMS |
//! | green | connected, data flowing |
//! | short white flash every 3 s | idle (no BMS found yet, or forgotten) |
//! | red | the BMS is password protected and no PIN worked |
//!
//! While the WiFi hotspot is on, each pattern starts with a short cyan
//! flash; a firmware update over WiFi shows fast purple.
//!
//! Holding the BOOT button (GPIO0) for 3 s forgets the paired BMS and looks
//! for a new one.

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use crate::log::{info, warn};
use embassy_time::{Duration, Instant, Timer};
use esp_hal::gpio::{AnyPin, Input, InputConfig, Level, Pull};
use esp_hal::peripherals::{GPIO0, RMT, RMT_CH0};
use esp_hal::rmt::{PulseCode, Rmt, RmtConfig, TxConfig};
use esp_hal::time::Rate;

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
static UPDATING: AtomicBool = AtomicBool::new(false);

/// A firmware update over WiFi is being written.
pub fn set_updating(on: bool) {
    UPDATING.store(on, Ordering::Relaxed);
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

/// RMT ticks at 10 MHz: 100 ns per tick.
const T0H: u16 = 4;
const T0L: u16 = 8;
const T1H: u16 = 8;
const T1L: u16 = 4;

/// The 24 pulses for one WS2812 pixel (GRB, MSB first).
fn pixel(r: u8, g: u8, b: u8) -> [PulseCode; 24] {
    let grb = (g as u32) << 16 | (r as u32) << 8 | b as u32;
    core::array::from_fn(|i| {
        if grb & (1 << (23 - i)) != 0 {
            PulseCode::new(Level::High, T1H, Level::Low, T1L)
        } else {
            PulseCode::new(Level::High, T0H, Level::Low, T0L)
        }
    })
}

/// Kept dim: the LED is bright and sits next to the USB port.
const OFF: (u8, u8, u8) = (0, 0, 0);
const BLUE: (u8, u8, u8) = (0, 0, 24);
const YELLOW: (u8, u8, u8) = (20, 12, 0);
const GREEN: (u8, u8, u8) = (0, 18, 0);
const WHITE: (u8, u8, u8) = (12, 12, 12);
const RED: (u8, u8, u8) = (24, 0, 0);
const CYAN: (u8, u8, u8) = (0, 14, 14);
const PURPLE: (u8, u8, u8) = (16, 0, 20);

#[embassy_executor::task]
pub async fn led_task(rmt: RMT<'static>, ch: RMT_CH0<'static>, pin: AnyPin<'static>) {
    let rmt = match Rmt::new(rmt, RmtConfig::default()) {
        Ok(r) => r,
        Err(e) => return warn!("LED: RMT init failed: {}", e),
    };
    let config = TxConfig::default().with_tick_rate(Rate::from_mhz(10));
    let mut led = match rmt.tx_channel(ch, config) {
        Ok(c) => c.with_pin(pin),
        Err(e) => return warn!("LED: RMT channel failed: {}", e),
    };
    let mut show = |(r, g, b): (u8, u8, u8)| {
        let _ = led.transmit(&pixel(r, g, b));
    };
    loop {
        if UPDATING.load(Ordering::Relaxed) {
            show(PURPLE);
            Timer::after_millis(100).await;
            show(OFF);
            Timer::after_millis(100).await;
            continue;
        }
        if crate::wifi::on() {
            show(CYAN);
            Timer::after_millis(80).await;
            show(OFF);
            Timer::after_millis(120).await;
        }
        let (color, on, off) = match get() {
            Status::Discovering => (BLUE, 125, 125),
            Status::Connecting => (YELLOW, 500, 500),
            Status::Connected => (GREEN, 1000, 0),
            Status::Locked => (RED, 1000, 0),
            Status::Idle => (WHITE, 50, 2950),
        };
        show(color);
        Timer::after_millis(on).await;
        if off > 0 {
            show(OFF);
            Timer::after_millis(off).await;
        }
    }
}

/// How long BOOT must be held to forget the pairing.
const FORGET_HOLD: Duration = Duration::from_secs(3);

/// Watches the BOOT button; a long press asks the BLE task to forget the
/// pairing and pair with the nearest BMS again.
#[embassy_executor::task]
pub async fn button_task(pin: GPIO0<'static>) {
    let mut button = Input::new(pin, InputConfig::default().with_pull(Pull::Up));
    loop {
        button.wait_for_falling_edge().await;
        let pressed = Instant::now();
        let held = embassy_time::with_timeout(FORGET_HOLD, button.wait_for_rising_edge())
            .await
            .is_err();
        if held && pressed.elapsed() >= FORGET_HOLD {
            info!("BOOT held: forgetting the paired BMS");
            crate::ble::request_repair();
            button.wait_for_high().await;
        }
    }
}
