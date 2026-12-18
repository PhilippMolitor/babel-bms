//! The defmt log on the ESP32-C3: straight into UART0's transmit FIFO.
//!
//! esp-println's UART printer calls the ROM's `uart_tx_one_char`, which
//! writes to the ROM's console, and on a C3 booted with USB attached that is
//! the USB-Serial-JTAG port: the setup console's port. The log then landed
//! between console lines (the web app missed `HELLO` and called the board
//! "download mode"), and with no host reading the port the ROM waited for
//! the FIFO forever, so the board hung during start-up. This logger writes
//! UART0's registers itself, so the log only ever goes to GPIO21.
//!
//! Framing matches esp-println's `defmt-espflash` (a `0xFF 0x00` marker,
//! then the rzCOBS frame), so `espflash monitor --log-format defmt` reads it.
//!
//! A log call only copies its bytes into [`RING`]; [`drain_task`] moves them
//! to the FIFO as it has room. Writing the 115200-baud UART inside the
//! logger's critical section kept interrupts off for milliseconds per line,
//! and the Bluetooth controller dropped the BMS link right after each
//! connect (v0.0.5).

use core::cell::{Cell, RefCell};

use critical_section::{Mutex, RestoreState};
use embassy_time::{Duration, Timer};
use heapless::Deque;

/// UART0's TX FIFO holds 128 bytes.
const FIFO_LEN: u16 = 128;
/// Log bytes waiting for the UART: about 0.2 s at 115200 baud. Bytes that
/// don't fit are dropped (the log is for debugging; the board goes on).
const RING_LEN: usize = 2048;
/// How often [`drain_task`] tops up the FIFO: 128 bytes per 5 ms is more
/// than the UART sends, so it never runs dry while bytes wait.
const DRAIN_EVERY: Duration = Duration::from_millis(5);

static RING: Mutex<RefCell<Deque<u8, RING_LEN>>> = Mutex::new(RefCell::new(Deque::new()));

struct State {
    taken: Cell<bool>,
    restore: Cell<RestoreState>,
}

// Safety: only touched inside the critical section `acquire` takes.
unsafe impl Sync for State {}

static STATE: State = State {
    taken: Cell::new(false),
    restore: Cell::new(RestoreState::invalid()),
};
static mut ENCODER: defmt::Encoder = defmt::Encoder::new();

#[defmt::global_logger]
struct Logger;

unsafe impl defmt::Logger for Logger {
    fn acquire() {
        // Safety: paired with the `release` in `Logger::release`.
        let restore = unsafe { critical_section::acquire() };
        // Only a log from inside a log gets here (interrupts can't: we hold
        // the critical section); esp-println's logger panics the same way.
        if STATE.taken.get() {
            panic!("defmt logger taken reentrantly");
        }
        STATE.taken.set(true);
        STATE.restore.set(restore);
        write_bytes(&[0xFF, 0x00]);
        // Safety: inside the critical section, so nobody else holds ENCODER.
        unsafe { (*core::ptr::addr_of_mut!(ENCODER)).start_frame(write_bytes) }
    }

    unsafe fn flush() {
        // Called on a panic (esp-backtrace), when the task may never run
        // again: send what is queued now.
        while fill_fifo() {}
    }

    unsafe fn release() {
        // Safety: defmt calls this only after `acquire`, inside its section.
        unsafe { (*core::ptr::addr_of_mut!(ENCODER)).end_frame(write_bytes) };
        STATE.taken.set(false);
        // Safety: the state `acquire` saved, released once.
        unsafe { critical_section::release(STATE.restore.get()) };
    }

    unsafe fn write(bytes: &[u8]) {
        // Safety: as in `release`.
        unsafe { (*core::ptr::addr_of_mut!(ENCODER)).write(bytes, write_bytes) };
    }
}

/// Queues log bytes for [`drain_task`]; drops them when the queue is full.
fn write_bytes(bytes: &[u8]) {
    critical_section::with(|cs| {
        let mut ring = RING.borrow_ref_mut(cs);
        for &b in bytes {
            if ring.push_back(b).is_err() {
                break;
            }
        }
    });
}

/// Moves queued bytes into UART0's FIFO while it has room, in one short
/// critical section. Returns whether bytes are still waiting.
fn fill_fifo() -> bool {
    let uart = esp_hal::peripherals::UART0::regs();
    critical_section::with(|cs| {
        let mut ring = RING.borrow_ref_mut(cs);
        let used = uart.status().read().txfifo_cnt().bits();
        for _ in used..FIFO_LEN {
            let Some(b) = ring.pop_front() else { break };
            // Safety: any byte is a valid FIFO write.
            uart.fifo().write(|w| unsafe { w.rxfifo_rd_byte().bits(b) });
        }
        !ring.is_empty()
    })
}

/// Sends the queued log to UART0 (GPIO21).
#[embassy_executor::task]
pub async fn drain_task() {
    loop {
        fill_fifo();
        Timer::after(DRAIN_EVERY).await;
    }
}
