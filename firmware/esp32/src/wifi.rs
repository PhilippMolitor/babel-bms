//! The WiFi hotspot for the on-board web UI.
//!
//! Three quick resets in a row (`onboard_web::boots`) start an open access
//! point named `BabelBMS-1A2B` (the last bytes of its MAC address) at
//! [`ADDRESS`]. The board keeps working as usual next to it: the WiFi and
//! Bluetooth radios share the antenna (esp-radio `coex`).
//!
//! - DHCP gives joining devices an address and names the board as their DNS
//!   server and captive portal (RFC 8910).
//! - DNS answers every name with the board, so phones offer to open the
//!   setup page by themselves.
//! - HTTP on port 80 serves the web app and its WebSocket (`web.rs`).
//!
//! With no device joined for [`IDLE_OFF`], the hotspot switches itself off.
//!
//! The setup app can rename it and give it a WPA2 password (`WIFI` command,
//! `onboard_web::wifi`); that applies from the next time it starts.

use core::net::{Ipv4Addr, SocketAddrV4};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::log::{info, warn};
use bms_console::{Reply, WifiStatus, WifiUpdate};
use embassy_executor::Spawner;
use embassy_net::udp::{PacketMetadata, UdpSocket};
use embassy_net::{Ipv4Cidr, Runner, Stack, StackResources, StaticConfigV4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Timer, with_timeout};
use esp_radio::wifi::AuthenticationMethodConfig;
use esp_radio::wifi::ap::{AccessPointConfig, EventInfo};
use esp_radio::wifi::{Config, ControllerConfig, Interface, WifiController};
use onboard_web::wifi::WifiSettings;
use static_cell::StaticCell;

use crate::console;
use crate::storage::STORAGE;

use crate::web;

/// The board's address on its own network.
pub const ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 168, 4, 1);
/// The setup page, for the captive-portal hints.
pub const URL: &str = "http://192.168.4.1/";
/// The hotspot switches off after this long without any device joined.
const IDLE_OFF: Duration = Duration::from_secs(10 * 60);

/// DHCP, DNS and one socket per web server task, plus one that embassy-net
/// takes for its own DNS client: its `dns` feature is on through other
/// crates (edge-nal-embassy), and without the extra slot the DHCP server's
/// socket overflowed the set and the board panicked whenever the hotspot
/// started (seen on an ESP32-C3 with v0.0.6).
const SOCKETS: usize = 2 + web::TASKS + 1;

static ON: AtomicBool = AtomicBool::new(false);
/// `WIFI` commands from the console, handled by [`settings_task`].
static UPDATES: Channel<CriticalSectionRawMutex, WifiUpdate, 2> = Channel::new();

/// The access point's MAC address (the default name comes from it, and a
/// DroneCAN node's unique ID).
pub fn mac() -> [u8; 6] {
    let mac =
        esp_hal::efuse::interface_mac_address(esp_hal::efuse::InterfaceMacAddress::AccessPoint);
    let mut out = [0u8; 6];
    out.copy_from_slice(mac.as_bytes().get(..6).unwrap_or(&[0; 6]));
    out
}

/// Queues a `WIFI` command; `Err` when the queue is full.
pub fn command(update: WifiUpdate) -> Result<(), ()> {
    UPDATES.try_send(update).map_err(|_| ())
}

async fn load() -> WifiSettings {
    match STORAGE.lock().await.as_mut() {
        Some(s) => s.load_wifi(),
        None => WifiSettings::default(),
    }
}

/// Answers and applies `WIFI` commands (read the settings, change and save them).
#[embassy_executor::task]
pub async fn settings_task() {
    loop {
        let update = UPDATES.receive().await;
        let mut s = load().await;
        if !update.is_empty() {
            if let Some(n) = update.name {
                s.name = n;
            }
            if let Some(p) = update.pass {
                s.pass = p;
            }
            let saved = match STORAGE.lock().await.as_mut() {
                Some(st) => st.save_wifi(&s),
                None => false,
            };
            if !saved {
                console::reply(Reply::error("saving the hotspot settings failed"));
                continue;
            }
        }
        console::reply(Reply::Wifi(WifiStatus {
            name: s.name_or_default(mac()),
            secured: s.secured(),
            custom: !s.name.is_empty(),
            on: on(),
        }));
    }
}

/// Whether the hotspot is on (for the LED).
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Starts the hotspot and its servers.
pub async fn start(spawner: &Spawner, wifi: esp_hal::peripherals::WIFI<'static>) {
    let device = Interface::access_point();
    let settings = load().await;
    let ssid = settings.name_or_default(device.mac_address());
    let auth = match settings.pass.as_str().try_into() {
        Ok(p) if settings.secured() => AuthenticationMethodConfig::Wpa2Personal(p),
        _ => AuthenticationMethodConfig::Open,
    };
    let ap = AccessPointConfig::default()
        .with_ssid(ssid.as_str().try_into().unwrap_or_default())
        .with_authentication(auth)
        // Few devices set the board up at once; fewer also saves RAM.
        .with_max_connections(4);
    let controller = match WifiController::new(
        wifi,
        ControllerConfig::default().with_initial_config(Config::AccessPoint(ap)),
    ) {
        Ok(c) => c,
        Err(e) => return warn!("WiFi start failed: {:?}", e),
    };
    info!(
        "hotspot {} ({}) up, setup page at {}",
        ssid.as_str(),
        if settings.secured() { "WPA2" } else { "open" },
        URL
    );
    ON.store(true, Ordering::Relaxed);

    let config = embassy_net::Config::ipv4_static(StaticConfigV4 {
        address: Ipv4Cidr::new(ADDRESS, 24),
        gateway: Some(ADDRESS),
        dns_servers: Default::default(),
    });
    static RESOURCES: StaticCell<StackResources<SOCKETS>> = StaticCell::new();
    let seed = u64::from(esp_hal::rng::Rng::new().random()) << 32
        | u64::from(esp_hal::rng::Rng::new().random());
    let (stack, runner) =
        embassy_net::new(device, config, RESOURCES.init(StackResources::new()), seed);

    spawner.spawn(net_task(runner).unwrap_or_else(crate::spawn_failed));
    spawner.spawn(ap_task(controller).unwrap_or_else(crate::spawn_failed));
    spawner.spawn(dhcp_task(stack).unwrap_or_else(crate::spawn_failed));
    spawner.spawn(dns_task(stack).unwrap_or_else(crate::spawn_failed));
    web::start(spawner, stack);
}

#[embassy_executor::task]
async fn net_task(mut runner: Runner<'static, Interface>) -> ! {
    runner.run().await
}

/// Tracks devices joining and leaving; switches the hotspot off when idle.
#[embassy_executor::task]
async fn ap_task(controller: WifiController<'static>) {
    let mut joined: u8 = 0;
    loop {
        let event = controller.wait_for_access_point_connected_event_async();
        let event = if joined == 0 {
            match with_timeout(IDLE_OFF, event).await {
                Ok(e) => e,
                Err(_) => {
                    info!(
                        "hotspot: nobody joined for {} min, switching off",
                        IDLE_OFF.as_secs() / 60
                    );
                    break;
                }
            }
        } else {
            event.await
        };
        match event {
            Ok(EventInfo::Connected(_)) => {
                joined = joined.saturating_add(1);
                info!("hotspot: device joined ({})", joined);
            }
            Ok(EventInfo::Disconnected(_)) => {
                joined = joined.saturating_sub(1);
                info!("hotspot: device left ({})", joined);
            }
            Err(e) => {
                warn!("hotspot event: {:?}", e);
                Timer::after_secs(1).await;
            }
        }
    }
    ON.store(false, Ordering::Relaxed);
    // Dropping the controller stops the WiFi radio.
    drop(controller);
}

/// Hands out addresses, and names the board as DNS server and portal.
#[embassy_executor::task]
async fn dhcp_task(stack: Stack<'static>) {
    use edge_dhcp::io::{self, DEFAULT_SERVER_PORT};
    use edge_dhcp::server::{Server, ServerOptions};
    use edge_nal::UdpBind;
    use edge_nal_embassy::{Udp, UdpBuffers};

    let mut buf = [0u8; 1024];
    let mut gateway = [Ipv4Addr::UNSPECIFIED];
    let dns = [ADDRESS];
    let mut options = ServerOptions::new(ADDRESS, Some(&mut gateway));
    options.dns = &dns;
    options.captive_url = Some(URL);

    let buffers = UdpBuffers::<1, 1024, 1024, 4>::new();
    let udp = Udp::new(stack, &buffers);
    let mut socket = match udp
        .bind(core::net::SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::UNSPECIFIED,
            DEFAULT_SERVER_PORT,
        )))
        .await
    {
        Ok(s) => s,
        Err(e) => return warn!("DHCP socket: {:?}", e),
    };
    let mut server = Server::<_, 8>::new_with_et(ADDRESS);
    loop {
        if let Err(e) = io::server::run(&mut server, &options, &mut socket, &mut buf).await {
            warn!("DHCP server: {:?}", e);
        }
        Timer::after_millis(500).await;
    }
}

/// Answers every DNS question with the board (captive portal).
#[embassy_executor::task]
async fn dns_task(stack: Stack<'static>) {
    let mut rx_meta = [PacketMetadata::EMPTY; 4];
    let mut tx_meta = [PacketMetadata::EMPTY; 4];
    let mut rx_buf = [0u8; 1024];
    let mut tx_buf = [0u8; 1024];
    let mut socket = UdpSocket::new(stack, &mut rx_meta, &mut rx_buf, &mut tx_meta, &mut tx_buf);
    if let Err(e) = socket.bind(53) {
        return warn!("DNS socket: {:?}", e);
    }
    let mut query = [0u8; 512];
    let mut answer = [0u8; 512];
    loop {
        let Ok((n, from)) = socket.recv_from(&mut query).await else {
            continue;
        };
        let Some(q) = query.get(..n) else { continue };
        if let Some(len) = onboard_web::dns::answer(q, ADDRESS.octets(), &mut answer)
            && let Some(a) = answer.get(..len)
        {
            let _ = socket.send_to(a, from).await;
        }
    }
}
