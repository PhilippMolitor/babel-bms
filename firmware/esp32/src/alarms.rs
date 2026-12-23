//! Alarms: the buzzer and the output pin that act on rules such as "cell
//! above 3.6 V". The rules, and what the pins do at any moment, are in
//! `bms-alarms`; here the readings go in and the pins are moved.
//!
//! The pins come from the setup app (`pins.rs`), and so do the rules
//! (`ALARMS`), which apply at once. A short press of BOOT silences the
//! buzzer (`led.rs`).

use bms_alarms::{Active, Alarms, Buzzer, Output as Part, Settings, TONE_HZ};
use bms_console::{AlarmAction, AlarmsStatus, AlarmsUpdate, Pins, Reply};
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Instant, Timer};
use esp_hal::gpio::{DriveMode, Level, Output, OutputConfig};
use esp_hal::ledc::channel::{self as pwm, ChannelIFace};
use esp_hal::ledc::timer::{self, TimerIFace};
use esp_hal::ledc::{Ledc, LowSpeed};
use esp_hal::time::Rate;

use crate::log::{info, warn};
use crate::storage::STORAGE;
use crate::{console, pins};

/// How often the pins follow the alarms: short enough for a beep.
const TICK_MS: u64 = 50;
/// How often the rules look at the reading; a BMS sends one a second.
const CHECK_MS: u64 = 500;

/// `ALARMS` commands and presses of BOOT, handled by [`alarms_task`].
static UPDATES: Channel<CriticalSectionRawMutex, AlarmsUpdate, 2> = Channel::new();

/// Queues an `ALARMS` command; `Err` when the queue is full.
pub fn command(update: AlarmsUpdate) -> Result<(), ()> {
    UPDATES.try_send(update).map_err(|_| ())
}

/// Stops the beeping for the alarms active now.
pub fn silence() {
    // Full: the setup app is changing something, and the user presses again.
    let _ = command(AlarmsUpdate {
        action: Some(AlarmAction::Silence),
        ..AlarmsUpdate::default()
    });
}

/// A pin that is on at one level.
struct Pin {
    out: Output<'static>,
    active: Active,
}

impl Pin {
    /// Off from the start.
    fn new(active: Active, gpio: u8) -> Self {
        let off = Self::level(active, false);
        let out = Output::new(pins::take(gpio), off, OutputConfig::default());
        Self { out, active }
    }

    fn level(active: Active, on: bool) -> Level {
        Level::from(on == (active == Active::High))
    }

    fn set(&mut self, on: bool) {
        self.out.set_level(Self::level(self.active, on));
    }
}

/// How the buzzer is driven.
enum Sounder<'a> {
    None,
    Pin(Pin),
    /// By the PWM, at [`TONE_HZ`].
    Tone(pwm::Channel<'a, LowSpeed>),
}

impl Sounder<'_> {
    fn set(&mut self, on: bool) {
        match self {
            Self::None => {}
            Self::Pin(p) => p.set(on),
            Self::Tone(c) => {
                let _ = c.set_duty(if on { 50 } else { 0 });
            }
        }
    }
}

/// Runs the alarms on the pins `wiring` gives them, if any: without pins
/// the setup app still shows which are active.
#[embassy_executor::task]
pub async fn alarms_task(wiring: Pins, ledc: &'static Ledc<'static>) {
    let mut out = wiring.alarm_out().map(|(active, gpio)| {
        info!("alarms: output on GPIO{}, {:?}", gpio, active);
        Pin::new(active, gpio)
    });
    // The display's backlight has the first timer and channel (`display.rs`).
    let mut clock = ledc.timer::<LowSpeed>(timer::Number::Timer1);
    let mut buzzer = match wiring.buzzer() {
        None => Sounder::None,
        Some((Buzzer::Level(active), gpio)) => {
            info!("alarms: buzzer on GPIO{}, {:?}", gpio, active);
            Sounder::Pin(Pin::new(active, gpio))
        }
        Some((Buzzer::Tone, gpio)) => {
            info!("alarms: buzzer on GPIO{}, {} Hz", gpio, TONE_HZ);
            let configured = clock.configure(timer::config::Config {
                duty: timer::config::Duty::Duty8Bit,
                clock_source: timer::LSClockSource::APBClk,
                frequency: Rate::from_hz(TONE_HZ),
            });
            let mut channel = ledc.channel(pwm::Number::Channel1, pins::take(gpio));
            let config = pwm::config::Config {
                timer: &clock,
                duty_pct: 0,
                drive_mode: DriveMode::PushPull,
            };
            if configured.is_ok() && channel.configure(config).is_ok() {
                Sounder::Tone(channel)
            } else {
                warn!("alarms: no clock for the buzzer");
                Sounder::None
            }
        }
    };

    let mut alarms = Alarms::new(match STORAGE.lock().await.as_mut() {
        Some(s) => s.load_alarms(),
        None => Settings::default(),
    });
    let mut checked = 0;
    let mut shown = (0, false);
    loop {
        let now = Instant::now().as_millis();
        if now.saturating_sub(checked) >= CHECK_MS {
            checked = now;
            alarms.update(now, crate::current().as_ref());
        }
        let drive = alarms.drive(now);
        buzzer.set(drive.buzzer);
        if let Some(out) = &mut out {
            out.set(drive.out);
        }
        let state = (alarms.active(), alarms.ringing());
        if state != shown {
            log_changes(&alarms, shown.0);
            shown = state;
            console::reply(Reply::Alarms(status(&alarms)));
        }

        let tick = async {
            if alarms.is_busy(now) {
                Timer::after_millis(TICK_MS).await;
            } else {
                core::future::pending::<()>().await;
            }
        };
        if let Either::Second(update) = select(tick, UPDATES.receive()).await {
            let missing = match update.action {
                Some(AlarmAction::Test(Part::Buzzer)) => wiring.buzzer().is_none(),
                Some(AlarmAction::Test(Part::Out)) => wiring.alarm_out().is_none(),
                _ => false,
            };
            let answer = if missing {
                Reply::error("it has no pin")
            } else {
                apply(&mut alarms, &update).await
            };
            shown = (alarms.active(), alarms.ringing());
            console::reply(answer);
        }
    }
}

/// Saves and applies a command. Returns the answer.
async fn apply(alarms: &mut Alarms, update: &AlarmsUpdate) -> Reply {
    let next = update.apply(alarms.settings());
    if next != *alarms.settings() {
        let saved = match STORAGE.lock().await.as_mut() {
            Some(s) => s.save_alarms(&next),
            None => false,
        };
        if !saved {
            return Reply::error("saving the alarms failed");
        }
        alarms.set(next);
    }
    match update.action {
        Some(AlarmAction::Silence) => alarms.silence(),
        Some(AlarmAction::Test(part)) => alarms.test(Instant::now().as_millis(), part),
        None => {}
    }
    Reply::Alarms(status(alarms))
}

fn status(alarms: &Alarms) -> AlarmsStatus {
    AlarmsStatus {
        settings: alarms.settings().clone(),
        active: alarms.active(),
        ringing: alarms.ringing(),
    }
}

/// Logs the alarms that started or ended since `before`.
fn log_changes(alarms: &Alarms, before: u8) {
    for (i, rule) in alarms.settings().rules.0.iter().enumerate() {
        let on = |bits: u8| bits >> i & 1 == 1;
        let mut text = heapless::String::<48>::new();
        // Cut if it doesn't fit, which no rule is long enough for.
        let _ = rule.write(&mut text);
        match (on(before), on(alarms.active())) {
            (false, true) => warn!("alarm: {} started", text.as_str()),
            (true, false) => info!("alarm: {} ended", text.as_str()),
            _ => {}
        }
    }
}
