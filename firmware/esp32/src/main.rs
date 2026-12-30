//! BabelBMS firmware for ESP32-S3 boards (the SuperMini, the
//! ESP32-S3-Zero, the ESP32-S3-LCD-1.47 and the ESP32-S3-DevKitC-1) and the
//! ESP32-C3 SuperMini, see `board.rs`.
//!
//! Reads a JBD, JK, Daly or ANT BMS over Bluetooth (or a JBD or older Daly
//! BMS over a wired, isolated UART: `uart.rs`) and
//! - presents it to the computer as a USB HID Power Device (battery; the
//!   ESP32-S3 only, the ESP32-C3 has no USB device controller),
//! - emulates a VESC BMS on the CAN bus for VESC motor controllers
//!   (TWAI + SN65HVD230 transceiver, `can.rs`), and
//! - shows it on a small OLED or LCD, if one is set up (`display.rs`).
//!
//! Switches and buttons on its pins can switch the BMS (`switches.rs`), and
//! alarms can sound a buzzer or switch a relay (`alarms.rs`).
//!
//! A new board does nothing until it is set up: every feature is switched on
//! in the setup app, and so is pairing with a BMS. The board remembers both
//! in flash. Holding BOOT for 3 s forgets the BMS.
//!
//! A USB serial port (next to the battery; the ESP32-C3's own
//! USB-Serial-JTAG port) takes setup commands from the web
//! app: scan for BMSes, pair with a PIN, show live data, choose pins, CAN
//! settings, firmware updates (see `console.rs`).
//!
//! Three quick resets in a row start a WiFi hotspot with the same setup app
//! served by the board itself, firmware updates included (`wifi.rs`,
//! `web.rs`). The board can also join the home WiFi and serve it there
//! (`net.rs`).
//!
//! Features get their pins in the setup app (`pins.rs`), or run on those of a
//! part built into the board. Fixed on every board are only:
//!
//! | Pin | Use |
//! |---|---|
//! | GPIO19 / GPIO20 (GPIO18 / GPIO19 on the ESP32-C3) | USB D- / D+ |
//! | GPIO0 (GPIO9 on the ESP32-C3) | BOOT button: press to silence an alarm, hold 3 s to forget the BMS |
//! | GPIO48 (S3 SuperMini), GPIO21 (S3-Zero), GPIO38 (DevKitC-1, S3-LCD-1.47), GPIO8 (C3 SuperMini) | Status LED, free when switched off |
#![no_std]
#![no_main]
// picoserve names its router type through `impl Trait` in an associated type.
#![feature(impl_trait_in_assoc_type)]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is not safe with esp-hal types that hold buffers for a transfer"
)]

mod alarms;
mod ble;
mod board;
mod boot;
mod can;
mod console;
mod display;
mod fet;
#[cfg(feature = "esp32s3")]
mod hid;
mod led;
mod link;
mod log;
mod mqtt;
mod net;
mod nut;
mod pins;
mod storage;
mod switches;
mod uart;
#[cfg(feature = "esp32c3")]
mod uart_log;
mod watchdog;
mod web;
mod wifi;

use core::cell::RefCell;

use crate::log::{info, warn};
use bms_core::{BatteryState, PowerTotal, Tracker};
use embassy_executor::Spawner;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant};
use esp_backtrace as _;
use esp_hal::clock::CpuClock;
use esp_hal::ledc::{LSGlobalClkSource, Ledc};
use esp_hal::timer::timg::TimerGroup;
#[cfg(feature = "esp32s3")]
use esp_println as _;

extern crate alloc;

// The app descriptor the ESP-IDF second-stage bootloader expects.
esp_bootloader_esp_idf::esp_app_desc!();

#[cfg(feature = "esp32s3")]
pub type UsbDriver = esp_hal::usb::otg::embassy_usb_device::Driver<'static>;

/// pid.codes open-source VID with its test PID; replace before distributing.
#[cfg(feature = "esp32s3")]
const USB_VID: u16 = 0x1209;
#[cfg(feature = "esp32s3")]
const USB_PID: u16 = 0x0001;

/// Without fresh BMS data for this long, the battery is reported as absent.
pub(crate) const STALE_AFTER: Duration = Duration::from_secs(30);

/// Latest pack state and when it was read, or `None` while there is none.
static BATTERY: Mutex<CriticalSectionRawMutex, RefCell<Option<(BatteryState, Instant)>>> =
    Mutex::new(RefCell::new(None));
/// Raised whenever `BATTERY` changes, to push fresh Input reports.
pub(crate) static UPDATED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Averages for all outputs, from every reading.
static TRACKER: Mutex<CriticalSectionRawMutex, RefCell<Tracker>> =
    Mutex::new(RefCell::new(Tracker::new()));

/// Publishes a fresh reading from the BMS.
pub fn publish(state: &BatteryState) {
    let now = Instant::now();
    let mut state = state.clone();
    TRACKER.lock(|t| {
        let mut t = t.borrow_mut();
        t.push(now.as_millis(), &state);
        t.apply(&mut state);
    });
    BATTERY.lock(|b| *b.borrow_mut() = Some((state, now)));
    UPDATED.signal(());
}

/// Starts the averages over: the BMS is gone, and the next may be another.
pub fn restart_averages() {
    TRACKER.lock(|t| t.borrow_mut().restart());
}

/// Every power reading so far, for an average over a time of one's own.
pub fn power_total() -> PowerTotal {
    TRACKER.lock(|t| t.borrow().total())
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
    watchdog::start(&spawner, p.RTC_TIMER);
    info!("BabelBMS starting");
    let recovered = watchdog::recovered();
    if recovered {
        warn!("restarted by the watchdog: the firmware had crashed or hung");
    }

    match esp_hal::flash::Flash::new(p.FLASH, Default::default()) {
        Ok(flash) => *storage::STORAGE.lock().await = Some(storage::Storage::new(flash)),
        Err(e) => warn!("flash driver: {}, settings are not saved", e),
    }
    let quick_boots = match storage::STORAGE.lock().await.as_mut() {
        // A watchdog restart is the board recovering, not somebody asking
        // for the hotspot.
        Some(s) => s.count_boot(!recovered),
        None => 0,
    };
    let hotspot = onboard_web::boots::hotspot(quick_boots);
    info!("quick boots before this one: {}", quick_boots);

    let wiring = pins::load().await;
    // Flash work is done; the radios come next.
    watchdog::feed();
    let pair = |w: Option<(u8, u8)>| w.map(|(tx, rx)| (pins::take(tx), pins::take(rx)));
    pins::route_log(wiring.log());
    pins::hold(&wiring);
    spawner.spawn(pins::settings_task(wiring).unwrap_or_else(spawn_failed));
    #[cfg(feature = "esp32c3")]
    spawner.spawn(uart_log::drain_task().unwrap_or_else(spawn_failed));
    if let Some(led) = board::PINS.led.filter(|_| wiring.light) {
        let pin = pins::take(led.gpio);
        let task = led::led_task(led.kind, pin, p.RMT, p.RMT_CH0);
        spawner.spawn(task.unwrap_or_else(spawn_failed));
    }
    spawner.spawn(led::button_task(board::button_pin!(p).into()).unwrap_or_else(spawn_failed));
    let controller = ble::init(p.BT);
    spawner.spawn(link::settings_task().unwrap_or_else(spawn_failed));
    spawner.spawn(ble::ble_task(controller).unwrap_or_else(spawn_failed));
    spawner.spawn(uart::uart_task(p.UART1, pair(wiring.uart())).unwrap_or_else(spawn_failed));
    spawner.spawn(can::can_task(p.TWAI0, pair(wiring.can())).unwrap_or_else(spawn_failed));
    spawner.spawn(switches::switches_task(wiring).unwrap_or_else(spawn_failed));
    // Shared: the display's backlight and the buzzer's tone.
    static PWM: static_cell::StaticCell<Ledc> = static_cell::StaticCell::new();
    let ledc = PWM.init(Ledc::new(p.LEDC));
    ledc.set_global_slow_clock(LSGlobalClkSource::APBClk);
    let ledc: &'static Ledc = ledc;
    spawner.spawn(alarms::alarms_task(wiring, ledc).unwrap_or_else(spawn_failed));
    let wires = display::Peripherals {
        spi: p.SPI2,
        dma: p.DMA_CH0,
        i2c: p.I2C0,
        ledc,
    };
    spawner.spawn(display::display_task(wires, wiring.display()).unwrap_or_else(spawn_failed));
    spawner.spawn(boot_counter_task(hotspot).unwrap_or_else(spawn_failed));
    spawner.spawn(wifi::settings_task().unwrap_or_else(spawn_failed));
    watchdog::feed();
    net::start(&spawner, p.WIFI, hotspot).await;
    watchdog::feed();

    #[cfg(feature = "esp32c3")]
    usb(spawner, p.USB_DEVICE, p.GPIO19, p.GPIO18).await;
    #[cfg(feature = "esp32s3")]
    usb(spawner, p.USB_FS, p.GPIO20, p.GPIO19).await
}

/// USB on the ESP32-C3: the setup console on USB-Serial-JTAG, no battery.
#[cfg(feature = "esp32c3")]
async fn usb(
    spawner: Spawner,
    device: esp_hal::peripherals::USB_DEVICE<'static>,
    dp: esp_hal::peripherals::GPIO19<'static>,
    dm: esp_hal::peripherals::GPIO18<'static>,
) -> ! {
    use esp_hal::usb::usb_serial_jtag::{Config, UsbSerialJtag};

    match UsbSerialJtag::new(device, dp, dm, Config::default()) {
        Ok(port) => {
            spawner.spawn(console::console_task(port.into_async()).unwrap_or_else(spawn_failed))
        }
        Err(e) => warn!("USB-Serial-JTAG: {}, no setup over USB", e),
    }
    loop {
        embassy_time::Timer::after_secs(3600).await;
    }
}

/// USB on the ESP32-S3: the HID battery and the setup serial port.
#[cfg(feature = "esp32s3")]
#[allow(
    clippy::large_stack_frames,
    reason = "sets up the USB descriptors once"
)]
async fn usb(
    spawner: Spawner,
    usb_fs: esp_hal::peripherals::USB_FS<'static>,
    dp: esp_hal::peripherals::GPIO20<'static>,
    dm: esp_hal::peripherals::GPIO19<'static>,
) -> ! {
    use embassy_usb::class::cdc_acm::device::{CdcAcmClass, State as CdcState};
    use embassy_usb::class::hid::device::{Config as HidConfig, HidWriter, State};
    use embassy_usb::class::hid::{HidBootProtocol, HidSubclass};
    use esp_hal::usb::otg::Usb;
    use esp_hal::usb::otg::embassy_usb_device::{Config as UsbConfig, Driver};
    use static_cell::StaticCell;

    // The descriptor depends on whether the battery is switched on.
    let report_descriptor = hid::load().await;
    spawner.spawn(hid::settings_task().unwrap_or_else(spawn_failed));
    static EP_OUT: StaticCell<[u8; 1024]> = StaticCell::new();
    let usb = Usb::new_fs(usb_fs, dp, dm);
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
    static HANDLER: StaticCell<hid::FeatureHandler> = StaticCell::new();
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
        report_descriptor,
        request_handler: Some(HANDLER.init(hid::FeatureHandler)),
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

    // Switched off, the interface stays (same interface numbers for the
    // serial port) but sends nothing.
    if hid::active() {
        spawner.spawn(hid::hid_task(writer).unwrap_or_else(spawn_failed));
    }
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
