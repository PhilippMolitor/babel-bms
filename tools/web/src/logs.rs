//! The log page: the firmware's own log, and the raw messages the page and
//! the board exchange (for debugging), each in its own view.

use leptos::prelude::*;

use crate::state::Ui;
use crate::view::{fmt_uptime, icon, level_tone};

/// Firmware log lines the page keeps; older ones scroll away.
pub(crate) const MAX_LINES: usize = 500;

/// Messages the page keeps; older ones scroll away.
pub(crate) const MAX_MESSAGES: usize = 300;

/// The two views of the log page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Device,
    Messages,
}

/// The first word of a message, its kind (`DATA`, `STATUS`, `esptool:`),
/// and the rest, so the list can set the kind apart.
pub(crate) fn split_message(line: &str) -> (&str, &str) {
    match line.split_once(' ') {
        Some((head, rest)) => (head, rest),
        None => (line, ""),
    }
}

#[component]
pub(crate) fn LogPanel(ui: Ui) -> impl IntoView {
    let shown = RwSignal::new(View::Device);
    let device_count = move || ui.logs.with(Vec::len);
    let message_count = move || ui.log.with(Vec::len);
    let problems = move || {
        ui.logs
            .with(|l| l.iter().filter(|l| level_tone(l.level).is_some()).count())
    };
    let pick = move |v: View, label: &'static str, count: Signal<usize>| {
        view! {
            <button
                type="button"
                class="segment"
                aria-pressed=move || (shown.get() == v).to_string()
                on:click=move |_| shown.set(v)
            >
                {label}
                <span class="count num">{move || count.get()}</span>
            </button>
        }
    };
    let clear = move |_| match shown.get_untracked() {
        View::Device => ui.logs.set(Vec::new()),
        View::Messages => ui.log.set(Vec::new()),
    };
    let empty = move || match shown.get() {
        View::Device => ui.logs.with(Vec::is_empty),
        View::Messages => ui.log.with(Vec::is_empty),
    };

    view! {
        <section class="section stacked">
            <div class="section-body">
                <div class="logbar">
                    <div class="segmented" role="group" aria-label="Which log">
                        {pick(View::Device, "Device log", Signal::derive(device_count))}
                        {pick(View::Messages, "Messages", Signal::derive(message_count))}
                    </div>
                    <span class="muted-text logbar-note">
                        {move || (shown.get() == View::Device).then(|| match problems() {
                            0 => "No warnings".to_string(),
                            1 => "1 warning or error".to_string(),
                            n => format!("{n} warnings or errors"),
                        })}
                    </span>
                    <button class="btn quiet" on:click=clear disabled=empty>
                        {icon("x")}"Clear"
                    </button>
                </div>
                {move || if empty() {
                    view! {
                        <p class="logview logview-empty">{match shown.get() {
                            View::Device => "Nothing logged yet.",
                            View::Messages => "No messages yet.",
                        }}</p>
                    }.into_any()
                } else if shown.get() == View::Device {
                    view! {
                        // Reversed column: the view stays at the newest line
                        // unless scrolled up.
                        <div class="logview" role="log" aria-live="polite" aria-label="Device log">
                            <div>
                                {move || ui.logs.get().into_iter().map(|l| {
                                    let tone = level_tone(l.level);
                                    view! {
                                        <div class=format!("logline {}", tone.map(|t| t.class()).unwrap_or(""))>
                                            <span class="logline-time">{fmt_uptime(l.ms)}</span>
                                            <span class="logline-mark">{tone.map(|_| icon("alert"))}</span>
                                            <span class="logline-msg">{l.msg.to_string()}</span>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        </div>
                    }.into_any()
                } else {
                    view! {
                        <div class="logview" role="log" aria-label="Messages">
                            <div>
                                {move || ui.log.get().into_iter().map(|l| {
                                    let (head, rest) = split_message(&l);
                                    view! {
                                        <div class="logline">
                                            <span class="logline-kind">{head.to_string()}</span>
                                            <span class="logline-msg">{rest.to_string()}</span>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        </div>
                    }.into_any()
                }}
                <p class="hint">{move || match shown.get() {
                    View::Device => "What the board is doing, newest last. The board keeps its latest lines, so this starts with what happened before the page connected.",
                    View::Messages => "The raw lines the board sent this page, and the installer's output, newest last. Useful in a bug report.",
                }}</p>
            </div>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_a_message_into_kind_and_rest() {
        assert_eq!(
            split_message("STATUS state=connected kind=none"),
            ("STATUS", "state=connected kind=none")
        );
        assert_eq!(split_message("OK"), ("OK", ""));
        assert_eq!(split_message(""), ("", ""));
        assert_eq!(
            split_message("esptool: Chip is ESP32-S3"),
            ("esptool:", "Chip is ESP32-S3")
        );
    }
}
