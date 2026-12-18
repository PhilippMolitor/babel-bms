//! The battery the computer sees: the USB HID Power Device.
//!
//! The settings (`hid_power::Settings`) live in flash and change from the
//! setup app (`HID` command). When the board claims battery power and the
//! levels apply at once, since they only change what the reports say.
//! Switching the battery on or off changes the report descriptor, which the
//! computer reads only when the board connects, so that saves and restarts
//! the board.

use core::cell::{Cell, RefCell};

use bms_console::{HidSettings, HidStatus, HidUpdate, Reply};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Timer, with_timeout};
use embassy_usb::class::hid::ReportId;
use embassy_usb::class::hid::device::{HidWriter, RequestHandler};
use embassy_usb::control::OutResponse;
use hid_power::{ElectricalReport, Reporter};

use crate::log::{info, warn};
use crate::storage::STORAGE;
use crate::{STALE_AFTER, UPDATED, UsbDriver, console, current};

/// The settings in effect (loaded by [`load`] before USB starts).
static SETTINGS: Mutex<CriticalSectionRawMutex, Cell<HidSettings>> =
    Mutex::new(Cell::new(HidSettings::DEFAULT));
/// Whether this boot shows the computer a battery (the descriptor in use).
static ACTIVE: Mutex<CriticalSectionRawMutex, Cell<bool>> = Mutex::new(Cell::new(true));
/// Shared by the Input reports and `GET_REPORT`, so both agree on the power source.
static REPORTER: Mutex<CriticalSectionRawMutex, RefCell<Reporter>> =
    Mutex::new(RefCell::new(Reporter::new()));
/// `HID` commands from the console, handled by [`settings_task`].
static UPDATES: Channel<CriticalSectionRawMutex, HidUpdate, 2> = Channel::new();

fn settings() -> HidSettings {
    SETTINGS.lock(|c| c.get())
}

/// Whether this boot shows the computer a battery.
pub fn active() -> bool {
    ACTIVE.lock(|c| c.get())
}

fn status() -> HidStatus {
    HidStatus {
        settings: settings(),
        active: active(),
    }
}

/// Reads the settings from flash; returns the report descriptor for USB.
pub async fn load() -> &'static [u8] {
    let s = match STORAGE.lock().await.as_mut() {
        Some(st) => st.load_hid(),
        None => HidSettings::default(),
    };
    SETTINGS.lock(|c| c.set(s));
    ACTIVE.lock(|c| c.set(s.enabled));
    if s.enabled {
        info!(
            "HID battery on, battery power: {}, warn {}%, shut down {}%",
            s.on_battery.as_str(),
            s.warning_percent,
            s.shutdown_percent
        );
        &hid_power::REPORT_DESCRIPTOR
    } else {
        info!("HID battery off");
        &hid_power::DISABLED_DESCRIPTOR
    }
}

/// Queues a `HID` command; `Err` when the queue is full.
pub fn command(update: HidUpdate) -> Result<(), ()> {
    UPDATES.try_send(update).map_err(|_| ())
}

/// Answers and applies `HID` commands.
#[embassy_executor::task]
pub async fn settings_task() {
    loop {
        let update = UPDATES.receive().await;
        let s = settings();
        let Some(next) = update.apply(s) else {
            console::reply(Reply::error(
                "the shutdown level must be below the warning level",
            ));
            continue;
        };
        if next != s {
            let saved = match STORAGE.lock().await.as_mut() {
                Some(st) => st.save_hid(&next),
                None => false,
            };
            if !saved {
                console::reply(Reply::error("saving the battery settings failed"));
                continue;
            }
            SETTINGS.lock(|c| c.set(next));
            // New levels or mode: push reports now.
            UPDATED.signal(());
        }
        console::reply(Reply::Hid(status()));
        if next.enabled != active() {
            info!(
                "HID battery switched {}, restarting",
                if next.enabled { "on" } else { "off" }
            );
            // Over WiFi the browser waits for the board on its hotspot.
            if crate::wifi::on()
                && let Some(st) = STORAGE.lock().await.as_mut()
            {
                st.arm_hotspot();
            }
            // Let the reply reach the app.
            Timer::after_millis(500).await;
            esp_hal::system::software_reset()
        }
    }
}

/// Pushes Input reports on change, and at least every few seconds. Not
/// started while the battery is off.
#[embassy_executor::task]
pub async fn hid_task(mut writer: HidWriter<'static, UsbDriver, 16>) -> ! {
    let mut was_present = false;
    loop {
        writer.ready().await;
        let _ = with_timeout(Duration::from_secs(5), UPDATED.wait()).await;
        let state = current();
        if state.is_none() && was_present {
            warn!(
                "no BMS data for {} s, reporting battery absent",
                STALE_AFTER.as_secs()
            );
        }
        was_present = state.is_some();
        let s = settings();
        let status = REPORTER.lock(|r| r.borrow_mut().status(state.as_ref(), &s));
        let electrical = ElectricalReport::from_state(&state.unwrap_or_default());
        for report in [&status.to_bytes()[..], &electrical.to_bytes()[..]] {
            if let Err(e) = writer.write(report).await {
                warn!("HID write failed: {}", e);
            }
        }
    }
}

/// Answers `GET_REPORT` (Feature and Input) from the latest state.
pub struct FeatureHandler;

impl RequestHandler for FeatureHandler {
    fn get_report(&mut self, id: ReportId, buf: &mut [u8]) -> Option<usize> {
        let id = match id {
            ReportId::In(id) | ReportId::Feature(id) => id,
            ReportId::Out(_) => return None,
        };
        // Switched off: the vendor collection's report isn't served.
        if !active() {
            return None;
        }
        // Without BMS data, still answer so the host sees an absent battery
        // rather than a stalled request.
        let state = current();
        let s = settings();
        REPORTER.lock(|r| r.borrow_mut().encode(id, state.as_ref(), &s, buf))
    }

    fn set_report(&mut self, _id: ReportId, _data: &[u8]) -> OutResponse {
        OutResponse::Rejected
    }
}
