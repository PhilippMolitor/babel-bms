//! Switches and buttons on the board's pins that switch the BMS's charging,
//! discharging or balancer. When one acts, and why not where it stands at
//! start-up, is in `bms-switches`; here the pins are read and the requests
//! handed on (`fet.rs`). Their pins, and how each is wired, come from the
//! setup app (`pins.rs`).

use bms_console::Pins;
use bms_switches::{Ignored, Pull, SAMPLE_MS, Watcher};
use embassy_time::Timer;
use esp_hal::gpio::{Input, InputConfig, Pull as PinPull};
use heapless::Vec;

use crate::log::{info, warn};
use crate::{console, fet, pins};

/// Watches the pins `wiring` gives to switches; ends if there are none.
#[embassy_executor::task]
pub async fn switches_task(wiring: Pins) {
    let mut parts: Vec<(Input<'static>, Watcher), 3> = wiring
        .switches()
        .map(|(function, contact, gpio)| {
            info!(
                "switch: {:?} on GPIO{}, {}",
                function,
                gpio,
                contact.as_str()
            );
            let pull = match contact.pull {
                Pull::Up => PinPull::Up,
                Pull::Down => PinPull::Down,
            };
            let config = InputConfig::default().with_pull(pull);
            let pin = Input::new(pins::take(gpio), config);
            (pin, Watcher::new(function, contact))
        })
        .collect();
    while !parts.is_empty() {
        for (pin, watcher) in &mut parts {
            let reading = || {
                let connected = console::fets_available();
                connected.then(crate::current).flatten()
            };
            let function = watcher.function();
            match watcher.sample(pin.is_high(), reading) {
                None => {}
                Some(Ok(on)) => {
                    info!("switch: {:?} {}", function, if on { "on" } else { "off" });
                    fet::request(function.update(on), false);
                }
                Some(Err(Ignored::NoBms)) => {
                    warn!("switch: {:?} ignored, no BMS connected", function);
                }
                Some(Err(Ignored::Unsupported)) => {
                    warn!("switch: {:?} ignored, the BMS can't switch it", function);
                }
            }
        }
        // Not a ticker: after a stall it would catch up with samples too
        // close together to tell a bounce from a press.
        Timer::after_millis(SAMPLE_MS).await;
    }
}
