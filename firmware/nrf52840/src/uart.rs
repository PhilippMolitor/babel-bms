//! Wired alternative: polls a JBD BMS over its UART (feature `uart`).
//!
//! Wiring: P0.06 -> BMS RX (our TX), P0.08 <- BMS TX (our RX), GND to BMS
//! GND. Check that the BMS UART is 3.3 V before connecting, and remember that
//! the BMS GND is the pack's B-: if the pack also powers the host, the UART
//! must be isolated.

use bms_core::BatteryState;
use bms_jbd::Register;
use defmt::{info, warn};
use embassy_nrf::peripherals::{P0_06, P0_08, PPI_CH0, PPI_CH1, TIMER1, UARTE0};
use embassy_nrf::{Peri, uarte};
use embassy_time::{Duration, Ticker, Timer, with_timeout};

use crate::Irqs;

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const RESPONSE_TIMEOUT: Duration = Duration::from_millis(500);

pub struct Peripherals {
    pub uarte: Peri<'static, UARTE0>,
    pub rx: Peri<'static, P0_08>,
    pub tx: Peri<'static, P0_06>,
    pub timer: Peri<'static, TIMER1>,
    pub ppi_a: Peri<'static, PPI_CH0>,
    pub ppi_b: Peri<'static, PPI_CH1>,
}

/// Polls the JBD BMS and publishes the result.
#[embassy_executor::task]
pub async fn bms_task(p: Peripherals) -> ! {
    let mut cfg = uarte::Config::default();
    cfg.baudrate = uarte::Baudrate::Baud9600;
    let uart = uarte::Uarte::new(p.uarte, p.rx, p.tx, Irqs, cfg);
    let (mut tx, mut rx) = uart.split_with_idle(p.timer, p.ppi_a, p.ppi_b);

    let mut ticker = Ticker::every(POLL_INTERVAL);
    let mut state = BatteryState::default();
    let mut buf = [0u8; 128];

    loop {
        ticker.next().await;
        match poll(&mut tx, &mut rx, &mut buf, &mut state).await {
            Ok(()) => {
                info!(
                    "BMS: {} mV, {} mA, {}%",
                    state.voltage_mv, state.current_ma, state.soc_percent
                );
                crate::publish(&state);
            }
            Err(e) => warn!("BMS poll failed: {}", e),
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
