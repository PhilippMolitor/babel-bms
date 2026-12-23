//! The computer panel: whether the computer sees the pack as a battery, and
//! when it is told it runs on it.

use bms_console::{Command, HidSettings, HidUpdate, OnBattery};
use leptos::prelude::*;

use crate::number::NumberField;
use crate::setup::{Actions, Ctx, Info, Power};
use crate::state::Ui;
use crate::view::Tone;

/// The systems the advice below tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Os {
    Windows,
    Mac,
    Linux,
}

impl Os {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Os::Windows => "Windows",
            Os::Mac => "macOS",
            Os::Linux => "Linux",
        }
    }

    /// The mode that fits this system best: Windows makes the pack a system
    /// battery, macOS and Linux a UPS whose "on battery" means a power cut.
    pub(crate) fn recommended(self) -> OnBattery {
        match self {
            Os::Windows => OnBattery::Always,
            Os::Mac | Os::Linux => OnBattery::WhenLow,
        }
    }
}

/// The system this browser runs on, from its user agent. Phones and
/// tablets get `None`: they aren't the computer the board is plugged into.
pub(crate) fn os_from_user_agent(ua: &str) -> Option<Os> {
    if ua.contains("Android") || ua.contains("iPhone") || ua.contains("iPad") || ua.contains("CrOS")
    {
        None
    } else if ua.contains("Windows") {
        Some(Os::Windows)
    } else if ua.contains("Macintosh") || ua.contains("Mac OS X") {
        Some(Os::Mac)
    } else if ua.contains("Linux") {
        Some(Os::Linux)
    } else {
        None
    }
}

/// The computer the board is plugged into, as far as the page can tell:
/// only over USB, where the browser runs on that computer.
fn this_computer(onboard: bool) -> Option<Os> {
    if onboard {
        return None;
    }
    let ua = window().navigator().user_agent().ok()?;
    os_from_user_agent(&ua)
}

fn mode_title(m: OnBattery) -> &'static str {
    match m {
        OnBattery::WhenLow => "Only when low",
        OnBattery::Always => "Whenever the pack discharges",
        OnBattery::Never => "Never",
    }
}

fn mode_detail(m: OnBattery) -> &'static str {
    match m {
        OnBattery::WhenLow => {
            "The computer sees external power and the charge level until the pack reaches the warning level, then battery power, so it still warns and shuts down in time. No \u{201c}running on UPS power\u{201d} alert when you plug in."
        }
        OnBattery::Always => {
            "Like a laptop battery, with time remaining. Best on Windows. macOS and Linux treat it as a power cut and alert right away."
        }
        OnBattery::Never => {
            "Shows the charge only. The computer never warns or shuts down because of the pack."
        }
    }
}

/// What the board does right now, for the status row.
pub(crate) fn shown_state(active: bool, enabled: bool) -> (Tone, &'static str, &'static str) {
    match (active, enabled) {
        (true, true) => (Tone::Good, "On", "The computer sees the pack as a battery."),
        (false, false) => (Tone::Muted, "Off", "The computer sees no battery."),
        (_, _) => (
            Tone::Warn,
            "Restart pending",
            "Takes effect when the board restarts.",
        ),
    }
}

/// The levels, kept valid while one of them is edited: the shutdown level
/// stays below the warning level.
pub(crate) fn set_warning(s: &mut HidSettings, v: u8) {
    s.warning_percent = v.clamp(2, HidSettings::MAX_WARNING);
    if s.shutdown_percent >= s.warning_percent {
        s.shutdown_percent = s.warning_percent - 1;
    }
}

pub(crate) fn set_shutdown(s: &mut HidSettings, v: u8) {
    s.shutdown_percent = v.clamp(1, HidSettings::MAX_WARNING - 1);
    if s.warning_percent <= s.shutdown_percent {
        s.warning_percent = s.shutdown_percent + 1;
    }
}

pub(crate) fn computer_info(ui: Ui) -> Info {
    if !ui.caps.with(|c| c.as_ref().is_some_and(|c| c.hid)) {
        return Info::Unavailable("The ESP32-C3 can't act as a USB battery.");
    }
    match ui.hid.get() {
        Some(h) if h.active || h.settings.enabled => {
            let (tone, title, detail) = shown_state(h.active, h.settings.enabled);
            Info::On(tone, format!("{title}. {detail}"))
        }
        _ => Info::Off(
            "Shows the pack as a battery over USB. The board restarts when you switch this.".into(),
        ),
    }
}

/// Sends the settings; the computer reads what the board is only when it
/// connects, so switching it on or off restarts the board.
async fn apply(
    ui: Ui,
    update: HidUpdate,
    has: impl Fn(HidSettings) -> bool + 'static,
) -> Result<(), String> {
    let enabled = update.enabled;
    ui.change(Command::Hid(update), move |ui| {
        ui.hid.get_untracked().is_some_and(|h| has(h.settings))
    })
    .await?;
    let active = ui.hid.get_untracked().map(|h| h.active);
    if enabled.is_some() && active != enabled {
        ui.after_restart().await?;
    }
    Ok(())
}

pub(crate) fn computer_power(ctx: Ctx) -> Power {
    let set = move |enabled: bool| {
        let update = HidUpdate {
            enabled: Some(enabled),
            ..HidUpdate::default()
        };
        ctx.flip(apply(ctx.ui, update, move |s| s.enabled == enabled));
    };
    Power {
        first: Signal::stored(None),
        on: Callback::new(move |()| set(true)),
        off: Callback::new(move |()| set(false)),
    }
}

#[component]
pub(crate) fn ComputerForm(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    let on = Signal::derive(move || computer_info(ui).is_on());
    let draft = RwSignal::new(HidSettings::default());
    // What the board has, once it says so and whenever that changes.
    let board = Memo::new(move |_| ui.hid.get().map(|h| h.settings));
    Effect::new(move || {
        if let Some(s) = board.get() {
            draft.set(s);
        }
    });
    let os = Memo::new(move |_| this_computer(ui.onboard.get()));
    let edit = move |f: &dyn Fn(&mut HidSettings)| draft.update(|d| f(d));
    let save = move |()| {
        let want = draft.get_untracked();
        let update = HidUpdate {
            enabled: None,
            on_battery: Some(want.on_battery),
            warning_percent: Some(want.warning_percent),
            shutdown_percent: Some(want.shutdown_percent),
        };
        ctx.run(apply(ui, update, move |s| s == want));
    };
    let (warning_ok, shutdown_ok) = (RwSignal::new(true), RwSignal::new(true));
    let mode = move || draft.get().on_battery;
    view! {
        <p class="hint">
            "Windows shows a system battery, macOS and Linux a UPS. The computer can warn you and shut down before the pack runs flat. "
            <a class="small-link" href="https://github.com/PhilippMolitor/babel-bms#the-battery-on-your-computer" target="_blank" rel="noopener">"Linux needs a one-time setup"</a>
        </p>
        <fieldset class="choices">
            <legend>"When should the computer see battery power?"</legend>
            {[OnBattery::WhenLow, OnBattery::Always, OnBattery::Never].into_iter().map(|m| {
                let tag = move || match os.get() {
                    Some(o) if o.recommended() == m => Some(format!("Recommended for {}", o.label())),
                    None if m == OnBattery::default() => Some("Recommended".to_string()),
                    _ => None,
                };
                view! {
                    <label class="choice">
                        <input
                            type="radio"
                            name="on-battery"
                            value=m.as_str()
                            prop:checked=move || mode() == m
                            on:change=move |_| edit(&|s| s.on_battery = m)
                        />
                        <b>{mode_title(m)}{move || tag().map(|t| view! { <span class="tag">{t}</span> })}</b>
                        <small>{mode_detail(m)}</small>
                    </label>
                }
            }).collect_view()}
        </fieldset>
        <div class="fields" hidden=move || mode() == OnBattery::Never>
            <NumberField
                label="Low battery at (%)"
                hint=Signal::derive(move || if mode() == OnBattery::WhenLow {
                    "The computer warns and runs on battery from here.".to_string()
                } else {
                    "The computer warns from here.".to_string()
                })
                min=2
                max=HidSettings::MAX_WARNING
                value=Signal::derive(move || draft.get().warning_percent)
                set=move |v| edit(&|s| set_warning(s, v))
                valid=warning_ok
            />
            <NumberField
                label="Shut down at (%)"
                hint="The board asks the computer to shut down.".to_string()
                min=1
                max=HidSettings::MAX_WARNING - 1
                value=Signal::derive(move || draft.get().shutdown_percent)
                set=move |v| edit(&|s| set_shutdown(s, v))
                valid=shutdown_ok
            />
        </div>
        <Actions
            ctx=ctx
            on=on
            // The levels are hidden, and unused, with "Never".
            ready=Signal::derive(move || mode() == OnBattery::Never || (warning_ok.get() && shutdown_ok.get()))
            changed=Signal::derive(move || board.get().is_some_and(|s| s != draft.get()))
            save=save
        />
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_systems_apart() {
        let win = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131.0 Safari/537.36";
        let mac = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 Chrome/131.0 Safari/537.36";
        let linux = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/131.0 Safari/537.36";
        let android = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 Chrome/131.0 Mobile Safari/537.36";
        let chromeos = "Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 Chrome/131.0 Safari/537.36";
        assert_eq!(os_from_user_agent(win), Some(Os::Windows));
        assert_eq!(os_from_user_agent(mac), Some(Os::Mac));
        assert_eq!(os_from_user_agent(linux), Some(Os::Linux));
        assert_eq!(os_from_user_agent(android), None);
        assert_eq!(os_from_user_agent(chromeos), None);
        assert_eq!(Os::Windows.recommended(), OnBattery::Always);
        assert_eq!(Os::Mac.recommended(), OnBattery::WhenLow);
    }

    #[test]
    fn levels_stay_apart() {
        let mut s = HidSettings::default();
        set_warning(&mut s, 3);
        assert_eq!((s.warning_percent, s.shutdown_percent), (3, 2));
        set_shutdown(&mut s, 50);
        assert_eq!((s.warning_percent, s.shutdown_percent), (51, 50));
        set_warning(&mut s, 0);
        assert_eq!((s.warning_percent, s.shutdown_percent), (2, 1));
        set_shutdown(&mut s, 200);
        assert_eq!(
            (s.warning_percent, s.shutdown_percent),
            (HidSettings::MAX_WARNING, HidSettings::MAX_WARNING - 1)
        );
        assert!(s.is_valid());
    }

    #[test]
    fn status_row() {
        assert_eq!(shown_state(true, true).1, "On");
        assert_eq!(shown_state(false, false).1, "Off");
        assert_eq!(shown_state(true, false).1, "Restart pending");
        assert_eq!(shown_state(false, true).1, "Restart pending");
    }
}
