//! The computer panel: whether the computer sees the pack as a battery, and
//! when it is told it runs on it.

use bms_console::{Command, HidSettings, HidUpdate, OnBattery};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::board::send;
use crate::state::{Conn, Ui};
use crate::view::{Tone, icon};

/// The systems the advice below tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Os {
    Windows,
    Mac,
    Linux,
}

impl Os {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Os::Windows => "Windows",
            Os::Mac => "macOS",
            Os::Linux => "Linux",
        }
    }

    /// The mode that fits this system best: Windows makes the pack a system
    /// battery, macOS and Linux a UPS whose "on battery" means a power cut.
    pub(crate) fn recommended(self) -> OnBattery {
        match self {
            Os::Windows => OnBattery::Always,
            Os::Mac | Os::Linux => OnBattery::WhenLow,
        }
    }
}

/// The system this browser runs on, from its user agent. Phones and
/// tablets get `None`: they aren't the computer the board is plugged into.
pub(crate) fn os_from_user_agent(ua: &str) -> Option<Os> {
    if ua.contains("Android") || ua.contains("iPhone") || ua.contains("iPad") || ua.contains("CrOS")
    {
        None
    } else if ua.contains("Windows") {
        Some(Os::Windows)
    } else if ua.contains("Macintosh") || ua.contains("Mac OS X") {
        Some(Os::Mac)
    } else if ua.contains("Linux") {
        Some(Os::Linux)
    } else {
        None
    }
}

/// The computer the board is plugged into, as far as the page can tell:
/// only over USB, where the browser runs on that computer.
fn this_computer(onboard: bool) -> Option<Os> {
    if onboard {
        return None;
    }
    let ua = window().navigator().user_agent().ok()?;
    os_from_user_agent(&ua)
}

fn mode_title(m: OnBattery) -> &'static str {
    match m {
        OnBattery::WhenLow => "Only when low",
        OnBattery::Always => "Whenever the pack discharges",
        OnBattery::Never => "Never",
    }
}

fn mode_detail(m: OnBattery) -> &'static str {
    match m {
        OnBattery::WhenLow => {
            "The computer sees external power and the charge level until the pack reaches the warning level, then battery power, so it still warns and shuts down in time. No \u{201c}running on UPS power\u{201d} alert when you plug in."
        }
        OnBattery::Always => {
            "Like a laptop battery, with time remaining. Best on Windows. macOS and Linux treat it as a power cut and alert right away."
        }
        OnBattery::Never => {
            "Shows the charge only. The computer never warns or shuts down because of the pack."
        }
    }
}

/// What the board does right now, for the status row.
pub(crate) fn shown_state(active: bool, enabled: bool) -> (Tone, &'static str, &'static str) {
    match (active, enabled) {
        (true, true) => (
            Tone::Good,
            "Shown",
            "The computer sees the pack as a battery.",
        ),
        (false, false) => (Tone::Muted, "Off", "The computer sees no battery."),
        (_, _) => (
            Tone::Warn,
            "Restart pending",
            "Takes effect when the board restarts.",
        ),
    }
}

/// The levels, kept valid while one of them is edited: the shutdown level
/// stays below the warning level.
pub(crate) fn set_warning(s: &mut HidSettings, v: u8) {
    s.warning_percent = v.clamp(2, HidSettings::MAX_WARNING);
    if s.shutdown_percent >= s.warning_percent {
        s.shutdown_percent = s.warning_percent - 1;
    }
}

pub(crate) fn set_shutdown(s: &mut HidSettings, v: u8) {
    s.shutdown_percent = v.clamp(1, HidSettings::MAX_WARNING - 1);
    if s.warning_percent <= s.shutdown_percent {
        s.warning_percent = s.shutdown_percent + 1;
    }
}

#[component]
pub(crate) fn ComputerPanel(ui: Ui) -> impl IntoView {
    // The settings as edited here; `None` follows the board's.
    let draft = RwSignal::new(None::<HidSettings>);
    let saving = RwSignal::new(false);
    let restarting = ui.restarting;
    Effect::new(move || {
        if let Some(h) = ui.hid.get() {
            if draft.get_untracked().is_none() || saving.get_untracked() {
                draft.set(Some(h.settings));
            }
            saving.set(false);
        }
    });
    let os = Memo::new(move |_| this_computer(ui.onboard.get()));

    let edit = move |f: &dyn Fn(&mut HidSettings)| {
        draft.update(|d| {
            if let Some(d) = d {
                f(d);
            }
        })
    };
    let changed = move || {
        draft
            .get()
            .zip(ui.hid.get())
            .is_some_and(|(d, h)| d != h.settings)
    };
    // Switching the battery on or off restarts the board.
    let needs_restart = move || {
        draft
            .get()
            .zip(ui.hid.get())
            .is_some_and(|(d, h)| d.enabled != h.active)
    };
    let save = move |_| {
        let Some(d) = draft.get_untracked() else {
            return;
        };
        let restart = needs_restart();
        saving.set(true);
        send(Command::Hid(HidUpdate {
            enabled: Some(d.enabled),
            on_battery: Some(d.on_battery),
            warning_percent: Some(d.warning_percent),
            shutdown_percent: Some(d.shutdown_percent),
        }));
        if restart {
            restarting.set(true);
            spawn_local(async move {
                // The board answers, restarts, and comes back on USB (or,
                // on the hotspot, on its WiFi).
                TimeoutFuture::new(2500).await;
                for _ in 0..20 {
                    let connected = matches!(ui.conn.get_untracked(), Conn::Connected { .. });
                    let applied = ui
                        .hid
                        .get_untracked()
                        .is_some_and(|h| h.active == h.settings.enabled);
                    if connected && applied {
                        break;
                    }
                    if !connected {
                        let _ = ui.connect(true).await;
                    }
                    TimeoutFuture::new(1500).await;
                }
                restarting.set(false);
            });
        }
    };
    let revert = move |_| draft.set(ui.hid.get_untracked().map(|h| h.settings));

    view! {
        <section class="section">
            <div class="section-head">
                <h2>"Battery on the computer"</h2>
                <p>"Over USB the board shows the pack to the computer it is plugged into: as a system battery on Windows, as a UPS on macOS and Linux. The computer then shows the charge and can warn and shut down before the pack runs flat. "
                    <a class="small-link" href="https://github.com/PhilippMolitor/babel-bms#the-battery-on-your-computer" target="_blank" rel="noopener">"Linux needs a one-time setup"</a></p>
            </div>
            <div class="section-body">
                {move || match (draft.get(), ui.hid.get()) {
                    (Some(d), Some(h)) => {
                        let (tone, title, detail) = shown_state(h.active, h.settings.enabled);
                        let never = d.on_battery == OnBattery::Never;
                        view! {
                            <div class="row">
                                <span class="row-label">"Battery"</span>
                                <span class="row-value">
                                    <span class=format!("state {}", tone.class())><i class="dot"></i>{title}</span>
                                    <span class="muted-text">" " {detail}</span>
                                </span>
                            </div>
                            <label class="check">
                                <input
                                    type="checkbox"
                                    class="switch"
                                    prop:checked=d.enabled
                                    on:change=move |ev| { let on = event_target_checked(&ev); edit(&|s| s.enabled = on) }
                                />
                                "Show the pack as a battery"
                            </label>
                            <div hidden=!d.enabled>
                                <fieldset class="choices">
                                    <legend>"Tell the computer it runs on the pack"</legend>
                                    {[OnBattery::WhenLow, OnBattery::Always, OnBattery::Never].into_iter().map(|m| {
                                        let tag = match os.get() {
                                            Some(o) if o.recommended() == m => Some(format!("Recommended for {}", o.label())),
                                            None if m == OnBattery::default() => Some("Recommended".to_string()),
                                            _ => None,
                                        };
                                        view! {
                                            <label class="choice">
                                                <input
                                                    type="radio"
                                                    name="on-battery"
                                                    value=m.as_str()
                                                    prop:checked=d.on_battery == m
                                                    on:change=move |_| edit(&|s| s.on_battery = m)
                                                />
                                                <b>{mode_title(m)}{tag.map(|t| view! { <span class="tag">{t}</span> })}</b>
                                                <small>{mode_detail(m)}</small>
                                            </label>
                                        }
                                    }).collect_view()}
                                </fieldset>
                                <div class="fields" hidden=never>
                                    <label class="field">
                                        <span>"Low battery at"</span>
                                        <input
                                            type="number"
                                            class="num"
                                            min="2"
                                            max=HidSettings::MAX_WARNING.to_string()
                                            prop:value=d.warning_percent.to_string()
                                            on:change=move |ev| {
                                                if let Ok(v) = event_target_value(&ev).parse::<u8>() {
                                                    edit(&|s| set_warning(s, v));
                                                }
                                            }
                                        />
                                        <small>{if d.on_battery == OnBattery::WhenLow {
                                            "Percent. The computer warns and runs on battery from here."
                                        } else {
                                            "Percent. The computer warns from here."
                                        }}</small>
                                    </label>
                                    <label class="field">
                                        <span>"Shut down at"</span>
                                        <input
                                            type="number"
                                            class="num"
                                            min="1"
                                            max=(HidSettings::MAX_WARNING - 1).to_string()
                                            prop:value=d.shutdown_percent.to_string()
                                            on:change=move |ev| {
                                                if let Ok(v) = event_target_value(&ev).parse::<u8>() {
                                                    edit(&|s| set_shutdown(s, v));
                                                }
                                            }
                                        />
                                        <small>"Percent. The board asks the computer to shut down."</small>
                                    </label>
                                </div>
                            </div>
                            {move || restarting.get().then(|| view! {
                                <p class="status busy">
                                    <span class="spinner" aria-hidden="true"></span>
                                    "The board restarts so the computer picks up the change; reconnecting…"
                                </p>
                            })}
                            <div class="actions">
                                <button class="btn primary" on:click=save disabled=move || !changed() || saving.get() || restarting.get()>
                                    {move || if saving.get() { "Saving…" } else if needs_restart() { "Save and restart" } else { "Save" }}
                                </button>
                                <button class="btn quiet" on:click=revert disabled=move || !changed()>"Undo changes"</button>
                                {move || changed().then(|| view! { <span class="unsaved">"Unsaved changes"</span> })}
                            </div>
                            {move || needs_restart().then(|| view! {
                                <p class="hint">{icon("info")}" The computer reads this only when the board connects, so saving restarts the board. It takes a few seconds."</p>
                            })}
                        }.into_any()
                    }
                    _ => view! {
                        <div class="skeleton" aria-label="Reading the battery settings">
                            <i style="width:60%"></i><i style="width:40%"></i><i style="width:100%;height:2.4rem"></i>
                        </div>
                    }.into_any(),
                }}
            </div>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_systems_apart() {
        let win = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131.0 Safari/537.36";
        let mac = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 Chrome/131.0 Safari/537.36";
        let linux = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/131.0 Safari/537.36";
        let android = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 Chrome/131.0 Mobile Safari/537.36";
        let chromeos = "Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 Chrome/131.0 Safari/537.36";
        assert_eq!(os_from_user_agent(win), Some(Os::Windows));
        assert_eq!(os_from_user_agent(mac), Some(Os::Mac));
        assert_eq!(os_from_user_agent(linux), Some(Os::Linux));
        assert_eq!(os_from_user_agent(android), None);
        assert_eq!(os_from_user_agent(chromeos), None);
        assert_eq!(Os::Windows.recommended(), OnBattery::Always);
        assert_eq!(Os::Mac.recommended(), OnBattery::WhenLow);
    }

    #[test]
    fn levels_stay_apart() {
        let mut s = HidSettings::default();
        set_warning(&mut s, 3);
        assert_eq!((s.warning_percent, s.shutdown_percent), (3, 2));
        set_shutdown(&mut s, 50);
        assert_eq!((s.warning_percent, s.shutdown_percent), (51, 50));
        set_warning(&mut s, 0);
        assert_eq!((s.warning_percent, s.shutdown_percent), (2, 1));
        set_shutdown(&mut s, 200);
        assert_eq!(
            (s.warning_percent, s.shutdown_percent),
            (HidSettings::MAX_WARNING, HidSettings::MAX_WARNING - 1)
        );
        assert!(s.is_valid());
    }

    #[test]
    fn status_row() {
        assert_eq!(shown_state(true, true).1, "Shown");
        assert_eq!(shown_state(false, false).1, "Off");
        assert_eq!(shown_state(true, false).1, "Restart pending");
        assert_eq!(shown_state(false, true).1, "Restart pending");
    }
}
