//! Which link reaches the BMS: Bluetooth (default) or a wired UART.
//!
//! The choice lives in flash and can be changed from the setup app (`LINK`
//! command) without a restart: the BLE task and the UART task each watch
//! [`SETTINGS`] and idle while the other link is chosen.

use bms_console::{LinkSettings, LinkUpdate, Reply};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::watch::{Receiver, Watch};

use crate::console;
use crate::log::info;
use crate::storage::STORAGE;

/// Receivers: the BLE task and the UART task.
const WATCHERS: usize = 2;

/// The link settings in effect; set once loaded from flash.
static SETTINGS: Watch<CriticalSectionRawMutex, LinkSettings, WATCHERS> = Watch::new();
/// `LINK` commands from the console, handled by [`settings_task`].
static UPDATES: Channel<CriticalSectionRawMutex, LinkUpdate, 2> = Channel::new();

pub type Settings = Receiver<'static, CriticalSectionRawMutex, LinkSettings, WATCHERS>;

/// A receiver for one task. Panics if more tasks watch than [`WATCHERS`],
/// a wiring mistake caught on the first boot.
pub fn watch() -> Settings {
    match SETTINGS.receiver() {
        Some(r) => r,
        None => defmt::panic!("too many link watchers"),
    }
}

/// The settings in effect, if loaded.
pub fn current() -> Option<LinkSettings> {
    SETTINGS.try_get()
}

/// Queues a `LINK` command; `Err` when the queue is full.
pub fn command(update: LinkUpdate) -> Result<(), ()> {
    UPDATES.try_send(update).map_err(|_| ())
}

/// Goes back to Bluetooth: the UART's pins were taken away.
pub async fn use_bluetooth() {
    UPDATES
        .send(LinkUpdate {
            wired: Some(false),
            protocol: None,
        })
        .await;
}

fn describe(s: LinkSettings) -> &'static str {
    match (s.wired, s.protocol) {
        (false, _) => "Bluetooth",
        (true, bms_console::UartProtocol::Jbd) => "wired UART, JBD",
        (true, bms_console::UartProtocol::DalyA5) => "wired UART, Daly A5",
    }
}

/// Loads the settings, then answers and applies `LINK` commands.
#[embassy_executor::task]
pub async fn settings_task() {
    let mut s = match STORAGE.lock().await.as_mut() {
        Some(st) => st.load_link(),
        None => LinkSettings::default(),
    };
    info!("BMS link: {}", describe(s));
    SETTINGS.sender().send(s);
    loop {
        let update = UPDATES.receive().await;
        let next = update.apply(s);
        if next != s {
            let saved = match STORAGE.lock().await.as_mut() {
                Some(st) => st.save_link(&next),
                None => false,
            };
            if !saved {
                console::reply(Reply::error("saving the link settings failed"));
                continue;
            }
            s = next;
            info!("BMS link changed: {}", describe(s));
            SETTINGS.sender().send(s);
        }
        console::reply(Reply::Link(s));
    }
}
