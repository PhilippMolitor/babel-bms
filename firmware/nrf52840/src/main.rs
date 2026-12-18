//! nRF52840 firmware: reads a JBD or JK BMS over Bluetooth and presents it to
//! the host as a USB HID Power Device (battery).
//!
//! Plug and play: on first start the board scans for BMSes, picks the
//! closest JBD or JK, checks that it answers, and remembers it in flash. Later
//! boots connect straight to that BMS. To pair with a different BMS, hold
//! [`FORGET_PIN`] to GND while plugging the board in.
//!
//! A USB serial port next to the battery takes setup commands from the web
//! app: scan for BMSes, pair with a PIN, show live data (see `console.rs`).
//!
//! Built with `--no-default-features --features uart` it talks to a JBD over
//! its wired UART instead (see `uart.rs`).
#![no_std]
#![no_main]

#[cfg(all(feature = "ble", feature = "uart"))]
compile_error!(
    "features `ble` and `uart` are mutually exclusive; use `--no-default-features --features uart`"
);
#[cfg(not(any(feature = "ble", feature = "uart")))]
compile_error!("enable feature `ble` (default) or `uart`");

#[cfg(feature = "ble")]
mod ble;
mod console;
#[cfg(feature = "ble")]
mod led;
#[cfg(feature = "ble")]
mod storage;
#[cfg(feature = "uart")]
mod uart;

use core::cell::RefCell;

use bms_core::BatteryState;
use defmt::{info, unwrap, warn};
use embassy_executor::Spawner;
use embassy_nrf::interrupt::{self, InterruptExt, Priority};
use embassy_nrf::usb::Driver;
use embassy_nrf::usb::vbus_detect::HardwareVbusDetect;
use embassy_nrf::{bind_interrupts, peripherals, usb};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, with_timeout};
use embassy_usb::class::hid::{
    Config as HidConfig, HidBootProtocol, HidSubclass, HidWriter, ReportId, RequestHandler, State,
};
use embassy_usb::control::OutResponse;
use hid_power::{ElectricalReport, Limits, StatusReport};
use static_cell::StaticCell;
use {defmt_rtt as _, panic_probe as _};

#[cfg(feature = "ble")]
bind_interrupts!(struct Irqs {
    USBD => usb::InterruptHandler<peripherals::USBD>;
    // MPSL owns the clock; the USB VBUS detection shares the interrupt.
    CLOCK_POWER => nrf_sdc::mpsl::ClockInterruptHandler, usb::vbus_detect::InterruptHandler;
    RNG => embassy_nrf::rng::InterruptHandler<peripherals::RNG>;
    EGU0_SWI0 => nrf_sdc::mpsl::LowPrioInterruptHandler;
    RADIO => nrf_sdc::mpsl::HighPrioInterruptHandler;
    TIMER0 => nrf_sdc::mpsl::HighPrioInterruptHandler;
    RTC0 => nrf_sdc::mpsl::HighPrioInterruptHandler;
});

#[cfg(feature = "uart")]
bind_interrupts!(struct Irqs {
    USBD => usb::InterruptHandler<peripherals::USBD>;
    CLOCK_POWER => usb::vbus_detect::InterruptHandler;
    UARTE0 => embassy_nrf::uarte::InterruptHandler<peripherals::UARTE0>;
});

// The UART build doesn't run MPSL, but still uses its critical-section
// implementation (it works without MPSL running).
#[cfg(feature = "uart")]
use nrf_mpsl as _;

pub type UsbDriver = Driver<'static, HardwareVbusDetect>;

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

/// Current state, or `None` if there is none or it is older than [`STALE_AFTER`].
fn current() -> Option<BatteryState> {
    BATTERY.lock(|b| {
        let b = b.borrow();
        let (state, at) = b.as_ref()?;
        (at.elapsed() < STALE_AFTER).then(|| state.clone())
    })
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let mut config = embassy_nrf::config::Config::default();
    // Priorities 0 and 1 belong to the BLE controller (MPSL).
    config.gpiote_interrupt_priority = Priority::P2;
    config.time_interrupt_priority = Priority::P2;
    let p = embassy_nrf::init(config);
    info!("bms-hid starting");
    interrupt::USBD.set_priority(Priority::P2);

    // --- BMS link ---
    #[cfg(feature = "ble")]
    let driver = {
        let ble = ble::Peripherals {
            rtc0: p.RTC0,
            timer0: p.TIMER0,
            temp: p.TEMP,
            rng: p.RNG,
            nvmc: p.NVMC,
            ppi_ch17: p.PPI_CH17,
            ppi_ch18: p.PPI_CH18,
            ppi_ch19: p.PPI_CH19,
            ppi_ch20: p.PPI_CH20,
            ppi_ch21: p.PPI_CH21,
            ppi_ch22: p.PPI_CH22,
            ppi_ch23: p.PPI_CH23,
            ppi_ch24: p.PPI_CH24,
            ppi_ch25: p.PPI_CH25,
            ppi_ch26: p.PPI_CH26,
            ppi_ch27: p.PPI_CH27,
            ppi_ch28: p.PPI_CH28,
            ppi_ch29: p.PPI_CH29,
            ppi_ch30: p.PPI_CH30,
            ppi_ch31: p.PPI_CH31,
        };
        interrupt::RNG.set_priority(Priority::P2);
        // MPSL must be up before USB: it takes over the clock interrupt.
        let (sdc, mpsl, flash) = ble::init(ble, Irqs);
        spawner.spawn(unwrap!(ble::mpsl_task(mpsl)));
        spawner.spawn(unwrap!(led::led_task(p.P0_15)));
        let forget = led::forget_requested(p.P1_15).await;
        spawner.spawn(unwrap!(ble::ble_task(sdc, flash, forget)));
        Driver::new(p.USBD, Irqs, HardwareVbusDetect::new(Irqs))
    };

    #[cfg(feature = "uart")]
    let driver = {
        interrupt::UARTE0.set_priority(Priority::P2);
        spawner.spawn(unwrap!(uart::bms_task(uart::Peripherals {
            uarte: p.UARTE0,
            rx: p.P0_08,
            tx: p.P0_06,
            timer: p.TIMER1,
            ppi_a: p.PPI_CH0,
            ppi_b: p.PPI_CH1,
        })));
        Driver::new(p.USBD, Irqs, HardwareVbusDetect::new(Irqs))
    };

    // --- USB ---
    let mut config = embassy_usb::Config::new(USB_VID, USB_PID);
    config.manufacturer = Some("bms-hid");
    config.product = Some("BMS Battery");
    config.serial_number = Some("0001");
    config.max_power = 100;
    config.max_packet_size_0 = 64;

    static CONFIG_DESC: StaticCell<[u8; 256]> = StaticCell::new();
    static BOS_DESC: StaticCell<[u8; 256]> = StaticCell::new();
    static MSOS_DESC: StaticCell<[u8; 128]> = StaticCell::new();
    static CONTROL_BUF: StaticCell<[u8; 64]> = StaticCell::new();
    static HID_STATE: StaticCell<State> = StaticCell::new();
    static HANDLER: StaticCell<FeatureHandler> = StaticCell::new();
    static CDC_STATE: StaticCell<embassy_usb::class::cdc_acm::State> = StaticCell::new();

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
    };
    let writer = HidWriter::<_, 16>::new(&mut builder, HID_STATE.init(State::new()), hid_config);
    let serial = embassy_usb::class::cdc_acm::CdcAcmClass::new(
        &mut builder,
        CDC_STATE.init(embassy_usb::class::cdc_acm::State::new()),
        console::MAX_PACKET,
    );
    let usb = builder.build();

    spawner.spawn(unwrap!(usb_task(usb)));
    spawner.spawn(unwrap!(hid_task(writer)));
    spawner.spawn(unwrap!(console::console_task(serial)));
}

#[embassy_executor::task]
async fn usb_task(mut usb: embassy_usb::UsbDevice<'static, UsbDriver>) -> ! {
    usb.run().await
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
