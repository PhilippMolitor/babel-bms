//! The BMS link panel: Bluetooth or a wired UART, and the UART protocol.

use bms_console::{Command, LinkSettings, LinkUpdate, UartProtocol};
use leptos::prelude::*;

use crate::board::send;
use crate::state::Ui;
use crate::view::icon;

pub(crate) fn protocol_label(p: UartProtocol) -> &'static str {
    match p {
        UartProtocol::Jbd => "JBD / Xiaoxiang",
        UartProtocol::DalyA5 => "Daly (UART protocol)",
    }
}

#[component]
pub(crate) fn LinkPanel(ui: Ui) -> impl IntoView {
    // The settings as edited here; `None` follows the board's.
    let draft = RwSignal::new(None::<LinkSettings>);
    let saving = RwSignal::new(false);
    Effect::new(move || {
        if let Some(l) = ui.link.get() {
            if draft.get_untracked().is_none() || saving.get_untracked() {
                draft.set(Some(l));
            }
            saving.set(false);
        }
    });
    let edit = move |f: &dyn Fn(&mut LinkSettings)| {
        draft.update(|d| {
            if let Some(d) = d {
                f(d);
            }
        })
    };
    let changed = move || draft.get().zip(ui.link.get()).is_some_and(|(d, l)| d != l);
    let save = move |_| {
        if let Some(d) = draft.get_untracked() {
            saving.set(true);
            ui.data.set(None);
            send(Command::Link(LinkUpdate {
                wired: Some(d.wired),
                protocol: Some(d.protocol),
            }));
        }
    };
    let revert = move |_| draft.set(ui.link.get_untracked());

    view! {
        <section class="section">
            <div class="section-head">
                <h2>"Connection to the BMS"</h2>
                <p>"Bluetooth works with every supported BMS and needs no wires. A wired UART link reads JBD and older Daly boards without their Bluetooth module."</p>
            </div>
            <div class="section-body">
                {move || match draft.get() {
                    Some(d) => view! {
                        <div class="fields">
                            <label class="field">
                                <span>"Link"</span>
                                <select
                                    prop:value=if d.wired { "uart" } else { "ble" }
                                    on:change=move |ev| {
                                        let wired = event_target_value(&ev) == "uart";
                                        edit(&|s| s.wired = wired);
                                    }
                                >
                                    <option value="ble" selected=!d.wired>"Bluetooth"</option>
                                    <option value="uart" selected=d.wired>"Wired UART"</option>
                                </select>
                            </label>
                            <label class="field">
                                <span>"UART protocol"</span>
                                <select
                                    disabled=!d.wired
                                    prop:value=d.protocol.as_str()
                                    on:change=move |ev| {
                                        if let Some(p) = UartProtocol::parse(&event_target_value(&ev)) {
                                            edit(&|s| s.protocol = p);
                                        }
                                    }
                                >
                                    {UartProtocol::ALL.iter().map(|p| view! {
                                        <option value=p.as_str() selected=*p == d.protocol>{protocol_label(*p)}</option>
                                    }).collect_view()}
                                </select>
                                <small>"9600 baud"</small>
                            </label>
                        </div>
                        {d.wired.then(|| view! {
                            <div class="alert warn">
                                {icon("alert")}
                                <p>
                                    <b>"Use a digital isolator."</b>
                                    " The BMS's UART ground is the pack's B−. If this computer or the VESC runs from the same pack, a direct wire bridges the BMS's protection switches. "
                                    "Wire board GPIO6 (TX) and GPIO7 (RX) through an isolator such as an ADuM1201, powered on the BMS side from the BMS port or an isolated DC-DC converter."
                                </p>
                            </div>
                        })}
                        <div class="actions">
                            <button class="btn primary" on:click=save disabled=move || !changed() || saving.get()>
                                {move || if saving.get() { "Saving…" } else { "Save" }}
                            </button>
                            <button class="btn quiet" on:click=revert disabled=move || !changed()>"Undo changes"</button>
                            {move || changed().then(|| view! { <span class="unsaved">"Unsaved changes"</span> })}
                        </div>
                    }.into_any(),
                    None => view! {
                        <div class="skeleton" aria-label="Reading the link settings">
                            <i style="width:60%"></i><i style="width:100%;height:2.4rem"></i>
                        </div>
                    }.into_any(),
                }}
            </div>
        </section>
    }
}
