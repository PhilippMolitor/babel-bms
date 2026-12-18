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

use core::cell::Cell;

use critical_section::RestoreState;

/// UART0's TX FIFO holds 128 bytes; wait while it has no room.
const FIFO_LEN: u16 = 128;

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

    unsafe fn flush() {}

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

/// Writes to UART0, waiting for room in its FIFO. UART0 always drains (it
/// needs nobody listening), so this never waits long.
fn write_bytes(bytes: &[u8]) {
    let uart = esp_hal::peripherals::UART0::regs();
    for &b in bytes {
        while uart.status().read().txfifo_cnt().bits() >= FIFO_LEN {}
        uart.fifo().write(|w| unsafe { w.rxfifo_rd_byte().bits(b) });
    }
}
