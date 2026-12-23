//! VESC BMS emulation on the CAN bus (TWAI + SN65HVD230 transceiver).
//!
//! Every `1 / rate_hz` seconds the latest BMS reading goes out as the
//! telemetry of a VESC BMS (`vesc-can`). A VESC motor controller set to
//! *BMS type: VESC* then limits current on cell temperature, SoC and cell
//! voltages and shows the pack in VESC Tool, as with a real VESC BMS.
//!
//! Without fresh BMS data nothing is sent: the controller drops the BMS after
//! two seconds and runs as if none was attached, exactly like when a real
//! VESC BMS is unplugged.
//!
//! CAN runs once it has pins (`pins.rs`) and is switched on. Settings come
//! from flash and can be changed from the setup app (`CAN`
//! command); a change restarts the controller with the new bitrate.

use core::cell::RefCell;

use crate::log::{info, warn};
use bms_console::{CanBus, CanStatus, CanUpdate, Reply};
use embassy_futures::select::{Either3, select3};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Ticker, Timer};
use esp_hal::Async;
use esp_hal::gpio::AnyPin;
use esp_hal::peripherals::TWAI0;
use esp_hal::twai::{
    BaudRate, EspTwaiError, EspTwaiFrame, ExtendedId, Id, Twai, TwaiConfiguration, TwaiMode,
};
use vesc_can::{Counters, Frame, PacketId, SeenNodes, Settings, Telemetry};

use crate::console;
use crate::storage::STORAGE;

/// BMS data older than this is not sent (the VESC itself drops BMS data
/// after 2 s; the BMS is polled every second).
const FRESH: Duration = Duration::from_secs(5);
/// A node that sent our ID this recently counts as a conflict.
const CONFLICT_HOLD: Duration = Duration::from_secs(10);

static STATUS: Mutex<CriticalSectionRawMutex, RefCell<CanStatus>> =
    Mutex::new(RefCell::new(CanStatus {
        settings: Settings {
            enabled: false,
            node_id: vesc_can::DEFAULT_NODE_ID,
            kbps: 500,
            rate_hz: vesc_can::DEFAULT_RATE_HZ,
        },
        bus: CanBus::Off,
        id_conflict: false,
        vescs: 0,
    }));
static UPDATE: Signal<CriticalSectionRawMutex, CanUpdate> = Signal::new();

fn status() -> CanStatus {
    STATUS.lock(|s| *s.borrow())
}

fn set_status(f: impl FnOnce(&mut CanStatus)) {
    STATUS.lock(|s| f(&mut s.borrow_mut()));
}

/// A `CAN` command from the setup app.
pub fn command(update: CanUpdate) {
    if update.is_empty() {
        console::reply(Reply::Can(status()));
    } else {
        UPDATE.signal(update);
    }
}

fn baud(kbps: u16) -> BaudRate {
    match kbps {
        125 => BaudRate::B125K,
        250 => BaudRate::B250K,
        1000 => BaudRate::B1000K,
        _ => BaudRate::B500K,
    }
}

fn to_esp(f: &Frame) -> Option<EspTwaiFrame> {
    EspTwaiFrame::new(ExtendedId::new(f.id)?, f.data())
}

fn from_esp(f: &EspTwaiFrame) -> Option<Frame> {
    match f.identifier() {
        Id::Extended(id) => Some(Frame::new(id.as_raw(), f.data())),
        Id::Standard(_) => None,
    }
}

/// VESC controller status packets: a node sending one is a VESC.
fn is_vesc_status(p: u8) -> bool {
    matches!(p, 9 | 14 | 15 | 16 | 27 | 58)
}

#[embassy_executor::task]
pub async fn can_task(
    mut twai: TWAI0<'static>,
    mut wires: Option<(AnyPin<'static>, AnyPin<'static>)>,
) {
    let mut settings = match STORAGE.lock().await.as_mut() {
        Some(s) => s.load_can(),
        None => Settings::default(),
    };
    loop {
        set_status(|s| {
            s.settings = settings;
            s.bus = if settings.enabled && wires.is_some() {
                CanBus::Waiting
            } else {
                CanBus::Off
            };
            s.id_conflict = false;
            s.vescs = 0;
        });
        info!(
            "CAN: {} id {} at {} kbit/s, {} Hz",
            match (settings.enabled, wires.is_some()) {
                (true, true) => "on",
                (true, false) => "off, no pins chosen,",
                (false, _) => "off",
            },
            settings.node_id,
            settings.kbps,
            settings.rate_hz
        );
        let update = if settings.enabled
            && let Some((tx, rx)) = &mut wires
        {
            let config = TwaiConfiguration::new(
                twai.reborrow(),
                rx.reborrow(),
                tx.reborrow(),
                baud(settings.kbps),
                TwaiMode::Normal,
            )
            .into_async();
            let mut can = config.start();
            run(&mut can, settings).await
        } else {
            UPDATE.wait().await
        };
        match update.apply(settings) {
            Some(new) => {
                settings = new;
                if let Some(s) = STORAGE.lock().await.as_mut() {
                    s.save_can(&settings);
                }
                set_status(|s| s.settings = settings);
                console::reply(Reply::Can(status()));
            }
            None => console::reply(Reply::error("bad CAN settings")),
        }
    }
}

/// Sends telemetry and answers pings until the settings change.
async fn run(can: &mut Twai<'_, Async>, settings: Settings) -> CanUpdate {
    let telemetry = Telemetry {
        node_id: settings.node_id,
    };
    let mut counters = Counters::default();
    let mut seen = SeenNodes::default();
    let mut vescs = SeenNodes::default();
    let mut conflict_at: Option<Instant> = None;
    let mut ticker = Ticker::every(Duration::from_hz(settings.rate_hz.max(1) as u64));
    let mut last = Instant::now();

    loop {
        if can.is_bus_off() {
            set_status(|s| s.bus = CanBus::BusOff);
            can.initiate_recovery();
            if let Some(u) = wait_or_update(Duration::from_millis(500)).await {
                return u;
            }
            continue;
        }
        let (rx, tx) = can.split_mut();
        match select3(rx.receive_async(), ticker.next(), UPDATE.wait()).await {
            Either3::First(Ok(f)) => {
                let Some(f) = from_esp(&f) else { continue };
                seen.record(&f);
                if is_vesc_status(f.packet()) && !vescs.contains(f.node()) {
                    vescs.record(&f);
                    let n = (0..=255u8).filter(|&i| vescs.contains(i)).count() as u8;
                    set_status(|s| s.vescs = n);
                    info!("CAN: VESC {} on the bus", f.node());
                }
                if f.node() == settings.node_id && f.packet() != PacketId::Ping as u8 {
                    if conflict_at.is_none() {
                        warn!(
                            "CAN: another node uses our ID {}; free: {}",
                            settings.node_id,
                            seen.free_id(settings.node_id)
                        );
                    }
                    conflict_at = Some(Instant::now());
                    set_status(|s| s.id_conflict = true);
                }
                if let Some(reply) = telemetry.reply(&f).as_ref().and_then(to_esp) {
                    let _ = tx.transmit_async(&reply).await;
                }
            }
            Either3::First(Err(_)) => {}
            Either3::Second(()) => {
                let now = Instant::now();
                let dt = now.duration_since(last).as_millis() as u32;
                last = now;
                if conflict_at.is_some_and(|t| t.elapsed() > CONFLICT_HOLD) {
                    conflict_at = None;
                    set_status(|s| s.id_conflict = false);
                }
                let Some(state) = crate::current_within(FRESH) else {
                    set_status(|s| s.bus = CanBus::Waiting);
                    continue;
                };
                counters.update(&state, dt);
                let mut result = CanBus::Ok;
                for frame in telemetry
                    .frames(&state, &counters)
                    .iter()
                    .filter_map(to_esp)
                {
                    match tx.transmit_async(&frame).await {
                        Ok(()) => {}
                        Err(EspTwaiError::BusOff) => {
                            result = CanBus::BusOff;
                            break;
                        }
                        Err(_) => {
                            result = CanBus::NoAck;
                            break;
                        }
                    }
                }
                set_status(|s| s.bus = result);
            }
            Either3::Third(u) => return u,
        }
    }
}

async fn wait_or_update(d: Duration) -> Option<CanUpdate> {
    match embassy_futures::select::select(Timer::after(d), UPDATE.wait()).await {
        embassy_futures::select::Either::First(()) => None,
        embassy_futures::select::Either::Second(u) => Some(u),
    }
}
