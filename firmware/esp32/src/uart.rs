//! Wired UART link to the BMS (UART1, 9600 8N1).
//!
//! Polls once a second with `bms_uart::Poller` (JBD or Daly `A5`) while the
//! link settings choose UART; idles otherwise, and without pins (`pins.rs`). Between polls, switches the
//! FETs when the app asks (`fet.rs`). The BMS's UART ground is the
//! pack's B-: wire it through a digital isolator (`docs/wiring.md`).

use bms_console::{LinkSettings, LinkState};
use bms_core::BatteryState;
use bms_uart::{BAUD, Poller};
use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_hal::Async;
use esp_hal::gpio::AnyPin;
use esp_hal::peripherals::UART1;
use esp_hal::uart::{Config, Uart};

use crate::ble::{on_data, set_state};
use crate::link;
use crate::log::{info, warn};

/// Time between two polls.
const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Wait for one answer (a Daly cell voltage answer is up to 11 frames:
/// about 150 ms at 9600 baud).
const RESPONSE_TIMEOUT: Duration = Duration::from_millis(500);
/// Time a FET write gets for its answer, which is then dropped: the next
/// poll shows the result.
const WRITE_SETTLE: Duration = Duration::from_millis(200);
/// Unanswered polls in a row before the link shows as lost.
const MAX_MISSES: u8 = 3;

#[embassy_executor::task]
pub async fn uart_task(uart: UART1<'static>, wires: Option<(AnyPin<'static>, AnyPin<'static>)>) {
    let mut settings = link::watch();
    let Some((tx, rx)) = wires else {
        // Chosen before its pins: the board restarts once it gets them.
        settings.get_and(|s| s.wired).await;
        warn!("UART: no pins chosen, no wired BMS link");
        set_state(LinkState::Idle);
        return;
    };
    let config = Config::default().with_baudrate(BAUD);
    let mut uart = match Uart::new(uart, config) {
        Ok(u) => u.with_tx(tx).with_rx(rx).into_async(),
        Err(e) => {
            warn!("UART init failed: {:?}, no wired BMS link", e);
            return;
        }
    };
    loop {
        let s = settings.get().await;
        if !s.wired {
            settings.changed().await;
            continue;
        }
        // Poll until the settings change.
        match select(poll(&mut uart, s), settings.changed()).await {
            Either::First(never) => match never {},
            Either::Second(_) => info!("UART: link settings changed"),
        }
    }
}

enum Never {}

async fn poll(uart: &mut Uart<'static, Async>, s: LinkSettings) -> Never {
    info!("UART: polling a {} BMS", s.protocol.as_str());
    set_state(LinkState::Connecting);
    let mut poller = Poller::new(s.protocol);
    let mut misses: u8 = 0;
    let mut buf = [0u8; 64];
    // The last reading, for FET requests that leave one FET alone.
    let mut last: Option<BatteryState> = None;
    loop {
        let started = Instant::now();
        while let Some(req) = poller.request() {
            // Drop whatever arrived since the last answer.
            while uart.read_ready() {
                if uart.read_buffered(&mut buf).is_err() {
                    break;
                }
            }
            if uart.write_async(&req).await.is_err() || uart.flush_async().await.is_err() {
                warn!("UART: write failed");
            }
            let answer = async {
                loop {
                    match uart.read_async(&mut buf).await {
                        Ok(n) => {
                            if poller.push(buf.get(..n).unwrap_or_default()) {
                                return;
                            }
                        }
                        // Framing, parity or overflow: skip and keep reading.
                        Err(e) => warn!("UART: read error {:?}", e),
                    }
                }
            };
            let answered = with_timeout(RESPONSE_TIMEOUT, answer).await.is_ok();
            if !answered && !poller.timed_out() {
                break;
            }
        }
        match poller.finish() {
            Some(state) => {
                misses = 0;
                on_data(&state, false);
                last = Some(state);
            }
            None => {
                misses = misses.saturating_add(1);
                warn!("UART: no answer ({}/{})", misses, MAX_MISSES);
                if misses >= MAX_MISSES {
                    // Stale data stops being reported on its own.
                    set_state(LinkState::Connecting);
                }
            }
        }
        let deadline = Timer::at(started + POLL_INTERVAL);
        let Either::Second(update) = select(deadline, crate::fet::next()).await else {
            continue;
        };
        // Only asked for while connected, so there is a reading.
        let reading = last.clone().unwrap_or_default();
        let mut ok = true;
        for req in poller.fet_requests(update, &reading) {
            while uart.read_ready() {
                if uart.read_buffered(&mut buf).is_err() {
                    break;
                }
            }
            if uart.write_async(&req).await.is_err() || uart.flush_async().await.is_err() {
                ok = false;
            }
            Timer::after(WRITE_SETTLE).await;
        }
        crate::fet::done(ok);
    }
}
