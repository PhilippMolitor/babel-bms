//! The VESC motor controller on the CAN bus: pins, settings and bus state.

use bms_console::{CanBus, CanSettings, CanUpdate, Command};
use board_pins::Feature;
use leptos::prelude::*;

use crate::setup::{Actions, Ctx, Info, RESTARTS, Slots, pin_list};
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
        return Info::Off("Acts as a VESC BMS on the CAN bus. 2 pins.".into());
    };
    if c.id_conflict {
        return Info::On(
            Tone::Bad,
            format!("Node ID {} is taken · {pins}", c.settings.node_id),
        );
    }
    let (tone, title, _) = bus_state(c.bus);
    Info::On(tone, format!("{title} · {pins}"))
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
    let edit = move |f: &dyn Fn(&mut CanSettings)| draft.update(|d| f(d));
    let save = move |()| {
        let d = draft.get_untracked();
        ctx.run(async move {
            // Pins last: with them the board restarts, and CAN starts.
            let cmd = Command::Can(CanUpdate {
                enabled: Some(d.enabled),
                node_id: Some(d.node_id),
                kbps: Some(d.kbps),
                rate_hz: Some(d.rate_hz),
            });
            ui.change(cmd, move |ui| {
                ui.can.get_untracked().is_some_and(|c| c.settings == d)
            })
            .await?;
            ctx.save_pins().await
        });
    };
    view! {
        {move || ui.can.get().filter(|_| on.get()).map(|c| {
            let (tone, title, detail) = bus_state(c.bus);
            view! {
                <div class="row">
                    <span class="row-label">"Bus"</span>
                    <span class="row-value">
                        <span class=format!("state {}", tone.class())><i class="dot"></i>{title}</span>
                        <span class="muted-text">" " {detail}</span>
                        {(c.vescs > 0).then(|| view! {
                            <span class="muted-text">{format!(" {} VESC{} heard.", c.vescs, if c.vescs == 1 { "" } else { "s" })}</span>
                        })}
                    </span>
                </div>
                {c.id_conflict.then(|| view! {
                    <p class="status bad">{icon("alert")}<span>"Another device on the bus uses node ID " {c.settings.node_id} ". Pick a different one."</span></p>
                })}
            }
        })}
        <p class="hint">"Needs a CAN transceiver, such as an SN65HVD230, between the board and the VESC."</p>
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
            <label class="field">
                <span>"Node ID"</span>
                <input
                    type="number"
                    class="num"
                    min="0"
                    max="254"
                    prop:value=move || draft.get().node_id.to_string()
                    on:change=move |ev| {
                        if let Ok(id) = event_target_value(&ev).parse::<u8>() {
                            edit(&|s| s.node_id = id.min(254));
                        }
                    }
                />
                <small>"Unique on the bus"</small>
            </label>
            <label class="field">
                <span>"Updates per second"</span>
                <input
                    type="number"
                    class="num"
                    min="1"
                    max=CanSettings::MAX_RATE_HZ.to_string()
                    prop:value=move || draft.get().rate_hz.to_string()
                    on:change=move |ev| {
                        if let Ok(hz) = event_target_value(&ev).parse::<u8>() {
                            edit(&|s| s.rate_hz = hz.clamp(1, CanSettings::MAX_RATE_HZ));
                        }
                    }
                />
                <small>{format!("1 to {}", CanSettings::MAX_RATE_HZ)}</small>
            </label>
        </div>
        <Actions
            ctx=ctx
            on=on
            ready=Signal::derive(move || ctx.pins_ready())
            save=save
            off=move |()| ctx.turn_off(Feature::Can)
            note=Signal::derive(move || if ctx.pins_changed() || !on.get() { RESTARTS } else { "" })
        />
    }
}
