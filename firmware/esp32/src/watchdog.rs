//! The watchdog: restarts the board when the firmware stops running.
//!
//! A panic ends in an endless loop with interrupts off (esp-backtrace), and
//! a task that never yields stops every other task. Either way the board
//! would keep its last state for good, and the computer would go on showing
//! the last battery reading (`AGENTS.md` rule 2). So the chip's RTC watchdog
//! resets the whole chip unless [`feed_task`] feeds it, and that task only
//! runs while the executor does. After the restart the battery reads as
//! absent until the BMS answers again.
//!
//! One task waiting forever while the others run is not noticed here. Stale
//! data covers that: `STALE_AFTER` in `main.rs`, `FRESH` in `can.rs`.

use core::cell::RefCell;

use embassy_executor::Spawner;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::Timer;
use esp_hal::peripherals::RTC_TIMER;
use esp_hal::rtc_cntl::{Rtc, Rwdt, RwdtStage, SocResetReason};
use esp_hal::time::Duration;

/// How long the firmware may go without feeding. Far longer than anything
/// that keeps the executor busy (erasing a flash sector takes up to 0.4 s),
/// and short next to the 30 s after which stale data is dropped anyway.
const TIMEOUT: Duration = Duration::from_secs(10);
/// How often [`feed_task`] feeds.
const FEED_EVERY_MS: u64 = 1000;

static RWDT: Mutex<CriticalSectionRawMutex, RefCell<Option<Rwdt>>> = Mutex::new(RefCell::new(None));

/// Switches the watchdog on and starts feeding it. [`feed_task`] first runs
/// once start-up waits for something, so start-up feeds it by hand between
/// its slow steps ([`feed`]).
pub fn start(spawner: &Spawner, timer: RTC_TIMER<'static>) {
    let mut rwdt = Rtc::new(timer).rwdt;
    rwdt.set_timeout(RwdtStage::Stage0, TIMEOUT);
    // Stage 0 resets the whole chip, the RTC registers included.
    rwdt.enable();
    rwdt.feed();
    RWDT.lock(|w| w.replace(Some(rwdt)));
    spawner.spawn(feed_task().unwrap_or_else(crate::spawn_failed));
}

/// Gives the firmware another [`TIMEOUT`].
pub fn feed() {
    RWDT.lock(|w| {
        if let Some(w) = w.borrow_mut().as_mut() {
            w.feed();
        }
    });
}

#[embassy_executor::task]
async fn feed_task() {
    loop {
        feed();
        Timer::after_millis(FEED_EVERY_MS).await;
    }
}

/// Switches the watchdog off, before a restart into the ROM's download
/// mode: its registers outlive that restart, and the ROM waits for the
/// installer as long as it takes without feeding anything. A restart into
/// the firmware leaves it on, in case the restart itself hangs.
pub fn stop() {
    RWDT.lock(|w| {
        if let Some(w) = w.borrow_mut().as_mut() {
            w.disable();
        }
    });
}

/// Whether the watchdog restarted the board: the firmware had crashed or
/// hung.
pub fn recovered() -> bool {
    matches!(
        esp_hal::system::reset_reason(),
        Some(SocResetReason::SysRtcWdt | SocResetReason::CoreRtcWdt)
    )
}
