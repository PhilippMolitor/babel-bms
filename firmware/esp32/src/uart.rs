//! Wired UART link to the BMS (UART1, 9600 8N1).
//!
//! Polls once a second with `bms_uart::Poller` (JBD or Daly `A5`) while the
//! link settings choose UART; idles otherwise, and without pins (`pins.rs`).
//! Between polls, switches the FETs when the setup app asks (`fet.rs`), and
//! sends a JBD the requests of a phone app on the stand-in (`ble/relay.rs`).
//! The BMS's UART ground is the pack's B-: wire it through a digital
//! isolator (`docs/wiring.md`).

use bms_ble::BmsKind;
use bms_console::{LinkSettings, LinkState, UartProtocol};
use bms_core::BatteryState;
use bms_uart::app::{AppAnswer, AppRequests, Frame};
use bms_uart::{BAUD, Poller};
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_hal::Async;
use esp_hal::gpio::AnyPin;
use esp_hal::peripherals::UART1;
use esp_hal::uart::{Config, Uart};

use crate::ble::{on_data, relay, set_state};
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
/// Wait for the answer to a phone app's request: up to a whole frame (262
/// bytes, 275 ms), and writes to the settings take the BMS longer.
const APP_TIMEOUT: Duration = Duration::from_secs(1);
/// How long a phone app may take between the pieces of one request.
const APP_PIECES: Duration = Duration::from_millis(200);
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

/// Sends one request and feeds what comes back to `push`, until that says
/// the request is answered (`true`) or `timeout` passes.
async fn ask(
    uart: &mut Uart<'static, Async>,
    request: &[u8],
    timeout: Duration,
    mut push: impl FnMut(&[u8]) -> bool,
) -> bool {
    let mut buf = [0u8; 64];
    if !send(uart, request).await {
        warn!("UART: write failed");
    }
    let answer = async {
        loop {
            match uart.read_async(&mut buf).await {
                Ok(n) => {
                    if push(buf.get(..n).unwrap_or_default()) {
                        return;
                    }
                }
                // Framing, parity or overflow: skip and keep reading.
                Err(e) => warn!("UART: read error {:?}", e),
            }
        }
    };
    with_timeout(timeout, answer).await.is_ok()
}

/// Drops whatever arrived since the last answer, then sends `request`.
async fn send(uart: &mut Uart<'static, Async>, request: &[u8]) -> bool {
    let mut buf = [0u8; 64];
    while uart.read_ready() {
        if uart.read_buffered(&mut buf).is_err() {
            break;
        }
    }
    uart.write_async(request).await.is_ok() && uart.flush_async().await.is_ok()
}

/// The next whole request from a phone app. Dropping this future loses
/// nothing: pieces that arrived stay in `requests`.
async fn app_request(requests: &mut AppRequests) -> Frame {
    loop {
        let piece = if requests.is_partial() {
            match with_timeout(APP_PIECES, relay::TO_BMS.receive()).await {
                Ok(p) => p,
                Err(_) => {
                    requests.reset();
                    continue;
                }
            }
        } else {
            relay::TO_BMS.receive().await
        };
        if let Some(request) = requests.push(&piece) {
            return request;
        }
    }
}

async fn poll(uart: &mut Uart<'static, Async>, s: LinkSettings) -> Never {
    info!("UART: polling a {} BMS", s.protocol.as_str());
    set_state(LinkState::Connecting);
    let mut poller = Poller::new(s.protocol);
    let mut misses: u8 = 0;
    // The last reading, for FET requests that leave one FET alone.
    let mut last: Option<BatteryState> = None;
    // Held while a JBD answers: phone apps can reach it (`ble/relay.rs`).
    let mut up: Option<relay::LinkUp> = None;
    let mut requests = AppRequests::new();
    loop {
        let started = Instant::now();
        while let Some(req) = poller.request() {
            let answered = ask(uart, &req, RESPONSE_TIMEOUT, |b| poller.push(b)).await;
            if !answered && !poller.timed_out() {
                break;
            }
        }
        match poller.finish() {
            Some(state) => {
                misses = 0;
                on_data(&state, false);
                last = Some(state);
                if up.is_none() && s.protocol == UartProtocol::Jbd {
                    // Nothing unlocks a wired BMS, so there is no PIN of
                    // its own to ask the app for.
                    up = Some(relay::LinkUp::new(BmsKind::Jbd, None));
                }
            }
            None => {
                misses = misses.saturating_add(1);
                warn!("UART: no answer ({}/{})", misses, MAX_MISSES);
                if misses >= MAX_MISSES {
                    // Stale data stops being reported on its own.
                    set_state(LinkState::Connecting);
                    up = None;
                }
            }
        }
        // Until the next poll, which an app that keeps asking can't delay
        // by more than one request.
        loop {
            let deadline = Timer::at(started + POLL_INTERVAL);
            let app = app_request(&mut requests);
            match select3(deadline, crate::fet::next(), app).await {
                Either3::First(()) => break,
                Either3::Second(update) => {
                    // Only asked for while connected, so there is a reading.
                    let reading = last.clone().unwrap_or_default();
                    let mut ok = true;
                    for req in poller.fet_requests(update, &reading) {
                        ok &= send(uart, &req).await;
                        Timer::after(WRITE_SETTLE).await;
                    }
                    crate::fet::done(ok);
                    // Polls right after, so the app sees the result.
                    break;
                }
                // Left over from before the BMS went silent.
                Either3::Third(_) if up.is_none() => {}
                Either3::Third(request) => {
                    let mut answer = AppAnswer::to(&request);
                    let answered = ask(uart, &request, APP_TIMEOUT, |b| {
                        answer.push(b, |frame| relay::from_bms(BmsKind::Jbd, frame))
                    })
                    .await;
                    if !answered {
                        warn!("UART: no answer to a phone app's request");
                    }
                }
            }
        }
    }
}
