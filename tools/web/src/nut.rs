//! The network UPS panel: when the devices on the network are told that the
//! power is out, and to shut down.

use bms_console::{Command, HidSettings, HidUpdate, NutStatus, NutUpdate, OnBattery};
use leptos::prelude::*;
use nut_server::settings::{MAX_PASS, MAX_USER, valid_login};

use crate::levels::Levels;
use crate::setup::{Actions, Ctx, Info, NeedsWifi, Power};
use crate::state::Ui;
use crate::view::{Tone, icon};

fn mode_detail(m: OnBattery) -> &'static str {
    match m {
        OnBattery::WhenLow => {
            "Until the pack reaches the warning level, devices see mains power and the charge. From there they see a power cut."
        }
        OnBattery::Always => {
            "Any discharge counts as a power cut. Fits a pack that only takes over when the mains fail. Some devices shut down a few minutes later, whatever the charge."
        }
        OnBattery::Never => "Shows the charge only. No device shuts down because of the pack.",
    }
}

fn describe(s: &NutStatus) -> (Tone, String) {
    match (s.reachable, s.clients) {
        (false, _) => (Tone::Warn, "Waits for the home WiFi".into()),
        (true, 0) => (Tone::Good, "Ready, no device is connected".into()),
        (true, 1) => (Tone::Good, "1 device is connected".into()),
        (true, n) => (Tone::Good, format!("{n} devices are connected")),
    }
}

pub(crate) fn nut_info(ui: Ui) -> Info {
    match ui.nut.get().filter(|s| s.levels.enabled) {
        Some(s) => {
            let (tone, text) = describe(&s);
            Info::On(tone, text)
        }
        None => Info::Off(
            "A NAS or a computer on the network sees the pack as a UPS and shuts down in time."
                .into(),
        ),
    }
}

pub(crate) fn nut_power(ctx: Ctx) -> Power {
    let ui = ctx.ui;
    let set = move |enabled: bool| {
        let update = NutUpdate {
            levels: HidUpdate {
                enabled: Some(enabled),
                ..HidUpdate::default()
            },
            ..NutUpdate::default()
        };
        ctx.flip(ui.change(Command::Nut(update), move |ui| {
            ui.nut
                .get_untracked()
                .is_some_and(|s| s.levels.enabled == enabled)
        }));
    };
    Power {
        first: Signal::stored(None),
        on: Callback::new(move |()| set(true)),
        off: Callback::new(move |()| set(false)),
    }
}

/// What is wrong with a login, if anything. `keeps`: the board has a
/// password for this user name.
fn login_problem(user: &str, pass: &str, keeps: bool) -> Option<&'static str> {
    if !valid_login(user) || !valid_login(pass) {
        return Some(
            "The user name and password can have letters without accents, digits and signs, but no spaces, quotes or backslashes.",
        );
    }
    match (user.is_empty(), pass.is_empty()) {
        (true, false) => Some("A password needs a user name."),
        (false, true) if !keeps => Some("Enter a password for this user name."),
        _ => None,
    }
}

#[component]
pub(crate) fn NutForm(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    let draft = RwSignal::new(HidSettings::default());
    // What the board has, once it says so and whenever that changes.
    let board = Memo::new(move |_| ui.nut.get().map(|s| s.levels));
    Effect::new(move || {
        if let Some(s) = board.get() {
            draft.set(s);
        }
    });
    let board_user = Memo::new(move |_| ui.nut.get().map(|s| s.user.to_string()));
    let (user, pass) = (RwSignal::new(String::new()), RwSignal::new(String::new()));
    Effect::new(move || {
        if let Some(u) = board_user.get() {
            user.set(u);
        }
    });
    let keeps_pass = move || {
        ui.nut.with(|s| {
            s.as_ref()
                .is_some_and(|s| s.secured && s.user.as_str() == user.get().trim())
        })
    };
    let problem = Memo::new(move |_| login_problem(user.get().trim(), &pass.get(), keeps_pass()));
    let valid = RwSignal::new(true);
    let save = move |()| {
        let want = draft.get_untracked();
        if problem.get_untracked().is_some() {
            return;
        }
        let typed = pass.get_untracked();
        let update = NutUpdate {
            levels: HidUpdate {
                enabled: None,
                on_battery: Some(want.on_battery),
                warning_percent: Some(want.warning_percent),
                shutdown_percent: Some(want.shutdown_percent),
            },
            user: user.get_untracked().trim().try_into().ok(),
            pass: (!typed.is_empty())
                .then(|| typed.as_str().try_into().ok())
                .flatten(),
        };
        let before = ui.answers.get_untracked();
        ctx.run(async move {
            ui.change(Command::Nut(update), move |ui| {
                ui.answers.get_untracked() != before
            })
            .await?;
            // Saved: the field is for a new password again.
            pass.set(String::new());
            Ok(())
        });
    };
    view! {
        <p class="hint">
            "Works with everything that reads a NUT server, such as Synology and QNAP. On the device, enter this board's network address. If it asks: the UPS is called \u{201c}ups\u{201d}, the port is 3493, and any user name and password work unless you set one below."
        </p>
        <NeedsWifi ui=ctx.ui />
        <Levels
            name="nut-on-battery"
            question="When should devices see a power cut?"
            detail=mode_detail
            tag=|m| (m == OnBattery::default()).then(|| "Recommended".to_string())
            warning_hint=Signal::derive(move || if draft.get().on_battery == OnBattery::WhenLow {
                "Devices see a power cut from here.".to_string()
            } else {
                "Some devices show this level.".to_string()
            })
            shutdown_hint="Devices are told to shut down."
            draft=draft
            valid=valid
        />
        <div class="fields">
            <label class="field">
                <span>"User name"</span>
                <input
                    maxlength=MAX_USER.to_string()
                    autocomplete="off"
                    autocapitalize="none"
                    spellcheck="false"
                    placeholder="Any"
                    prop:value=move || user.get()
                    on:input=move |ev| user.set(event_target_value(&ev))
                />
            </label>
            <label class="field">
                <span>"Password"</span>
                <input
                    type="password"
                    maxlength=MAX_PASS.to_string()
                    autocomplete="new-password"
                    placeholder=move || if keeps_pass() { "Unchanged" } else { "Any" }
                    prop:value=move || pass.get()
                    on:input=move |ev| pass.set(event_target_value(&ev))
                />
            </label>
        </div>
        <p class="hint">
            "Leave both empty and every device on your network can read the battery. Some always use the same login: Synology usually \u{201c}monuser\u{201d} and \u{201c}secret\u{201d}, QNAP \u{201c}admin\u{201d} and \u{201c}123456\u{201d}."
        </p>
        {move || problem.get().map(|m| view! {
            <p class="status bad">{icon("alert")}<span>{m}</span></p>
        })}
        <Actions
            ctx=ctx
            on=Signal::derive(move || nut_info(ui).is_on())
            ready=Signal::derive(move || valid.get() && problem.get().is_none())
            changed=Signal::derive(move || {
                board.get().is_some_and(|s| s != draft.get())
                    || !pass.with(String::is_empty)
                    || board_user.get().is_some_and(|u| u != user.get())
            })
            save=save
        />
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_is_both_or_neither() {
        assert_eq!(login_problem("", "", false), None);
        assert_eq!(login_problem("me", "secret", false), None);
        assert_eq!(login_problem("me", "", true), None);
        for (user, pass) in [("me", ""), ("", "secret"), ("my name", "x"), ("me", "\"")] {
            assert!(login_problem(user, pass, false).is_some(), "{user} {pass}");
        }
    }

    #[test]
    fn counts_devices() {
        let s = |reachable, clients| NutStatus {
            levels: HidSettings::default(),
            user: Default::default(),
            secured: false,
            reachable,
            clients,
        };
        assert_eq!(describe(&s(false, 0)).0, Tone::Warn);
        assert_eq!(describe(&s(true, 1)).1, "1 device is connected");
        assert_eq!(describe(&s(true, 2)).1, "2 devices are connected");
    }
}
