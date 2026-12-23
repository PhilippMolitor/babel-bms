//! The phone app passthrough panel: the stand-in phone apps connect to
//! while the board reads the BMS, its name and (JBD) its PIN.

use bms_ble::BmsKind;
use bms_ble::relay::{MAX_NAME, PinSource, valid_name, valid_pin};
use bms_console::{Command, LinkSettings, RelayStatus, RelayUpdate, UartProtocol};
use leptos::prelude::*;

use crate::setup::{Actions, Ctx, Info, Power};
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

/// The BMS a stand-in would be for: the wired one, or else the paired one.
/// `Err` says why there can't be one.
pub(crate) fn source(
    link: Option<LinkSettings>,
    paired: Option<BmsKind>,
) -> Result<BmsKind, &'static str> {
    match link.filter(|l| l.wired).map(|l| l.protocol) {
        Some(UartProtocol::Jbd) => Ok(BmsKind::Jbd),
        Some(UartProtocol::DalyA5) => Err("Works with a wired JBD, not with a wired Daly."),
        None => paired.ok_or("Needs a BMS: pair one over Bluetooth or wire up a JBD."),
    }
}

fn source_of(ui: Ui) -> Result<BmsKind, &'static str> {
    let paired = ui
        .status
        .with(|s| s.as_ref().and_then(|s| s.paired).map(|(kind, _)| kind));
    source(ui.link.get(), paired)
}

/// One line on what the stand-in for a BMS of `kind` is doing.
pub(crate) fn describe(r: &RelayStatus, kind: BmsKind) -> String {
    if !r.enabled {
        return "Off: phone apps can't reach the BMS while the board is connected to it.".into();
    }
    let mut s = if r.app {
        format!("A phone app is connected to {}", r.name)
    } else if r.advertising {
        format!("Phone apps find the BMS as {}", r.name)
    } else {
        format!(
            "Shows up as {} once the board gets data from the BMS",
            r.name
        )
    };
    s.push_str(match r.pin {
        // Worth a word where there could be one.
        PinSource::None if kind.uses_pin() => ", without a PIN.",
        PinSource::None => ".",
        PinSource::Bms => ", with the BMS's PIN.",
        PinSource::Own => ", with its own PIN.",
    });
    s
}

pub(crate) fn relay_info(ui: Ui) -> Info {
    let kind = match source_of(ui) {
        Ok(k) => k,
        Err(why) => return Info::Unavailable(why),
    };
    match ui.relay.get() {
        Some(r) if r.enabled => {
            let tone = if r.app || r.advertising {
                Tone::Good
            } else {
                Tone::Busy
            };
            Info::On(tone, describe(&r, kind))
        }
        _ => Info::Off("Lets the BMS's own phone app reach it through the board.".into()),
    }
}

pub(crate) fn relay_power(ctx: Ctx) -> Power {
    let ui = ctx.ui;
    let set = move |enabled: bool| {
        let update = RelayUpdate {
            enabled: Some(enabled),
            ..Default::default()
        };
        ctx.flip(ui.change(Command::Relay(update), move |ui| {
            ui.relay
                .with_untracked(|r| r.as_ref().is_some_and(|r| r.enabled == enabled))
        }));
    };
    Power {
        first: Signal::stored(None),
        on: Callback::new(move |()| set(true)),
        off: Callback::new(move |()| set(false)),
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
    let uses_pin = move || source_of(ui).is_ok_and(BmsKind::uses_pin);
    // Over the wire nothing unlocks the BMS, so there is no PIN to copy.
    let wired = move || ui.link.with(|l| l.is_some_and(|l| l.wired));
    let own_pin = move || ui.relay.get().is_some_and(|r| r.pin == PinSource::Own);
    let problem = move || check(name.get().trim(), pin.get().trim());
    let changed = move || {
        let board = ui.relay.get().filter(|r| r.custom);
        let board = board.map(|r| r.name.to_string()).unwrap_or_default();
        name.get().trim() != board || !pin.get().trim().is_empty()
    };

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
            enabled: None,
            name: n.as_str().try_into().ok(),
            pin: if p.is_empty() {
                None
            } else {
                p.as_str().try_into().ok()
            },
        });
    };
    let clear_pin = move |_| {
        update(RelayUpdate {
            pin: Some(Default::default()),
            ..Default::default()
        })
    };

    view! {
        <p class="hint">
            {move || if wired() {
                "This lets the BMS's own app connect through the board over Bluetooth, settings included. The BMS itself needs no Bluetooth."
            } else {
                "A BMS takes one Bluetooth connection, and the board holds it. This lets the BMS's own app connect through the board, settings included."
            }}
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
            <Show when=uses_pin>
                <label class="field">
                    <span>"PIN for apps"</span>
                    <input
                        type="password"
                        maxlength="6"
                        autocomplete="new-password"
                        placeholder=move || match (own_pin(), wired()) {
                            (true, _) => "Unchanged",
                            (false, true) => "None",
                            (false, false) => "Same as the BMS",
                        }
                        prop:value=move || pin.get()
                        on:input=move |ev| pin.set(event_target_value(&ev))
                    />
                    {move || own_pin().then(|| view! {
                        <small><button type="button" class="link-btn" on:click=clear_pin>
                            {move || if wired() { "Remove the PIN" } else { "Use the BMS's PIN" }}
                        </button></small>
                    })}
                    {move || (wired() && !own_pin()).then(|| view! {
                        <small>"Set one: without it, anyone nearby can change the BMS's settings."</small>
                    })}
                </label>
            </Show>
        </div>
        {move || problem().map(|m| view! { <p class="status bad">{icon("alert")}<span>{m}</span></p> })}
        <Actions
            ctx=ctx
            on=on
            ready=Signal::derive(move || problem().is_none())
            changed=Signal::derive(changed)
            save=save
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
        assert!(
            describe(&status(false, false, false, PinSource::None), BmsKind::Jbd)
                .starts_with("Off")
        );
        assert_eq!(
            describe(&status(true, true, false, PinSource::Bms), BmsKind::Jbd),
            "Phone apps find the BMS as BabelBMS-1A2B, with the BMS's PIN."
        );
        assert!(
            describe(&status(true, false, true, PinSource::None), BmsKind::Jk)
                .contains("connected")
        );
        assert!(
            describe(&status(true, false, false, PinSource::Own), BmsKind::Jbd)
                .contains("once the board")
        );
        let open = status(true, true, false, PinSource::None);
        assert!(describe(&open, BmsKind::Jbd).ends_with("without a PIN."));
        assert!(!describe(&open, BmsKind::Ant).contains("PIN"));
    }

    #[test]
    fn a_wired_jbd_needs_no_pairing() {
        let link = |wired, protocol| Some(LinkSettings { wired, protocol });
        let jbd = UartProtocol::Jbd;
        let daly = UartProtocol::DalyA5;
        assert_eq!(source(link(true, jbd), None), Ok(BmsKind::Jbd));
        // The wired BMS counts, not the pairing kept from before.
        assert_eq!(source(link(true, jbd), Some(BmsKind::Jk)), Ok(BmsKind::Jbd));
        assert!(source(link(true, daly), Some(BmsKind::Jk)).is_err());
        assert_eq!(
            source(link(false, daly), Some(BmsKind::Jk)),
            Ok(BmsKind::Jk)
        );
        assert!(source(link(false, jbd), None).is_err());
    }
}
