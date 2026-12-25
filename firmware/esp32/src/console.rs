//! Setup console: the `bms-console` line protocol, on two links.
//!
//! - USB: a serial port (CDC ACM) next to the HID battery on the ESP32-S3,
//!   the chip's USB-Serial-JTAG port on the ESP32-C3, for the setup web app
//!   over Web Serial ([`console_task`]).
//! - WiFi: a WebSocket on the board's web server, for the same app served
//!   by the board (`web.rs`, through a [`Session`]).
//!
//! Commands that need the radio are handed to the BLE task over [`COMMANDS`],
//! CAN settings go to the CAN task, link settings to `link.rs`, battery
//! settings to `hid.rs`, pins to `pins.rs`, alarms to `alarms.rs`, the display's to `display.rs`, FET
//! switching to the BMS link via `fet.rs`. Replies and
//! status changes go to every open link; `DATA` lines only to the links that
//! asked with `WATCH`, and the firmware log (`log.rs`) only to the links that
//! asked with `LOG`. Passwords and PINs go only to the link that asked for
//! them with `SECRETS`.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use bms_console::log::{Level, LogLine, MsgWriter};
use bms_console::{Command, Line, LineReader, LinkState, Name, Reply, Secret, SecretOf, Status};
use core::cell::RefCell;
use defmt::debug;
use embassy_futures::join::join3;
use embassy_futures::select::{Either3, select3};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Ticker, Timer, with_timeout};

use crate::display::Ask;
use crate::log::info;
use crate::storage::{STORAGE, Storage};

/// Firmware version (the release tag in release builds).
pub const VERSION: &str = env!("BABEL_BMS_VERSION");

/// Which link a line came from or goes to.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Sink {
    Usb = 0,
    Wifi = 1,
}

const SINKS: [Sink; 2] = [Sink::Usb, Sink::Wifi];

/// One value for each link.
pub struct PerLink<T> {
    usb: T,
    wifi: T,
}

impl<T> PerLink<T> {
    pub const fn new(usb: T, wifi: T) -> Self {
        Self { usb, wifi }
    }

    /// The value of `sink`'s link.
    pub const fn of(&self, sink: Sink) -> &T {
        match sink {
            Sink::Usb => &self.usb,
            Sink::Wifi => &self.wifi,
        }
    }

    pub const fn each(&self) -> [&T; 2] {
        [&self.usb, &self.wifi]
    }
}

/// Lines for each link. Dropped when full or when nobody listens.
static OUT: PerLink<Channel<CriticalSectionRawMutex, Line, 8>> =
    PerLink::new(Channel::new(), Channel::new());
/// Whether a link has someone listening.
static OPEN: PerLink<AtomicBool> = PerLink::new(AtomicBool::new(true), AtomicBool::new(false));
/// Whether a link asked for `DATA` lines.
static WATCH: PerLink<AtomicBool> = PerLink::new(AtomicBool::new(false), AtomicBool::new(false));
/// Whether a link asked for the firmware log.
static LOG: PerLink<AtomicBool> = PerLink::new(AtomicBool::new(false), AtomicBool::new(false));
/// Each link's place in the firmware log (see `bms_console::LogRing`).
static LOG_CURSOR: PerLink<AtomicU32> = PerLink::new(AtomicU32::new(0), AtomicU32::new(0));
/// Whether a link asked for the saved passwords and PINs.
static SECRETS: PerLink<AtomicBool> = PerLink::new(AtomicBool::new(false), AtomicBool::new(false));
/// Bumped by every new WiFi session; older ones end (newest browser wins).
static WIFI_SESSION: AtomicU32 = AtomicU32::new(0);

/// Radio commands for the BLE task (`SCAN`, `PAIR`, `FORGET`).
pub static COMMANDS: Channel<CriticalSectionRawMutex, Command, 2> = Channel::new();

static STATUS: Mutex<CriticalSectionRawMutex, RefCell<Status>> = Mutex::new(RefCell::new(Status {
    state: LinkState::Idle,
    paired: None,
    pin: false,
    fets: false,
}));
static BOOTLOADER: Signal<CriticalSectionRawMutex, ()> = Signal::new();

fn send_line(line: &Line) {
    for s in SINKS {
        if OPEN.of(s).load(Ordering::Relaxed) {
            let _ = OUT.of(s).try_send(line.clone());
        }
    }
}

/// Sends a reply to the app on every open link.
pub fn reply(r: Reply) {
    send_line(&r.to_line());
}

/// Sends a reply that is one of many: waits for room on each link, but not
/// for long on one that doesn't read.
pub async fn reply_waiting(r: Reply) {
    let line = r.to_line();
    for s in SINKS {
        if OPEN.of(s).load(Ordering::Relaxed) {
            let _ = with_timeout(Duration::from_millis(500), OUT.of(s).send(line.clone())).await;
        }
    }
}

/// Updates the status; the app gets a `STATUS` line when it changed.
pub fn update_status(f: impl FnOnce(&mut Status)) {
    let changed = STATUS.lock(|s| {
        let mut s = s.borrow_mut();
        let before = s.clone();
        f(&mut s);
        (*s != before).then(|| s.clone())
    });
    if let Some(s) = changed {
        reply(Reply::Status(s));
    }
}

/// Every BMS protocol the board speaks can switch its FETs, so the app may
/// ask whenever the link is connected.
pub fn set_state(state: LinkState) {
    update_status(|s| {
        s.state = state;
        s.fets = state == LinkState::Connected;
    });
}

/// Whether a `FET` request can be passed on now.
pub fn fets_available() -> bool {
    STATUS.lock(|s| {
        let s = s.borrow();
        s.fets && s.state == LinkState::Connected
    })
}

fn status() -> Status {
    STATUS.lock(|s| s.borrow().clone())
}

fn name(s: &str) -> Name {
    Name::try_from(s).unwrap_or_default()
}

/// Answers to one link only (the one that asked).
fn reply_to(sink: Sink, r: Reply) {
    let _ = OUT.of(sink).try_send(r.to_line());
}

fn display(sink: Sink, ask: Ask) {
    if crate::display::command(ask).is_err() {
        reply_to(sink, Reply::error("busy"));
    }
}

fn handle(line: &str, sink: Sink) {
    debug!("console ({}): {}", sink, line);
    let cmd = match Command::parse(line) {
        Ok(c) => c,
        Err(e) => return reply_to(sink, Reply::error(e.as_str())),
    };
    match cmd {
        Command::Hello => reply_to(
            sink,
            Reply::Hello {
                version: name(VERSION),
                board: name(crate::board::PINS.name),
                hid: crate::board::HID,
            },
        ),
        Command::Status => reply_to(sink, Reply::Status(status())),
        Command::Watch(on) => {
            WATCH.of(sink).store(on, Ordering::Relaxed);
            reply_to(sink, Reply::Ok);
        }
        Command::Log(on) => {
            // From the oldest line kept: the page sees what happened before it opened.
            LOG_CURSOR
                .of(sink)
                .store(crate::log::oldest(), Ordering::Relaxed);
            LOG.of(sink).store(on, Ordering::Relaxed);
            reply_to(sink, Reply::Ok);
        }
        Command::Lost(clear) => match crate::storage::STORAGE.try_lock() {
            Ok(mut storage) => {
                if clear && !storage.as_mut().is_some_and(|s| s.dismiss_lost()) {
                    return reply_to(sink, Reply::error("saving that failed"));
                }
                let lost = storage.as_ref().map(|s| s.lost()).unwrap_or_default();
                if clear {
                    // Every page that shows the list.
                    reply(Reply::Lost(lost));
                } else {
                    reply_to(sink, Reply::Lost(lost));
                }
            }
            Err(_) => reply_to(sink, Reply::error("busy")),
        },
        // Download mode is the ROM's USB port: useless over WiFi.
        Command::Bootloader if sink == Sink::Wifi => {
            reply_to(sink, Reply::error("download mode needs USB"));
        }
        Command::Bootloader => {
            reply_to(sink, Reply::Ok);
            BOOTLOADER.signal(());
        }
        Command::Can(update) => crate::can::command(update),
        Command::Hotspot(update) => {
            if crate::wifi::command(update).is_err() {
                reply_to(sink, Reply::error("busy"));
            }
        }
        Command::Wifi(update) if update.is_empty() => {
            reply_to(sink, Reply::Wifi(crate::net::status()));
        }
        Command::Wifi(update) => {
            if crate::net::change(update).is_err() {
                reply_to(sink, Reply::error("busy"));
            }
        }
        Command::Mqtt(update) => {
            if crate::mqtt::command(update).is_err() {
                reply_to(sink, Reply::error("busy"));
            }
        }
        Command::Nut(update) => {
            if crate::nut::command(update).is_err() {
                reply_to(sink, Reply::error("busy"));
            }
        }
        Command::WifiScan => {
            if crate::net::scan().is_err() {
                reply_to(sink, Reply::error("busy"));
            }
        }
        Command::Bthome(update) => {
            if crate::ble::bthome::command(update).is_err() {
                reply_to(sink, Reply::error("busy"));
            }
        }
        #[cfg(feature = "esp32s3")]
        Command::Hid(update) => {
            if crate::hid::command(update).is_err() {
                reply_to(sink, Reply::error("busy"));
            }
        }
        // `HELLO` says `hid=0`, so the app doesn't ask.
        #[cfg(not(feature = "esp32s3"))]
        Command::Hid(_) => reply_to(sink, Reply::error("this board has no USB battery")),
        Command::Fet(update) => {
            if let Err(msg) = crate::fet::command(update) {
                reply_to(sink, Reply::error(msg));
            }
        }
        Command::Relay(update) => {
            if crate::ble::relay::command(update).is_err() {
                reply_to(sink, Reply::error("busy"));
            }
        }
        Command::Pins(update) => {
            if crate::pins::command(update).is_err() {
                reply_to(sink, Reply::error("busy"));
            }
        }
        Command::Alarms(update) => {
            if crate::alarms::command(update).is_err() {
                reply_to(sink, Reply::error("busy"));
            }
        }
        Command::Link(update) => {
            if crate::link::command(update).is_err() {
                reply_to(sink, Reply::error("busy"));
            }
        }
        Command::Secrets => {
            SECRETS.of(sink).store(true, Ordering::Relaxed);
            // Also wakes the session, which sends them (`next_secret`).
            reply_to(sink, Reply::Ok);
        }
        Command::Display(update) => display(sink, Ask::Panel(update)),
        Command::Layout(update) => display(sink, Ask::Layout(update)),
        Command::ReadBlock(n) => display(sink, Ask::Read(n)),
        Command::SetBlock(n, block) => display(sink, Ask::Set(n, block)),
        cmd @ (Command::Scan { .. } | Command::Pair { .. } | Command::Forget) => {
            if COMMANDS.try_send(cmd).is_err() {
                reply_to(sink, Reply::error("busy"));
            }
        }
    }
}

/// The password or PIN saved for `of`, if there is one.
fn secret(st: &mut Storage, of: SecretOf) -> Option<Secret> {
    match of {
        SecretOf::Bms => Secret::new(of, &st.load_pairing()?.pin?),
        SecretOf::App => Secret::new(of, &st.load_relay().pin),
        SecretOf::Hotspot => Secret::new(of, &st.load_hotspot().pass),
        SecretOf::Wifi => Secret::new(of, &st.load_home().pass),
        SecretOf::Page => Secret::new(of, &st.load_home().page_pass),
        SecretOf::Mqtt => Secret::new(of, &st.load_mqtt().pass),
        SecretOf::Nut => Secret::new(of, &st.load_nut().login.pass),
    }
}

/// How far a link is with the passwords and PINs it asked for.
struct Secrets {
    left: &'static [SecretOf],
    sent: u8,
}

/// One client on a link: its incoming commands and outgoing lines.
pub struct Session {
    sink: Sink,
    ticker: Ticker,
    /// For WiFi: this session's number in [`WIFI_SESSION`].
    id: u32,
    secrets: Option<Secrets>,
}

impl Session {
    /// Opens the link for a new client. A new WiFi client ends the last one.
    pub fn open(sink: Sink) -> Self {
        let id = match sink {
            // No `fetch_add`: the ESP32-C3 has no atomic read-modify-write.
            Sink::Wifi => critical_section::with(|_| {
                let id = WIFI_SESSION.load(Ordering::Relaxed).wrapping_add(1);
                WIFI_SESSION.store(id, Ordering::Relaxed);
                id
            }),
            Sink::Usb => 0,
        };
        OUT.of(sink).clear();
        WATCH.of(sink).store(false, Ordering::Relaxed);
        LOG.of(sink).store(false, Ordering::Relaxed);
        SECRETS.of(sink).store(false, Ordering::Relaxed);
        OPEN.of(sink).store(true, Ordering::Relaxed);
        Self {
            sink,
            ticker: Ticker::every(Duration::from_secs(1)),
            id,
            secrets: None,
        }
    }

    /// Whether a newer client took this link over.
    pub fn superseded(&self) -> bool {
        self.sink == Sink::Wifi && WIFI_SESSION.load(Ordering::Relaxed) != self.id
    }

    /// Handles one command line from the client.
    pub fn handle(&self, line: &str) {
        handle(line, self.sink);
    }

    /// Answers a line that couldn't be read (too long, not text).
    pub fn reject(&self, msg: &'static str) {
        reply_to(self.sink, Reply::error(msg));
    }

    /// The next line for the client, or `None` once a newer client took
    /// over. Cancel-safe: no line is lost when the future is dropped.
    pub async fn next_line(&mut self) -> Option<Line> {
        let sink = self.sink;
        loop {
            if self.superseded() {
                return None;
            }
            // Replies first: a burst of log lines mustn't hold them up.
            if let Ok(l) = OUT.of(sink).try_receive() {
                return Some(l);
            }
            if let Some(l) = self.next_secret().await {
                return Some(l);
            }
            if let Some(l) = self.next_log_line() {
                return Some(l);
            }
            match select3(
                OUT.of(sink).receive(),
                self.ticker.next(),
                crate::log::NEW.of(sink).wait(),
            )
            .await
            {
                Either3::First(l) => return Some(l),
                Either3::Second(()) => {
                    if !WATCH.of(sink).load(Ordering::Relaxed) {
                        continue;
                    }
                    if let Some(s) = crate::current() {
                        return Some(Reply::Data(s).to_line());
                    }
                }
                // Read on the next turn of the loop.
                Either3::Third(()) => {}
            }
        }
    }

    /// The next password or PIN this link asked for, one at a time: all of
    /// them don't fit in its queue.
    async fn next_secret(&mut self) -> Option<Line> {
        let asked = SECRETS.of(self.sink);
        if asked.load(Ordering::Relaxed) {
            asked.store(false, Ordering::Relaxed);
            self.secrets = Some(Secrets {
                left: &SecretOf::ALL,
                sent: 0,
            });
        }
        let secrets = self.secrets.as_mut()?;
        // The only wait: after it nothing can get lost.
        let mut storage = STORAGE.lock().await;
        while let Some((of, left)) = secrets.left.split_first() {
            secrets.left = left;
            if let Some(s) = storage.as_mut().and_then(|st| secret(st, *of)) {
                secrets.sent = secrets.sent.saturating_add(1);
                return Some(Reply::Secret(s).to_line());
            }
        }
        let count = secrets.sent;
        self.secrets = None;
        Some(Reply::SecretsDone { count }.to_line())
    }

    /// The next firmware log line this link hasn't had, if it asked for them.
    fn next_log_line(&self) -> Option<Line> {
        let sink = self.sink;
        if !LOG.of(sink).load(Ordering::Relaxed) {
            return None;
        }
        let read = crate::log::read(LOG_CURSOR.of(sink).load(Ordering::Relaxed))?;
        let line = if read.skipped > 0 {
            // Say so, then send the line on the next call.
            LOG_CURSOR
                .of(sink)
                .store(read.cursor.wrapping_sub(1), Ordering::Relaxed);
            LogLine {
                ms: read.line.ms,
                level: Level::Warn,
                msg: MsgWriter::format(format_args!(
                    "({} log lines dropped: the link was too slow)",
                    read.skipped
                )),
            }
        } else {
            LOG_CURSOR.of(sink).store(read.cursor, Ordering::Relaxed);
            read.line
        };
        Some(Reply::Log(line).to_line())
    }

    /// The client stopped listening (USB: the port was closed).
    pub fn pause(&self) {
        WATCH.of(self.sink).store(false, Ordering::Relaxed);
        LOG.of(self.sink).store(false, Ordering::Relaxed);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.superseded() {
            OPEN.of(self.sink).store(false, Ordering::Relaxed);
            WATCH.of(self.sink).store(false, Ordering::Relaxed);
            LOG.of(self.sink).store(false, Ordering::Relaxed);
        }
    }
}

/// The USB link on the ESP32-S3: a CDC ACM serial port next to the battery.
#[cfg(feature = "esp32s3")]
mod usb {
    use super::*;
    use embassy_usb::class::cdc_acm::device::{CdcAcmClass, Sender};

    use crate::UsbDriver;

    /// Full-speed bulk packet size of the serial port.
    const MAX_PACKET: u16 = 64;

    async fn write_line(tx: &mut Sender<'static, UsbDriver>, line: &[u8]) {
        let n = MAX_PACKET as usize;
        for chunk in line.chunks(n) {
            if tx.write_packet(chunk).await.is_err() {
                return;
            }
        }
        // A transfer that ends on a full packet needs a zero-length packet.
        if line.len().is_multiple_of(n) {
            let _ = tx.write_packet(&[]).await;
        }
    }

    #[embassy_executor::task]
    pub async fn console_task(class: CdcAcmClass<'static, UsbDriver>) -> ! {
        let (mut tx, mut rx) = class.split();
        let mut session = Session::open(Sink::Usb);

        let read = async {
            let mut buf = [0u8; MAX_PACKET as usize];
            let mut lines = LineReader::new();
            loop {
                rx.wait_connection().await;
                info!("console: USB serial up");
                while let Ok(n) = rx.read_packet(&mut buf).await {
                    lines.push(buf.get(..n).unwrap_or_default(), |l| match l {
                        Ok(l) => handle(l, Sink::Usb),
                        Err(e) => reply_to(Sink::Usb, Reply::error(e.as_str())),
                    });
                }
            }
        };

        let write = async {
            loop {
                let Some(line) = session.next_line().await else {
                    continue;
                };
                // Nobody has the port open: drop the line rather than block.
                if tx.dtr() {
                    write_line(&mut tx, line.as_bytes()).await;
                } else {
                    session.pause();
                }
            }
        };

        let reboot = async {
            BOOTLOADER.wait().await;
            info!("console: restarting into download mode");
            // Let the OK reach the host.
            Timer::after_millis(200).await;
            crate::boot::restart_into_download_mode()
        };

        join3(read, write, reboot).await;
        unreachable!()
    }
}
#[cfg(feature = "esp32s3")]
pub use usb::console_task;

/// The USB link on the ESP32-C3: the chip's own USB-Serial-JTAG port, the
/// same port its ROM serves download mode on.
#[cfg(feature = "esp32c3")]
mod jtag {
    use super::*;
    use esp_hal::Async;
    use esp_hal::usb::usb_serial_jtag::{UsbSerialJtag, UsbSerialJtagTx};

    /// The port's FIFO size.
    const MAX_PACKET: usize = 64;
    /// How long the host may take to read a packet. The port has no DTR:
    /// a host that doesn't read for this long counts as not listening.
    const HOST_TIMEOUT: Duration = Duration::from_millis(100);

    /// Writes a line; `false` when the host didn't take it in time.
    async fn write_line(tx: &mut UsbSerialJtagTx<'static, Async>, mut line: &[u8]) -> bool {
        while !line.is_empty() {
            match with_timeout(HOST_TIMEOUT, tx.write_async(line)).await {
                Ok(Ok(n)) if n > 0 => line = line.get(n..).unwrap_or_default(),
                _ => return false,
            }
        }
        matches!(
            with_timeout(HOST_TIMEOUT, tx.flush_async()).await,
            Ok(Ok(()))
        )
    }

    #[embassy_executor::task]
    pub async fn console_task(port: UsbSerialJtag<'static, Async>) -> ! {
        let (mut rx, mut tx) = port.split();
        let mut session = Session::open(Sink::Usb);

        let read = async {
            let mut buf = [0u8; MAX_PACKET];
            let mut lines = LineReader::new();
            loop {
                let Ok(n) = rx.read_async(&mut buf).await else {
                    continue;
                };
                lines.push(buf.get(..n).unwrap_or_default(), |l| match l {
                    Ok(l) => handle(l, Sink::Usb),
                    Err(e) => reply_to(Sink::Usb, Reply::error(e.as_str())),
                });
            }
        };

        let write = async {
            loop {
                let Some(line) = session.next_line().await else {
                    continue;
                };
                // Nobody reads the port: stop the line streams rather than
                // wait for each line in turn. The app asks again on connect.
                if !write_line(&mut tx, line.as_bytes()).await {
                    session.pause();
                }
            }
        };

        let reboot = async {
            BOOTLOADER.wait().await;
            info!("console: restarting into download mode");
            // Let the OK reach the host.
            Timer::after_millis(200).await;
            crate::boot::restart_into_download_mode()
        };

        join3(read, write, reboot).await;
        unreachable!()
    }
}
#[cfg(feature = "esp32c3")]
pub use jtag::console_task;
