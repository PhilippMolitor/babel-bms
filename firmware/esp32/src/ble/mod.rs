//! Bluetooth link to the BMS: discovery, one-time pairing and polling.
//!
//! Flow:
//! 1. Not paired: scan for [`DISCOVERY_SCAN`], rank devices that look like a
//!    supported BMS (JBD, JK, Daly, ANT) by signal strength, and try them one by one. The first one
//!    that exposes the right GATT service and answers with valid data is saved
//!    to flash.
//! 2. Paired: connect to that address, subscribe to notifications and poll
//!    (JBD, Daly, ANT) or listen to the stream (JK). On any error, disconnect, back off
//!    and reconnect. The pairing is never dropped automatically; see
//!    `led::forget_requested`.
//!
//! The setup app (USB serial, `console.rs`) can interrupt any of this to
//! scan, pair with a chosen BMS and PIN, or forget the pairing.
//!
//! While the link settings choose the wired UART (`link.rs`, `uart.rs`),
//! this task only answers the setup app's scans and keeps the pairing.
//!
//! Password-protected JBD modules are unlocked with the PIN saved with the
//! pairing (the one given in the app), then the JBD factory PINs. The PIN
//! that works is saved with the pairing.
//!
//! While a Bluetooth session to the BMS runs, the board also stands in for
//! the BMS towards phone apps (`relay`), passing their traffic through.
//!
//! The protocol parsing lives in the host-tested crates `bms-jbd`, `bms-jk`,
//! `bms-daly`, `bms-ant` and `bms-ble`; these modules only move bytes.
//! `session` runs one connection, and `jbd`, `jk`, `daly` and `ant` each
//! speak one protocol over it.

mod ant;
mod daly;
mod jbd;
mod jk;
pub mod relay;
mod session;

use core::cell::RefCell;

use crate::log::{error, info, warn};
use bms_ble::{Addr, Candidates, Pairing};
use bms_console::{Command, DisplayAddr, LinkState, PairError, Reply, kind_str};
use bt_hci::controller::ExternalController;
use bt_hci::param::{AddrKind, BdAddr, LeAdvEventKind, LeAdvReportsIter};
use embassy_futures::join::join3;
use embassy_futures::select::{Either4, select4};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_radio::ble::controller::BleConnector;
use heapless::Vec;
pub use session::on_data;
use session::{LinkError, run_session};
use static_cell::StaticCell;
use trouble_host::prelude::*;

use crate::console;
use crate::led::{self, Status};
use crate::link;
use crate::storage::STORAGE;

/// How long a discovery scan collects advertisements.
const DISCOVERY_SCAN: Duration = Duration::from_secs(8);
/// Ignore devices weaker than this during discovery: the BMS is in the same
/// pack, so it should be close. Keeps us from pairing with a neighbour's.
const MIN_DISCOVERY_RSSI: i8 = -85;
/// How long a candidate gets to produce its first valid reading.
/// Long enough to also try every PIN on a locked JBD.
const VERIFY_TIMEOUT: Duration = Duration::from_secs(45);
/// Reconnect backoff bounds.
const BACKOFF_MIN: Duration = Duration::from_secs(2);
const BACKOFF_MAX: Duration = Duration::from_secs(30);

/// The BMS, and a phone app on the stand-in (`relay`).
const CONNECTIONS_MAX: usize = 2;
/// Signal + ATT, per connection.
const L2CAP_CHANNELS_MAX: usize = 4;
/// HCI commands in flight towards the controller.
const HCI_SLOTS: usize = 2;

pub type Controller = ExternalController<BleConnector<'static>, HCI_SLOTS>;
type BleStack = Stack<'static, Controller, DefaultPacketPool>;
type Client<'a> = GattClient<'a, Controller, DefaultPacketPool, 8>;

/// Starts the chip's Bluetooth controller.
pub fn init(bt: esp_hal::peripherals::BT<'static>) -> Controller {
    let connector = match BleConnector::new(bt, Default::default()) {
        Ok(c) => c,
        Err(e) => defmt::panic!("Bluetooth controller init failed: {:?}", e),
    };
    ExternalController::new(connector)
}

/// Raised by a long press on BOOT: forget the BMS and pair with the nearest.
static REPAIR: Signal<CriticalSectionRawMutex, ()> = Signal::new();

pub fn request_repair() {
    REPAIR.signal(());
}

fn to_address(a: Addr) -> Address {
    Address {
        kind: if a.random {
            AddrKind::RANDOM
        } else {
            AddrKind::PUBLIC
        },
        addr: BdAddr::new(a.bytes),
    }
}

/// Collects advertising reports while a discovery scan runs.
static CANDIDATES: Mutex<CriticalSectionRawMutex, RefCell<Candidates<24>>> =
    Mutex::new(RefCell::new(Candidates::new()));

struct ScanHandler;

impl EventHandler for ScanHandler {
    fn on_adv_reports(&self, mut reports: LeAdvReportsIter<'_>) {
        CANDIDATES.lock(|c| {
            let mut c = c.borrow_mut();
            while let Some(Ok(r)) = reports.next() {
                // Non-connectable advertisers can't be a BMS link.
                if matches!(
                    r.event_kind,
                    LeAdvEventKind::AdvNonconnInd | LeAdvEventKind::AdvScanInd
                ) {
                    continue;
                }
                let mut bytes = [0u8; 6];
                bytes.copy_from_slice(r.addr.raw());
                let addr = Addr {
                    bytes,
                    random: r.addr_kind.into_inner() & 1 == 1,
                };
                c.observe(addr, r.rssi, r.data);
            }
        });
    }
}

/// Shows the link state on the LED and in the setup app.
pub fn set_state(state: LinkState) {
    led::set(match state {
        LinkState::Discovering | LinkState::Scanning | LinkState::Pairing => Status::Discovering,
        LinkState::Connecting => Status::Connecting,
        LinkState::Connected => Status::Connected,
        LinkState::Locked => Status::Locked,
        LinkState::Idle => Status::Idle,
    });
    console::set_state(state);
}

fn show_pairing(p: &Option<Pairing>) {
    console::update_status(|s| {
        s.paired = p.as_ref().map(|p| (p.kind, p.addr));
        s.pin = p.as_ref().is_some_and(|p| p.pin.is_some());
    });
}

type CentralT = Central<'static, Controller, DefaultPacketPool>;

/// What the BLE task works with between steps.
struct App {
    stack: &'static BleStack,
    central: CentralT,
    pairing: Option<Pairing>,
    /// Pair with the nearest BMS on our own. Off after `FORGET`.
    auto: bool,
    backoff: Duration,
}

#[embassy_executor::task]
pub async fn ble_task(controller: Controller) -> ! {
    static RESOURCES: StaticCell<
        HostResources<Controller, DefaultPacketPool, CONNECTIONS_MAX, L2CAP_CHANNELS_MAX>,
    > = StaticCell::new();
    static STACK: StaticCell<BleStack> = StaticCell::new();
    let resources = RESOURCES.init(HostResources::new());
    let stack: &'static BleStack = STACK.init(trouble_host::new(controller, resources).build());
    let mut runner = stack.runner();
    let central = stack.central();

    let runner_loop = async {
        loop {
            if let Err(e) = runner.run_with_handler(&ScanHandler).await {
                error!("BLE host stopped: {:?}", e);
                Timer::after_secs(1).await;
            }
        }
    };

    let app = async {
        let mut app = App {
            stack,
            central,
            pairing: None,
            auto: true,
            backoff: BACKOFF_MIN,
        };
        app.pairing = STORAGE.lock().await.as_mut().and_then(|s| s.load_pairing());
        show_pairing(&app.pairing);
        let mut settings = link::watch();
        loop {
            // One step of the normal work, unless the setup app, the BOOT
            // button or a change of link wants something.
            let wired = settings.get().await.wired;
            match select4(
                app.step(wired),
                console::COMMANDS.receive(),
                REPAIR.wait(),
                settings.changed(),
            )
            .await
            {
                Either4::First(()) | Either4::Fourth(_) => {}
                Either4::Second(cmd) => app.command(cmd, wired).await,
                Either4::Third(()) => {
                    app.forget().await;
                    app.auto = true;
                }
            }
        }
    };

    join3(runner_loop, app, relay::run(stack)).await;
    unreachable!()
}

impl App {
    async fn step(&mut self, wired: bool) {
        if wired {
            // The UART task has the BMS.
            core::future::pending::<()>().await;
        }
        match self.pairing.clone() {
            None if !self.auto => {
                set_state(LinkState::Idle);
                core::future::pending::<()>().await;
            }
            None => match discover(self.stack, &mut self.central).await {
                Some(p) => {
                    info!(
                        "paired with {} BMS {}",
                        kind_str(p.kind),
                        DisplayAddr(p.addr)
                    );
                    save(&p).await;
                    self.pairing = Some(p);
                    show_pairing(&self.pairing);
                    self.backoff = BACKOFF_MIN;
                }
                None => {
                    set_state(LinkState::Idle);
                    Timer::after_secs(5).await;
                }
            },
            Some(mut p) => {
                set_state(LinkState::Connecting);
                let started = Instant::now();
                let pin_before = p.pin.clone();
                let result = run_session(self.stack, &mut self.central, &mut p, false).await;
                if p.pin != pin_before {
                    save(&p).await;
                    self.pairing = Some(p);
                    show_pairing(&self.pairing);
                }
                match result {
                    Err(LinkError::Locked) => set_state(LinkState::Locked),
                    Err(e) => {
                        warn!("BMS link ended: {:?}", e);
                        set_state(LinkState::Connecting);
                    }
                    Ok(_) => set_state(LinkState::Connecting),
                }
                // A long session that ended is a fresh start for the backoff.
                if started.elapsed() > Duration::from_secs(60) {
                    self.backoff = BACKOFF_MIN;
                }
                Timer::after(self.backoff).await;
                self.backoff = (self.backoff * 2).min(BACKOFF_MAX);
            }
        }
    }

    /// Runs a command from the setup app.
    async fn command(&mut self, cmd: Command, wired: bool) {
        match cmd {
            Command::Scan { secs } => {
                if !wired {
                    set_state(LinkState::Scanning);
                }
                if !scan(self.stack, Duration::from_secs(secs as u64)).await {
                    console::reply(Reply::error("scan failed"));
                    return;
                }
                let found = CANDIDATES.lock(|c| {
                    let c = c.borrow();
                    c.ranked()
                        .into_iter()
                        .map(|(addr, kind, rssi)| {
                            let name = c.get(addr).map(|c| c.summary.name.clone());
                            (addr, kind, rssi, name.unwrap_or_default())
                        })
                        .collect::<Vec<_, 24>>()
                });
                for (addr, kind, rssi, name) in &found {
                    console::reply(Reply::Device {
                        kind: *kind,
                        addr: *addr,
                        rssi: *rssi,
                        name: name.clone(),
                    });
                }
                console::reply(Reply::ScanDone {
                    count: found.len() as u8,
                });
            }
            Command::Pair { .. } if wired => {
                console::reply(Reply::error("the BMS link is set to wired UART"));
            }
            Command::Pair { kind, addr, pin } => {
                set_state(LinkState::Pairing);
                info!("app: pair with {} {}", kind_str(kind), DisplayAddr(addr));
                let mut p = Pairing {
                    kind,
                    addr,
                    // Only JBD can lock reads behind a PIN.
                    pin: pin.filter(|_| kind.uses_pin()),
                };
                let verify = run_session(self.stack, &mut self.central, &mut p, true);
                let result = match with_timeout(VERIFY_TIMEOUT, verify).await {
                    Ok(Ok(true)) => Ok(()),
                    Ok(Ok(false)) => Err(PairError::NoData),
                    Ok(Err(e)) => Err(e.into()),
                    Err(_) => Err(PairError::Failed),
                };
                match result {
                    Ok(()) => {
                        save(&p).await;
                        console::reply(Reply::Paired {
                            kind,
                            addr,
                            pin: p.pin.is_some(),
                        });
                        self.pairing = Some(p);
                        self.auto = true;
                        self.backoff = BACKOFF_MIN;
                        show_pairing(&self.pairing);
                    }
                    Err(e) => {
                        info!("app: pairing failed: {}", e.as_str());
                        console::reply(Reply::PairFailed(e));
                    }
                }
            }
            Command::Forget => {
                self.forget().await;
                self.auto = false;
                console::reply(Reply::Ok);
            }
            // Handled by the console or the CAN task.
            Command::Hello
            | Command::Status
            | Command::Watch(_)
            | Command::Log(_)
            | Command::Bootloader
            | Command::Can(_)
            | Command::Wifi(_)
            | Command::Link(_)
            | Command::Hid(_)
            | Command::Fet(_)
            | Command::Display(_)
            | Command::Layout(_)
            | Command::ReadBlock(_)
            | Command::SetBlock(..)
            | Command::Relay(_) => {}
        }
    }

    async fn forget(&mut self) {
        if let Some(s) = STORAGE.lock().await.as_mut() {
            s.forget_pairing();
        }
        self.pairing = None;
        self.backoff = BACKOFF_MIN;
        show_pairing(&self.pairing);
    }
}

async fn save(p: &Pairing) {
    if let Some(s) = STORAGE.lock().await.as_mut() {
        s.save_pairing(p);
    }
}

/// Runs an active scan, filling [`CANDIDATES`]. Returns `false` on error.
async fn scan(stack: &'static BleStack, duration: Duration) -> bool {
    CANDIDATES.lock(|c| c.borrow_mut().clear());
    // TrouBLE 0.7's scanner owns a central of its own.
    let mut scanner = Scanner::new(stack.central());
    let config = ScanConfig {
        active: true,
        interval: Duration::from_millis(100),
        window: Duration::from_millis(100),
        ..Default::default()
    };
    match scanner.scan(&config).await {
        Ok(session) => {
            Timer::after(duration).await;
            // Dropping the session stops the scan.
            drop(session);
            true
        }
        Err(e) => {
            warn!("scan failed: {:?}", e);
            false
        }
    }
}

/// Scans, then tries the recognised devices until one answers like a BMS.
async fn discover(stack: &'static BleStack, central: &mut CentralT) -> Option<Pairing> {
    set_state(LinkState::Discovering);
    info!("looking for a BMS...");
    if !scan(stack, DISCOVERY_SCAN).await {
        return None;
    }
    let ranked = CANDIDATES.lock(|c| c.borrow().ranked());
    if ranked.is_empty() {
        info!("no BMS found");
        return None;
    }
    for (addr, kind, rssi) in ranked {
        let name = CANDIDATES.lock(|c| c.borrow().get(addr).map(|c| c.summary.name.clone()));
        info!(
            "candidate {} {}, RSSI {} dBm, name {}",
            kind_str(kind),
            DisplayAddr(addr),
            rssi,
            name.as_ref().map(|n| n.as_str()).unwrap_or("?")
        );
        if rssi < MIN_DISCOVERY_RSSI {
            info!("  too far away, skipping");
            continue;
        }
        let mut pairing = Pairing {
            kind,
            addr,
            pin: None,
        };
        set_state(LinkState::Discovering);
        let verify = run_session(stack, central, &mut pairing, true);
        match with_timeout(VERIFY_TIMEOUT, verify).await {
            Ok(Ok(true)) => return Some(pairing),
            Ok(Ok(false)) => info!("  no valid data"),
            Ok(Err(e)) => info!("  failed: {:?}", e),
            Err(_) => info!("  timed out"),
        }
    }
    None
}
