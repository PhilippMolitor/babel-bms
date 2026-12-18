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
//! Password-protected JBD modules are unlocked with the PIN saved with the
//! pairing (the one given in the app), then the JBD factory PINs. The PIN
//! that works is saved with the pairing.
//!
//! The protocol parsing lives in the host-tested crates `bms-jbd`, `bms-jk`,
//! `bms-daly`, `bms-ant` and `bms-ble`; this file only moves bytes.

use core::cell::RefCell;

use bms_ble::{Addr, BmsKind, Candidates, Pairing, Pin};
use bms_console::{Command, LinkState, PairError, Reply};
use bms_core::BatteryState;
use bt_hci::controller::ExternalController;
use bt_hci::param::{AddrKind, BdAddr, LeAdvEventKind, LeAdvReportsIter};
use defmt::{Debug2Format, debug, error, info, warn};
use embassy_futures::join::join;
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_radio::ble::controller::BleConnector;
use heapless::Vec;
use static_cell::StaticCell;
use trouble_host::prelude::*;

use crate::console;
use crate::led::{self, Status};
use crate::storage::STORAGE;

/// How long a discovery scan collects advertisements.
const DISCOVERY_SCAN: Duration = Duration::from_secs(8);
/// Ignore devices weaker than this during discovery: the BMS is in the same
/// pack, so it should be close. Keeps us from pairing with a neighbour's.
const MIN_DISCOVERY_RSSI: i8 = -85;
/// How long to try connecting to one device.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a candidate gets to produce its first valid reading.
/// Long enough to also try every PIN on a locked JBD.
const VERIFY_TIMEOUT: Duration = Duration::from_secs(45);
const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Wait for one response (JBD, Daly, ANT) or one streamed frame (JK).
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);
/// Consecutive missing responses before the link is dropped and rebuilt.
const MAX_MISSES: u8 = 5;
/// Reconnect backoff bounds.
const BACKOFF_MIN: Duration = Duration::from_secs(2);
const BACKOFF_MAX: Duration = Duration::from_secs(30);

const CONNECTIONS_MAX: usize = 1;
/// Signal + ATT.
const L2CAP_CHANNELS_MAX: usize = 2;
/// HCI commands in flight towards the controller.
const HCI_SLOTS: usize = 2;

pub type Controller = ExternalController<BleConnector<'static>, HCI_SLOTS>;
type BleStack = Stack<'static, Controller, DefaultPacketPool>;
type Client<'a> = GattClient<'a, Controller, DefaultPacketPool, 8>;

/// Starts the ESP32-S3's Bluetooth controller.
pub fn init(bt: esp_hal::peripherals::BT<'static>) -> Controller {
    let connector = match BleConnector::new(bt, Default::default()) {
        Ok(c) => c,
        Err(e) => defmt::panic!("Bluetooth controller init failed: {}", Debug2Format(&e)),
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

/// Shows an address the usual way (most significant byte first).
struct DisplayAddr(Addr);

impl defmt::Format for DisplayAddr {
    fn format(&self, f: defmt::Formatter) {
        let b = self.0.bytes;
        defmt::write!(
            f,
            "{=u8:02X}:{=u8:02X}:{=u8:02X}:{=u8:02X}:{=u8:02X}:{=u8:02X}",
            b[5],
            b[4],
            b[3],
            b[2],
            b[1],
            b[0]
        )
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
fn set_state(state: LinkState) {
    led::set(match state {
        LinkState::Discovering | LinkState::Scanning | LinkState::Pairing => Status::Discovering,
        LinkState::Connecting => Status::Connecting,
        LinkState::Connected => Status::Connected,
        LinkState::Locked => Status::Locked,
        LinkState::Idle | LinkState::Uart => Status::Idle,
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
                error!("BLE host stopped: {}", Debug2Format(&e));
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
        loop {
            // One step of the normal work, unless the setup app or the BOOT
            // button wants something.
            match select3(app.step(), console::COMMANDS.receive(), REPAIR.wait()).await {
                Either3::First(()) => {}
                Either3::Second(cmd) => app.command(cmd).await,
                Either3::Third(()) => {
                    app.forget().await;
                    app.auto = true;
                }
            }
        }
    };

    join(runner_loop, app).await;
    unreachable!()
}

impl App {
    async fn step(&mut self) {
        match self.pairing.clone() {
            None if !self.auto => {
                set_state(LinkState::Idle);
                core::future::pending::<()>().await;
            }
            None => match discover(self.stack, &mut self.central).await {
                Some(p) => {
                    info!("paired with {} BMS {}", p.kind, DisplayAddr(p.addr));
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
                        warn!("BMS link ended: {}", e);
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
    async fn command(&mut self, cmd: Command) {
        match cmd {
            Command::Scan { secs } => {
                set_state(LinkState::Scanning);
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
            Command::Pair { kind, addr, pin } => {
                set_state(LinkState::Pairing);
                info!("app: pair with {} {}", kind, DisplayAddr(addr));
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
                        info!("app: pairing failed: {}", e);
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
            | Command::Bootloader
            | Command::Can(_)
            | Command::Wifi(_) => {}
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
            warn!("scan failed: {}", Debug2Format(&e));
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
            kind,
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
            Ok(Err(e)) => info!("  failed: {}", e),
            Err(_) => info!("  timed out"),
        }
    }
    None
}

#[derive(Debug, defmt::Format)]
enum LinkError {
    ConnectTimeout,
    Ble,
    NoService,
    NoCharacteristic,
    NoData,
    /// Password protected, and none of the PINs worked.
    Locked,
}

impl From<LinkError> for PairError {
    fn from(e: LinkError) -> Self {
        match e {
            LinkError::ConnectTimeout => PairError::Connect,
            LinkError::NoService | LinkError::NoCharacteristic => PairError::NotABms,
            LinkError::NoData => PairError::NoData,
            LinkError::Locked => PairError::WrongPin,
            LinkError::Ble => PairError::Failed,
        }
    }
}

impl<E> From<BleHostError<E>> for LinkError {
    fn from(_: BleHostError<E>) -> Self {
        LinkError::Ble
    }
}

/// Connects to `target` and streams data until the link fails.
///
/// With `verify_only`, returns `Ok(true)` as soon as the first valid reading
/// arrived (used during discovery) and disconnects.
async fn run_session(
    stack: &'static BleStack,
    central: &mut CentralT,
    target: &mut Pairing,
    verify_only: bool,
) -> Result<bool, LinkError> {
    let addr = [to_address(target.addr)];
    let connect = ConnectConfig {
        connect_params: Default::default(),
        scan_config: ScanConfig {
            filter_accept_list: &addr,
            ..Default::default()
        },
    };
    let conn = match with_timeout(CONNECT_TIMEOUT, central.connect(&connect)).await {
        Ok(c) => c?,
        Err(_) => return Err(LinkError::ConnectTimeout),
    };
    info!("connected to {}", DisplayAddr(target.addr));

    let client = Client::new(stack, &conn).await?;
    let result = match select(client.task(), talk(&client, target, verify_only)).await {
        Either::First(r) => {
            r?;
            Err(LinkError::Ble)
        }
        Either::Second(r) => r,
    };
    conn.disconnect();
    result
}

struct Link<'a> {
    write_handle: u16,
    without_response: bool,
    client: &'a Client<'a>,
}

impl Link<'_> {
    async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
        if self.without_response {
            self.client
                .write_handle_without_response(self.write_handle, data)
                .await?;
        } else {
            self.client.write_handle(self.write_handle, data).await?;
        }
        Ok(())
    }
}

/// Finds the protocol characteristics, subscribes and runs the protocol.
async fn talk(
    client: &Client<'_>,
    target: &mut Pairing,
    verify_only: bool,
) -> Result<bool, LinkError> {
    let kind = target.kind;
    let services = client
        .services_by_uuid(&Uuid::new_short(kind.service_uuid()))
        .await?;
    let service = services.first().ok_or(LinkError::NoService)?.clone();
    let chars: Vec<Characteristic<[u8]>, 8> = client.characteristics(&service).await?;

    // JK modules may have two characteristics with the same UUID, one for
    // notifications and one for writes, so pick them by their properties.
    let notify = chars
        .iter()
        .find(|c| {
            c.uuid == Uuid::new_short(kind.notify_uuid())
                && c.props.any(&[CharacteristicProp::Notify])
                && c.cccd_handle.is_some()
        })
        .ok_or(LinkError::NoCharacteristic)?;
    let write = chars
        .iter()
        .find(|c| {
            c.uuid == Uuid::new_short(kind.write_uuid())
                && c.props.any(&[
                    CharacteristicProp::Write,
                    CharacteristicProp::WriteWithoutResponse,
                ])
        })
        .ok_or(LinkError::NoCharacteristic)?;
    let link = Link {
        without_response: write.props.any(&[CharacteristicProp::WriteWithoutResponse]),
        write_handle: write.handle,
        client,
    };
    let mut listener = client.subscribe(notify, false).await?;
    debug!("subscribed");

    match kind {
        BmsKind::Jbd => {
            let mac = target.addr.display();
            let pins = Pins {
                saved: target.pin.as_ref(),
            };
            let mut unlocked_with = None;
            let r = jbd::run(
                &link,
                &mut listener,
                mac,
                pins,
                &mut unlocked_with,
                verify_only,
            )
            .await;
            // Some(None): no password needed, so don't keep one.
            if let Some(pin) = unlocked_with {
                target.pin = pin;
            }
            r
        }
        BmsKind::Jk => jk::run(&link, &mut listener, verify_only).await,
        BmsKind::Daly => daly::run(&link, &mut listener, verify_only).await,
        BmsKind::Ant => ant::run(&link, &mut listener, verify_only).await,
    }
}

/// PINs to try on a locked BMS, in order.
#[derive(Clone, Copy)]
struct Pins<'a> {
    saved: Option<&'a Pin>,
}

impl Pins<'_> {
    /// Saved PIN, then `defaults`; without repeats.
    fn ordered(&self, defaults: &[&str]) -> Vec<Pin, 8> {
        let mut out: Vec<Pin, 8> = Vec::new();
        let all = self
            .saved
            .map(|p| p.as_str())
            .into_iter()
            .chain(defaults.iter().copied());
        for p in all {
            if out.iter().all(|q| q.as_str() != p)
                && let Ok(pin) = Pin::try_from(p)
            {
                let _ = out.push(pin);
            }
        }
        out
    }
}

/// TrouBLE 0.7 delivers notifications of up to 512 bytes.
type Listener<'a> = NotificationListener<'a, 512>;

fn on_data(state: &BatteryState, verify_only: bool) {
    info!(
        "BMS: {} mV, {} mA, {}%, {} cells",
        state.voltage_mv,
        state.current_ma,
        state.soc_percent,
        state.cell_mv.len()
    );
    if !verify_only {
        set_state(LinkState::Connected);
        crate::publish(state);
    }
}

mod jbd {
    use bms_jbd::auth::{self, DEFAULT_PINS, Outcome, PIN_LEN, Step, Unlock};
    use bms_jbd::{BasicInfo, Reassembler, Register, parse_cell_voltages, read_request};

    use super::*;

    /// One step of the unlock handshake.
    const AUTH_TIMEOUT: Duration = Duration::from_secs(2);

    /// Tries the PINs on a BMS that ignores reads.
    ///
    /// `Ok(true)`: unlocked, or the BMS says it has no password; reads should
    /// work now. `Ok(false)`: the module doesn't know the unlock commands
    /// (older firmware). `unlocked_with` becomes `Some(Some(pin))` with the
    /// working PIN, or `Some(None)` when no PIN is needed.
    async fn unlock(
        link: &Link<'_>,
        listener: &mut Listener<'_>,
        mac: [u8; 6],
        pins: Pins<'_>,
        unlocked_with: &mut Option<Option<Pin>>,
    ) -> Result<bool, LinkError> {
        let mut answered = false;
        for (i, pin) in pins.ordered(&DEFAULT_PINS).iter().enumerate() {
            let Ok(bytes) = <[u8; PIN_LEN]>::try_from(pin.as_bytes()) else {
                info!("JBD: PIN #{} is not 6 characters, skipping", i + 1);
                continue;
            };
            let (mut attempt, first) = Unlock::start(mac, bytes);
            link.send(&first).await?;
            let run = async {
                loop {
                    let n = listener.next().await;
                    let Some(reply) = auth::parse(n.as_ref()) else {
                        continue;
                    };
                    match attempt.on_reply(reply) {
                        Step::Send(f) => link.send(&f).await?,
                        Step::Done(o) => return Ok::<Outcome, LinkError>(o),
                        Step::Ignore => {}
                    }
                }
            };
            match with_timeout(AUTH_TIMEOUT * 4, run).await {
                Err(_) if !answered => {
                    info!("JBD: no answer to the unlock request, not a locked module");
                    *unlocked_with = Some(None);
                    return Ok(false);
                }
                Err(_) => warn!("JBD: unlock timed out"),
                Ok(Err(e)) => return Err(e),
                Ok(Ok(outcome)) => {
                    answered = true;
                    match outcome {
                        Outcome::NoPassword => {
                            info!("JBD: no password set");
                            *unlocked_with = Some(None);
                            return Ok(true);
                        }
                        Outcome::Unlocked => {
                            info!("JBD: unlocked with PIN #{}", i + 1);
                            *unlocked_with = Some(Some(pin.clone()));
                            return Ok(true);
                        }
                        Outcome::WrongPin => info!("JBD: PIN #{} rejected", i + 1),
                        Outcome::Failed => warn!("JBD: unexpected answer while unlocking"),
                    }
                }
            }
        }
        error!("JBD: the BMS is password protected and none of the PINs worked");
        error!("JBD: enter the PIN in the setup web app (USB)");
        Err(LinkError::Locked)
    }

    /// Sends a read request and waits for the matching response.
    async fn request(
        link: &Link<'_>,
        listener: &mut Listener<'_>,
        reasm: &mut Reassembler<128>,
        reg: Register,
    ) -> Result<Option<Vec<u8, 128>>, LinkError> {
        reasm.reset();
        link.send(&read_request(reg)).await?;
        let wait = async {
            loop {
                let n = listener.next().await;
                let mut found = None;
                reasm.push(n.as_ref(), |f| {
                    if f.register == reg as u8 {
                        found = Vec::from_slice(f.data).ok();
                    }
                });
                if found.is_some() {
                    return found;
                }
            }
        };
        Ok(with_timeout(RESPONSE_TIMEOUT, wait).await.ok().flatten())
    }

    pub async fn run(
        link: &Link<'_>,
        listener: &mut Listener<'_>,
        mac: [u8; 6],
        pins: Pins<'_>,
        unlocked_with: &mut Option<Option<Pin>>,
        verify_only: bool,
    ) -> Result<bool, LinkError> {
        let mut reasm = Reassembler::<128>::new();
        let mut state = BatteryState::default();
        let mut misses = 0u8;
        let mut first = true;

        // A locked module ignores reads silently. With a saved PIN we know it
        // is locked; otherwise unlock once reads go unanswered.
        let mut unlock_tried = pins.saved.is_some();
        if unlock_tried {
            unlock(link, listener, mac, pins, unlocked_with).await?;
        }

        loop {
            let started = Instant::now();
            let basic = request(link, listener, &mut reasm, Register::BasicInfo).await?;
            let basic = basic.and_then(|d| BasicInfo::parse(&d).ok());
            let cells = match basic {
                Some(_) => request(link, listener, &mut reasm, Register::CellVoltages).await?,
                None => None,
            };
            match (basic, cells.and_then(|d| parse_cell_voltages(&d).ok())) {
                (Some(b), Some(cells)) => {
                    if first {
                        info!(
                            "JBD: {} cells, {} mAh, {} NTCs, firmware 0x{=u8:02X}",
                            b.cell_count,
                            b.nominal_mah,
                            b.temperatures.len(),
                            b.software_version
                        );
                        if let Some(hw) =
                            request(link, listener, &mut reasm, Register::HardwareVersion).await?
                        {
                            info!(
                                "JBD model: {}",
                                bms_jbd::parse_hardware_version::<32>(&hw).as_str()
                            );
                        }
                        first = false;
                    }
                    b.apply(&mut state);
                    state.cell_mv = cells;
                    misses = 0;
                    on_data(&state, verify_only);
                    if verify_only {
                        return Ok(true);
                    }
                }
                _ => {
                    misses += 1;
                    warn!("JBD: no answer ({}/{})", misses, MAX_MISSES);
                    if !unlock_tried && misses >= 2 {
                        unlock_tried = true;
                        if unlock(link, listener, mac, pins, unlocked_with).await? {
                            misses = 0;
                            continue;
                        }
                    }
                    if misses >= MAX_MISSES || (verify_only && misses >= 2) {
                        return Err(LinkError::NoData);
                    }
                }
            }
            Timer::at(started + POLL_INTERVAL).await;
        }
    }
}

mod jk {
    use bms_jk::{
        Assembler, CMD_CELL_INFO, CMD_DEVICE_INFO, CellInfo, DeviceInfo, FRAME_CELL_INFO,
        FRAME_DEVICE_INFO, FRAME_LEN, Frame, Layout, request,
    };

    use super::*;

    /// Waits for the next frame of type `kind`.
    async fn next_frame(
        listener: &mut Listener<'_>,
        asm: &mut Assembler,
        kind: u8,
        out: &mut [u8; FRAME_LEN],
    ) -> bool {
        let wait = async {
            loop {
                let n = listener.next().await;
                let mut found = false;
                asm.push(n.as_ref(), |f| {
                    if f.kind() == kind {
                        out.copy_from_slice(f.raw);
                        found = true;
                    }
                });
                if found {
                    return;
                }
            }
        };
        with_timeout(RESPONSE_TIMEOUT, wait).await.is_ok()
    }

    pub async fn run(
        link: &Link<'_>,
        listener: &mut Listener<'_>,
        verify_only: bool,
    ) -> Result<bool, LinkError> {
        let mut asm = Assembler::new();
        let mut frame = [0u8; FRAME_LEN];

        // Device info tells the firmware version, a hint for the layout.
        link.send(&request(CMD_DEVICE_INFO)).await?;
        let hint = if next_frame(listener, &mut asm, FRAME_DEVICE_INFO, &mut frame).await {
            let info = DeviceInfo::parse(Frame { raw: &frame });
            if let Some(i) = &info {
                info!(
                    "JK: {} hw {} sw {} ({})",
                    i.model.as_str(),
                    i.hardware_version.as_str(),
                    i.software_version.as_str(),
                    i.name.as_str()
                );
            }
            info.and_then(|i| i.layout_hint())
        } else {
            warn!("JK: no device info, detecting the layout from data");
            None
        };

        // Cell info is streamed after one request; repeat it if the stream stalls.
        link.send(&request(CMD_CELL_INFO)).await?;
        let mut layout: Option<Layout> = None;
        let mut state = BatteryState::default();
        let mut misses = 0u8;
        loop {
            if !next_frame(listener, &mut asm, FRAME_CELL_INFO, &mut frame).await {
                misses += 1;
                warn!("JK: no data ({}/{})", misses, MAX_MISSES);
                if misses >= MAX_MISSES || (verify_only && misses >= 2) {
                    return Err(LinkError::NoData);
                }
                link.send(&request(CMD_CELL_INFO)).await?;
                continue;
            }
            let f = Frame { raw: &frame };
            if layout.is_none() {
                layout = Layout::detect(f, hint);
                match layout {
                    Some(l) => info!("JK: frame layout {}", l),
                    None => {
                        warn!("JK: cell data looks implausible, skipping frame");
                        continue;
                    }
                }
            }
            let Some(cells) = layout.and_then(|l| CellInfo::parse(f, l)) else {
                continue;
            };
            cells.apply(&mut state);
            misses = 0;
            on_data(&state, verify_only);
            if verify_only {
                return Ok(true);
            }
        }
    }
}

mod daly {
    use bms_daly::{
        Assembler, Block, D2_RATED_CAPACITY, D2_STATUS, P81_CELLS, P81_RATED_CAPACITY, P81_STATUS,
        Status, Variant, parse_rated_d2, parse_rated_p81, read_request,
    };

    use super::*;

    type Regs = Vec<u8, 256>;

    /// Reads one block of registers.
    async fn read(
        link: &Link<'_>,
        listener: &mut Listener<'_>,
        asm: &mut Assembler,
        variant: Variant,
        block: Block,
    ) -> Result<Option<Regs>, LinkError> {
        asm.reset();
        link.send(&read_request(variant, block)).await?;
        let want = block.count as usize * 2;
        let wait = async {
            loop {
                let n = listener.next().await;
                let mut found = None;
                asm.push(variant, n.as_ref(), |d| {
                    if d.len() == want {
                        found = Regs::from_slice(d).ok();
                    }
                });
                if found.is_some() {
                    return found;
                }
            }
        };
        Ok(with_timeout(RESPONSE_TIMEOUT, wait).await.ok().flatten())
    }

    /// Reads and decodes the live data once.
    async fn poll(
        link: &Link<'_>,
        listener: &mut Listener<'_>,
        asm: &mut Assembler,
        variant: Variant,
    ) -> Result<Option<Status>, LinkError> {
        let parsed = match variant {
            Variant::D2 => match read(link, listener, asm, variant, D2_STATUS).await? {
                Some(d) => Status::parse_d2(&d),
                None => return Ok(None),
            },
            Variant::P81 => {
                let Some(cells) = read(link, listener, asm, variant, P81_CELLS).await? else {
                    return Ok(None);
                };
                let Some(status) = read(link, listener, asm, variant, P81_STATUS).await? else {
                    return Ok(None);
                };
                Status::parse_p81(&cells, &status)
            }
        };
        match parsed {
            Ok(s) => Ok(Some(s)),
            Err(e) => {
                warn!("Daly: bad data: {}", e);
                Ok(None)
            }
        }
    }

    pub async fn run(
        link: &Link<'_>,
        listener: &mut Listener<'_>,
        verify_only: bool,
    ) -> Result<bool, LinkError> {
        let mut asm = Assembler::new();

        // The BMS answers only the variant it speaks.
        let mut found = None;
        for v in [Variant::D2, Variant::P81] {
            if let Some(s) = poll(link, listener, &mut asm, v).await? {
                found = Some((v, s));
                break;
            }
        }
        let Some((variant, first)) = found else {
            warn!("Daly: no answer to either protocol variant");
            return Err(LinkError::NoData);
        };
        info!("Daly: protocol variant {}", variant);

        let rated = match variant {
            Variant::D2 => read(link, listener, &mut asm, variant, D2_RATED_CAPACITY)
                .await?
                .and_then(|d| parse_rated_d2(&d)),
            Variant::P81 => read(link, listener, &mut asm, variant, P81_RATED_CAPACITY)
                .await?
                .and_then(|d| parse_rated_p81(&d)),
        };
        match rated {
            Some(mah) => info!("Daly: rated capacity {} mAh", mah),
            None => warn!("Daly: no rated capacity, deriving it from remaining capacity and SoC"),
        }

        let mut state = BatteryState::default();
        let mut next = Some(first);
        let mut misses = 0u8;
        loop {
            let started = Instant::now();
            let status = match next.take() {
                Some(s) => Some(s),
                None => poll(link, listener, &mut asm, variant).await?,
            };
            match status {
                Some(s) => {
                    misses = 0;
                    s.apply(rated, &mut state);
                    on_data(&state, verify_only);
                    if verify_only {
                        return Ok(true);
                    }
                }
                None => {
                    misses += 1;
                    warn!("Daly: no answer ({}/{})", misses, MAX_MISSES);
                    if misses >= MAX_MISSES {
                        return Err(LinkError::NoData);
                    }
                }
            }
            Timer::at(started + POLL_INTERVAL).await;
        }
    }
}

mod ant {
    use bms_ant::{
        Assembler, DeviceInfo, FN_DEVICE_INFO_ANSWER, FN_STATUS_ANSWER, Frame, Status,
        device_info_request, status_request,
    };

    use super::*;

    /// Waits for a frame of `function` that `parse` accepts.
    async fn wait_for<T>(
        listener: &mut Listener<'_>,
        asm: &mut Assembler,
        function: u8,
        mut parse: impl FnMut(Frame<'_>) -> Option<T>,
    ) -> Option<T> {
        let wait = async {
            loop {
                let n = listener.next().await;
                let mut out = None;
                asm.push(n.as_ref(), |f| {
                    if out.is_none() && f.function == function {
                        out = parse(f);
                    }
                });
                if out.is_some() {
                    return out;
                }
            }
        };
        with_timeout(RESPONSE_TIMEOUT, wait).await.ok().flatten()
    }

    pub async fn run(
        link: &Link<'_>,
        listener: &mut Listener<'_>,
        verify_only: bool,
    ) -> Result<bool, LinkError> {
        let mut asm = Assembler::new();

        link.send(&device_info_request()).await?;
        match wait_for(listener, &mut asm, FN_DEVICE_INFO_ANSWER, DeviceInfo::parse).await {
            Some(i) => info!("ANT: hw {} sw {}", i.hardware.as_str(), i.software.as_str()),
            None => warn!("ANT: no device info"),
        }

        let mut state = BatteryState::default();
        let mut misses = 0u8;
        loop {
            let started = Instant::now();
            asm.reset();
            link.send(&status_request()).await?;
            let status = wait_for(listener, &mut asm, FN_STATUS_ANSWER, |f| {
                Status::parse(f)
                    .map_err(|e| warn!("ANT: bad status frame: {}", e))
                    .ok()
            })
            .await;
            match status {
                Some(s) => {
                    misses = 0;
                    s.apply(&mut state);
                    on_data(&state, verify_only);
                    if verify_only {
                        return Ok(true);
                    }
                }
                None => {
                    misses += 1;
                    warn!("ANT: no answer ({}/{})", misses, MAX_MISSES);
                    if misses >= MAX_MISSES || (verify_only && misses >= 2) {
                        return Err(LinkError::NoData);
                    }
                }
            }
            Timer::at(started + POLL_INTERVAL).await;
        }
    }
}
