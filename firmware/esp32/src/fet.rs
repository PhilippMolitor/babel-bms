//! Requests to switch the BMS's charge and discharge FETs, or its balancer,
//! from the setup app (`FET` command) or a switch on a pin (`switches.rs`),
//! handed to whichever task talks to
//! the BMS: a BLE session (`ble/*.rs`) or the UART poller (`uart.rs`).
//!
//! The console only takes a request while the BMS link is connected and
//! says it can switch (`STATUS ... fets=1`), and a balancer request only
//! while the BMS reports its balancer switch (JK). A request the link doesn't
//! pick up soon is dropped, so a link that comes back later never acts on
//! an old click. Requests made before the link takes them are sent as one.

use core::cell::Cell;

use bms_console::Reply;
use bms_core::FetUpdate;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant};

use crate::console;
use crate::log::{info, warn};

/// Older requests are dropped unanswered by the link.
const MAX_AGE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
struct Request {
    update: FetUpdate,
    at: Instant,
    /// The app waits for an answer.
    app: bool,
}

static REQUEST: Signal<CriticalSectionRawMutex, Request> = Signal::new();
/// Whether the app asked for what the link is sending now.
static APP: Mutex<CriticalSectionRawMutex, Cell<bool>> = Mutex::new(Cell::new(false));

/// Queues a request from the app; `Err` says why it can't be done.
pub fn command(update: FetUpdate) -> Result<(), &'static str> {
    if !console::fets_available() {
        return Err("no BMS connected that can switch its FETs");
    }
    if update.balancer.is_some() && crate::current().is_none_or(|s| s.balancer_enabled.is_none()) {
        return Err("the BMS can't switch its balancer");
    }
    info!(
        "app: FETs charge {:?} discharge {:?} balancer {:?}",
        update.charge, update.discharge, update.balancer
    );
    request(update, true);
    Ok(())
}

/// Queues a request, together with one the link hasn't taken yet.
pub fn request(update: FetUpdate, app: bool) {
    let now = Instant::now();
    let old = REQUEST.try_take().filter(|r| r.at.elapsed() <= MAX_AGE);
    REQUEST.signal(Request {
        update: old.map_or(update, |r| r.update.then(update)),
        at: now,
        app: app || old.is_some_and(|r| r.app),
    });
}

/// The next request for the link, skipping stale ones.
pub async fn next() -> FetUpdate {
    loop {
        let r = REQUEST.wait().await;
        if r.at.elapsed() <= MAX_AGE {
            APP.lock(|a| a.set(r.app));
            return r.update;
        }
    }
}

/// Tells the app whether the writes went out, if it asked for them.
pub fn done(ok: bool) {
    if !ok {
        warn!("FET switch: sending to the BMS failed");
    }
    if APP.lock(|a| a.take()) {
        console::reply(if ok {
            Reply::Ok
        } else {
            Reply::error("sending to the BMS failed")
        });
    }
}
