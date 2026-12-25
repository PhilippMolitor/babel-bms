//! The readings as a BTHome broadcast, which Home Assistant picks up by
//! itself (`crates/bthome`). Nothing connects to it, and it works without
//! WiFi.
//!
//! Once a second the broadcast takes a short turn on air (`super::Air`).
//! Without a fresh reading it sends nothing, and Home Assistant shows the
//! values as unavailable after a while.
//!
//! The settings come from the setup app's `BTHOME` command and are saved in
//! flash, with the upper half of the packet counter.

use bms_console::{BthomeState, BthomeStatus, BthomeUpdate, KeyChange, Name, Reply};
use bthome::{Broadcast, DeviceName, Key, Packet, Settings, device_name, scan_response};
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Ticker, Timer};
use trouble_host::prelude::*;

use super::{AIR, BleStack, own_address};
use crate::console;
use crate::log::{info, warn};
use crate::storage::STORAGE;

/// `BTHOME` commands from the console.
static UPDATES: Channel<CriticalSectionRawMutex, BthomeUpdate, 2> = Channel::new();

/// How often the broadcast takes a turn, and for how long: about four
/// advertisements, while the stand-in keeps most of the time.
const EVERY: Duration = Duration::from_secs(1);
const ON_AIR: Duration = Duration::from_millis(200);
const INTERVAL: Duration = Duration::from_millis(50);
/// The host stops an advertisement in the background. The turn ends only
/// after that: the stand-in sets its address, which the chip refuses while
/// anything is advertised.
const SETTLE: Duration = Duration::from_millis(20);
/// Pause after the counter could not be saved, to spare the flash.
const SAVE_RETRY: Duration = Duration::from_secs(60);

/// Queues a `BTHOME` command; `Err` when the queue is full.
pub fn command(update: BthomeUpdate) -> Result<(), ()> {
    UPDATES.try_send(update).map_err(|_| ())
}

async fn save(settings: &Settings) -> bool {
    match STORAGE.lock().await.as_mut() {
        Some(st) => st.save_bthome(settings),
        None => false,
    }
}

struct Sender {
    stack: &'static BleStack,
    address: [u8; 6],
    name: DeviceName,
    settings: Settings,
    broadcast: Broadcast,
    state: BthomeState,
    /// No new counter before this.
    save_after: Instant,
    /// The last advertisement failed.
    failing: bool,
}

/// Runs the broadcast forever: answers `BTHOME`, and sends while it is on.
pub async fn run(stack: &'static BleStack) -> ! {
    let address = own_address(stack).await;
    let settings = match STORAGE.lock().await.as_mut() {
        Some(st) => st.load_bthome(),
        None => Settings::default(),
    };
    let mut sender = Sender {
        stack,
        address,
        name: device_name(crate::wifi::mac()),
        broadcast: broadcast(address, &settings),
        state: resting(&settings),
        settings,
        save_after: Instant::now(),
        failing: false,
    };
    let mut ticker = Ticker::every(EVERY);
    loop {
        let on = sender.settings.on;
        let tick = async {
            if !on {
                core::future::pending::<()>().await;
            }
            ticker.next().await;
        };
        match select(tick, UPDATES.receive()).await {
            Either::First(()) => {
                let state = sender.turn().await;
                sender.set_state(state);
            }
            Either::Second(update) => {
                sender.change(update).await;
                ticker.reset();
            }
        }
    }
}

fn broadcast(address: [u8; 6], s: &Settings) -> Broadcast {
    Broadcast::new(address, s.key.as_ref().filter(|_| s.encrypt))
}

/// The state while nothing is sent.
fn resting(s: &Settings) -> BthomeState {
    if s.on {
        BthomeState::Waiting
    } else {
        BthomeState::Off
    }
}

impl Sender {
    fn report(&self) {
        console::reply(Reply::Bthome(BthomeStatus {
            on: self.settings.on,
            encrypt: self.settings.encrypt,
            key: self.settings.key,
            name: Name::try_from(self.name.as_str()).unwrap_or_default(),
            state: self.state,
        }));
    }

    fn set_state(&mut self, state: BthomeState) {
        if self.state != state {
            self.state = state;
            if state == BthomeState::Sending {
                info!("bthome: sending as {}", self.name.as_str());
            }
            self.report();
        }
    }

    /// Answers a `BTHOME` command, with changes saved first.
    async fn change(&mut self, update: BthomeUpdate) {
        let mut next = self.settings.clone();
        next.on = update.on.unwrap_or(next.on);
        next.encrypt = update.encrypt.unwrap_or(next.encrypt);
        match update.key {
            Some(KeyChange::Set(key)) => next.restore_key(key),
            None if !next.on || next.key.is_some() => {}
            Some(KeyChange::New) | None => {
                let mut key = [0u8; 16];
                // The radio is on, which makes these numbers truly random.
                esp_hal::rng::Rng::new().read(&mut key);
                next.set_key(Key(key));
            }
        }
        if next != self.settings {
            if !save(&next).await {
                console::reply(Reply::error("saving the Home Assistant settings failed"));
                return;
            }
            self.broadcast = broadcast(self.address, &next);
            self.settings = next;
            self.state = resting(&self.settings);
            self.save_after = Instant::now();
        }
        self.report();
    }

    /// Sends the current reading for one turn, if there is one.
    async fn turn(&mut self) -> BthomeState {
        let Some(battery) = crate::current() else {
            self.broadcast.pause();
            return BthomeState::Waiting;
        };
        if self.broadcast.needs_counter() {
            self.claim().await;
        }
        let Some(packet) = self.broadcast.turn(&battery) else {
            return BthomeState::Waiting;
        };
        if self.send(&packet).await {
            BthomeState::Sending
        } else {
            BthomeState::Waiting
        }
    }

    /// Gets the broadcast its next counter values, once they are saved as
    /// used.
    async fn claim(&mut self) {
        if Instant::now() < self.save_after {
            return;
        }
        let mut next = self.settings.clone();
        match next.claim() {
            Some(upper) if save(&next).await => {
                self.settings = next;
                self.broadcast.grant(upper);
            }
            Some(_) => {
                warn!("bthome: the packet counter could not be saved, nothing is sent");
                self.save_after = Instant::now() + SAVE_RETRY;
            }
            None => {
                warn!("bthome: the packet counter ran out, make a new key");
                self.save_after = Instant::now() + SAVE_RETRY;
            }
        }
    }

    async fn send(&mut self, packet: &Packet) -> bool {
        let params = AdvertisementParameters {
            interval_min: INTERVAL,
            interval_max: INTERVAL,
            // The board's own address: Home Assistant knows a device by it.
            own_addr_kind: Some(AddrKind::PUBLIC),
            ..AdvertisementParameters::default()
        };
        let mut peripheral = self.stack.peripheral();
        let _turn = AIR.request().await;
        let result = peripheral
            .advertise(
                &params,
                Advertisement::NonconnectableScannableUndirected {
                    adv_data: packet,
                    scan_data: &scan_response(&self.name),
                },
            )
            .await;
        match result {
            Ok(advertiser) => {
                Timer::after(ON_AIR).await;
                drop(advertiser);
                Timer::after(SETTLE).await;
                self.failing = false;
            }
            Err(e) => {
                // Once, not every second.
                if !self.failing {
                    warn!("bthome: advertising failed: {:?}", e);
                }
                self.failing = true;
            }
        }
        !self.failing
    }
}
