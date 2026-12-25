//! Home Assistant: the readings as a BTHome broadcast over Bluetooth,
//! the key Home Assistant asks for, and what it gets.

use bms_console::{BthomeState, BthomeStatus, BthomeUpdate, Command, KeyChange};
use bms_core::BatteryState;
use leptos::prelude::*;

use crate::copy::Copy;
use crate::settings::Page;
use crate::setup::{Actions, Ctx, Info, Power};
use crate::state::Ui;
use crate::view::{Tone, icon};

/// The most current the broadcast can carry, as the page writes it.
const MAX_CURRENT: &str = "32.7 A";

/// Whether the pack's current is more than the broadcast can carry.
fn is_over(s: &BatteryState) -> bool {
    s.current_ma.unsigned_abs() > bthome::MAX_CURRENT_MA.unsigned_abs()
}

/// The reading Home Assistant gets now, if it gets one.
fn sent(ui: Ui) -> Option<BatteryState> {
    ui.data.get().filter(|_| ui.is_live())
}

/// One line on what the broadcast is doing. `live`: the BMS delivers data;
/// `over`: more current than can be sent.
fn describe(s: &BthomeStatus, live: bool, over: bool) -> (Tone, String) {
    if s.state != BthomeState::Sending {
        return if live {
            (
                Tone::Busy,
                "Not sending yet. The log says why if this stays.".into(),
            )
        } else {
            (Tone::Busy, "Waiting for BMS data. Nothing is sent.".into())
        };
    }
    let how = if s.encrypt {
        "encrypted"
    } else {
        "not encrypted"
    };
    let text = format!("Sending as {}, {how}", s.name);
    if over {
        let text = format!("{text}. Current is above what Bluetooth can carry.");
        (Tone::Warn, text)
    } else {
        (Tone::Good, text)
    }
}

pub(crate) fn bthome_info(ui: Ui) -> Info {
    match ui.bthome.get() {
        Some(s) if s.on => {
            let now = sent(ui);
            let over = now.as_ref().is_some_and(is_over);
            let (tone, text) = describe(&s, now.is_some(), over);
            Info::On(tone, text)
        }
        _ => Info::Off(
            "Sends charge, voltage, current, power and temperature to Home Assistant over Bluetooth. No WiFi needed.".into(),
        ),
    }
}

pub(crate) fn bthome_power(ctx: Ctx) -> Power {
    let ui = ctx.ui;
    let set = move |on: bool| {
        let update = BthomeUpdate {
            on: Some(on),
            ..BthomeUpdate::default()
        };
        ctx.flip(ui.change(Command::Bthome(update), move |ui| {
            ui.bthome
                .with_untracked(|b| b.as_ref().is_some_and(|b| b.on == on))
        }));
    };
    Power {
        first: Signal::stored(None),
        on: Callback::new(move |()| set(true)),
        off: Callback::new(move |()| set(false)),
    }
}

/// Each value as Home Assistant gets it, with the format's own steps.
fn values(s: &BatteryState) -> [(&'static str, String); 7] {
    let yes_no = |b| if b { "Yes" } else { "No" }.to_string();
    let current = if is_over(s) {
        let sign = if s.current_ma < 0 { "-" } else { "" };
        format!("{sign}{MAX_CURRENT}")
    } else {
        format!("{:.2} A", f64::from(s.current_ma) / 1000.0)
    };
    [
        ("Charge", format!("{} %", s.soc_percent.min(100))),
        (
            "Voltage",
            format!("{:.1} V", f64::from(s.voltage_mv) / 1000.0),
        ),
        ("Current", current),
        ("Power", format!("{:.0} W", s.power_mw() as f64 / 1000.0)),
        (
            "Temperature",
            s.max_temperature()
                .map_or("–".into(), |t| format!("{:.1} °C", f64::from(t.0) / 10.0)),
        ),
        ("Charging", yes_no(s.is_charging())),
        ("Problem", yes_no(s.faults.any())),
    ]
}

/// Said while the pack's current is above the limit.
fn over_note(s: &BatteryState) -> String {
    let verb = if s.current_ma < 0 {
        "delivers"
    } else {
        "takes in"
    };
    let amps = f64::from(s.current_ma).abs() / 1000.0;
    format!(
        "The pack {verb} {amps:.1} A right now. Bluetooth can carry at most {MAX_CURRENT}, so Home Assistant shows {MAX_CURRENT}. Power is sent in full."
    )
}

#[component]
pub(crate) fn HomeAssistantForm(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    let saved = Memo::new(move |_| ui.bthome.with(|b| b.as_ref().is_none_or(|b| b.encrypt)));
    let encrypt = RwSignal::new(saved.get_untracked());
    let name = Memo::new(move |_| {
        ui.bthome
            .with(|b| b.as_ref().map(|b| b.name.to_string()))
            .unwrap_or_default()
    });
    let key = Memo::new(move |_| {
        let key = ui.bthome.with(|b| b.as_ref().and_then(|b| b.key));
        key.map(|k| k.to_string()).unwrap_or_default()
    });
    // Once a second at most, and only when the reading changed.
    let now = Memo::new(move |_| sent(ui));

    let save = move |()| {
        let want = encrypt.get_untracked();
        let update = BthomeUpdate {
            encrypt: Some(want),
            ..BthomeUpdate::default()
        };
        ctx.run(ui.change(Command::Bthome(update), move |ui| {
            ui.bthome
                .with_untracked(|b| b.as_ref().is_some_and(|b| b.encrypt == want))
        }));
    };
    let new_key = move |_| {
        let before = key.get_untracked();
        let update = BthomeUpdate {
            key: Some(KeyChange::New),
            ..BthomeUpdate::default()
        };
        ctx.run(ui.change(Command::Bthome(update), move |_| {
            key.get_untracked() != before
        }));
    };

    view! {
        {move || now.with(Option::is_none).then(|| view! {
            <p class="status warn">
                {icon("info")}
                <span>"The BMS isn't delivering data, so the board sends nothing. Home Assistant shows the values as unavailable until it does."</span>
            </p>
        })}
        <ol class="steps">
            <li>"In Home Assistant, open "<b>"Settings"</b>", then "<b>"Devices & services"</b>". "<b>{name}</b>" is listed as discovered."</li>
            <li>"Press "<b>"Add"</b>{move || if encrypt.get() { " and paste this key when it asks for the bindkey." } else { "." }}</li>
        </ol>
        <Show when=move || encrypt.get()>
            <div class="row">
                <span class="row-label">"Key"</span>
                <span class="row-value"><code>{key}</code><Copy text=key /></span>
            </div>
            <p class="hint">
                <button type="button" class="link-btn" disabled=move || ctx.saving() on:click=new_key>"Make a new key"</button>
                ". Home Assistant then needs the new one."
            </p>
        </Show>
        <label class="check">
            <input type="checkbox" class="switch"
                prop:checked=move || encrypt.get()
                on:change=move |ev| encrypt.set(event_target_checked(&ev)) />
            "Encrypt what is sent"
        </label>
        <Show when=move || !encrypt.get()>
            <p class="status warn">
                {icon("info")}
                <span>"Without encryption anyone within Bluetooth range can read these values, and could send false ones to your Home Assistant."</span>
            </p>
        </Show>
        <h3>"What Home Assistant gets"</h3>
        <div class="read" class:stale=move || now.with(Option::is_none)>
            {move || now.with(|s| {
                let none = BatteryState::default();
                values(s.as_ref().unwrap_or(&none)).map(|(label, value)| view! {
                    <span>{label}<b class="num">{if s.is_some() { value } else { "–".into() }}</b></span>
                }).collect_view()
            })}
        </div>
        {move || match now.get().filter(is_over) {
            Some(s) => view! { <p class="status warn">{icon("info")}<span>{over_note(&s)}</span></p> }.into_any(),
            None => view! {
                <p class="hint">"Current is sent up to "{MAX_CURRENT}" in either direction, the most this Bluetooth format can carry. Above that Home Assistant shows "{MAX_CURRENT}"; power is always exact."</p>
            }.into_any(),
        }}
        <p class="hint">"Sent over Bluetooth, no WiFi needed. Home Assistant needs Bluetooth itself, or a Bluetooth proxy, within about 10 m of the board. Further away, "<a href=Page::Mqtt.href()>"MQTT"</a>" reaches it over WiFi."</p>
        <Actions
            ctx=ctx
            on=true
            changed=Signal::derive(move || encrypt.get() != saved.get())
            save=save
        />
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(current_ma: i32) -> BatteryState {
        BatteryState {
            voltage_mv: 52_340,
            current_ma,
            soc_percent: 76,
            ..BatteryState::default()
        }
    }

    #[test]
    fn says_when_the_current_is_cut_off() {
        let current = |ma| {
            let s = pack(ma);
            let [_, _, (_, current), ..] = values(&s);
            (current, is_over(&s))
        };
        assert_eq!(current(-5_190), ("-5.19 A".into(), false));
        assert_eq!(current(32_767), ("32.77 A".into(), false));
        assert_eq!(current(32_768), ("32.7 A".into(), true));
        assert_eq!(current(-46_800), ("-32.7 A".into(), true));
        assert_eq!(current(i32::MIN), ("-32.7 A".into(), true));
        assert!(over_note(&pack(-46_800)).starts_with("The pack delivers 46.8 A"));
        assert!(over_note(&pack(60_000)).starts_with("The pack takes in 60.0 A"));
    }

    #[test]
    fn says_what_it_sends() {
        let mut s = BthomeStatus {
            on: true,
            encrypt: true,
            key: None,
            name: "BabelBMS 1A2B".try_into().unwrap(),
            state: BthomeState::Sending,
        };
        assert_eq!(
            describe(&s, true, false),
            (Tone::Good, "Sending as BabelBMS 1A2B, encrypted".into())
        );
        assert_eq!(describe(&s, true, true).0, Tone::Warn);
        s.encrypt = false;
        assert!(describe(&s, true, false).1.ends_with("not encrypted"));
        s.state = BthomeState::Waiting;
        assert!(describe(&s, false, false).1.starts_with("Waiting"));
    }
}
