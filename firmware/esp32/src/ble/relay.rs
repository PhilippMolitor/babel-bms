//! Phone app passthrough: a stand-in for the BMS that phone apps connect to.
//!
//! A BMS takes one Bluetooth connection, and the board holds it; a BMS on
//! the wired UART may have no Bluetooth at all. So while the board reads
//! the BMS, it also advertises the BMS's own service and characteristics
//! under its own name. An app that connects there talks to the BMS through
//! the board: its writes go to the BMS ([`TO_BMS`]), and the BMS's answers
//! go back to it ([`from_bms`]).
//!
//! Over Bluetooth the session in `session.rs` sends the writes, and the app
//! gets every notification. The board keeps polling meanwhile, holding its
//! own requests back briefly after each one from the app ([`quiet`]) so
//! answers don't cross. Over the wire (JBD only: its UART protocol is the
//! one its app speaks) `uart.rs` sends each request between two polls, and
//! the app gets only the answers to its own.
//!
//! A JBD module can ask apps for a PIN; the stand-in asks for its own (set
//! in the setup app, by default the one that unlocks the BMS) and answers
//! the handshake itself (`bms_jbd::auth::Server`): the app's handshake,
//! made for the stand-in's address, would not work on the BMS.
//!
//! The settings (on/off, name, PIN) come from the setup app's `RELAY`
//! command and are saved in flash. The rules live in `bms_ble::relay`.

use core::pin::pin;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use bms_ble::relay::{self, PinSource, RelaySettings};
use bms_ble::{BmsKind, Pin};
use bms_console::{RelayStatus, RelayUpdate, Reply};
use bms_jbd::auth::{Server, Verdict};
use bt_hci::cmd::le::LeSetRandomAddr;
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_futures::yield_now;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
// TrouBLE 0.7 builds on embassy-sync 0.8: its attribute table takes that mutex.
use embassy_sync::channel::Channel;
use embassy_sync::watch::Watch;
use embassy_time::{Duration, Instant, Timer};
use heapless::Vec;
use trouble_host::__export::embassy_sync::blocking_mutex::raw::NoopRawMutex;
use trouble_host::prelude::*;

use super::{AIR, BleStack, own_address};
use crate::console;
use crate::log::{info, warn};
use crate::storage::STORAGE;

/// One write or notification. A notification from the BMS is at most its
/// connection's MTU (251, the packet pool's) less the ATT header.
pub type Packet = Vec<u8, 244>;

/// The BMS link as the relay needs it: set while a Bluetooth session to
/// the BMS runs (not while it is only being tried during pairing), or while
/// a wired JBD answers.
#[derive(Clone)]
struct BmsLink {
    kind: BmsKind,
    pin: Option<Pin>,
}

static LINK: Watch<CriticalSectionRawMutex, Option<BmsLink>, 1> = Watch::new();
/// `RELAY` commands from the console.
static UPDATES: Channel<CriticalSectionRawMutex, RelayUpdate, 2> = Channel::new();
/// Writes from the app, for the session to send to the BMS.
pub static TO_BMS: Channel<CriticalSectionRawMutex, Packet, 4> = Channel::new();
/// The BMS's notifications or answers, for the app.
static TO_APP: Channel<CriticalSectionRawMutex, Packet, 8> = Channel::new();
/// An app is connected and may see the BMS's data (JBD: gave its PIN).
static APP_OPEN: AtomicBool = AtomicBool::new(false);
/// What the setup app is shown.
static ADVERTISING: AtomicBool = AtomicBool::new(false);
static APP: AtomicBool = AtomicBool::new(false);
static PIN_SOURCE: AtomicU32 = AtomicU32::new(0);
/// When the app last wrote to the BMS, in ms since start (wraps).
static LAST_APP_WRITE: AtomicU32 = AtomicU32::new(0);

/// How long the board's own requests wait after one from the app, so the
/// BMS answers the app before it hears the next poll.
const APP_QUIET: Duration = Duration::from_millis(300);
/// Pause before advertising again after an error.
const RETRY: Duration = Duration::from_secs(2);
/// Attributes: GAP service (5) and the BMS service (up to 6).
const ATTRIBUTES: usize = 12;

fn now_ms() -> u32 {
    Instant::now().as_millis() as u32
}

/// Marks a running link to the BMS; the stand-in advertises while one
/// is alive and drops its app when it ends.
pub struct LinkUp;

impl LinkUp {
    pub fn new(kind: BmsKind, pin: Option<Pin>) -> Self {
        TO_BMS.clear();
        LINK.sender().send(Some(BmsLink { kind, pin }));
        Self
    }
}

impl Drop for LinkUp {
    fn drop(&mut self) {
        LINK.sender().send(None);
    }
}

/// Passes a BMS notification or answer on to the app, if one is listening
/// and may see it. Never blocks the link: a full queue drops the data.
pub fn from_bms(kind: BmsKind, data: &[u8]) {
    if !APP_OPEN.load(Ordering::Relaxed) || !relay::to_app(kind, true, data) {
        return;
    }
    // Only a wired answer can be longer than one packet.
    for chunk in data.chunks(Packet::new().capacity()) {
        if let Ok(p) = Packet::from_slice(chunk) {
            let _ = TO_APP.try_send(p);
        }
    }
}

/// Waits until the app has been quiet for [`APP_QUIET`].
pub async fn quiet() {
    if !APP.load(Ordering::Relaxed) {
        return;
    }
    loop {
        let since = now_ms().wrapping_sub(LAST_APP_WRITE.load(Ordering::Relaxed));
        let wait = (APP_QUIET.as_millis() as u32).saturating_sub(since);
        if wait == 0 {
            return;
        }
        Timer::after_millis(u64::from(wait)).await;
    }
}

/// Queues a `RELAY` command; `Err` when the queue is full.
pub fn command(update: RelayUpdate) -> Result<(), ()> {
    UPDATES.try_send(update).map_err(|_| ())
}

fn pin_source() -> PinSource {
    match PIN_SOURCE.load(Ordering::Relaxed) {
        1 => PinSource::Bms,
        2 => PinSource::Own,
        _ => PinSource::None,
    }
}

fn report(s: &RelaySettings, mac: [u8; 6]) {
    console::reply(Reply::Relay(RelayStatus {
        enabled: s.enabled,
        name: s.name_or_default(mac),
        custom: !s.name.is_empty(),
        pin: pin_source(),
        advertising: ADVERTISING.load(Ordering::Relaxed),
        app: APP.load(Ordering::Relaxed),
    }));
}

/// Runs the stand-in forever: answers `RELAY`, and advertises while it is
/// on and a link to the BMS is up.
pub async fn run(stack: &'static BleStack) -> ! {
    let mac = own_address(stack).await;
    let mut settings = match STORAGE.lock().await.as_mut() {
        Some(st) => st.load_relay(),
        None => RelaySettings::default(),
    };
    let Some(mut link) = LINK.receiver() else {
        defmt::panic!("relay link watched twice");
    };
    loop {
        let current = link.try_get().flatten();
        let source = current.as_ref().map_or(PinSource::None, |l| {
            settings.pin_for(l.kind, l.pin.as_deref()).1
        });
        PIN_SOURCE.store(source as u32, Ordering::Relaxed);
        let mut changed = None;
        {
            let mut serve = pin!(async {
                match current.as_ref().filter(|_| settings.enabled) {
                    Some(l) => loop {
                        if serve(stack, mac, &settings, l).await.is_err() {
                            Timer::after(RETRY).await;
                        }
                    },
                    None => core::future::pending::<()>().await,
                }
            });
            loop {
                match select3(&mut serve, UPDATES.receive(), link.changed()).await {
                    Either3::First(()) | Either3::Third(_) => break,
                    Either3::Second(update) => {
                        let next = update.apply(&settings);
                        if next == settings {
                            // A read (the setup app asks on connect): keep
                            // the stand-in and its app as they are.
                            report(&settings, mac);
                            continue;
                        }
                        let saved = match STORAGE.lock().await.as_mut() {
                            Some(st) => st.save_relay(&next),
                            None => false,
                        };
                        if saved {
                            changed = Some(next);
                            break;
                        }
                        console::reply(Reply::error("saving the passthrough settings failed"));
                    }
                }
            }
        }
        // Whatever ran stopped advertising and let its app go.
        APP_OPEN.store(false, Ordering::Relaxed);
        ADVERTISING.store(false, Ordering::Relaxed);
        APP.store(false, Ordering::Relaxed);
        if let Some(next) = changed {
            settings = next;
        }
        report(&settings, mac);
    }
}

/// Sets a state flag and tells the setup app. Load and store, not swap:
/// the ESP32-C3 has no atomic read-modify-write, and only this task writes
/// the flags.
fn set(flag: &AtomicBool, on: bool, s: &RelaySettings, mac: [u8; 6]) {
    if flag.load(Ordering::Relaxed) != on {
        flag.store(on, Ordering::Relaxed);
        report(s, mac);
    }
}

/// Disconnects the app when the stand-in stops (the BMS link went away,
/// or the settings changed): a connection outlives its handle otherwise.
struct Hangup<'a>(Connection<'a, DefaultPacketPool>);

impl Drop for Hangup<'_> {
    fn drop(&mut self) {
        self.0.disconnect();
    }
}

/// Advertises the stand-in for `link` and serves apps one at a time.
async fn serve(
    stack: &'static BleStack,
    mac: [u8; 6],
    settings: &RelaySettings,
    link: &BmsLink,
) -> Result<(), ()> {
    let kind = link.kind;
    let name = settings.name_or_default(mac);
    let pin = settings.pin_for(kind, link.pin.as_deref()).0;

    // The attribute table: GAP (the name), then the BMS's service with its
    // notify and write characteristics (one characteristic doing both for
    // JK and ANT, as on the real thing).
    let mut notify_store = [0u8; 244];
    let mut write_store = [0u8; 244];
    let mut table: AttributeTable<'_, NoopRawMutex, ATTRIBUTES> = AttributeTable::new();
    let mut gap = table.add_service(Service::new(0x1800u16));
    let _ = gap.add_characteristic_ro(0x2A00u16, name.as_str());
    gap.build();
    let mut service = table.add_service(Service::new(kind.service_uuid()));
    let notify_props = [
        CharacteristicProp::Notify,
        CharacteristicProp::Write,
        CharacteristicProp::WriteWithoutResponse,
    ];
    let (notify, write_handle) = if kind.notify_uuid() == kind.write_uuid() {
        let c = service
            .add_characteristic(kind.notify_uuid(), notify_props, &[][..], &mut notify_store)
            .build()
            .to_raw();
        let h = c.handle;
        (c, h)
    } else {
        let n = service
            .add_characteristic(
                kind.notify_uuid(),
                [CharacteristicProp::Notify],
                &[][..],
                &mut notify_store,
            )
            .build()
            .to_raw();
        let w = service
            .add_characteristic(
                kind.write_uuid(),
                [
                    CharacteristicProp::Write,
                    CharacteristicProp::WriteWithoutResponse,
                ],
                &[][..],
                &mut write_store,
            )
            .build();
        (n, w.handle)
    };
    service.build();
    let server = AttributeServer::<_, DefaultPacketPool, ATTRIBUTES, 1>::new(table);
    let adv = relay::advertisement(kind, &name);
    // The stand-in's own address for this kind (`relay::address`); the
    // board's link to the BMS keeps the public one.
    let mut own = relay::address(mac, kind);
    own.reverse();
    let air = AIR.lock().await;
    stack
        .command(LeSetRandomAddr::new(BdAddr::new(own)))
        .await
        .map_err(|_| warn!("relay: could not set the stand-in's address"))?;
    drop(air);
    let params = AdvertisementParameters {
        own_addr_kind: Some(AddrKind::RANDOM),
        ..AdvertisementParameters::default()
    };

    loop {
        let mut peripheral = stack.peripheral();
        let air = AIR.lock().await;
        // An app that connected just as the last turn ended.
        let conn = if let Some(conn) = peripheral.try_accept() {
            conn
        } else {
            let advertiser = peripheral
                .advertise(
                    &params,
                    Advertisement::ConnectableScannableUndirected {
                        adv_data: &adv,
                        scan_data: &[],
                    },
                )
                .await
                .map_err(|e| warn!("relay: advertising failed: {:?}", e))?;
            if !ADVERTISING.load(Ordering::Relaxed) {
                info!("relay: advertising as {}", name.as_str());
            }
            set(&ADVERTISING, true, settings, mac);
            match select(advertiser.accept(), AIR.wanted()).await {
                Either::First(conn) => conn.map_err(|e| warn!("relay: accept failed: {:?}", e))?,
                Either::Second(()) => {
                    drop(air);
                    // Lets the broadcast, in this same task, take the turn.
                    yield_now().await;
                    continue;
                }
            }
        };
        drop(air);
        let _hangup = Hangup(conn.clone());
        let conn = conn
            .with_attribute_server(&server)
            .map_err(|e| warn!("relay: no GATT server: {:?}", e))?;
        ADVERTISING.store(false, Ordering::Relaxed);
        set(&APP, true, settings, mac);
        info!("relay: app connected");

        // Only JBD modules have a PIN handshake to answer.
        let mut gate = relay::gate(kind, mac, pin);
        APP_OPEN.store(gate.as_ref().is_none_or(Server::is_open), Ordering::Relaxed);
        TO_APP.clear();
        let events = app_events(&conn, &notify, write_handle, &mut gate);
        let notifications = async {
            let mut subscribed = false;
            loop {
                let p = TO_APP.receive().await;
                if !subscribed && notify.should_notify(&conn) {
                    subscribed = true;
                    info!("relay: app subscribed");
                }
                let n = relay::payload_len(conn.raw().att_mtu());
                for chunk in p.chunks(n) {
                    if notify.notify_raw(&conn, chunk, false).await.is_err() {
                        break;
                    }
                }
            }
        };
        select(events, notifications).await;
        APP_OPEN.store(false, Ordering::Relaxed);
        set(&APP, false, settings, mac);
        info!("relay: app disconnected");
    }
}

/// Handles the app's requests until it disconnects.
async fn app_events(
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    notify: &Characteristic<[u8]>,
    write_handle: u16,
    gate: &mut Option<Server>,
) {
    let rng = esp_hal::rng::Rng::new();
    loop {
        let event = match conn.next().await {
            GattConnectionEvent::Disconnected { .. } => return,
            GattConnectionEvent::Gatt { event } => event,
            _ => continue,
        };
        let mut answer = None;
        if let GattEvent::Write(w) = &event
            && w.handle() == write_handle
        {
            w.with_data(|_, data| {
                let verdict = match gate {
                    Some(g) => g.on_write(data, rng.random() as u8),
                    None => Verdict::Forward,
                };
                match verdict {
                    Verdict::Forward => {
                        LAST_APP_WRITE.store(now_ms(), Ordering::Relaxed);
                        if let Ok(p) = Packet::from_slice(data) {
                            let _ = TO_BMS.try_send(p);
                        }
                    }
                    Verdict::Answer(f) => answer = Some(f),
                    Verdict::Drop => {}
                }
            });
            if let Some(g) = gate {
                APP_OPEN.store(g.is_open(), Ordering::Relaxed);
            }
        }
        match event.accept() {
            Ok(reply) => reply.send().await,
            Err(e) => warn!("relay: GATT reply failed: {:?}", e),
        }
        if let Some(f) = answer {
            let _ = notify.notify_raw(conn, &f, false).await;
        }
    }
}
