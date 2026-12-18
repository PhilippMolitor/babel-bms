//! The device log panel: what the firmware logs, over USB or WiFi.

use leptos::prelude::*;

use crate::state::Ui;
use crate::view::{fmt_uptime, icon, level_tone};

/// Lines the page keeps; older ones scroll away.
pub(crate) const MAX_LINES: usize = 500;

#[component]
pub(crate) fn DeviceLog(ui: Ui) -> impl IntoView {
    let clear = move |_| ui.logs.set(Vec::new());
    let problems = move || {
        ui.logs
            .with(|l| l.iter().filter(|l| level_tone(l.level).is_some()).count())
    };
    view! {
        <section class="section">
            <div class="section-head">
                <h2>"Device log"</h2>
                <p>"What the board is doing, newest last. The board keeps its latest lines, so this starts with what happened before the page connected."</p>
            </div>
            <div class="section-body">
                {move || if ui.logs.with(Vec::is_empty) {
                    view! { <p class="muted-text">"Nothing logged yet."</p> }.into_any()
                } else {
                    view! {
                        // Reversed column: the view stays at the newest line
                        // unless scrolled up.
                        <div class="devlog" role="log" aria-live="polite">
                            <div>
                                {move || ui.logs.get().into_iter().map(|l| {
                                    let tone = level_tone(l.level);
                                    view! {
                                        <div class=format!("devlog-line {}", tone.map(|t| t.class()).unwrap_or(""))>
                                            <span class="devlog-time">{fmt_uptime(l.ms)}</span>
                                            {tone.map(|_| icon("alert"))}
                                            <span class="devlog-msg">{l.msg.to_string()}</span>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        </div>
                    }.into_any()
                }}
                <div class="toolbar">
                    <span class="muted-text">
                        {move || match problems() {
                            0 => "No warnings.".to_string(),
                            1 => "1 warning or error.".to_string(),
                            n => format!("{n} warnings or errors."),
                        }}
                    </span>
                    <button class="btn quiet" on:click=clear disabled=move || ui.logs.with(Vec::is_empty)>
                        {icon("x")}"Clear"
                    </button>
                </div>
            </div>
        </section>
    }
}
