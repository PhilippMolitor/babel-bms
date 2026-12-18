//! BabelBMS firmware for ESP32-S3 boards (the SuperMini and the
//! ESP32-S3-DevKitC-1, see `board.rs`).
//!
//! Reads a JBD, JK, Daly or ANT BMS over Bluetooth (or a JBD or older Daly
//! BMS over a wired, isolated UART: `uart.rs`) and
//! - presents it to the computer as a USB HID Power Device (battery), and
//! - emulates a VESC BMS on the CAN bus for VESC motor controllers
//!   (TWAI + SN65HVD230 transceiver, `can.rs`).
//!
//! Plug and play: on first start the board scans for BMSes, picks the
//! closest one it recognises, checks that it answers, and remembers it in flash. Later
//! boots connect straight to that BMS. Holding BOOT for 3 s forgets it.
//!
//! A USB serial port next to the battery takes setup commands from the web
//! app: scan for BMSes, pair with a PIN, show live data, CAN settings,
//! firmware updates (see `console.rs`).
//!
//! Three quick resets in a row start a WiFi hotspot with the same setup app
//! served by the board itself, firmware updates included (`wifi.rs`,
//! `web.rs`).
//!
//! Pins (both boards, except the LED):
//!
//! | Pin | Use |
//! |---|---|
//! | GPIO19 / GPIO20 | USB D- / D+ (the SuperMini's USB-C port, the DevKitC-1's port marked USB) |
//! | GPIO4 | CAN TX → SN65HVD230 D (TXD) |
//! | GPIO5 | CAN RX ← SN65HVD230 R (RXD) |
//! | GPIO6 | BMS UART TX → isolator → BMS RX (wired link only) |
//! | GPIO7 | BMS UART RX ← isolator ← BMS TX (wired link only) |
//! | GPIO48 (SuperMini), GPIO38 (DevKitC-1) | WS2812 status LED |
//! | GPIO0 | BOOT button: hold 3 s to forget the BMS |
//! | GPIO43 | UART0 TX: debug log (defmt, 115200 baud; the DevKitC-1's port marked UART) |
#![no_std]
#![no_main]
// picoserve names its router type through `impl Trait` in an associated type.
#![feature(impl_trait_in_assoc_type)]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is not safe with esp-hal types that hold buffers for a transfer"
)]

mod ble;
mod board;
mod boot;
mod can;
mod console;
mod led;
mod link;
mod log;
mod storage;
mod uart;
mod web;
mod wifi;

use core::cell::RefCell;

use crate::log::{info, warn};
use bms_core::BatteryState;
use embassy_executor::Spawner;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, with_timeout};
use embassy_usb::class::cdc_acm::device::{CdcAcmClass, State as CdcState};
use embassy_usb::class::hid::device::{Config as HidConfig, HidWriter, RequestHandler, State};
use embassy_usb::class::hid::{HidBootProtocol, HidSubclass, ReportId};
use embassy_usb::control::OutResponse;
use esp_backtrace as _;
use esp_hal::clock::CpuClock;
use esp_hal::timer::timg::TimerGroup;
use esp_hal::usb::otg::Usb;
use esp_hal::usb::otg::embassy_usb_device::{Config as UsbConfig, Driver};
use esp_println as _;
use hid_power::{ElectricalReport, Limits, StatusReport};
use static_cell::StaticCell;

extern crate alloc;

// The app descriptor the ESP-IDF second-stage bootloader expects.
esp_bootloader_esp_idf::esp_app_desc!();

pub type UsbDriver = Driver<'static>;

/// pid.codes open-source VID with its test PID; replace before distributing.
const USB_VID: u16 = 0x1209;
const USB_PID: u16 = 0x0001;

/// Without fresh BMS data for this long, the battery is reported as absent.
const STALE_AFTER: Duration = Duration::from_secs(30);

/// Latest pack state and when it was read, or `None` while there is none.
static BATTERY: Mutex<CriticalSectionRawMutex, RefCell<Option<(BatteryState, Instant)>>> =
    Mutex::new(RefCell::new(None));
/// Raised whenever `BATTERY` changes, to push fresh Input reports.
static UPDATED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

const LIMITS: Limits = Limits {
    warning_percent: 20,
    low_percent: 5,
};

/// Publishes a fresh reading from the BMS.
pub fn publish(state: &BatteryState) {
    BATTERY.lock(|b| *b.borrow_mut() = Some((state.clone(), Instant::now())));
    UPDATED.signal(());
}

/// Current state, or `None` if there is none or it is older than `max_age`.
pub fn current_within(max_age: Duration) -> Option<BatteryState> {
    BATTERY.lock(|b| {
        let b = b.borrow();
        let (state, at) = b.as_ref()?;
        (at.elapsed() < max_age).then(|| state.clone())
    })
}

/// Current state, or `None` if there is none or it is older than [`STALE_AFTER`].
pub fn current() -> Option<BatteryState> {
    current_within(STALE_AFTER)
}

#[allow(
    clippy::large_stack_frames,
    reason = "main sets up USB descriptors and the BLE stack once"
)]
#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    let p = esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::max()));
    // The radios allocate from the heap: the RAM the ROM bootloader used
    // (reclaimed after boot), plus regular RAM for WiFi when the hotspot runs.
    esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: 64 * 1024);
    esp_alloc::heap_allocator!(size: HEAP_SIZE);
    let timg0 = TimerGroup::new(p.TIMG0);
    esp_rtos::start(timg0.timer0);
    info!("BabelBMS starting");

    match esp_hal::flash::Flash::new(p.FLASH, Default::default()) {
        Ok(flash) => *storage::STORAGE.lock().await = Some(storage::Storage::new(flash)),
        Err(e) => warn!("flash driver: {}, settings are not saved", e),
    }
    let quick_boots = match storage::STORAGE.lock().await.as_mut() {
        Some(s) => s.count_boot(),
        None => 0,
    };
    let hotspot = onboard_web::boots::hotspot(quick_boots);
    info!("quick boots before this one: {}", quick_boots);

    spawner.spawn(
        led::led_task(p.RMT, p.RMT_CH0, board::led_pin!(p).into()).unwrap_or_else(spawn_failed),
    );
    spawner.spawn(led::button_task(p.GPIO0).unwrap_or_else(spawn_failed));
    let controller = ble::init(p.BT);
    spawner.spawn(link::settings_task().unwrap_or_else(spawn_failed));
    spawner.spawn(ble::ble_task(controller).unwrap_or_else(spawn_failed));
    spawner.spawn(uart::uart_task(p.UART1, p.GPIO6, p.GPIO7).unwrap_or_else(spawn_failed));
    spawner.spawn(can::can_task(p.TWAI0, p.GPIO4, p.GPIO5).unwrap_or_else(spawn_failed));
    spawner.spawn(boot_counter_task(hotspot).unwrap_or_else(spawn_failed));
    spawner.spawn(wifi::settings_task().unwrap_or_else(spawn_failed));
    if hotspot {
        wifi::start(&spawner, p.WIFI).await;
    }

    // --- USB: HID battery + setup serial port ---
    static EP_OUT: StaticCell<[u8; 1024]> = StaticCell::new();
    let usb = Usb::new_fs(p.USB_FS, p.GPIO20, p.GPIO19);
    let driver = Driver::new(usb, EP_OUT.init([0; 1024]), UsbConfig::default());

    let mut config = embassy_usb::Config::new(USB_VID, USB_PID);
    config.manufacturer = Some("BabelBMS");
    config.product = Some("BabelBMS Battery");
    config.serial_number = Some("0001");
    config.max_power = 100;
    config.max_packet_size_0 = 64;

    static CONFIG_DESC: StaticCell<[u8; 256]> = StaticCell::new();
    static BOS_DESC: StaticCell<[u8; 256]> = StaticCell::new();
    static MSOS_DESC: StaticCell<[u8; 128]> = StaticCell::new();
    static CONTROL_BUF: StaticCell<[u8; 64]> = StaticCell::new();
    static HID_STATE: StaticCell<State> = StaticCell::new();
    static HANDLER: StaticCell<FeatureHandler> = StaticCell::new();
    static CDC_STATE: StaticCell<CdcState> = StaticCell::new();

    let mut builder = embassy_usb::Builder::new(
        driver,
        config,
        CONFIG_DESC.init([0; 256]),
        BOS_DESC.init([0; 256]),
        MSOS_DESC.init([0; 128]),
        CONTROL_BUF.init([0; 64]),
    );

    let hid_config = HidConfig {
        report_descriptor: &hid_power::REPORT_DESCRIPTOR,
        request_handler: Some(HANDLER.init(FeatureHandler)),
        poll_ms: 255,
        max_packet_size: 16,
        hid_subclass: HidSubclass::No,
        hid_boot_protocol: HidBootProtocol::None,
        interface_name: None,
    };
    let writer = HidWriter::<_, 16>::new(&mut builder, HID_STATE.init(State::new()), hid_config);
    let serial = CdcAcmClass::new(
        &mut builder,
        CDC_STATE.init(CdcState::new()),
        embassy_usb::class::cdc_acm::device::Config::new(),
    );
    let mut usb = builder.build();

    spawner.spawn(hid_task(writer).unwrap_or_else(spawn_failed));
    spawner.spawn(console::console_task(serial).unwrap_or_else(spawn_failed));
    usb.run().await
}

/// Regular RAM for the heap, next to the reclaimed RAM (docs/pitfalls.md).
const HEAP_SIZE: usize = 72 * 1024;

/// Ends the quick-reset count once this boot has lasted long enough; a boot
/// that started the hotspot ends it at once.
#[embassy_executor::task]
async fn boot_counter_task(hotspot: bool) {
    if !hotspot {
        embassy_time::Timer::after_secs(onboard_web::boots::QUICK_SECS).await;
    }
    if let Some(s) = storage::STORAGE.lock().await.as_mut() {
        s.clear_boots();
    }
}

pub fn spawn_failed<T>(e: embassy_executor::SpawnError) -> T {
    defmt::panic!("task spawn failed: {}", e)
}

/// Pushes Input reports on change, and at least every few seconds.
#[embassy_executor::task]
async fn hid_task(mut writer: HidWriter<'static, UsbDriver, 16>) -> ! {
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
        let (status, electrical) = match &state {
            Some(s) => (
                StatusReport::from_state(s, &LIMITS).to_bytes(),
                ElectricalReport::from_state(s).to_bytes(),
            ),
            None => {
                let mut status =
                    StatusReport::from_state(&BatteryState::default(), &LIMITS).to_bytes();
                status[1] = 0; // clear all status bits, including BatteryPresent
                (
                    status,
                    ElectricalReport::from_state(&BatteryState::default()).to_bytes(),
                )
            }
        };
        for report in [&status[..], &electrical[..]] {
            if let Err(e) = writer.write(report).await {
                warn!("HID write failed: {}", e);
            }
        }
    }
}

/// Answers `GET_REPORT` (Feature and Input) from the latest state.
struct FeatureHandler;

impl RequestHandler for FeatureHandler {
    fn get_report(&mut self, id: ReportId, buf: &mut [u8]) -> Option<usize> {
        let id = match id {
            ReportId::In(id) | ReportId::Feature(id) => id,
            ReportId::Out(_) => return None,
        };
        // Without BMS data, still answer so the host sees an absent battery
        // rather than a stalled request.
        let state = current();
        let n = hid_power::encode_report(
            id,
            state.as_ref().unwrap_or(&BatteryState::default()),
            &LIMITS,
            buf,
        )?;
        if id == hid_power::REPORT_ID_STATUS && state.is_none() {
            buf[1] = 0; // clear all status bits, including BatteryPresent
        }
        Some(n)
    }

    fn set_report(&mut self, _id: ReportId, _data: &[u8]) -> OutResponse {
        OutResponse::Rejected
    }
}
