//! The CAN bus (TWAI + SN65HVD230 transceiver).
//!
//! The latest BMS reading goes out in the frames of the protocol chosen in
//! the setup app, one at a time:
//!
//! - VESC (`vesc-can`): the telemetry of a VESC BMS. A controller set to
//!   *BMS type: VESC* limits current on it and shows the pack in VESC Tool.
//! - Inverter (`inverter-can`): a Pylontech battery. The inverter charges
//!   and discharges within the limits entered in the setup app.
//! - DroneCAN (`dronecan-battery`): a smart battery for an autopilot.
//!
//! Without fresh BMS data nothing is sent, as if the battery was unplugged:
//! a VESC drops the BMS after two seconds and runs as if none was attached,
//! and an inverter or autopilot reports the battery lost. A DroneCAN node still
//! says that it is there, with a warning.
//!
//! CAN runs once it has pins (`pins.rs`) and is switched on. Settings come
//! from flash and can be changed from the setup app (`CAN`
//! command); a change restarts the controller with the new bitrate.

use core::cell::RefCell;

use crate::log::{info, warn};
use bms_console::{CanBus, CanStatus, CanUpdate, Reply};
use bms_core::BatteryState;
use can_bus::{Frame, Id, Limits, Protocol, SeenNodes, Settings};
use dronecan_battery::{Config, Node};
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};
use esp_hal::Async;
use esp_hal::gpio::AnyPin;
use esp_hal::peripherals::TWAI0;
use esp_hal::twai::{
    self, BaudRate, EspTwaiError, EspTwaiFrame, ExtendedId, StandardId, Twai, TwaiConfiguration,
    TwaiMode, TwaiTx,
};
use heapless::Vec;
use vesc_can::{Counters, PacketId, Telemetry};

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
            ..Settings::DEFAULT
        },
        bus: CanBus::Off,
        given_id: None,
        id_conflict: false,
        heard: 0,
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
    match f.id {
        Id::Standard(id) => EspTwaiFrame::new(StandardId::new(id)?, f.data()),
        Id::Extended(id) => EspTwaiFrame::new(ExtendedId::new(id)?, f.data()),
    }
}

fn from_esp(f: &EspTwaiFrame) -> Frame {
    match f.identifier() {
        twai::Id::Extended(id) => Frame::extended(id.as_raw(), f.data()),
        twai::Id::Standard(id) => Frame::standard(id.as_raw(), f.data()),
    }
}

/// What the running protocol makes of a frame from the bus.
#[derive(Default)]
struct Received {
    /// A device this protocol talks to sent it, by its node ID.
    device: Option<u8>,
    /// Somebody else uses our node ID.
    conflict: bool,
    reply: Vec<Frame, { dronecan_battery::MAX_FRAMES }>,
}

/// The protocol the bus runs, with what it keeps between rounds.
enum Output {
    Vesc {
        telemetry: Telemetry,
        counters: Counters,
    },
    Inverter(Limits),
    DroneCan(Node),
}

impl Output {
    fn new(settings: &Settings) -> Self {
        match settings.protocol {
            Protocol::Vesc => Self::Vesc {
                telemetry: Telemetry {
                    node_id: settings.node_id,
                },
                counters: Counters::default(),
            },
            Protocol::Inverter => Self::Inverter(settings.limits),
            Protocol::DroneCan => Self::DroneCan(Node::new(
                Config {
                    node_id: (!settings.has_auto_node_id()).then_some(settings.node_id),
                    battery: settings.battery,
                    rate_hz: settings.rate_hz,
                },
                crate::wifi::mac(),
                esp_hal::rng::Rng::new().random(),
                now_ms(),
            )),
        }
    }

    /// When the next round is due, `last` being the time of the last one. A
    /// frame from the bus can change it.
    fn next_round(&self, settings: &Settings, last: Instant) -> Instant {
        match self {
            Self::Vesc { .. } => last + Duration::from_hz(settings.rate_hz.max(1) as u64),
            Self::Inverter(_) => last + Duration::from_millis(inverter_can::PERIOD_MS as u64),
            Self::DroneCan(node) => Instant::from_millis(node.due_ms()),
        }
    }

    /// The node ID the autopilot gave the board, if it had to ask for one.
    fn given_id(&self, settings: &Settings) -> Option<u8> {
        match self {
            Self::DroneCan(node) if settings.has_auto_node_id() => node.node_id(),
            _ => None,
        }
    }

    /// Sends one round, `dt_ms` after the last one. Without a fresh `state`
    /// nothing about the battery goes out. `None` when there was nothing to
    /// send, which says nothing about the bus.
    async fn send(
        &mut self,
        tx: &mut TwaiTx<'_, Async>,
        state: Option<&BatteryState>,
        dt_ms: u32,
    ) -> Option<CanBus> {
        let sent = match (self, state) {
            (Self::DroneCan(node), state) => {
                let frames = node.poll(state, now_ms());
                if frames.is_empty() {
                    return None;
                }
                match transmit(tx, &frames).await {
                    CanBus::Ok if node.node_id().is_none() => CanBus::NoId,
                    CanBus::Ok if state.is_none() => CanBus::Waiting,
                    sent => sent,
                }
            }
            (_, None) => CanBus::Waiting,
            (
                Self::Vesc {
                    telemetry,
                    counters,
                },
                Some(state),
            ) => {
                counters.update(state, dt_ms);
                transmit(tx, &telemetry.frames(state, counters)).await
            }
            (Self::Inverter(limits), Some(state)) => {
                let frames = inverter_can::frames(state, limits);
                if frames.is_empty() {
                    CanBus::Waiting
                } else {
                    transmit(tx, &frames).await
                }
            }
        };
        Some(sent)
    }

    fn receive(&mut self, frame: &Frame) -> Received {
        match self {
            Self::Vesc { telemetry, .. } => Received {
                device: vesc_can::controller(frame),
                // A ping carries the ID of the node it is for.
                conflict: vesc_can::node(frame) == Some(telemetry.node_id)
                    && vesc_can::packet(frame) != Some(PacketId::Ping as u8),
                reply: telemetry.reply(frame).into_iter().collect(),
            },
            // No node IDs here: one inverter, counted as node 0.
            Self::Inverter(_) => Received {
                device: inverter_can::is_inverter(frame).then_some(0),
                ..Received::default()
            },
            Self::DroneCan(node) => {
                let dronecan_battery::Received { reply, conflict } = node.receive(frame, now_ms());
                Received {
                    device: dronecan_battery::device(frame),
                    conflict,
                    reply,
                }
            }
        }
    }
}

fn now_ms() -> u64 {
    Instant::now().as_millis()
}

/// Sends `frames` in order, up to the first that fails.
async fn transmit(tx: &mut TwaiTx<'_, Async>, frames: &[Frame]) -> CanBus {
    for frame in frames.iter().filter_map(to_esp) {
        match tx.transmit_async(&frame).await {
            Ok(()) => {}
            Err(EspTwaiError::BusOff) => return CanBus::BusOff,
            Err(_) => return CanBus::NoAck,
        }
    }
    CanBus::Ok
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
            s.given_id = None;
            s.id_conflict = false;
            s.heard = 0;
        });
        info!(
            "CAN: {} for {} at {} kbit/s",
            match (settings.enabled, wires.is_some()) {
                (true, true) => "on",
                (true, false) => "off, no pins chosen,",
                (false, _) => "off",
            },
            settings.protocol.as_str(),
            settings.kbps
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
                let saved = match STORAGE.lock().await.as_mut() {
                    Some(s) => s.save_can(&new),
                    None => false,
                };
                if !saved {
                    console::reply(Reply::error("saving the CAN settings failed"));
                    continue;
                }
                settings = new;
                set_status(|s| s.settings = settings);
                console::reply(Reply::Can(status()));
            }
            None => console::reply(Reply::error("bad CAN settings")),
        }
    }
}

/// Sends the battery's data and answers the bus until the settings change.
async fn run(can: &mut Twai<'_, Async>, settings: Settings) -> CanUpdate {
    let mut output = Output::new(&settings);
    let mut devices = SeenNodes::default();
    let mut conflict_at: Option<Instant> = None;
    let mut given_id = None;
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
        let round = Timer::at(output.next_round(&settings, last));
        match select3(rx.receive_async(), round, UPDATE.wait()).await {
            Either3::First(Ok(f)) => {
                let received = output.receive(&from_esp(&f));
                if let Some(node) = received.device
                    && !devices.contains(node)
                {
                    devices.record(node);
                    set_status(|s| s.heard = devices.count());
                    info!("CAN: {} {} on the bus", settings.protocol.as_str(), node);
                }
                if received.conflict {
                    if conflict_at.is_none() {
                        warn!("CAN: another node uses our ID {}", settings.node_id);
                    }
                    conflict_at = Some(Instant::now());
                    set_status(|s| s.id_conflict = true);
                }
                transmit(tx, &received.reply).await;
                let id = output.given_id(&settings);
                if id != given_id {
                    given_id = id;
                    set_status(|s| s.given_id = id);
                    match id {
                        Some(id) => info!("CAN: the autopilot made the board node {}", id),
                        None => warn!("CAN: another node uses our ID, asking for a new one"),
                    }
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
                let state = crate::current_within(FRESH);
                if let Some(bus) = output.send(tx, state.as_ref(), dt).await {
                    set_status(|s| s.bus = bus);
                }
            }
            Either3::Third(u) => return u,
        }
    }
}

async fn wait_or_update(d: Duration) -> Option<CanUpdate> {
    match select(Timer::after(d), UPDATE.wait()).await {
        Either::First(()) => None,
        Either::Second(u) => Some(u),
    }
}
