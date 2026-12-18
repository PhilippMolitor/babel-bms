//! The VESC CAN panel: settings and bus state.

use bms_console::{CanBus, CanSettings, CanUpdate, Command};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::board::send;
use crate::state::{Conn, Ui};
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

/// How often the CAN panel asks the board for the bus state.
pub(crate) const CAN_POLL_MS: u32 = 2000;

#[component]
pub(crate) fn CanPanel(ui: Ui) -> impl IntoView {
    // The settings as edited here; `None` follows the board's.
    let draft = RwSignal::new(None::<CanSettings>);
    let saving = RwSignal::new(false);
    Effect::new(move || {
        if let Some(c) = ui.can.get() {
            if draft.get_untracked().is_none() || saving.get_untracked() {
                draft.set(Some(c.settings));
            }
            saving.set(false);
        }
    });
    // Keep the bus state fresh while this panel is shown.
    spawn_local(async move {
        loop {
            TimeoutFuture::new(CAN_POLL_MS).await;
            if !matches!(ui.conn.get_untracked(), Conn::Connected { .. }) {
                break;
            }
            send(Command::Can(CanUpdate::default()));
        }
    });

    let edit = move |f: &dyn Fn(&mut CanSettings)| {
        draft.update(|d| {
            if let Some(d) = d {
                f(d);
            }
        })
    };
    let changed = move || {
        draft
            .get()
            .zip(ui.can.get())
            .is_some_and(|(d, c)| d != c.settings)
    };
    let save = move |_| {
        if let Some(d) = draft.get_untracked() {
            saving.set(true);
            send(Command::Can(CanUpdate {
                enabled: Some(d.enabled),
                node_id: Some(d.node_id),
                kbps: Some(d.kbps),
                rate_hz: Some(d.rate_hz),
            }));
        }
    };
    let revert = move |_| draft.set(ui.can.get_untracked().map(|c| c.settings));

    view! {
        <section class="section">
            <div class="section-head">
                <h2>"VESC over CAN"</h2>
                <p>"The board joins the VESC's CAN bus as a VESC BMS, so the controller sees the pack and can limit current by it. Wire an SN65HVD230: CTX to GPIO4, CRX to GPIO5."</p>
            </div>
            <div class="section-body">
                {move || match (draft.get(), ui.can.get()) {
                    (Some(d), Some(c)) => {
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
                                <p class="status bad">{icon("alert")}"Another device on the bus uses node ID " {c.settings.node_id} ". Pick a different one."</p>
                            })}
                            <label class="check">
                                <input
                                    type="checkbox"
                                    class="switch"
                                    prop:checked=d.enabled
                                    on:change=move |ev| { let on = event_target_checked(&ev); edit(&|s| s.enabled = on) }
                                />
                                "Send BMS data on CAN"
                            </label>
                            <div class="fields">
                                <label class="field">
                                    <span>"Node ID"</span>
                                    <input
                                        type="number"
                                        class="num"
                                        min="0"
                                        max="254"
                                        prop:value=d.node_id.to_string()
                                        on:change=move |ev| {
                                            if let Ok(id) = event_target_value(&ev).parse::<u8>() {
                                                edit(&|s| s.node_id = id.min(254));
                                            }
                                        }
                                    />
                                    <small>"Unique on the bus"</small>
                                </label>
                                <label class="field">
                                    <span>"Bitrate"</span>
                                    <select
                                        prop:value=d.kbps.to_string()
                                        on:change=move |ev| {
                                            if let Ok(k) = event_target_value(&ev).parse::<u16>() {
                                                edit(&|s| s.kbps = k);
                                            }
                                        }
                                    >
                                        {vesc_can::BITRATES_KBPS.iter().map(|k| view! {
                                            <option value=k.to_string() selected=*k == d.kbps>{format!("{k} kbit/s")}</option>
                                        }).collect_view()}
                                    </select>
                                    <small>"VESC Tool default: 500"</small>
                                </label>
                                <label class="field">
                                    <span>"Updates per second"</span>
                                    <input
                                        type="number"
                                        class="num"
                                        min="1"
                                        max=CanSettings::MAX_RATE_HZ.to_string()
                                        prop:value=d.rate_hz.to_string()
                                        on:change=move |ev| {
                                            if let Ok(hz) = event_target_value(&ev).parse::<u8>() {
                                                edit(&|s| s.rate_hz = hz.clamp(1, CanSettings::MAX_RATE_HZ));
                                            }
                                        }
                                    />
                                    <small>{format!("1 to {}", CanSettings::MAX_RATE_HZ)}</small>
                                </label>
                            </div>
                            <div class="actions">
                                <button class="btn primary" on:click=save disabled=move || !changed() || saving.get()>
                                    {move || if saving.get() { "Saving…" } else { "Save" }}
                                </button>
                                <button class="btn quiet" on:click=revert disabled=move || !changed()>"Undo changes"</button>
                                {move || changed().then(|| view! { <span class="unsaved">"Unsaved changes"</span> })}
                            </div>
                        }.into_any()
                    }
                    _ => view! {
                        <div class="skeleton" aria-label="Reading the CAN settings">
                            <i style="width:60%"></i><i style="width:40%"></i><i style="width:100%;height:2.4rem"></i>
                        </div>
                    }.into_any(),
                }}
            </div>
        </section>
    }
}
