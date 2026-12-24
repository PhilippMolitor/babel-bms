//! The WiFi radio: the hotspot (`wifi.rs`) and the home network, in one
//! task, because both share one driver.
//!
//! The home network is the one the setup app picked (`WIFI`,
//! `onboard_web::home`). The board joins it at every start, gets an address
//! by DHCP and answers to `babelbms-1a2b.local`. When that fails it tries
//! again forever, with growing pauses ([`Backoff`]); it never opens the
//! hotspot by itself. The driver, which takes much of the heap, only runs
//! while one of the two is on or the app asks which networks are in range.
//!
//! [`start`] returns the home network for the tasks that use it. It exists
//! on every board from the start; [`Home`] says when it is up.

use core::cell::RefCell;
use core::pin::pin;

use bms_console::{HomeSettings, PagePass, Reply, WifiState, WifiStatus, WifiUpdate};
use embassy_executor::Spawner;
use embassy_futures::select::{Either, Either4, select, select4};
use embassy_net::udp::{PacketMetadata, UdpSocket};
use embassy_net::{DhcpConfig, Runner, Stack, StackResources};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::watch::{Receiver, Watch};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_radio::wifi::ap::AccessPointConfig;
use esp_radio::wifi::scan::{ScanConfig, ScanTypeConfig};
use esp_radio::wifi::sta::StationConfig;
use esp_radio::wifi::{
    AuthenticationMethod, AuthenticationMethodConfig, Config, ConnectionError, ControllerConfig,
    DisconnectReason, Interface, WifiController, WifiError,
};
use onboard_web::home::{Backoff, HostName, Networks, host_name};
use onboard_web::mdns;
use static_cell::StaticCell;

use crate::log::{info, warn};
use crate::storage::STORAGE;
use crate::{console, mqtt, nut, web, wifi};

/// The home network's sockets: DHCP, embassy-net's own DNS client, the
/// `.local` answers, the web server, MQTT and the network UPS.
const SOCKETS: usize = 3 + web::TASKS + mqtt::SOCKETS + nut::SOCKETS;
/// Tasks that hold a [`Home`]: the `.local` answers, MQTT and the network UPS.
const USERS: usize = 3;

/// How long one attempt to log in to the network may take.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the network may take to give the board an address.
const ADDRESS_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the driver may take to leave a network.
const LEAVE_TIMEOUT: Duration = Duration::from_secs(2);
const SCAN_TIMEOUT: Duration = Duration::from_secs(15);
/// How often the signal strength is read.
const SIGNAL_EVERY: Duration = Duration::from_secs(10);

/// What the radio task is asked to do.
enum Ask {
    Change(WifiUpdate),
    Scan,
    /// Nobody used the hotspot for a while: switch it off.
    HotspotOff,
}

static ASKS: Channel<CriticalSectionRawMutex, Ask, 3> = Channel::new();

/// What the setup app is told.
struct Shared {
    settings: HomeSettings,
    state: WifiState,
    rssi: Option<i8>,
    retry_at: Option<Instant>,
}

static SHARED: Mutex<CriticalSectionRawMutex, RefCell<Option<Shared>>> =
    Mutex::new(RefCell::new(None));
/// The board's address on the home network while it has one.
static ADDRESS: Watch<CriticalSectionRawMutex, Option<[u8; 4]>, USERS> = Watch::new_with(None);

/// The home network, for one task that uses it.
///
/// Wait with [`Home::joined`] and [`Home::left`], not with the stack's own
/// `wait_config_up`: embassy-net wakes only one waiting task, and two of
/// them keep waking each other without end.
pub struct Home {
    pub stack: Stack<'static>,
    address: Receiver<'static, CriticalSectionRawMutex, Option<[u8; 4]>, USERS>,
}

impl Home {
    fn new(stack: Stack<'static>) -> Self {
        let Some(address) = ADDRESS.receiver() else {
            defmt::panic!("more users of the home network than USERS");
        };
        Self { stack, address }
    }

    /// Waits until the board is on the network; its address there.
    pub async fn joined(&mut self) -> [u8; 4] {
        loop {
            if let Some(ip) = self.address.get().await {
                return ip;
            }
            self.address.changed().await;
        }
    }

    /// Waits until the board is no longer on the network, or has another
    /// address there than `ip`.
    pub async fn left(&mut self, ip: [u8; 4]) {
        while self.address.get().await == Some(ip) {
            self.address.changed().await;
        }
    }
}

/// The board's address on the home network, while it has one.
pub fn address() -> Option<[u8; 4]> {
    ADDRESS.try_get().flatten()
}

/// The board's name on the home network, without `.local`.
pub fn host() -> HostName {
    host_name(wifi::mac())
}

/// Whether the setup page can be served on the home network now.
pub fn serves_page() -> bool {
    address().is_some() && SHARED.lock(|s| s.borrow().as_ref().is_some_and(|s| s.settings.web))
}

/// The password the setup page asks for on the home network. Empty: none.
pub fn page_pass() -> PagePass {
    SHARED.lock(|s| {
        let s = s.borrow();
        s.as_ref()
            .map(|s| s.settings.page_pass.clone())
            .unwrap_or_default()
    })
}

/// Settings and state for the setup app.
pub fn status() -> WifiStatus {
    let ip = address();
    SHARED.lock(|s| {
        let s = s.borrow();
        let settings = s.as_ref().map(|s| s.settings.clone()).unwrap_or_default();
        WifiStatus {
            on: settings.on,
            secured: settings.secured(),
            ssid: settings.ssid,
            state: s.as_ref().map_or(WifiState::Off, |s| s.state),
            ip,
            rssi: s.as_ref().and_then(|s| s.rssi),
            retry_secs: s.as_ref().and_then(|s| s.retry_at).map(|at| {
                let left = at.saturating_duration_since(Instant::now());
                u16::try_from(left.as_secs()).unwrap_or(u16::MAX)
            }),
            host: host(),
            web: settings.web,
            page_locked: !settings.page_pass.is_empty(),
        }
    })
}

/// Queues a `WIFI` change; `Err` when the queue is full.
pub fn change(update: WifiUpdate) -> Result<(), ()> {
    ASKS.try_send(Ask::Change(update)).map_err(|_| ())
}

/// Queues a `WIFISCAN`; `Err` when the queue is full.
pub fn scan() -> Result<(), ()> {
    ASKS.try_send(Ask::Scan).map_err(|_| ())
}

/// Switches the hotspot off; the home network stays.
pub async fn hotspot_off() {
    ASKS.send(Ask::HotspotOff).await;
}

/// A random seed for a network stack.
pub fn seed() -> u64 {
    let rng = esp_hal::rng::Rng::new();
    u64::from(rng.random()) << 32 | u64::from(rng.random())
}

/// Starts the WiFi tasks, with the hotspot if `hotspot`.
pub async fn start(spawner: &Spawner, radio: esp_hal::peripherals::WIFI<'static>, hotspot: bool) {
    let settings = match STORAGE.lock().await.as_mut() {
        Some(s) => s.load_home(),
        None => HomeSettings::default(),
    };
    let mut dhcp = DhcpConfig::default();
    dhcp.hostname = host().as_str().try_into().ok();
    static RESOURCES: StaticCell<StackResources<SOCKETS>> = StaticCell::new();
    let (stack, runner) = embassy_net::new(
        Interface::station(),
        embassy_net::Config::dhcpv4(dhcp),
        RESOURCES.init(StackResources::new()),
        seed(),
    );
    spawner.spawn(stack_task(runner).unwrap_or_else(crate::spawn_failed));

    let (access_point, hotspot) = if hotspot {
        let (config, stack) = wifi::start(spawner).await;
        (Some(config), Some(stack))
    } else {
        (None, None)
    };
    web::start(spawner, stack, hotspot);
    spawner.spawn(mdns_task(Home::new(stack)).unwrap_or_else(crate::spawn_failed));
    spawner.spawn(mqtt::mqtt_task(Home::new(stack)).unwrap_or_else(crate::spawn_failed));
    spawner.spawn(nut::nut_task(Home::new(stack)).unwrap_or_else(crate::spawn_failed));
    let state = if settings.on {
        WifiState::Joining
    } else {
        WifiState::Off
    };
    SHARED.lock(|s| {
        *s.borrow_mut() = Some(Shared {
            settings: settings.clone(),
            state,
            rssi: None,
            retry_at: None,
        });
    });
    let net = Net {
        stack,
        home: settings,
        access_point,
        scan: false,
        changed: false,
        backoff: Backoff::new(),
        retry_at: None,
    };
    spawner.spawn(radio_task(net, radio).unwrap_or_else(crate::spawn_failed));
}

/// Moves one network's packets: the home network's and the hotspot's.
#[embassy_executor::task(pool_size = 2)]
pub async fn stack_task(mut runner: Runner<'static, Interface>) -> ! {
    runner.run().await
}

#[embassy_executor::task]
async fn radio_task(mut net: Net, mut radio: esp_hal::peripherals::WIFI<'static>) -> ! {
    loop {
        while !net.needs_radio() {
            let ask = ASKS.receive().await;
            net.take(ask).await;
        }
        net.changed = false;
        let config = ControllerConfig::default().with_initial_config(net.config());
        let result = match WifiController::new(radio.reborrow(), config) {
            // Dropping the controller at the end switches the radio off.
            Ok(mut c) => net.run(&mut c).await,
            Err(e) => Err(e),
        };
        wifi::set_on(false);
        if let Err(e) = result {
            warn!("WiFi driver: {:?}", e);
            if core::mem::take(&mut net.scan) {
                console::reply(Reply::error("the WiFi scan failed"));
            }
            net.failed(WifiState::Failed);
            net.pause().await;
        }
    }
}

struct Net {
    stack: Stack<'static>,
    home: HomeSettings,
    /// The hotspot, while it is to be on.
    access_point: Option<AccessPointConfig>,
    /// The app asked for the networks in range.
    scan: bool,
    /// The driver doesn't have the latest settings yet.
    changed: bool,
    backoff: Backoff,
    /// When to try to join again; `None`: at once.
    retry_at: Option<Instant>,
}

impl Net {
    fn needs_radio(&self) -> bool {
        self.home.on || self.access_point.is_some() || self.scan
    }

    /// The driver's configuration. With the hotspot on, the client side runs
    /// too, even without a home network: switching it on later would restart
    /// the hotspot under the phone that is just setting it up.
    fn config(&self) -> Config {
        let mut station = StationConfig::default();
        if self.home.on {
            let auth = match self.home.pass.as_str().try_into() {
                Ok(p) if self.home.secured() => AuthenticationMethodConfig::Wpa2Personal(p),
                _ => AuthenticationMethodConfig::Open,
            };
            station = station
                .with_ssid(self.home.ssid.as_str().try_into().unwrap_or_default())
                .with_authentication(auth);
        }
        match &self.access_point {
            Some(ap) => Config::AccessPointStation(station, ap.clone()),
            None => Config::Station(station),
        }
    }

    /// Runs the radio until nothing needs it.
    async fn run(&mut self, c: &mut WifiController<'_>) -> Result<(), WifiError> {
        wifi::set_on(self.access_point.is_some());
        while self.needs_radio() {
            if core::mem::take(&mut self.changed) {
                self.leave(c).await;
                c.set_config(&self.config())?;
                self.backoff = Backoff::new();
                self.retry_at = None;
            } else if core::mem::take(&mut self.scan) {
                scan_networks(c).await;
            } else if self.home.on && self.retry_at.is_none_or(|at| at <= Instant::now()) {
                self.join(c).await;
            } else {
                self.pause().await;
            }
        }
        self.leave(c).await;
        Ok(())
    }

    /// Waits for the next attempt to join, or for an [`Ask`].
    async fn pause(&mut self) {
        let retry = async {
            match self.retry_at.filter(|_| self.home.on) {
                Some(at) => Timer::at(at).await,
                None => core::future::pending().await,
            }
        };
        if let Either::Second(ask) = select(retry, ASKS.receive()).await {
            self.take(ask).await;
        }
    }

    /// Joins the home network and stays until the connection ends or the
    /// settings change.
    async fn join(&mut self, c: &mut WifiController<'_>) {
        self.retry_at = None;
        show(WifiState::Joining, None);
        let result = {
            let mut login = pin!(with_timeout(LOGIN_TIMEOUT, c.connect_async()));
            loop {
                match select(&mut login, ASKS.receive()).await {
                    Either::First(r) => break r,
                    // A scan waits for the end of the attempt.
                    Either::Second(ask) => self.take(ask).await,
                }
                if self.changed {
                    return;
                }
            }
        };
        let state = match result {
            Ok(Ok(_)) => match self.stay(c).await {
                Some(state) => state,
                None => return,
            },
            Ok(Err(ConnectionError::Failed(info))) => {
                warn!("home WiFi: {:?}", info.reason);
                state_of(&info.reason)
            }
            Ok(Err(e)) => {
                warn!("home WiFi: {:?}", e);
                WifiState::Failed
            }
            Err(_) => {
                warn!("home WiFi: no answer from the network");
                WifiState::Failed
            }
        };
        self.leave(c).await;
        self.failed(state);
    }

    /// Runs while the board is logged in. Returns why it no longer is, or
    /// `None` when the settings changed.
    async fn stay(&mut self, c: &mut WifiController<'_>) -> Option<WifiState> {
        let stack = self.stack;
        let mut give_up = Some(Instant::now() + ADDRESS_TIMEOUT);
        loop {
            let ip = stack.config_v4().map(|v4| v4.address.address().octets());
            match (ip, give_up) {
                (Some(ip), Some(_)) => {
                    give_up = None;
                    self.backoff = Backoff::new();
                    info!(
                        "home WiFi: joined {}, setup page at http://{}.local/ ({})",
                        self.home.ssid.as_str(),
                        host().as_str(),
                        core::net::Ipv4Addr::from(ip)
                    );
                    show(WifiState::Joined, Some((ip, signal(c))));
                }
                // The router took the address back, or didn't renew it.
                (None, None) => {
                    give_up = Some(Instant::now() + ADDRESS_TIMEOUT);
                    show(WifiState::Joining, None);
                }
                _ => {}
            }
            let address_changed = async {
                match ip {
                    Some(_) => stack.wait_config_down().await,
                    None => stack.wait_config_up().await,
                }
            };
            let tick = Timer::at(give_up.unwrap_or_else(|| Instant::now() + SIGNAL_EVERY));
            let next = select4(
                ASKS.receive(),
                c.wait_for_disconnect_async(),
                address_changed,
                tick,
            );
            match next.await {
                Either4::First(ask) => {
                    self.take(ask).await;
                    if self.changed {
                        return None;
                    }
                    if core::mem::take(&mut self.scan) {
                        scan_networks(c).await;
                    }
                }
                Either4::Second(Ok(info)) => {
                    warn!("home WiFi: connection lost, {:?}", info.reason);
                    return Some(state_of(&info.reason));
                }
                Either4::Second(Err(e)) => {
                    warn!("home WiFi: connection lost, {:?}", e);
                    return Some(WifiState::Failed);
                }
                Either4::Third(()) => {}
                Either4::Fourth(()) if give_up.is_some() => {
                    warn!("home WiFi: the network gave no address");
                    return Some(WifiState::NoAddress);
                }
                Either4::Fourth(()) => {
                    let rssi = signal(c);
                    SHARED.lock(|s| {
                        if let Some(s) = s.borrow_mut().as_mut() {
                            s.rssi = rssi;
                        }
                    });
                }
            }
        }
    }

    /// Leaves the home network, also in the middle of joining it.
    async fn leave(&mut self, c: &mut WifiController<'_>) {
        set_address(None);
        // An error only says that there was nothing to leave.
        let _ = with_timeout(LEAVE_TIMEOUT, c.disconnect_async()).await;
    }

    /// Plans the next attempt.
    fn failed(&mut self, state: WifiState) {
        if !self.home.on {
            return;
        }
        let secs = self.backoff.next_secs();
        let at = Instant::now() + Duration::from_secs(u64::from(secs));
        self.retry_at = Some(at);
        info!("home WiFi: next attempt in {} s", secs);
        SHARED.lock(|s| {
            if let Some(s) = s.borrow_mut().as_mut() {
                s.retry_at = Some(at);
            }
        });
        show(state, None);
    }

    async fn take(&mut self, ask: Ask) {
        match ask {
            Ask::Scan => self.scan = true,
            Ask::HotspotOff => {
                self.access_point = None;
                wifi::set_on(false);
                self.changed = true;
            }
            Ask::Change(update) => self.change(&update).await,
        }
    }

    async fn change(&mut self, update: &WifiUpdate) {
        let Some(next) = update.apply(&self.home) else {
            return console::reply(Reply::error("no WiFi network chosen"));
        };
        let saved = match STORAGE.lock().await.as_mut() {
            Some(st) => st.save_home(&next),
            None => false,
        };
        if !saved {
            return console::reply(Reply::error("saving the WiFi settings failed"));
        }
        // Asked again for the same network: don't wait for the next attempt.
        let hurry = update.on == Some(true) && address().is_none();
        let rejoin = self.home.rejoins(&next) || hurry;
        if self.home.page_pass != next.page_pass {
            web::log_everyone_out();
        }
        self.home = next;
        self.changed |= rejoin;
        SHARED.lock(|s| {
            if let Some(s) = s.borrow_mut().as_mut() {
                s.settings = self.home.clone();
                if rejoin {
                    s.retry_at = None;
                    s.rssi = None;
                    s.state = if self.home.on {
                        WifiState::Joining
                    } else {
                        WifiState::Off
                    };
                }
            }
        });
        if rejoin {
            set_address(None);
        }
        web::choose_network();
        console::reply(Reply::Wifi(status()));
    }
}

fn set_address(ip: Option<[u8; 4]>) {
    ADDRESS.sender().send_if_modified(|a| {
        let changed = *a != Some(ip);
        *a = Some(ip);
        changed
    });
    web::choose_network();
}

/// Tells the setup app a new state, with address and signal once joined.
fn show(state: WifiState, joined: Option<([u8; 4], Option<i8>)>) {
    SHARED.lock(|s| {
        if let Some(s) = s.borrow_mut().as_mut() {
            s.state = state;
            s.rssi = joined.and_then(|(_, rssi)| rssi);
            if matches!(state, WifiState::Joining | WifiState::Joined) {
                s.retry_at = None;
            }
        }
    });
    set_address(joined.map(|(ip, _)| ip));
    console::reply(Reply::Wifi(status()));
}

fn signal(c: &WifiController<'_>) -> Option<i8> {
    c.rssi().ok().and_then(|v| i8::try_from(v).ok())
}

/// What a failed attempt or a lost connection means to the user.
fn state_of(reason: &DisconnectReason) -> WifiState {
    match reason {
        // A wrong WPA2 password shows as a handshake that never completes.
        DisconnectReason::FourWayHandshakeTimeout
        | DisconnectReason::HandshakeTimeout
        | DisconnectReason::AuthenticationFailed => WifiState::WrongPassword,
        DisconnectReason::NoAccessPointFound | DisconnectReason::BeaconTimeout => {
            WifiState::NotFound
        }
        _ => WifiState::Failed,
    }
}

/// Sends the networks in range to the setup app.
async fn scan_networks(c: &mut WifiController<'_>) {
    use esp_hal::time::Duration as Millis;
    // Longer per channel than the driver's 10 to 20 ms: Bluetooth takes its
    // share of the radio's time.
    let config = ScanConfig::default()
        .with_scan_type(ScanTypeConfig::Active {
            min: Millis::from_millis(60),
            max: Millis::from_millis(120),
        })
        .with_max(40);
    let mut networks = Networks::default();
    match with_timeout(SCAN_TIMEOUT, c.scan_async(&config)).await {
        Ok(Ok(found)) => {
            for ap in &found {
                let secured = ap.auth_method != Some(AuthenticationMethod::None);
                networks.add(ap.ssid.as_bytes(), ap.signal_strength, secured);
            }
        }
        Ok(Err(e)) => {
            warn!("WiFi scan: {:?}", e);
            return console::reply(Reply::error("the WiFi scan failed"));
        }
        Err(_) => return console::reply(Reply::error("the WiFi scan failed")),
    }
    for n in networks.as_slice() {
        console::reply_waiting(Reply::Network(n.clone())).await;
    }
    let count = networks.as_slice().len() as u8;
    console::reply_waiting(Reply::WifiScanDone { count }).await;
}

/// Answers questions for `babelbms-1a2b.local` on the home network.
#[embassy_executor::task]
async fn mdns_task(mut home: Home) -> ! {
    let host = host();
    let group = core::net::Ipv4Addr::from(mdns::GROUP);
    let mut rx_meta = [PacketMetadata::EMPTY; 4];
    let mut tx_meta = [PacketMetadata::EMPTY; 2];
    let mut rx_buf = [0u8; 768];
    let mut tx_buf = [0u8; 2 * mdns::MAX_ANSWER];
    let mut query = [0u8; 512];
    let mut out = [0u8; mdns::MAX_ANSWER];
    loop {
        let ip = home.joined().await;
        let stack = home.stack;
        let mut socket =
            UdpSocket::new(stack, &mut rx_meta, &mut rx_buf, &mut tx_meta, &mut tx_buf);
        // Receivers may drop mDNS packets with any other value (RFC 6762, 11).
        socket.set_hop_limit(Some(255));
        if stack.join_multicast_group(group).is_err() || socket.bind(mdns::PORT).is_err() {
            warn!("home WiFi: no answers for {}.local", host.as_str());
        }
        let serve = async {
            // Twice, a second apart (RFC 6762, 8.3).
            for _ in 0..2 {
                if let Some(len) = mdns::announcement(&host, ip, &mut out)
                    && let Some(a) = out.get(..len)
                {
                    let _ = socket.send_to(a, (group, mdns::PORT)).await;
                }
                Timer::after_secs(1).await;
            }
            loop {
                let Ok((n, from)) = socket.recv_from(&mut query).await else {
                    continue;
                };
                let Some(asked) = query.get(..n).and_then(|q| mdns::asked(q, &host)) else {
                    continue;
                };
                let legacy = from.endpoint.port != mdns::PORT;
                if let Some(len) = mdns::answer(asked, legacy, &host, ip, &mut out)
                    && let Some(a) = out.get(..len)
                {
                    let _ = if legacy || asked.unicast {
                        socket.send_to(a, from.endpoint).await
                    } else {
                        socket.send_to(a, (group, mdns::PORT)).await
                    };
                }
            }
        };
        select(serve, home.left(ip)).await;
        let _ = stack.leave_multicast_group(group);
    }
}
