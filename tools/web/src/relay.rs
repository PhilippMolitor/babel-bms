//! The Bluetooth passthrough panel: the stand-in phone apps connect to
//! while the board holds the BMS, its name and (JBD) its PIN.

use bms_ble::BmsKind;
use bms_ble::relay::{MAX_NAME, PinSource, valid_name, valid_pin};
use bms_console::{Command, RelayStatus, RelayUpdate};
use leptos::prelude::*;

use crate::setup::{Actions, Ctx, Info};
use crate::state::Ui;
use crate::view::{Tone, icon};

/// What's wrong with a name and PIN typed in, if anything. An empty PIN
/// keeps the saved one.
pub(crate) fn check(name: &str, pin: &str) -> Option<&'static str> {
    if !valid_name(name) {
        Some("The name can be at most 20 bytes long, without line breaks.")
    } else if !valid_pin(pin) {
        Some("A PIN has exactly 6 characters: digits, letters or punctuation.")
    } else {
        None
    }
}

/// One line on what the stand-in is doing.
pub(crate) fn describe(r: &RelayStatus) -> String {
    if !r.enabled {
        return "Off: phone apps can't reach the BMS while the board is connected to it.".into();
    }
    let mut s = if r.app {
        format!("A phone app is connected to {}", r.name)
    } else if r.advertising {
        format!("Phone apps find the BMS as {}", r.name)
    } else {
        format!(
            "Shows up as {} once the board is connected to the BMS over Bluetooth",
            r.name
        )
    };
    s.push_str(match r.pin {
        PinSource::None => ".",
        PinSource::Bms => ", with the BMS's PIN.",
        PinSource::Own => ", with its own PIN.",
    });
    s
}

pub(crate) fn relay_info(ui: Ui) -> Info {
    let wired = ui.link.with(|l| l.is_some_and(|l| l.wired));
    let paired = ui
        .status
        .with(|s| s.as_ref().is_some_and(|s| s.paired.is_some()));
    if wired || !paired {
        return Info::Unavailable("Needs a BMS paired over Bluetooth.");
    }
    match ui.relay.get() {
        Some(r) if r.enabled => {
            let tone = if r.app || r.advertising {
                Tone::Good
            } else {
                Tone::Busy
            };
            Info::On(tone, describe(&r))
        }
        _ => Info::Off("Lets the app reach the BMS through the board.".into()),
    }
}

#[component]
pub(crate) fn RelayForm(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    let on = Signal::derive(move || relay_info(ui).is_on());
    let saved = ui.relay.get_untracked().filter(|r| r.custom);
    let name = RwSignal::new(saved.map(|r| r.name.to_string()).unwrap_or_default());
    let pin = RwSignal::new(String::new());
    // Only JBD modules ask apps for a PIN.
    let jbd = move || {
        ui.status
            .get()
            .and_then(|s| s.paired)
            .is_some_and(|(kind, _)| kind == BmsKind::Jbd)
    };
    let own_pin = move || ui.relay.get().is_some_and(|r| r.pin == PinSource::Own);
    let problem = move || check(name.get().trim(), pin.get().trim());

    let update = move |u: RelayUpdate| {
        let before = ui.answers.get_untracked();
        ctx.run(ui.change(Command::Relay(u), move |ui| {
            ui.answers.get_untracked() != before
        }));
    };
    let save = move |()| {
        let n = name.get_untracked().trim().to_string();
        let p = pin.get_untracked().trim().to_string();
        if check(&n, &p).is_some() {
            return;
        }
        update(RelayUpdate {
            enabled: Some(true),
            name: n.as_str().try_into().ok(),
            pin: if p.is_empty() {
                None
            } else {
                p.as_str().try_into().ok()
            },
        });
    };
    let turn_off = move |()| {
        update(RelayUpdate {
            enabled: Some(false),
            ..Default::default()
        })
    };
    let use_bms_pin = move |_| {
        update(RelayUpdate {
            pin: Some(Default::default()),
            ..Default::default()
        })
    };

    view! {
        <p class="hint">
            "A BMS takes one Bluetooth connection, and the board holds it. This lets the BMS's own app connect through the board, settings included."
        </p>
        <div class="fields">
            <label class="field">
                <span>"Bluetooth name"</span>
                <input
                    maxlength=MAX_NAME.to_string()
                    autocomplete="off"
                    placeholder="BabelBMS-… (default)"
                    prop:value=move || name.get()
                    on:input=move |ev| name.set(event_target_value(&ev))
                />
                <small>"Some apps only list names they know, such as JK-… or DL-…"</small>
            </label>
            <Show when=jbd>
                <label class="field">
                    <span>"PIN for apps"</span>
                    <input
                        type="password"
                        maxlength="6"
                        autocomplete="new-password"
                        placeholder=move || if own_pin() { "Unchanged" } else { "Same as the BMS" }
                        prop:value=move || pin.get()
                        on:input=move |ev| pin.set(event_target_value(&ev))
                    />
                    {move || own_pin().then(|| view! {
                        <small><button type="button" class="link-btn" on:click=use_bms_pin>"Use the BMS's PIN"</button></small>
                    })}
                </label>
            </Show>
        </div>
        {move || problem().map(|m| view! { <p class="status bad">{icon("alert")}<span>{m}</span></p> })}
        <Actions
            ctx=ctx
            on=on
            ready=Signal::derive(move || problem().is_none())
            save=save
            off=turn_off
        />
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(enabled: bool, advertising: bool, app: bool, pin: PinSource) -> RelayStatus {
        RelayStatus {
            enabled,
            name: "BabelBMS-1A2B".try_into().unwrap(),
            custom: false,
            pin,
            advertising,
            app,
        }
    }

    #[test]
    fn checks_name_and_pin() {
        assert_eq!(check("", ""), None);
        assert_eq!(check("JK-Pack", "123456"), None);
        assert!(check(&"n".repeat(21), "").is_some());
        assert!(check("", "12345").is_some());
    }

    #[test]
    fn says_what_the_stand_in_does() {
        assert!(describe(&status(false, false, false, PinSource::None)).starts_with("Off"));
        assert_eq!(
            describe(&status(true, true, false, PinSource::Bms)),
            "Phone apps find the BMS as BabelBMS-1A2B, with the BMS's PIN."
        );
        assert!(describe(&status(true, false, true, PinSource::None)).contains("connected"));
        assert!(describe(&status(true, false, false, PinSource::Own)).contains("once the board"));
    }
}
