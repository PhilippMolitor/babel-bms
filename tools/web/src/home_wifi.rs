//! The home WiFi: picking a network and joining it, and where the setup page
//! is found there.

use bms_console::{Command, Network, WifiState, WifiStatus, WifiUpdate};
use leptos::prelude::*;
use onboard_web::login::{MAX_PASS, valid_pass};

use crate::board::send;
use crate::copy::Copy;
use crate::onboard::check_pass;
use crate::setup::{Actions, Ctx, Info, Power};
use crate::state::Ui;
use crate::view::{Tone, icon, signal, signal_bars, signal_label};

/// `40 seconds`, `5 minutes`.
fn wait(secs: u32) -> String {
    match secs {
        1 => "1 second".into(),
        0..=90 => format!("{secs} seconds"),
        _ => format!("{} minutes", secs.div_ceil(60)),
    }
}

/// One line on how the board gets on with its network. `retry`: seconds
/// until it tries again.
pub(crate) fn describe(s: &WifiStatus, retry: Option<u32>) -> (Tone, String) {
    let name = &s.ssid;
    let again = match retry {
        Some(0) | None => "Trying again.".to_string(),
        Some(n) => format!("Trying again in {}.", wait(n)),
    };
    match s.state {
        WifiState::Off | WifiState::Joining => (Tone::Busy, format!("Joining {name}…")),
        WifiState::Joined => match s.rssi.map(signal_bars) {
            None => (Tone::Good, format!("Joined {name}")),
            Some(1) => (
                Tone::Warn,
                format!("Joined {name}, weak signal. Move the board or the router closer."),
            ),
            Some(bars) => (Tone::Good, format!("Joined {name}, {}", signal_label(bars))),
        },
        WifiState::WrongPassword => (Tone::Bad, format!("Wrong password for {name}")),
        WifiState::NotFound => (Tone::Warn, format!("Can't find {name}. {again}")),
        WifiState::NoAddress => (
            Tone::Bad,
            format!("{name} let the board in but gave it no address. {again}"),
        ),
        WifiState::Failed => (Tone::Bad, format!("Couldn't join {name}. {again}")),
    }
}

pub(crate) fn wifi_info(ui: Ui) -> Info {
    match ui.wifi.get() {
        Some(s) if s.on => {
            let retry = s.retry_secs.map(|secs| {
                let passed = (ui.clock.get() - ui.wifi_at.get()).max(0.0) / 1000.0;
                u32::from(secs).saturating_sub(passed as u32)
            });
            let (tone, text) = describe(&s, retry);
            Info::On(tone, text)
        }
        _ => Info::Off(
            "Puts the board on your WiFi, so this page opens from any device at home.".into(),
        ),
    }
}

/// A board that still knows its network joins it at once.
pub(crate) fn wifi_power(ctx: Ctx) -> Power {
    let ui = ctx.ui;
    let set = move |on: bool| {
        let update = WifiUpdate {
            on: Some(on),
            ..WifiUpdate::default()
        };
        ctx.flip(ui.change(Command::Wifi(update), move |ui| {
            ui.wifi
                .with_untracked(|w| w.as_ref().is_some_and(|w| w.on == on))
        }));
    };
    Power {
        first: Signal::derive(move || {
            let known = ui
                .wifi
                .with(|w| w.as_ref().is_some_and(|w| !w.ssid.is_empty()));
            (!known).then_some("Choose your network and enter its password")
        }),
        on: Callback::new(move |()| set(true)),
        off: Callback::new(move |()| set(false)),
    }
}

/// The network being set up.
#[derive(Debug, Clone, PartialEq)]
enum Pick {
    None,
    Listed(Network),
    /// A hidden one, by the name typed in.
    Hidden(String),
}

impl Pick {
    fn name(&self) -> String {
        match self {
            Pick::None => String::new(),
            Pick::Listed(n) => n.ssid.to_string(),
            Pick::Hidden(n) => n.clone(),
        }
    }

    /// Why this network can't be saved with this password, if it can't.
    /// `Some("")`: something is still missing.
    fn problem(&self, pass: &str) -> Option<&'static str> {
        match self {
            Pick::None => Some(""),
            Pick::Hidden(n) if n.is_empty() => Some(""),
            Pick::Hidden(n) if n.len() > 32 => Some("The name can be at most 32 bytes long."),
            Pick::Listed(n) if n.secured && pass.is_empty() => Some(""),
            _ => check_pass(pass),
        }
    }
}

#[component]
pub(crate) fn HomeWifiForm(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    let saved = move || ui.wifi.get().filter(|w| !w.ssid.is_empty());
    let on = Signal::derive(move || ui.wifi.with(|w| w.as_ref().is_some_and(|w| w.on)));
    let wrong = Memo::new(move |_| saved().is_some_and(|w| w.state == WifiState::WrongPassword));
    let saved_web = move || ui.wifi.with(|w| w.as_ref().is_none_or(|w| w.web));

    let choosing = RwSignal::new(untrack(|| saved().is_none()));
    let pick = RwSignal::new(Pick::None);
    let pass = RwSignal::new(String::new());
    let web = RwSignal::new(untrack(saved_web));
    let saved_lock = move || ui.wifi.with(|w| w.as_ref().is_some_and(|w| w.page_locked));
    let lock = RwSignal::new(untrack(saved_lock));
    let page_pass = RwSignal::new(String::new());
    // Why the password for this page can't be saved, if it can't.
    let page_problem = move || {
        if !web.get() || !lock.get() {
            return None;
        }
        page_pass.with(|p| page_pass_problem(p, saved_lock()))
    };

    let scan = move || {
        ui.networks.set(Vec::new());
        ui.wifi_scan.set(true);
        send(Command::WifiScan);
    };
    if choosing.get_untracked() {
        scan();
    }
    let choose = move |p: Pick| {
        pass.set(String::new());
        pick.set(p);
    };
    let problem = move || {
        if choosing.get() {
            pick.with(|p| p.problem(&pass.get()))
        } else if wrong.get() && !pass.with(String::is_empty) {
            check_pass(&pass.get()).or_else(page_problem)
        } else {
            page_problem()
        }
    };
    let changed = move || {
        web.get() != saved_web()
            || lock.get() != saved_lock()
            || !page_pass.with(String::is_empty)
            || if choosing.get() {
                pick.get() != Pick::None
            } else {
                !pass.with(String::is_empty)
            }
    };

    let save = move |()| {
        if untrack(problem).is_some() {
            return;
        }
        let typed = pass.get_untracked();
        let ssid = choosing
            .get_untracked()
            .then(|| pick.with_untracked(Pick::name));
        let new_pass = (ssid.is_some() || !typed.is_empty()).then_some(typed);
        let update = WifiUpdate {
            on: Some(true),
            ssid: ssid.and_then(|s| s.as_str().try_into().ok()),
            pass: new_pass.and_then(|p| p.as_str().try_into().ok()),
            web: Some(web.get_untracked()),
            page_pass: if !lock.get_untracked() {
                Some(Default::default())
            } else {
                let typed = page_pass.get_untracked();
                (!typed.is_empty())
                    .then(|| typed.as_str().try_into().ok())
                    .flatten()
            },
        };
        let before = ui.answers.get_untracked();
        ctx.run(async move {
            ui.change(Command::Wifi(update), move |ui| {
                ui.answers.get_untracked() != before
                    && ui.wifi.with_untracked(|w| w.as_ref().is_some_and(|w| w.on))
            })
            .await?;
            // Saved: the field is for a new password again.
            page_pass.set(String::new());
            Ok(())
        });
    };

    let list = move || {
        let networks = ui.networks.get();
        if ui.wifi_scan.get() && networks.is_empty() {
            return view! {
                <p class="busyline" role="status"><span class="spinner"></span>"Looking for networks…"</p>
            }
            .into_any();
        }
        if networks.is_empty() {
            return view! {
                <p class="hint">"The board sees no network here."</p>
            }
            .into_any();
        }
        view! {
            <div class="devs">
                {networks.into_iter().map(|n| {
                    let this = Pick::Listed(n.clone());
                    let next = this.clone();
                    let picked = Memo::new(move |_| pick.with(|p| *p == this));
                    let name = n.ssid.to_string();
                    let label = format!("Choose {name}");
                    view! {
                        <div class="dev" class:picked=picked>
                            {signal(n.rssi)}
                            <span>
                                <b>{name}</b>
                                <small>{if n.secured { "Password protected" } else { "Open, no password" }}</small>
                            </span>
                            {move || if picked.get() {
                                view! { <span class="state good">{icon("check")}"Chosen"</span> }.into_any()
                            } else {
                                let next = next.clone();
                                view! {
                                    <button type="button" class="btn" aria-label=label.clone()
                                        on:click=move |_| choose(next.clone())>"Choose"</button>
                                }.into_any()
                            }}
                        </div>
                    }
                }).collect_view()}
            </div>
        }
        .into_any()
    };

    let hidden = Memo::new(move |_| pick.with(|p| matches!(p, Pick::Hidden(_))));
    let needs_pass = Memo::new(move |_| {
        pick.with(|p| match p {
            Pick::None => false,
            Pick::Listed(n) => n.secured,
            Pick::Hidden(_) => true,
        })
    });
    // Everything sent over an open hotspot can be read by others in range.
    let overheard = move || {
        ui.onboard.get()
            && ui
                .hotspot
                .with(|h| h.as_ref().is_some_and(|h| h.on && !h.secured))
    };

    view! {
        <Show when=move || choosing.get()>
            <p class="hint">"Networks the board can see. It uses 2.4 GHz WiFi; a 5 GHz-only network doesn't show up."</p>
            {list}
            <div class="actions">
                <button type="button" class="btn" disabled=move || ui.wifi_scan.get() on:click=move |_| {
                    if !hidden.get_untracked() {
                        choose(Pick::None);
                    }
                    scan();
                }>{icon("search")}"Scan again"</button>
                <Show when=move || !hidden.get()>
                    <button type="button" class="link-btn" on:click=move |_| choose(Pick::Hidden(String::new()))>"My network is hidden"</button>
                </Show>
            </div>
            <Show when=move || hidden.get() || needs_pass.get()>
                <div class="fields">
                    <Show when=move || hidden.get()>
                        <label class="field">
                            <span>"Network name"</span>
                            <input
                                maxlength="32"
                                autocomplete="off"
                                prop:value=move || pick.with(Pick::name)
                                on:input=move |ev| pick.set(Pick::Hidden(event_target_value(&ev)))
                            />
                        </label>
                    </Show>
                    <Password pass=pass bad=Signal::derive(|| false) label=Signal::derive(move || {
                        if hidden.get() { "Password".into() } else { format!("Password for {}", pick.with(Pick::name)) }
                    }) />
                </div>
            </Show>
        </Show>
        <Show when=move || !choosing.get()>
            {move || wrong.get().then(|| view! {
                <p class="status bad">
                    {icon("alert")}
                    <span>{move || saved().map(|w| w.ssid.to_string())}" didn't accept the password. Check it and save again."</span>
                </p>
            })}
            <div class="row">
                <span class="row-label">"Network"</span>
                <span class="row-value">
                    <b>{move || saved().map(|w| w.ssid.to_string())}</b>
                    {move || saved().and_then(|w| w.rssi).map(|rssi| view! {
                        <span class="muted-text">" "{signal(rssi)}" "{signal_label(signal_bars(rssi))}</span>
                    })}
                </span>
                <button type="button" class="link-btn" on:click=move |_| {
                    choose(Pick::None);
                    choosing.set(true);
                    scan();
                }>"Use another network"</button>
            </div>
            <Show when=move || wrong.get()>
                <div class="fields">
                    <Password pass=pass bad=wrong label=Signal::derive(move || {
                        format!("Password for {}", saved().map(|w| w.ssid.to_string()).unwrap_or_default())
                    }) />
                </div>
            </Show>
            {move || saved().filter(|w| w.web).and_then(|w| w.ip.map(|ip| (w.host, ip))).map(|(host, ip)| {
                let url = format!("http://{host}.local");
                view! {
                    <div class="row">
                        <span class="row-label">"This page"</span>
                        <span class="row-value">
                            <b>{url.clone()}</b>
                            <span class="muted-text">{format!("or http://{}", std::net::Ipv4Addr::from(ip))}</span>
                            <Copy text=url />
                        </span>
                    </div>
                }
            })}
            <label class="check">
                <input type="checkbox" class="switch"
                    prop:checked=move || web.get()
                    on:change=move |ev| web.set(event_target_checked(&ev)) />
                "Show this page on the home network"
            </label>
            <Show
                when=move || web.get()
                fallback=|| view! {
                    <p class="hint">"The page is only on the hotspot and over USB."</p>
                }
            >
                <label class="check">
                    <input type="checkbox" class="switch"
                        prop:checked=move || lock.get()
                        on:change=move |ev| {
                            page_pass.set(String::new());
                            lock.set(event_target_checked(&ev));
                        } />
                    "Ask for a password there"
                </label>
                <Show
                    when=move || lock.get()
                    fallback=move || view! {
                        <p class="hint">
                            "Without one, anyone on "{move || saved().map(|w| w.ssid.to_string())}
                            " can open the page and change settings."
                        </p>
                    }
                >
                    <div class="fields">
                        <label class="field">
                            <span>"Password for this page"</span>
                            <input
                                type="password"
                                maxlength=MAX_PASS.to_string()
                                autocomplete="new-password"
                                placeholder=move || if saved_lock() { "Unchanged" } else { "" }
                                prop:value=move || page_pass.get()
                                on:input=move |ev| page_pass.set(event_target_value(&ev))
                            />
                        </label>
                    </div>
                    <p class="hint">
                        "Each browser stays logged in until the board restarts. The hotspot and USB never ask, so you can set a new password there if you forget this one."
                    </p>
                </Show>
            </Show>
        </Show>
        {move || (overheard() && (needs_pass.get() || wrong.get())).then(|| view! {
            <p class="status warn">
                {icon("info")}
                <span>"This hotspot has no password, so others in range could read the one you type here. Set it up over USB, or give the hotspot a password first."</span>
            </p>
        })}
        {move || problem().filter(|m| !m.is_empty()).map(|m| view! {
            <p class="status bad">{icon("alert")}<span>{m}</span></p>
        })}
        <Actions
            ctx=ctx
            on=on
            changed=Signal::derive(changed)
            ready=Signal::derive(move || problem().is_none())
            save=save
            note=Signal::derive(move || {
                if choosing.get() {
                    "The board joins right away and says here whether it worked. Reading the BMS can pause for a few seconds meanwhile."
                } else if wrong.get() {
                    "The hotspot still works: three quick presses of RESET."
                } else {
                    ""
                }
            })
        />
    }
}

/// `Some("")`: something is still missing. `keeps`: the board has one.
fn page_pass_problem(typed: &str, keeps: bool) -> Option<&'static str> {
    match typed {
        "" => (!keeps).then_some(""),
        _ if !valid_pass(typed) => Some("The password for this page can be at most 32 bytes long."),
        _ => None,
    }
}

/// A WiFi password, which can be looked at: a typo in one is hard to find.
#[component]
fn Password(
    pass: RwSignal<String>,
    #[prop(into)] label: Signal<String>,
    /// The network refused the last one.
    #[prop(into)]
    bad: Signal<bool>,
) -> impl IntoView {
    let shown = RwSignal::new(false);
    view! {
        <div class="field">
            <label for="home-wifi-pass">{label}</label>
            <input
                id="home-wifi-pass"
                type=move || if shown.get() { "text" } else { "password" }
                maxlength="63"
                autocomplete="off"
                autocapitalize="off"
                spellcheck="false"
                aria-invalid=move || bad.get().then_some("true")
                prop:value=move || pass.get()
                on:input=move |ev| pass.set(event_target_value(&ev))
            />
            <small><button type="button" class="link-btn" on:click=move |_| shown.update(|s| *s = !*s)>
                {move || if shown.get() { "Hide password" } else { "Show password" }}
            </button></small>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: WifiState, rssi: Option<i8>) -> WifiStatus {
        WifiStatus {
            on: true,
            ssid: "Home".try_into().unwrap(),
            secured: true,
            state,
            ip: None,
            rssi,
            retry_secs: None,
            host: "babelbms-1a2b".try_into().unwrap(),
            web: true,
            page_locked: false,
        }
    }

    #[test]
    fn says_how_joining_goes() {
        let says = |state, rssi, retry| describe(&status(state, rssi), retry);
        assert_eq!(
            says(WifiState::Joined, Some(-50), None),
            (Tone::Good, "Joined Home, strong signal".into())
        );
        let (tone, text) = says(WifiState::Joined, Some(-88), None);
        assert_eq!(tone, Tone::Warn);
        assert!(text.contains("closer"));
        assert_eq!(
            says(WifiState::NotFound, None, Some(40)).1,
            "Can't find Home. Trying again in 40 seconds."
        );
        assert!(
            says(WifiState::NoAddress, None, Some(300))
                .1
                .ends_with("in 5 minutes.")
        );
        assert!(says(WifiState::Failed, None, Some(0)).1.ends_with("again."));
        assert_eq!(says(WifiState::WrongPassword, None, None).0, Tone::Bad);
    }

    #[test]
    fn a_locked_page_needs_a_password() {
        assert_eq!(page_pass_problem("", false), Some(""));
        assert_eq!(page_pass_problem("", true), None);
        assert_eq!(page_pass_problem("a", false), None);
        assert!(page_pass_problem(&"ü".repeat(17), true).is_some_and(|m| !m.is_empty()));
    }

    #[test]
    fn asks_for_what_a_network_needs() {
        let listed = |secured| {
            Pick::Listed(Network {
                ssid: "Home".try_into().unwrap(),
                rssi: -50,
                secured,
            })
        };
        assert_eq!(Pick::None.problem(""), Some(""));
        assert_eq!(listed(false).problem(""), None);
        assert_eq!(listed(true).problem(""), Some(""));
        assert!(listed(true).problem("short").is_some_and(|m| !m.is_empty()));
        assert_eq!(listed(true).problem("long enough"), None);
        // A hidden network may be open.
        assert_eq!(Pick::Hidden("Attic".into()).problem(""), None);
        assert_eq!(Pick::Hidden(String::new()).problem(""), Some(""));
        assert!(Pick::Hidden("ü".repeat(17)).problem("").is_some());
    }
}
