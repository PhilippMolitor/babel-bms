//! The VESC motor controller on the CAN bus: pins, settings and bus state.

use bms_console::{CanBus, CanSettings, CanUpdate, Command};
use board_pins::{Feature, PinsUpdate};
use leptos::prelude::*;

use crate::number::NumberField;
use crate::setup::{Actions, Ctx, Info, Power, RESTARTS, Slots, pin_list};
use crate::state::Ui;
use crate::view::{Tone, icon};

pub(crate) fn bus_state(b: CanBus) -> (Tone, &'static str, &'static str) {
    match b {
        CanBus::Off => (Tone::Muted, "Off", "BMS data isn't sent on CAN."),
        CanBus::Waiting => (
            Tone::Busy,
            "Waiting",
            "Sending starts once the BMS delivers data.",
        ),
        CanBus::Ok => (Tone::Good, "Sending", "The bus acknowledges every frame."),
        CanBus::NoAck => (
            Tone::Warn,
            "No acknowledgement",
            "Nobody answers: check the wiring, the 120 Ω termination and the bitrate.",
        ),
        CanBus::BusOff => (
            Tone::Bad,
            "Bus off",
            "Too many bus errors, recovering: check the wiring and the bitrate.",
        ),
    }
}

pub(crate) fn can_info(ui: Ui) -> Info {
    let on = ui.can.get().filter(|c| c.settings.enabled);
    let Some((c, pins)) = on.zip(pin_list(ui, Feature::Can)) else {
        let needs = match ui.built_in(Feature::Can) {
            Some(_) => "The transceiver is on the board.",
            None => "Needs 2 pins.",
        };
        return Info::Off(format!(
            "Sends the battery data to your VESC over CAN. {needs}"
        ));
    };
    if c.id_conflict {
        return Info::On(
            Tone::Bad,
            format!("Node ID {} is taken ({pins})", c.settings.node_id),
        );
    }
    let (tone, title, _) = bus_state(c.bus);
    let heard = match c.vescs {
        0 => String::new(),
        1 => ", 1 VESC heard".into(),
        n => format!(", {n} VESCs heard"),
    };
    Info::On(tone, format!("{title}{heard} ({pins})"))
}

/// Sends `settings` and waits until the board has them, then gives CAN
/// its pins: with them the board restarts, and CAN starts.
async fn start(
    ctx: Ctx,
    update: CanUpdate,
    has: impl Fn(CanSettings) -> bool + 'static,
) -> Result<(), String> {
    let ui = ctx.ui;
    ui.change(Command::Can(update), move |ui| {
        ui.can.get_untracked().is_some_and(|c| has(c.settings))
    })
    .await?;
    ctx.save_pins().await
}

pub(crate) fn can_power(ctx: Ctx) -> Power {
    let ui = ctx.ui;
    // A transceiver on the board has its pins: nothing to choose first.
    let first = ctx.board.built_in(Feature::Can).is_none();
    Power {
        first: Signal::stored(first.then_some("Choose its pins")),
        on: Callback::new(move |()| {
            let update = CanUpdate {
                enabled: Some(true),
                ..CanUpdate::default()
            };
            ctx.flip(start(ctx, update, |s| s.enabled));
        }),
        off: Callback::new(move |()| ctx.flip(ui.change_pins(PinsUpdate::off(Feature::Can)))),
    }
}

#[component]
pub(crate) fn CanForm(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    let on = Signal::derive(move || can_info(ui).is_on());
    let draft = RwSignal::new(CanSettings {
        enabled: true,
        ..CanSettings::default()
    });
    // What the board has, once it says so and whenever that changes.
    let board = Memo::new(move |_| ui.can.get().map(|c| c.settings));
    Effect::new(move || {
        if let Some(s) = board.get() {
            draft.set(CanSettings { enabled: true, ..s });
        }
    });
    let (id_ok, rate_ok) = (RwSignal::new(true), RwSignal::new(true));
    let edit = move |f: &dyn Fn(&mut CanSettings)| draft.update(|d| f(d));
    let save = move |()| {
        let d = draft.get_untracked();
        let update = CanUpdate {
            enabled: Some(d.enabled),
            node_id: Some(d.node_id),
            kbps: Some(d.kbps),
            rate_hz: Some(d.rate_hz),
        };
        ctx.run(start(ctx, update, move |s| s == d));
    };
    let changed = move || ctx.pins_changed() || board.get().is_some_and(|s| s != draft.get());
    view! {
        {move || ui.can.get().filter(|_| on.get()).map(|c| {
            let (tone, _, detail) = bus_state(c.bus);
            view! {
                // The line under the tab's name has the state; this is what to do about it.
                {(c.bus != CanBus::Ok).then(|| view! {
                    <p class=format!("status {}", tone.class())>{icon("info")}<span>{detail}</span></p>
                })}
                {c.id_conflict.then(|| view! {
                    <p class="status bad">{icon("alert")}<span>"Another device on the bus uses node ID " {c.settings.node_id} ". Pick a different one."</span></p>
                })}
            }
        })}
        {ctx.board.built_in(Feature::Can).is_none().then(|| view! {
            <p class="hint">"Needs a CAN transceiver, such as an SN65HVD230, between the board and the VESC."</p>
        })}
        <Slots ctx=ctx />
        <h3>"Bus"</h3>
        <div class="fields">
            <label class="field">
                <span>"Bitrate"</span>
                <select on:change=move |ev| {
                    if let Ok(k) = event_target_value(&ev).parse::<u16>() {
                        edit(&|s| s.kbps = k);
                    }
                }>
                    {vesc_can::BITRATES_KBPS.iter().map(|&k| view! {
                        <option value=k.to_string() selected=move || draft.get().kbps == k>{format!("{k} kbit/s")}</option>
                    }).collect_view()}
                </select>
                <small>"VESC Tool default: 500"</small>
            </label>
            <NumberField
                label="Node ID"
                hint="Unique on the bus".to_string()
                min=0
                max=254
                value=Signal::derive(move || draft.get().node_id)
                set=move |id| edit(&|s| s.node_id = id)
                valid=id_ok
            />
            <NumberField
                label="Updates per second"
                hint=format!("1 to {}", CanSettings::MAX_RATE_HZ)
                min=1
                max=CanSettings::MAX_RATE_HZ
                value=Signal::derive(move || draft.get().rate_hz)
                set=move |hz| edit(&|s| s.rate_hz = hz)
                valid=rate_ok
            />
        </div>
        <Actions
            ctx=ctx
            on=on
            changed=Signal::derive(changed)
            ready=Signal::derive(move || ctx.pins_ready() && id_ok.get() && rate_ok.get())
            save=save
            note=Signal::derive(move || if ctx.pins_changed() || !on.get() { RESTARTS } else { "" })
        />
    }
}
