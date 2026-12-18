//! Live data: pack figures and the cell chart.

use bms_console::{DisplayAddr, LinkState};
use leptos::prelude::*;

use crate::fets::{self, Request};
use crate::link::protocol_label;
use crate::state::Ui;
use crate::view::{
    cell_axis, fmt_milli, fmt_minutes, icon, kind_label, soc_tone, spread_tone, state_label,
    state_tone, time_left,
};

/// Every cell in one chart: a column per cell, up or down from the pack's
/// mean, with the lowest and highest labelled. Hover shows each cell's
/// voltage; the table below the chart lists them all.
pub(crate) fn cell_chart(cells: &[u16]) -> impl IntoView + use<> {
    let Some((mean, half)) = cell_axis(cells) else {
        return ().into_any();
    };
    let lo = cells.iter().copied().min().unwrap_or_default();
    let hi = cells.iter().copied().max().unwrap_or_default();
    let delta = hi - lo;
    let lo_at = cells.iter().position(|&c| c == lo).unwrap_or_default();
    let hi_at = cells.iter().position(|&c| c == hi).unwrap_or_default();
    // Share of the plot's half-height a deviation covers, clamped to the plot.
    let pct = |mv: u16| ((f64::from(mv) - mean) / f64::from(half) * 50.0).clamp(-50.0, 50.0);
    let ticks = [
        i32::from(half),
        i32::from(half) / 2,
        0,
        -i32::from(half) / 2,
        -i32::from(half),
    ];
    let tone = spread_tone(delta);
    view! {
        <div class="cells">
            <div class="cells-head">
                <h3>"Cells"</h3>
                <p class="cells-summary">
                    <span>{cells.len()} " in series"</span>
                    <span>"mean " <b class="num">{format!("{:.3} V", mean / 1000.0)}</b></span>
                    <span>"spread " <b class=format!("num spread {}", tone.class())>{format!("{delta} mV")}</b></span>
                </p>
            </div>
            <div class="chart" role="img"
                aria-label=format!("{} cells from {:.3} V to {:.3} V, spread {delta} mV", cells.len(), f64::from(lo) / 1000.0, f64::from(hi) / 1000.0)>
                <div class="chart-axis" aria-hidden="true">
                    {ticks.iter().map(|t| view! {
                        <span style=format!("top:{}%", 50.0 - f64::from(*t) / f64::from(half) * 50.0)>
                            {if *t == 0 { "mean".to_string() } else if *t == i32::from(half) { format!("{t:+} mV") } else { format!("{t:+}") }}
                        </span>
                    }).collect_view()}
                </div>
                <div class="chart-plot">
                    {ticks.iter().map(|t| view! {
                        <i class="grid" class:zero=*t == 0 style=format!("top:{}%", 50.0 - f64::from(*t) / f64::from(half) * 50.0)></i>
                    }).collect_view()}
                    <div class="cols" style=format!("--n:{}", cells.len())>
                        {cells.iter().enumerate().map(|(i, &mv)| {
                            let p = pct(mv);
                            let (top, height) = if p >= 0.0 { (50.0 - p, p) } else { (50.0, -p) };
                            let label = (i == lo_at || i == hi_at) && delta > 0;
                            view! {
                                <div class="col" tabindex="0" title=format!("Cell {}: {:.3} V ({:+.0} mV)", i + 1, f64::from(mv) / 1000.0, f64::from(mv) - mean)>
                                    <i class="bar" class:down=p < 0.0 style=format!("top:{top:.2}%;height:max({height:.2}%, 1px)")></i>
                                    {label.then(|| view! {
                                        <span class="bar-label" class:below=p < 0.0
                                            style={if p >= 0.0 { format!("bottom:{:.2}%", 50.0 + p) } else { format!("top:{:.2}%", 50.0 - p) }}>
                                            {format!("{:.3}", f64::from(mv) / 1000.0)}
                                        </span>
                                    })}
                                </div>
                            }
                        }).collect_view()}
                    </div>
                </div>
                <div class="chart-x" class:dense={cells.len() > 12} aria-hidden="true" style=format!("--n:{}", cells.len())>
                    {(1..=cells.len()).map(|i| view! { <span>{i}</span> }).collect_view()}
                </div>
            </div>
            <details class="cells-table">
                <summary>"Show as a table"</summary>
                <table class="table compact">
                    <thead><tr><th>"Cell"</th><th>"Voltage"</th><th>"From mean"</th></tr></thead>
                    <tbody>
                        {cells.iter().enumerate().map(|(i, &mv)| view! {
                            <tr>
                                <td class="num">{i + 1}</td>
                                <td class="num">{format!("{:.3} V", f64::from(mv) / 1000.0)}</td>
                                <td class="num">{format!("{:+.0} mV", f64::from(mv) - mean)}</td>
                            </tr>
                        }).collect_view()}
                    </tbody>
                </table>
            </details>
        </div>
    }
    .into_any()
}

#[component]
pub(crate) fn LiveData(ui: Ui) -> impl IntoView {
    let fet_req = RwSignal::new(Request::None);
    fets::track(ui, fet_req);
    let fets_ok = move || ui.status.get().is_some_and(|s| s.fets);
    let link = move || ui.status.get().map(|s| s.state);
    let wired = move || ui.link.get().filter(|l| l.wired);
    // The Bluetooth pairing stays saved while the wired link is in use.
    let paired = move || {
        ui.status
            .get()
            .and_then(|s| s.paired)
            .filter(|_| wired().is_none())
    };
    view! {
        <section class="panel">
            <div class="panel-head">
                <h2>"Battery"</h2>
                {move || link().map(|s| view! {
                    <span class="conn">
                        <i class=format!("dot {}", state_tone(s).class())></i>
                        {state_label(s)}
                        {paired().map(|(kind, addr)| view! {
                            <span class="conn-sub">{kind_label(kind)} " " <span class="num">{DisplayAddr(addr).to_string()}</span></span>
                        })}
                        {wired().map(|l| view! {
                            <span class="conn-sub">{protocol_label(l.protocol)} " over UART"</span>
                        })}
                    </span>
                })}
            </div>
            {move || match ui.data.get() {
                None => match link() {
                    Some(LinkState::Idle) => view! {
                        <p class="empty">"No BMS paired. Scan below and pick yours; its live data then shows here."</p>
                    }.into_any(),
                    Some(LinkState::Locked) => view! {
                        <p class="empty">"The BMS is password protected. Pair it again below with its PIN."</p>
                    }.into_any(),
                    _ => view! {
                        <div class="skeleton" aria-label="Waiting for the BMS">
                            <i style="width:9rem;height:3.5rem"></i>
                            <i style="width:100%;height:6px"></i>
                            <i style="width:70%"></i>
                            <i style="width:100%;height:9rem"></i>
                        </div>
                    }.into_any(),
                },
                Some(s) => {
                    let watts = s.voltage_mv as f64 * s.current_ma as f64 / 1e6;
                    let state = if s.is_charging() {
                        "Charging"
                    } else if s.is_discharging() {
                        "Discharging"
                    } else {
                        "Idle"
                    };
                    let left = time_left(&s).map(|(to_full, m)| {
                        format!("{} {}", fmt_minutes(m), if to_full { "to full" } else { "left" })
                    });
                    let temps = s.temperatures.iter().map(|t| format!("{:.1}", t.0 as f64 / 10.0)).collect::<Vec<_>>();
                    view! {
                        <div class="charge">
                            <div class="charge-figure">
                                <b>{s.soc_percent}<small>"%"</small></b>
                                <span>{state}{left.map(|l| format!(", {l}"))}</span>
                            </div>
                            <div class=format!("meter {}", soc_tone(s.soc_percent).class())
                                role="meter" aria-valuemin="0" aria-valuemax="100" aria-valuenow=s.soc_percent>
                                <i style=format!("width:{}%", s.soc_percent.min(100))></i>
                            </div>
                        </div>
                        <dl class="readings">
                            <div><dt>"Voltage"</dt><dd class="num">{fmt_milli(s.voltage_mv as i64, "V")}</dd></div>
                            <div><dt>"Current"</dt><dd class="num">{fmt_milli(s.current_ma as i64, "A")}</dd></div>
                            <div><dt>"Power"</dt><dd class="num">{format!("{:.0} W", watts.abs())}</dd></div>
                            <div><dt>"Capacity"</dt><dd class="num">{format!("{:.1} of {:.1} Ah", s.remaining_mah as f64 / 1000.0, s.full_charge_mah as f64 / 1000.0)}</dd></div>
                            <div><dt>"Temperature"</dt><dd class="num">{if temps.is_empty() { "–".to_string() } else { format!("{}\u{a0}°C", temps.join(" · ")) }}</dd></div>
                            <div><dt>"Cycles"</dt><dd class="num">{s.cycle_count}</dd></div>
                        </dl>
                        {fets_ok().then(|| fets::controls(&s, fet_req))}
                        <p class="switches">
                            {(!fets_ok()).then(|| view! {
                                <span class={if s.charge_fet_on { "good" } else { "bad" }}>
                                    {icon(if s.charge_fet_on { "check" } else { "x" })}
                                    {if s.charge_fet_on { "Charging allowed" } else { "Charging blocked" }}
                                </span>
                                <span class={if s.discharge_fet_on { "good" } else { "bad" }}>
                                    {icon(if s.discharge_fet_on { "check" } else { "x" })}
                                    {if s.discharge_fet_on { "Discharging allowed" } else { "Discharging blocked" }}
                                </span>
                            })}
                            {s.faults.any().then(|| view! { <span class="bad">{icon("alert")}"Protection active"</span> })}
                        </p>
                        {cell_chart(&s.cell_mv)}
                    }.into_any()
                }
            }}
        </section>
    }
}
