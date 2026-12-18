//! The Bluetooth passthrough panel: the stand-in phone apps connect to
//! while the board holds the BMS, its name and (JBD) its PIN.

use bms_ble::BmsKind;
use bms_ble::relay::{MAX_NAME, PinSource, valid_name, valid_pin};
use bms_console::{Command, RelayStatus, RelayUpdate};
use leptos::prelude::*;

use crate::board::send;
use crate::state::Ui;
use crate::view::icon;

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

#[component]
pub(crate) fn RelayPanel(ui: Ui) -> impl IntoView {
    let name = RwSignal::new(String::new());
    let pin = RwSignal::new(String::new());
    // The name field follows the board until edited.
    let edited = RwSignal::new(false);
    Effect::new(move || {
        if let Some(r) = ui.relay.get()
            && !edited.get_untracked()
        {
            name.set(if r.custom {
                r.name.to_string()
            } else {
                String::new()
            });
        }
    });
    // Only JBD modules ask apps for a PIN.
    let jbd = move || {
        ui.status
            .get()
            .and_then(|s| s.paired)
            .is_some_and(|(kind, _)| kind == BmsKind::Jbd)
    };
    let problem = move || check(name.get().trim(), pin.get().trim());

    let update = move |u: RelayUpdate| {
        edited.set(false);
        pin.set(String::new());
        send(Command::Relay(u));
    };
    let save = move |_| {
        let n = name.get_untracked().trim().to_string();
        let p = pin.get_untracked().trim().to_string();
        if check(&n, &p).is_some() {
            return;
        }
        let Ok(n) = n.as_str().try_into() else {
            return;
        };
        update(RelayUpdate {
            name: Some(n),
            pin: if p.is_empty() {
                None
            } else {
                p.as_str().try_into().ok()
            },
            ..Default::default()
        });
    };
    let toggle = move |on: bool| {
        update(RelayUpdate {
            enabled: Some(on),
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
        <section class="section">
            <div class="section-head">
                <h2>"Phone app passthrough"</h2>
                <p>
                    "A BMS takes one Bluetooth connection, and the board holds it. "
                    "So the board offers the BMS's app a stand-in under its own name: the app connects there and reaches the BMS through the board, settings included."
                </p>
            </div>
            <div class="section-body">
                {move || match ui.relay.get() {
                    Some(r) => view! {
                        <label class="check">
                            <input
                                type="checkbox"
                                class="switch"
                                prop:checked=r.enabled
                                on:change=move |ev| toggle(event_target_checked(&ev))
                            />
                            "Let phone apps reach the BMS"
                        </label>
                        <p class="muted-text">{describe(&r)}</p>
                    }.into_any(),
                    None => view! {
                        <div class="skeleton" aria-label="Reading the passthrough settings"><i style="width:50%"></i></div>
                    }.into_any(),
                }}
                <div class="fields">
                    <label class="field">
                        <span>"Bluetooth name"</span>
                        <input
                            maxlength=MAX_NAME.to_string()
                            autocomplete="off"
                            placeholder="BabelBMS-… (default)"
                            prop:value=move || name.get()
                            on:input=move |ev| { edited.set(true); name.set(event_target_value(&ev)) }
                        />
                    </label>
                    <Show when=jbd>
                        <label class="field">
                            <span>"PIN for apps"</span>
                            <input
                                type="password"
                                maxlength="6"
                                autocomplete="new-password"
                                placeholder=move || match ui.relay.get().map(|r| r.pin) {
                                    Some(PinSource::Own) => "unchanged",
                                    Some(PinSource::Bms) => "the BMS's PIN",
                                    _ => "none",
                                }
                                prop:value=move || pin.get()
                                on:input=move |ev| pin.set(event_target_value(&ev))
                            />
                        </label>
                    </Show>
                </div>
                {move || problem().map(|m| view! { <p class="status bad">{icon("alert")}{m}</p> })}
                <div class="actions">
                    <button
                        class="btn primary"
                        on:click=save
                        disabled=move || problem().is_some() || ui.relay.get().is_none()
                    >
                        "Save"
                    </button>
                    {move || (jbd() && ui.relay.get().is_some_and(|r| r.pin == PinSource::Own)).then(|| view! {
                        <button class="btn quiet" on:click=use_bms_pin>"Use the BMS's PIN"</button>
                    })}
                </div>
                <p class="hint">
                    "Some apps list only names they know, such as JK-… or DL-…: if yours doesn't find the board, give it a name like that. "
                    {move || jbd().then_some("The JBD app asks for the PIN when it connects; by default it is the one that unlocks the BMS.")}
                </p>
            </div>
        </section>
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
