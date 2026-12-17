//! nRF52840 firmware: polls a JBD BMS over UART and presents it to the host
//! as a USB HID Power Device (battery).
//!
//! Wiring (change in `main` for your board):
//! - P0.06 -> BMS RX (our TX), P0.08 <- BMS TX (our RX), GND to BMS GND.
//!   Check that the BMS UART is 3.3 V before connecting.
#![no_std]
#![no_main]

use core::cell::RefCell;

use bms_core::BatteryState;
use bms_jbd::Register;
use defmt::{info, unwrap, warn};
use embassy_executor::Spawner;
use embassy_nrf::usb::Driver;
use embassy_nrf::usb::vbus_detect::HardwareVbusDetect;
use embassy_nrf::{bind_interrupts, peripherals, uarte, usb};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Ticker, Timer, with_timeout};
use embassy_usb::class::hid::{
    Config as HidConfig, HidBootProtocol, HidSubclass, HidWriter, ReportId, RequestHandler, State,
};
use embassy_usb::control::OutResponse;
use hid_power::{ElectricalReport, Limits, StatusReport};
use static_cell::StaticCell;
use {defmt_rtt as _, panic_probe as _};

bind_interrupts!(struct Irqs {
    USBD => usb::InterruptHandler<peripherals::USBD>;
    CLOCK_POWER => usb::vbus_detect::InterruptHandler;
    UARTE0 => uarte::InterruptHandler<peripherals::UARTE0>;
});

type UsbDriver = Driver<'static, HardwareVbusDetect>;

/// pid.codes open-source VID with its test PID; replace before distributing.
const USB_VID: u16 = 0x1209;
const USB_PID: u16 = 0x0001;

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const RESPONSE_TIMEOUT: Duration = Duration::from_millis(500);
/// Consecutive failed polls before the battery is reported as absent.
const MAX_MISSES: u8 = 5;

/// Latest pack state, or `None` while the BMS is not answering.
static BATTERY: Mutex<CriticalSectionRawMutex, RefCell<Option<BatteryState>>> =
    Mutex::new(RefCell::new(None));
/// Raised whenever `BATTERY` changes, to push fresh Input reports.
static UPDATED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

const LIMITS: Limits = Limits {
    warning_percent: 20,
    low_percent: 5,
};

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = embassy_nrf::init(Default::default());
    info!("bms-hid starting");

    // --- BMS UART ---
    let mut cfg = uarte::Config::default();
    cfg.baudrate = uarte::Baudrate::Baud9600;
    let uart = uarte::Uarte::new(p.UARTE0, p.P0_08, p.P0_06, Irqs, cfg);
    let (tx, rx) = uart.split_with_idle(p.TIMER1, p.PPI_CH0, p.PPI_CH1);

    // --- USB ---
    let driver = Driver::new(p.USBD, Irqs, HardwareVbusDetect::new(Irqs));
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
    let usb = builder.build();

    spawner.spawn(unwrap!(usb_task(usb)));
    spawner.spawn(unwrap!(hid_task(writer)));
    spawner.spawn(unwrap!(bms_task(tx, rx)));
}

#[embassy_executor::task]
async fn usb_task(mut usb: embassy_usb::UsbDevice<'static, UsbDriver>) -> ! {
    usb.run().await
}

/// Pushes Input reports on change, and at least every few seconds.
#[embassy_executor::task]
async fn hid_task(mut writer: HidWriter<'static, UsbDriver, 16>) -> ! {
    loop {
        writer.ready().await;
        let _ = with_timeout(Duration::from_secs(5), UPDATED.wait()).await;
        let Some(state) = BATTERY.lock(|b| b.borrow().clone()) else {
            continue;
        };
        let status = StatusReport::from_state(&state, &LIMITS).to_bytes();
        let electrical = ElectricalReport::from_state(&state).to_bytes();
        for report in [&status[..], &electrical[..]] {
            if let Err(e) = writer.write(report).await {
                warn!("HID write failed: {}", e);
            }
        }
    }
}

/// Polls the JBD BMS and publishes the result into `BATTERY`.
#[embassy_executor::task]
async fn bms_task(mut tx: uarte::UarteTx<'static>, mut rx: uarte::UarteRxWithIdle<'static>) -> ! {
    let mut ticker = Ticker::every(POLL_INTERVAL);
    let mut state = BatteryState::default();
    let mut misses: u8 = 0;
    let mut buf = [0u8; 128];

    loop {
        ticker.next().await;
        match poll(&mut tx, &mut rx, &mut buf, &mut state).await {
            Ok(()) => {
                misses = 0;
                info!(
                    "BMS: {} mV, {} mA, {}%",
                    state.voltage_mv, state.current_ma, state.soc_percent
                );
                BATTERY.lock(|b| *b.borrow_mut() = Some(state.clone()));
                UPDATED.signal(());
            }
            Err(e) => {
                warn!("BMS poll failed: {}", e);
                misses = misses.saturating_add(1);
                if misses == MAX_MISSES {
                    BATTERY.lock(|b| *b.borrow_mut() = None);
                    UPDATED.signal(());
                }
            }
        }
    }
}

#[derive(Debug, defmt::Format)]
enum PollError {
    Uart(uarte::Error),
    Timeout,
    Protocol(bms_jbd::Error),
}

async fn request<'b>(
    tx: &mut uarte::UarteTx<'static>,
    rx: &mut uarte::UarteRxWithIdle<'static>,
    buf: &'b mut [u8],
    reg: Register,
) -> Result<bms_jbd::Frame<'b>, PollError> {
    tx.write(&bms_jbd::read_request(reg))
        .await
        .map_err(PollError::Uart)?;
    let mut len = 0;
    loop {
        let n = with_timeout(RESPONSE_TIMEOUT, rx.read_until_idle(&mut buf[len..]))
            .await
            .map_err(|_| PollError::Timeout)?
            .map_err(PollError::Uart)?;
        len += n;
        match bms_jbd::find_frame(&buf[..len]) {
            Err(bms_jbd::Error::Incomplete) if len < buf.len() => continue,
            Err(e) => return Err(PollError::Protocol(e)),
            Ok(_) => break,
        }
    }
    // Re-parse so the returned frame borrows `buf` for `'b`.
    let (frame, _) = bms_jbd::find_frame(&buf[..len]).map_err(PollError::Protocol)?;
    Ok(frame)
}

async fn poll(
    tx: &mut uarte::UarteTx<'static>,
    rx: &mut uarte::UarteRxWithIdle<'static>,
    buf: &mut [u8],
    state: &mut BatteryState,
) -> Result<(), PollError> {
    let frame = request(tx, rx, buf, Register::BasicInfo).await?;
    bms_jbd::BasicInfo::parse(frame.data)
        .map_err(PollError::Protocol)?
        .apply(state);

    Timer::after_millis(50).await;
    let frame = request(tx, rx, buf, Register::CellVoltages).await?;
    state.cell_mv = bms_jbd::parse_cell_voltages(frame.data).map_err(PollError::Protocol)?;
    Ok(())
}

/// Answers `GET_REPORT` (Feature and Input) from the latest state.
struct FeatureHandler;

impl RequestHandler for FeatureHandler {
    fn get_report(&mut self, id: ReportId, buf: &mut [u8]) -> Option<usize> {
        let id = match id {
            ReportId::In(id) | ReportId::Feature(id) => id,
            ReportId::Out(_) => return None,
        };
        BATTERY.lock(|b| {
            let state = b.borrow();
            // Without BMS data, still answer so the host sees an absent battery
            // rather than a stalled request.
            let fallback = BatteryState::default();
            let state = state.as_ref().unwrap_or(&fallback);
            let n = hid_power::encode_report(id, state, &LIMITS, buf)?;
            if id == hid_power::REPORT_ID_STATUS && b.borrow().is_none() {
                buf[1] = 0; // clear all status bits, including BatteryPresent
            }
            Some(n)
        })
    }

    fn set_report(&mut self, _id: ReportId, _data: &[u8]) -> OutResponse {
        OutResponse::Rejected
    }
}
