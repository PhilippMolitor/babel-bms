//! MQTT: publishes the readings to a broker on the home network, with what
//! Home Assistant needs to show them (`mqtt-out`).
//!
//! Off until a broker is entered in the setup app (`MQTT` command). There is
//! no TLS: its buffers don't fit the RAM next to Bluetooth and WiFi.

use core::cell::RefCell;
use core::net::Ipv4Addr;

use bms_console::{MqttSettings, MqttState, MqttStatus, MqttUpdate, Reply};
use embassy_futures::select::{Either, select};
use embassy_net::dns::DnsQueryType;
use embassy_net::tcp::{Error, TcpReader, TcpSocket, TcpWriter};
use embassy_net::{IpAddress, Stack};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use mqtt_out::discovery::{self, Device};
use mqtt_out::packet::{self, Incoming, Reader};
use mqtt_out::{KEEP_ALIVE_SECS, OFFLINE, ONLINE, Pace, Reading, Topic, Topics};
use onboard_web::home::Backoff;

use crate::log::{info, warn};
use crate::net::Home;
use crate::storage::STORAGE;
use crate::{console, current, net};

pub const SOCKETS: usize = 1;

/// How long finding the broker, connecting and logging in may take, each.
const TIMEOUT: Duration = Duration::from_secs(10);

struct Shared {
    settings: MqttSettings,
    state: MqttState,
}

static SHARED: Mutex<CriticalSectionRawMutex, RefCell<Shared>> = Mutex::new(RefCell::new(Shared {
    settings: MqttSettings::DEFAULT,
    state: MqttState::Off,
}));
static UPDATES: Channel<CriticalSectionRawMutex, MqttUpdate, 2> = Channel::new();

fn settings() -> MqttSettings {
    SHARED.lock(|s| s.borrow().settings.clone())
}

fn status() -> MqttStatus {
    SHARED.lock(|s| {
        let s = s.borrow();
        MqttStatus::new(&s.settings, s.state)
    })
}

/// Tells the setup app a new state.
fn show(state: MqttState) {
    let before = SHARED.lock(|s| core::mem::replace(&mut s.borrow_mut().state, state));
    if before != state {
        console::reply(Reply::Mqtt(status()));
    }
}

/// An `MQTT` command from the setup app; `Err` when the queue is full.
pub fn command(update: MqttUpdate) -> Result<(), ()> {
    if update.is_empty() {
        console::reply(Reply::Mqtt(status()));
        return Ok(());
    }
    UPDATES.try_send(update).map_err(|_| ())
}

#[embassy_executor::task]
pub async fn mqtt_task(mut home: Home) -> ! {
    if let Some(st) = STORAGE.lock().await.as_mut() {
        let saved = st.load_mqtt();
        SHARED.lock(|s| s.borrow_mut().settings = saved);
    }
    // The settings the broker still keeps messages from.
    let mut before = None;
    loop {
        let settings = settings();
        let publishing = async {
            if !settings.enabled {
                show(MqttState::Off);
                core::future::pending::<()>().await;
            }
            show(MqttState::NoWifi);
            let ip = home.joined().await;
            select(
                keep_publishing(home.stack, &settings, &mut before),
                home.left(ip),
            )
            .await;
        };
        // Whatever ends this drops the connection; the broker then sends
        // the last will.
        let next = select(publishing, UPDATES.receive()).await;
        if let Either::Second(update) = next
            && change(&update).await
        {
            let now = self::settings();
            if now.host != settings.host {
                before = None;
            } else if leftovers(&settings, &now).iter().any(Option::is_some) {
                before = Some(settings);
            }
        }
    }
}

/// What the broker keeps from the settings `before`, by topic.
fn leftovers(before: &MqttSettings, now: &MqttSettings) -> [Option<Topic>; 2] {
    Topics::new(&net::host(), &before.prefix)
        .left_behind(before, now)
        .map(|t| t.and_then(|t| t.try_into().ok()))
}

/// Whether the settings changed.
async fn change(update: &MqttUpdate) -> bool {
    let Some(next) = update.apply(&settings()) else {
        console::reply(Reply::error("no MQTT broker entered"));
        return false;
    };
    let saved = match STORAGE.lock().await.as_mut() {
        Some(st) => st.save_mqtt(&next),
        None => false,
    };
    if !saved {
        console::reply(Reply::error("saving the MQTT settings failed"));
        return false;
    }
    let state = if next.enabled {
        MqttState::Connecting
    } else {
        MqttState::Off
    };
    SHARED.lock(|s| {
        let mut s = s.borrow_mut();
        (s.settings, s.state) = (next, state);
    });
    console::reply(Reply::Mqtt(status()));
    true
}

/// Why there is no connection to the broker.
enum Failure {
    NotFound,
    NoAnswer,
    Denied,
    /// It was there, and went away.
    Lost,
}

impl From<Error> for Failure {
    fn from(_: Error) -> Self {
        Self::Lost
    }
}

/// Connects, and again with growing pauses.
async fn keep_publishing(
    stack: Stack<'static>,
    settings: &MqttSettings,
    before: &mut Option<MqttSettings>,
) -> ! {
    let mut rx = [0u8; 128];
    let mut tx = [0u8; 512];
    let mut backoff = Backoff::new();
    loop {
        show(MqttState::Connecting);
        let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
        socket.set_timeout(Some(Duration::from_secs(KEEP_ALIVE_SECS.into())));
        let failure = match log_in(stack, &mut socket, settings).await {
            Ok(()) => {
                info!("MQTT: connected to {}", settings.host.as_str());
                show(MqttState::Connected);
                backoff = Backoff::new();
                publish_all(&mut socket, settings, before).await
            }
            Err(f) => f,
        };
        socket.abort();
        let _ = with_timeout(Duration::from_secs(1), socket.flush()).await;
        let (state, why) = match failure {
            Failure::NotFound => (MqttState::NotFound, "the network doesn't know this name"),
            Failure::NoAnswer => (MqttState::NoAnswer, "no answer from a broker"),
            Failure::Denied => (MqttState::Denied, "user name or password refused"),
            Failure::Lost => (MqttState::Connecting, "connection lost"),
        };
        let secs = backoff.next_secs();
        warn!("MQTT: {}, next attempt in {} s", why, secs);
        show(state);
        Timer::after_secs(secs.into()).await;
    }
}

async fn log_in(
    stack: Stack<'static>,
    socket: &mut TcpSocket<'_>,
    settings: &MqttSettings,
) -> Result<(), Failure> {
    let host = settings.host.as_str();
    let ip = match host.parse::<Ipv4Addr>() {
        Ok(ip) => IpAddress::Ipv4(ip),
        Err(_) => with_timeout(TIMEOUT, stack.dns_query(host, DnsQueryType::A))
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|found| found.first().copied())
            .ok_or(Failure::NotFound)?,
    };
    with_timeout(TIMEOUT, socket.connect((ip, settings.port)))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(Failure::NoAnswer)?;
    let name = net::host();
    let topics = Topics::new(&name, &settings.prefix);
    let login = packet::connect(settings, &name, &topics.available).ok_or(Failure::NoAnswer)?;
    let (mut from, mut to) = socket.split();
    send(&mut to, &login).await?;
    match with_timeout(TIMEOUT, listen(&mut from)).await {
        Ok(Ok(Incoming::Accepted)) => Ok(()),
        Ok(Ok(Incoming::Denied)) => Err(Failure::Denied),
        Ok(Ok(Incoming::Refused(code))) => {
            warn!("MQTT: the broker refuses, code {}", code);
            Err(Failure::NoAnswer)
        }
        _ => Err(Failure::NoAnswer),
    }
}

/// Reads until the broker says something that matters.
async fn listen(from: &mut TcpReader<'_>) -> Result<Incoming, Error> {
    let mut reader = Reader::new();
    let mut buf = [0u8; 32];
    loop {
        let n = from.read(&mut buf).await?;
        if n == 0 {
            return Err(Error::ConnectionReset);
        }
        if let Some(said) = buf.iter().take(n).find_map(|&b| reader.push(b)) {
            return Ok(said);
        }
    }
}

/// Publishes until the connection ends.
async fn publish_all(
    socket: &mut TcpSocket<'_>,
    settings: &MqttSettings,
    before: &mut Option<MqttSettings>,
) -> Failure {
    let (mut from, mut to) = socket.split();
    // After the login the broker has nothing more to say: whatever ends
    // this ends the connection.
    let _ = select(listen(&mut from), publish(&mut to, settings, before)).await;
    Failure::Lost
}

async fn publish(
    to: &mut TcpWriter<'_>,
    settings: &MqttSettings,
    before: &mut Option<MqttSettings>,
) -> Result<(), Error> {
    if let Some(old) = before {
        for topic in leftovers(old, settings).iter().flatten() {
            forget(to, topic).await?;
        }
        *before = None;
    }
    let host = net::host();
    let topics = Topics::new(&host, &settings.prefix);
    if settings.discovery {
        describe(to, &host, &topics).await?;
    } else {
        forget(to, &topics.discovery).await?;
    }
    let mut available = None;
    let mut pace = Pace::new(settings.every_secs);
    let mut sent = crate::power_total();
    loop {
        let total = crate::power_total();
        let reading = current().map(|s| {
            Reading {
                state: &s,
                average_mw: total.average_since(&sent),
            }
            .to_json()
        });
        let turned = available != Some(reading.is_some());
        if turned {
            available = Some(reading.is_some());
            let word = if reading.is_some() { ONLINE } else { OFFLINE };
            send_head(to, &topics.available, true, word.len()).await?;
            send(to, word.as_bytes()).await?;
        }
        let due = pace.is_due(Instant::now().as_millis(), turned);
        match reading {
            Some(json) if due => {
                send_head(to, &topics.state, settings.retain, json.len()).await?;
                send(to, json.as_bytes()).await?;
                sent = total;
            }
            // Without readings the broker still has to hear from the board.
            _ => send(to, &packet::PINGREQ).await?,
        }
        Timer::after_millis(pace.wait_ms(Instant::now().as_millis())).await;
    }
}

/// Makes the broker drop what it keeps on `topic`. Home Assistant removes
/// the device when its description goes.
async fn forget(to: &mut TcpWriter<'_>, topic: &str) -> Result<(), Error> {
    send_head(to, topic, true, 0).await
}

/// Tells Home Assistant what the values are.
async fn describe(to: &mut TcpWriter<'_>, host: &str, topics: &Topics) -> Result<(), Error> {
    let device = Device {
        host,
        board: crate::board::PINS.name,
        version: console::VERSION,
    };
    let len = discovery::len(device, topics);
    send_head(to, &topics.discovery, true, len).await?;
    for piece in discovery::pieces(device, topics) {
        send(to, piece.as_bytes()).await?;
    }
    Ok(())
}

async fn send_head(
    to: &mut TcpWriter<'_>,
    topic: &str,
    retain: bool,
    len: usize,
) -> Result<(), Error> {
    let head = packet::publish(topic, retain, len).ok_or(Error::ConnectionReset)?;
    send(to, &head).await
}

async fn send(to: &mut TcpWriter<'_>, mut bytes: &[u8]) -> Result<(), Error> {
    while !bytes.is_empty() {
        let n = to.write(bytes).await?;
        bytes = bytes.get(n..).unwrap_or_default();
    }
    Ok(())
}
