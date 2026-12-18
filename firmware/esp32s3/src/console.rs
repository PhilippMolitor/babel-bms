//! Setup console on a USB serial port (CDC ACM), next to the HID battery.
//!
//! The setup web app (Web Serial) talks to it; the protocol is in
//! `crates/bms-console`. Commands that need the radio are handed to the BLE
//! task over [`COMMANDS`], CAN settings go to the CAN task; everything sent
//! back goes through [`OUT`].

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, Ordering};

use bms_console::{Command, Line, LineReader, LinkState, Name, Reply, Status};
use defmt::{debug, info};
use embassy_futures::join::join3;
use embassy_futures::select::{Either3, select3};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Ticker, Timer};
use embassy_usb::class::cdc_acm::device::{CdcAcmClass, Sender};

use crate::UsbDriver;

/// Full-speed bulk packet size of the serial port.
const MAX_PACKET: u16 = 64;

/// Firmware version (the release tag in release builds).
const VERSION: &str = env!("BABEL_BMS_VERSION");
const LINK: &str = "ble";

/// Lines for the app. Dropped when full or when no app is listening.
static OUT: Channel<CriticalSectionRawMutex, Line, 8> = Channel::new();

/// Radio commands for the BLE task (`SCAN`, `PAIR`, `FORGET`).
pub static COMMANDS: Channel<CriticalSectionRawMutex, Command, 2> = Channel::new();

static STATUS: Mutex<CriticalSectionRawMutex, RefCell<Status>> = Mutex::new(RefCell::new(Status {
    state: LinkState::Idle,
    paired: None,
    pin: false,
}));
static STATUS_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static WATCH: AtomicBool = AtomicBool::new(false);
static BOOTLOADER: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Sends a reply to the app (if one is connected).
pub fn reply(r: Reply) {
    let _ = OUT.try_send(r.to_line());
}

/// Updates the status; the app gets a `STATUS` line when it changed.
pub fn update_status(f: impl FnOnce(&mut Status)) {
    let changed = STATUS.lock(|s| {
        let mut s = s.borrow_mut();
        let before = s.clone();
        f(&mut s);
        *s != before
    });
    if changed {
        STATUS_CHANGED.signal(());
    }
}

pub fn set_state(state: LinkState) {
    update_status(|s| s.state = state);
}

fn status() -> Status {
    STATUS.lock(|s| s.borrow().clone())
}

fn name(s: &str) -> Name {
    Name::try_from(s).unwrap_or_default()
}

fn handle(line: &str) {
    debug!("console: {}", line);
    let cmd = match Command::parse(line) {
        Ok(c) => c,
        Err(e) => return reply(Reply::error(e.as_str())),
    };
    match cmd {
        Command::Hello => reply(Reply::Hello {
            version: name(VERSION),
            link: name(LINK),
        }),
        Command::Status => reply(Reply::Status(status())),
        Command::Watch(on) => {
            WATCH.store(on, Ordering::Relaxed);
            reply(Reply::Ok);
        }
        Command::Bootloader => {
            reply(Reply::Ok);
            BOOTLOADER.signal(());
        }
        Command::Can(update) => crate::can::command(update),
        cmd @ (Command::Scan { .. } | Command::Pair { .. } | Command::Forget) => {
            if COMMANDS.try_send(cmd).is_err() {
                reply(Reply::error("busy"));
            }
        }
    }
}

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

    let read = async {
        let mut buf = [0u8; MAX_PACKET as usize];
        let mut lines = LineReader::new();
        loop {
            rx.wait_connection().await;
            info!("console: USB serial up");
            while let Ok(n) = rx.read_packet(&mut buf).await {
                lines.push(&buf[..n], |l| match l {
                    Ok(l) => handle(l),
                    Err(e) => reply(Reply::error(e.as_str())),
                });
            }
        }
    };

    let write = async {
        let mut ticker = Ticker::every(Duration::from_secs(1));
        loop {
            let line = match select3(OUT.receive(), STATUS_CHANGED.wait(), ticker.next()).await {
                Either3::First(l) => l,
                Either3::Second(()) => Reply::Status(status()).to_line(),
                Either3::Third(()) => {
                    if !WATCH.load(Ordering::Relaxed) {
                        continue;
                    }
                    match crate::current() {
                        Some(s) => Reply::Data(s).to_line(),
                        None => continue,
                    }
                }
            };
            // Nobody has the port open: drop the line rather than block.
            if tx.dtr() {
                write_line(&mut tx, line.as_bytes()).await;
            } else {
                WATCH.store(false, Ordering::Relaxed);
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
