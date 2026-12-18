//! Requests from the setup app to switch the BMS's charge and discharge
//! FETs (`FET` command), handed to whichever task talks to the BMS: a BLE
//! session (`ble/*.rs`) or the UART poller (`uart.rs`).
//!
//! The console only takes a request while the BMS link is connected and
//! says it can switch (`STATUS ... fets=1`). A request the link doesn't
//! pick up soon is dropped, so a link that comes back later never acts on
//! an old click.

use bms_console::Reply;
use bms_core::FetUpdate;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant};

use crate::console;
use crate::log::{info, warn};

/// Older requests are dropped unanswered by the link.
const MAX_AGE: Duration = Duration::from_secs(5);

static REQUEST: Signal<CriticalSectionRawMutex, (FetUpdate, Instant)> = Signal::new();

/// Queues a request from the app; `Err` says why it can't be done.
pub fn command(update: FetUpdate) -> Result<(), &'static str> {
    if !console::fets_available() {
        return Err("no BMS connected that can switch its FETs");
    }
    info!(
        "app: FETs charge {:?} discharge {:?}",
        update.charge, update.discharge
    );
    REQUEST.signal((update, Instant::now()));
    Ok(())
}

/// The next request for the link, skipping stale ones.
pub async fn next() -> FetUpdate {
    loop {
        let (update, at) = REQUEST.wait().await;
        if at.elapsed() <= MAX_AGE {
            return update;
        }
    }
}

/// Tells the app whether the writes went out.
pub fn done(ok: bool) {
    if ok {
        console::reply(Reply::Ok);
    } else {
        warn!("FET switch: sending to the BMS failed");
        console::reply(Reply::error("sending to the BMS failed"));
    }
}
