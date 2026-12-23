//! Switches and buttons on the board's pins that switch the BMS. What they
//! do, and when, is in `bms-switches`; here each gets its pin and wiring.

use board_pins::{Contact, Feature, Function, Kind, Pull, Wiring};
use leptos::prelude::*;

use bms_console::Status;
use bms_core::BatteryState;

use crate::setup::{Actions, Ctx, Info, RESTARTS, Slots, pin_list};
use crate::state::Ui;
use crate::view::{Tone, icon};

/// What a new one starts as. A wire that comes off a button does nothing; off
/// a switch it reads as "off".
pub(crate) const USUAL: Contact = Contact::new(Kind::Momentary, Pull::Up);

fn noun(f: Function) -> &'static str {
    match f {
        Function::Charge => "charging",
        Function::Discharge => "discharging",
        Function::Balancer => "balancing",
    }
}

/// Whether the connected BMS can't do `f`. Without a BMS nobody knows, and
/// the balancer switch shows only in its readings.
fn unsupported(f: Function, status: Option<&Status>, reading: Option<&BatteryState>) -> bool {
    let Some(s) = reading else {
        return false;
    };
    status.is_some_and(|s| !s.fets) || f.is_on(s).is_none()
}

fn lacks(ui: Ui, f: Function) -> bool {
    let live = ui.is_live();
    ui.status.with(|status| {
        ui.data
            .with(|d| unsupported(f, status.as_ref(), d.as_ref().filter(|_| live)))
    })
}

pub(crate) fn switch_info(ui: Ui, f: Function) -> Info {
    let feature = Feature::Switch(f);
    let wiring = ui.pins.get().and_then(|p| p.pins.get(feature));
    let kind = match wiring.map(|w| w.wiring()) {
        Some(Wiring::Contact(_, c)) => c.kind,
        _ => {
            let only = if f == Function::Balancer {
                " Works with a JK BMS."
            } else {
                ""
            };
            return Info::Off(format!(
                "Turns {} on and off with a switch or button.{only} Needs 1 pin.",
                noun(f)
            ));
        }
    };
    let part = match kind {
        Kind::Latching => "Switch",
        Kind::Momentary => "Button",
    };
    let part = format!("{part} ({})", pin_list(ui, feature).unwrap_or_default());
    if lacks(ui, f) {
        Info::On(Tone::Warn, format!("{part}, but this BMS can't do it"))
    } else {
        Info::On(Tone::Good, part)
    }
}

#[component]
pub(crate) fn SwitchForm(ctx: Ctx, function: Function) -> impl IntoView {
    let ui = ctx.ui;
    let on = Signal::derive(move || switch_info(ui, function).is_on());
    let contact = Memo::new(move |_| match ctx.draft.get().map(|d| d.wiring) {
        Some(Wiring::Contact(_, c)) => c,
        _ => USUAL,
    });
    let set = move |c: Contact| {
        ctx.draft.update(|d| {
            if let Some(d) = d {
                d.wiring = Wiring::Contact(function, c);
            }
        });
    };
    let choice = move |label: &'static str, c: Box<dyn Fn(Contact) -> Contact + Send + Sync>| {
        let chosen = StoredValue::new(c);
        let is = move || contact.get() == chosen.with_value(|f| f(contact.get()));
        view! {
            <button type="button" class="segment" aria-pressed=move || is().to_string()
                on:click=move |_| set(chosen.with_value(|f| f(contact.get_untracked())))>{label}</button>
        }
    };
    let kind = move |label, kind| choice(label, Box::new(move |c| Contact { kind, ..c }));
    let pull = move |label, pull| choice(label, Box::new(move |c| Contact { pull, ..c }));
    let save = move |()| ctx.run(ctx.save_pins());
    view! {
        {move || lacks(ui, function).then(|| view! {
            <div class="alert warn" role="status">
                {icon("alert")}
                <p>
                    <b>{format!("The connected BMS can't switch {} from here.", noun(function))}</b>
                    " You can still set this up, but it does nothing until you use a BMS that can."
                    {(function == Function::Balancer).then_some(" So far that is JK only.")}
                </p>
            </div>
        })}
        {(function == Function::Discharge).then(|| view! {
            <div class="alert warn">
                {icon("alert")}
                <p>
                    <b>"Turning discharging off cuts everything the pack powers."</b>
                    " If that includes this board, it can't turn discharging back on."
                </p>
            </div>
        })}
        <div class="fields contact">
            <div class="field">
                <span>"Part"</span>
                <div class="segmented" role="group" aria-label="Part">
                    {kind("Button", Kind::Momentary)}
                    {kind("Switch", Kind::Latching)}
                </div>
                <small>{move || match contact.get().kind {
                    Kind::Momentary => "Springs back (momentary)",
                    Kind::Latching => "Stays where you put it (latching)",
                }}</small>
            </div>
            <div class="field">
                <span>"Connects its pin to"</span>
                <div class="segmented" role="group" aria-label="Connects its pin to">
                    {pull("GND", Pull::Up)}
                    {pull("3V3", Pull::Down)}
                </div>
                <small>{move || match contact.get().pull {
                    Pull::Up => "The board pulls the pin up",
                    Pull::Down => "The board pulls the pin down",
                }}</small>
            </div>
        </div>
        <p class="hint">{move || how(function, contact.get().kind)}</p>
        <Slots ctx=ctx />
        <Actions
            ctx=ctx
            on=on
            ready=Signal::derive(move || ctx.pins_ready())
            save=save
            off=move |()| ctx.turn_off(Feature::Switch(function))
            note=RESTARTS
        />
    }
}

/// What the part will do.
fn how(f: Function, kind: Kind) -> String {
    let noun = noun(f);
    match (kind, f) {
        (Kind::Momentary, Function::Discharge) => {
            "Hold it for a second to turn discharging off. A short press turns it on again.".into()
        }
        (Kind::Momentary, _) => format!("Each press turns {noun} off or on."),
        (Kind::Latching, _) => {
            let slow = if f == Function::Discharge {
                " Off takes a second."
            } else {
                ""
            };
            format!(
                "Closed turns {noun} on, open or a loose wire turns it off.{slow} \
                 Only moving the switch counts, not where it stands when the board starts or the BMS reconnects."
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use bms_console::LinkState;

    use super::*;

    #[test]
    fn warns_only_about_what_the_connected_bms_lacks() {
        let status = Status {
            state: LinkState::Connected,
            paired: None,
            pin: false,
            fets: true,
        };
        let jbd = BatteryState::default();
        let jk = BatteryState {
            balancer_enabled: Some(false),
            ..BatteryState::default()
        };
        let lacks = |status, reading| {
            Function::ALL
                .into_iter()
                .filter(|f| unsupported(*f, Some(status), reading))
                .collect::<Vec<_>>()
        };
        assert_eq!(lacks(&status, Some(&jbd)), [Function::Balancer]);
        assert_eq!(lacks(&status, Some(&jk)), []);
        assert_eq!(lacks(&status, None), []);
        let none = Status {
            fets: false,
            ..status
        };
        assert_eq!(lacks(&none, Some(&jk)), Function::ALL);
    }
}
