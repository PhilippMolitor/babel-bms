//! Status LED and the "forget pairing" pin.
//!
//! Most small nRF52840 boards (nice!nano, "SuperMini" clones) have an LED on
//! P0.15, active high:
//!
//! | LED | Meaning |
//! |---|---|
//! | fast blink (4 Hz) | looking for a BMS to pair with |
//! | slow blink (1 Hz) | paired, connecting to the BMS |
//! | on | connected, data flowing |
//! | short flash every 3 s | idle between retries (no BMS found yet) |

use core::sync::atomic::{AtomicU8, Ordering};

use embassy_nrf::Peri;
use embassy_nrf::gpio::{Input, Level, Output, OutputDrive, Pull};
use embassy_nrf::peripherals::{P0_15, P1_15};
use embassy_time::Timer;

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
#[repr(u8)]
pub enum Status {
    Idle = 0,
    Discovering = 1,
    Connecting = 2,
    Connected = 3,
}

static STATUS: AtomicU8 = AtomicU8::new(Status::Idle as u8);

pub fn set(status: Status) {
    STATUS.store(status as u8, Ordering::Relaxed);
}

fn get() -> Status {
    match STATUS.load(Ordering::Relaxed) {
        1 => Status::Discovering,
        2 => Status::Connecting,
        3 => Status::Connected,
        _ => Status::Idle,
    }
}

#[embassy_executor::task]
pub async fn led_task(pin: Peri<'static, P0_15>) -> ! {
    let mut led = Output::new(pin, Level::Low, OutputDrive::Standard);
    loop {
        let (on, off) = match get() {
            Status::Discovering => (125, 125),
            Status::Connecting => (500, 500),
            Status::Connected => (1000, 0),
            Status::Idle => (50, 2950),
        };
        led.set_high();
        Timer::after_millis(on).await;
        if off > 0 {
            led.set_low();
            Timer::after_millis(off).await;
        }
    }
}

/// True if P1.15 is held to GND at boot: forget the paired BMS and look for
/// a new one.
pub async fn forget_requested(pin: Peri<'static, P1_15>) -> bool {
    let input = Input::new(pin, Pull::Up);
    // Let the pull-up settle.
    Timer::after_millis(5).await;
    input.is_low()
}
