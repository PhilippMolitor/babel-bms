//! Bluetooth link to the BMS: pairing from the setup app, and polling.
//!
//! Flow:
//! 1. Not paired: do nothing. The setup app (USB serial or WiFi,
//!    `console.rs`) scans, and pairs with the BMS picked there: the board
//!    connects, and saves the pairing once the BMS answered with valid data.
//! 2. Paired: connect to that address, subscribe to notifications and poll
//!    (JBD, Daly, ANT) or listen to the stream (JK). On any error, disconnect, back off
//!    and reconnect. The pairing is never dropped automatically; see
//!    `led::button_task`.
//!
//! The setup app can interrupt any of this to scan, pair with another BMS
//! or forget the pairing.
//!
//! While the link settings choose the wired UART (`link.rs`, `uart.rs`),
//! this task only answers the setup app's scans and keeps the pairing.
//!
//! Password-protected JBD modules are unlocked with the PIN saved with the
//! pairing (the one given in the app), then the JBD factory PINs. The PIN
//! that works is saved with the pairing.
//!
//! While the board reads the BMS over Bluetooth, or a JBD over the wire, it
//! also stands in for the BMS towards phone apps (`relay`), passing their
//! traffic through. And it can broadcast the readings for Home Assistant
//! (`bthome`); the two take turns advertising ([`Air`]).
//!
//! The protocol parsing lives in the host-tested crates `bms-jbd`, `bms-jk`,
//! `bms-daly`, `bms-ant` and `bms-ble`; these modules only move bytes.
//! `session` runs one connection, and `jbd`, `jk`, `daly` and `ant` each
//! speak one protocol over it.

mod ant;
pub mod bthome;
mod daly;
mod jbd;
mod jk;
pub mod relay;
mod session;

use core::cell::RefCell;

use crate::log::{error, info, warn};
use bms_ble::{Addr, Candidates, Pairing};
use bms_console::{Command, DisplayAddr, LinkState, PairError, Reply, kind_str};
use bt_hci::cmd::info::ReadBdAddr;
use bt_hci::controller::ExternalController;
use bt_hci::param::{AddrKind, BdAddr, LeAdvEventKind, LeAdvReportsIter};
use embassy_futures::join::join4;
use embassy_futures::select::{Either4, select4};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::{Mutex as AsyncMutex, MutexGuard as AsyncMutexGuard};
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

/// How long the picked BMS gets to produce its first valid reading.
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

/// Raised by a long press on BOOT: forget the BMS.
static FORGET: Signal<CriticalSectionRawMutex, ()> = Signal::new();

pub fn request_forget() {
    FORGET.signal(());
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

/// Collects advertising reports while a scan runs.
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
    if state != LinkState::Connected {
        crate::restart_averages();
    }
    led::set(match state {
        LinkState::Scanning | LinkState::Pairing => Status::Discovering,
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

/// The board's Bluetooth address in display order (as phones show it).
async fn own_address(stack: &'static BleStack) -> [u8; 6] {
    match stack.command(ReadBdAddr::new()).await {
        Ok(a) => {
            let mut b = [0u8; 6];
            b.copy_from_slice(a.raw());
            b.reverse();
            b
        }
        Err(_) => {
            warn!("could not read the Bluetooth address");
            [0; 6]
        }
    }
}

/// Whose turn it is to advertise. The stand-in for phone apps (`relay`) and
/// the broadcast for Home Assistant (`bthome`) take turns: the chip sends two
/// advertisements at once only through the extended commands, which HCI
/// doesn't let a host mix with the ones TrouBLE connects and scans with.
///
/// The stand-in holds the turn until the broadcast asks for it, for a
/// fraction of each second.
struct Air {
    turn: AsyncMutex<CriticalSectionRawMutex, ()>,
    wanted: Signal<CriticalSectionRawMutex, ()>,
}

static AIR: Air = Air {
    turn: AsyncMutex::new(()),
    wanted: Signal::new(),
};

type Turn = AsyncMutexGuard<'static, CriticalSectionRawMutex, ()>;

impl Air {
    /// Takes the turn once it is free.
    async fn lock(&'static self) -> Turn {
        self.turn.lock().await
    }

    /// Asks whoever has the turn for it, and takes it.
    async fn request(&'static self) -> Turn {
        self.wanted.signal(());
        let turn = self.turn.lock().await;
        self.wanted.reset();
        turn
    }

    /// Waits until somebody asks for the turn.
    async fn wanted(&self) {
        self.wanted.wait().await;
    }
}

type CentralT = Central<'static, Controller, DefaultPacketPool>;

/// What the BLE task works with between steps.
struct App {
    stack: &'static BleStack,
    central: CentralT,
    pairing: Option<Pairing>,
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
                FORGET.wait(),
                settings.changed(),
            )
            .await
            {
                Either4::First(()) | Either4::Fourth(_) => {}
                Either4::Second(cmd) => {
                    // A `LINK` just before may have changed it.
                    let wired = link::current().map_or(wired, |l| l.wired);
                    app.command(cmd, wired).await;
                }
                Either4::Third(()) => {
                    app.forget().await;
                }
            }
        }
    };

    join4(runner_loop, app, relay::run(stack), bthome::run(stack)).await;
    unreachable!()
}

impl App {
    async fn step(&mut self, wired: bool) {
        if wired {
            // The UART task has the BMS.
            core::future::pending::<()>().await;
        }
        match self.pairing.clone() {
            None => {
                set_state(LinkState::Idle);
                core::future::pending::<()>().await;
            }
            Some(mut p) => {
                set_state(LinkState::Connecting);
                let started = Instant::now();
                let pin_before = p.pin.clone();
                let result = run_session(self.stack, &mut self.central, &mut p, false).await;
                if p.pin != pin_before {
                    if !save(&p).await {
                        console::reply(Reply::error("saving the PIN failed"));
                    }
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
                let result = match result {
                    Ok(()) if !save(&p).await => Err(PairError::NotSaved),
                    r => r,
                };
                match result {
                    Ok(()) => {
                        console::reply(Reply::Paired {
                            kind,
                            addr,
                            pin: p.pin.is_some(),
                        });
                        self.pairing = Some(p);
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
                if self.forget().await {
                    console::reply(Reply::Ok);
                }
            }
            // Handled by the console or the CAN task.
            Command::Hello
            | Command::Status
            | Command::Watch(_)
            | Command::Log(_)
            | Command::Lost(_)
            | Command::Bootloader
            | Command::Can(_)
            | Command::Hotspot(_)
            | Command::Wifi(_)
            | Command::WifiScan
            | Command::Bthome(_)
            | Command::Link(_)
            | Command::Hid(_)
            | Command::Fet(_)
            | Command::Display(_)
            | Command::Layout(_)
            | Command::ReadBlock(_)
            | Command::SetBlock(..)
            | Command::Pins(_)
            | Command::Relay(_)
            | Command::Alarms(_)
            | Command::Mqtt(_)
            | Command::Nut(_)
            | Command::Secrets => {}
        }
    }

    /// Forgets the BMS, unless the flash still has it afterwards.
    async fn forget(&mut self) -> bool {
        let forgotten = match STORAGE.lock().await.as_mut() {
            Some(s) => s.forget_pairing(),
            None => true,
        };
        if !forgotten {
            console::reply(Reply::error("forgetting the BMS failed"));
            return false;
        }
        self.pairing = None;
        self.backoff = BACKOFF_MIN;
        show_pairing(&self.pairing);
        true
    }
}

async fn save(p: &Pairing) -> bool {
    match STORAGE.lock().await.as_mut() {
        Some(s) => s.save_pairing(p),
        None => false,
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
