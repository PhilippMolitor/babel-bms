//! The Bluetooth panel: scan, pick a BMS, enter its PIN, pair.

use bms_console::{Command, DisplayAddr};
use leptos::prelude::*;

use crate::board::send;
use crate::state::{Device, PairUi, Ui};
use crate::view::{icon, kind_label, signal_bars};

#[component]
pub(crate) fn Pairing(ui: Ui) -> impl IntoView {
    let pin = RwSignal::new(String::new());
    let scan = move |_| {
        ui.devices.set(Vec::new());
        ui.scanning.set(true);
        ui.pair.set(PairUi::None);
        send(Command::Scan { secs: 8 });
    };
    let forget = move |_| {
        ui.pair.set(PairUi::None);
        ui.data.set(None);
        send(Command::Forget);
    };
    let pair_with = move |d: Device| {
        let p = pin.get_untracked().trim().to_string();
        let pin = if p.is_empty() || !d.kind.uses_pin() {
            None
        } else {
            match bms_ble::Pin::try_from(p.as_str()) {
                Ok(p) => Some(p),
                Err(_) => {
                    ui.pair.set(PairUi::Failed(
                        "The PIN can be at most 16 characters.".into(),
                    ));
                    return;
                }
            }
        };
        ui.pair.set(PairUi::Busy(format!(
            "Connecting to {} and checking that it answers. This can take up to 45 seconds.",
            if d.name.is_empty() {
                DisplayAddr(d.addr).to_string()
            } else {
                d.name.clone()
            }
        )));
        ui.data.set(None);
        send(Command::Pair {
            kind: d.kind,
            addr: d.addr,
            pin,
        });
    };
    let paired = move || ui.status.get().and_then(|s| s.paired);

    view! {
        <section class="section">
            <div class="section-head">
                <h2>"Bluetooth pairing"</h2>
                <p>"The board reads one BMS. Close the BMS phone app first: a BMS takes one Bluetooth connection at a time. Once paired, the app reaches the BMS through the board (below)."</p>
            </div>
            <div class="section-body">
                <div class="row">
                    <span class="row-label">"Paired with"</span>
                    {move || match paired() {
                        Some((kind, addr)) => view! {
                            <span class="row-value">
                                {kind_label(kind)} " " <span class="num">{DisplayAddr(addr).to_string()}</span>
                                {ui.status.get().is_some_and(|s| s.pin).then_some(", PIN saved")}
                            </span>
                            <button class="btn quiet" on:click=forget>"Forget"</button>
                        }.into_any(),
                        None => view! { <span class="row-value muted-text">"Nothing yet"</span> }.into_any(),
                    }}
                </div>

                <div class="toolbar">
                    <button class="btn" on:click=scan disabled=move || ui.scanning.get()>
                        {move || if ui.scanning.get() {
                            view! { <span class="spinner"></span>"Scanning…" }.into_any()
                        } else {
                            view! { {icon("search")}"Scan for BMSes" }.into_any()
                        }}
                    </button>
                    <label class="field inline">
                        <span>"JBD PIN"</span>
                        <input
                            class="pin num"
                            maxlength="16"
                            autocomplete="off"
                            placeholder="factory PINs"
                            prop:value=move || pin.get()
                            on:input=move |ev| pin.set(event_target_value(&ev))
                        />
                    </label>
                </div>
                <p class="hint">"Leave the PIN empty and the board tries 123456, 123123 and 000000. JK, Daly and ANT need none."</p>

                {move || {
                    let list = ui.devices.get();
                    (!list.is_empty()).then(|| view! {
                        <table class="table">
                            <thead><tr><th>"Name"</th><th>"Type"</th><th>"Signal"</th><th class="hide-sm">"Address"</th><th></th></tr></thead>
                            <tbody>
                                {list.into_iter().map(|d| {
                                    let is_paired = paired().map(|(_, a)| a) == Some(d.addr);
                                    let bars = signal_bars(d.rssi);
                                    let dev = d.clone();
                                    view! {
                                        <tr class:current=is_paired>
                                            <td>{if d.name.is_empty() { "Unnamed".to_string() } else { d.name.clone() }}</td>
                                            <td>{kind_label(d.kind)}</td>
                                            <td>
                                                <span class="bars" aria-hidden="true">
                                                    {(1..=4).map(|i| view! { <i class:on=i <= bars></i> }).collect_view()}
                                                </span>
                                                <span class="num muted-text">{format!(" {} dBm", d.rssi)}</span>
                                            </td>
                                            <td class="num hide-sm">{DisplayAddr(d.addr).to_string()}</td>
                                            <td class="cell-action">
                                                <button
                                                    class="btn"
                                                    disabled=move || matches!(ui.pair.get(), PairUi::Busy(_))
                                                    on:click=move |_| pair_with(dev.clone())
                                                >{if is_paired { "Pair again" } else { "Pair" }}</button>
                                            </td>
                                        </tr>
                                    }
                                }).collect_view()}
                            </tbody>
                        </table>
                    })
                }}
                {move || (!ui.scanning.get() && ui.devices.get().is_empty() && ui.log.get().iter().any(|l| l.starts_with("SCAN count=0"))).then(|| view! {
                    <p class="status warn">{icon("info")}"No supported BMS found. Is it awake (some sleep until current flows) and in range?"</p>
                })}
                {move || match ui.pair.get() {
                    PairUi::None => ().into_any(),
                    PairUi::Busy(m) => view! { <p class="status busy"><span class="spinner"></span>{m}</p> }.into_any(),
                    PairUi::Done(m) => view! { <p class="status good">{icon("check")}{m}</p> }.into_any(),
                    PairUi::Failed(m) => view! { <p class="status bad">{icon("alert")}{m}</p> }.into_any(),
                }}
            </div>
        </section>
    }
}
