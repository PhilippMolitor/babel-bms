//! The Bluetooth panel: scan, pick a BMS, enter its PIN if it may have one,
//! and check that it is the right pack. The board never pairs by itself.

use bms_console::{Command, DisplayAddr, LinkState};
use board_pins::{Feature, PinsUpdate};
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::board::send;
use crate::setup::Info;
use crate::state::{Device, PairUi, Ui};
use crate::view::{Tone, fmt_milli, icon, kind_label, signal_bars, state_label, state_tone};

pub(crate) fn bluetooth_info(ui: Ui) -> Info {
    let wired = ui.link.with(|l| l.is_some_and(|l| l.wired));
    let Some((status, (kind, addr))) = ui.status.get().and_then(|s| Some((s.state, s.paired?)))
    else {
        return Info::Off("Works with JBD, JK, Daly and ANT.".into());
    };
    let name = format!("{} {}", kind_label(kind), DisplayAddr(addr));
    if wired {
        return Info::Off(format!("{name} is remembered. Not used while UART is on."));
    }
    let state = match status {
        // Between two tries, or while the app scans.
        LinkState::Idle => return Info::On(Tone::Busy, name),
        LinkState::Locked => format!("{name} asks for a PIN. Pair it again."),
        LinkState::Connected => format!("Connected to {name}"),
        s => format!("{} ({name})", state_label(s)),
    };
    Info::On(state_tone(status), state)
}

/// Where the user is.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    /// What the board is paired with now.
    Paired,
    /// The scan, then what it found.
    List,
    Pin(Device),
    /// The board connects to it, then it is shown for a check.
    Try(Device),
}

fn device_name(d: &Device) -> String {
    if d.name.is_empty() {
        format!("Unnamed {}", kind_label(d.kind))
    } else {
        d.name.clone()
    }
}

/// How a signal reads aloud.
fn signal_label(bars: usize) -> &'static str {
    match bars {
        0 | 1 => "weak signal",
        2 => "fair signal",
        3 => "good signal",
        _ => "strong signal",
    }
}

#[component]
pub(crate) fn BluetoothPanel(ui: Ui) -> impl IntoView {
    let paired = move || ui.status.get().and_then(|s| s.paired);
    let wired = move || ui.link.with(|l| l.is_some_and(|l| l.wired));
    let step = RwSignal::new(if paired().is_some() {
        Step::Paired
    } else {
        Step::List
    });
    let pin = RwSignal::new(String::new());
    let problem = RwSignal::new(None::<String>);

    let scan = move || {
        problem.set(None);
        ui.devices.set(Vec::new());
        ui.scanning.set(true);
        ui.pair.set(PairUi::None);
        step.set(Step::List);
        send(Command::Scan { secs: 8 });
    };
    if step.get_untracked() == Step::List {
        scan();
    }
    let try_pair = move |d: Device| {
        let typed = pin.get_untracked().trim().to_string();
        let given = if typed.is_empty() || !d.kind.uses_pin() {
            None
        } else {
            match bms_ble::Pin::try_from(typed.as_str()) {
                Ok(p) => Some(p),
                Err(_) => {
                    problem.set(Some("The PIN can be at most 16 characters.".into()));
                    return;
                }
            }
        };
        problem.set(None);
        ui.pair.set(PairUi::Busy);
        ui.clear_data();
        let cmd = Command::Pair {
            kind: d.kind,
            addr: d.addr,
            pin: given,
        };
        step.set(Step::Try(d));
        spawn_local(async move {
            // The board pairs only while it is on Bluetooth.
            if let Err(e) = use_bluetooth(ui).await {
                ui.pair.set(PairUi::None);
                problem.set(Some(e));
                step.set(Step::List);
                return;
            }
            send(cmd);
        });
    };
    let pick = move |d: Device| {
        pin.set(String::new());
        if d.kind.uses_pin() {
            step.set(Step::Pin(d));
        } else {
            try_pair(d);
        }
    };
    let forget = move || {
        ui.pair.set(PairUi::None);
        ui.clear_data();
        send(Command::Forget);
    };
    let close = move || {
        ui.pair.set(PairUi::None);
        ui.open.set(None);
    };

    let list = move || {
        if ui.scanning.get() {
            return view! {
                <p class="busyline" role="status"><span class="spinner"></span>"Looking for BMSes nearby, 8 seconds…"</p>
            }
            .into_any();
        }
        let mut found = ui.devices.get();
        found.sort_by_key(|d| core::cmp::Reverse(d.rssi));
        view! {
            {if found.is_empty() {
                view! {
                    <p class="status warn">{icon("info")}
                        <span>"No BMS found. Check that it is awake (some sleep until current flows), in range, and not connected to its phone app."</span>
                    </p>
                }.into_any()
            } else {
                view! {
                    <p class="hint">"If yours is missing, close its phone app. A BMS takes one Bluetooth connection at a time."</p>
                    <div class="devs">
                        {found.into_iter().map(|d| {
                            let bars = signal_bars(d.rssi);
                            let name = device_name(&d);
                            let detail = format!("{}, {}", kind_label(d.kind), DisplayAddr(d.addr));
                            let aria = format!("Pair {name}");
                            view! {
                                <div class="dev">
                                    <span class="bars" role="img" aria-label=signal_label(bars) title=format!("{} dBm", d.rssi)>
                                        {(1..=4).map(|i| view! { <i class:on=i <= bars></i> }).collect_view()}
                                    </span>
                                    <span><b>{name}</b><small class="num">{detail}</small></span>
                                    <button type="button" class="btn" aria-label=aria on:click=move |_| pick(d.clone())>"Pair"</button>
                                </div>
                            }
                        }).collect_view()}
                    </div>
                }.into_any()
            }}
            <div class="actions">
                <button type="button" class="btn" on:click=move |_| scan()>{icon("search")}"Scan again"</button>
                <button type="button" class="btn quiet" on:click=move |_| close()>"Cancel"</button>
            </div>
        }
        .into_any()
    };

    let ask_pin = move |d: Device| {
        let name = device_name(&d);
        let submit = move |ev: leptos::ev::SubmitEvent| {
            ev.prevent_default();
            try_pair(d.clone());
        };
        view! {
            <form on:submit=submit>
                <p><b>{name}</b>" may ask for a PIN."</p>
                <div class="fields">
                    <label class="field">
                        <span>"PIN"</span>
                        <input
                            class="num"
                            maxlength="16"
                            autocomplete="off"
                            placeholder="Factory PIN"
                            prop:value=move || pin.get()
                            on:input=move |ev| pin.set(event_target_value(&ev))
                        />
                        <small>"Leave it empty if you never set one."</small>
                    </label>
                </div>
                <div class="actions">
                    <button type="submit" class="btn primary">"Pair"</button>
                    <button type="button" class="btn quiet" on:click=move |_| step.set(Step::List)>"Back"</button>
                </div>
            </form>
        }
        .into_any()
    };

    let trying = move |d: Device| {
        match ui.pair.get() {
        PairUi::Done => view! {
            <div class="confirm">
                <b>"Is this your pack?"</b>
                {move || match ui.data.get() {
                    Some(s) => view! {
                        <div class="read">
                            <span>"Voltage"<b class="num">{fmt_milli(s.voltage_mv as i64, "V")}</b></span>
                            <span>"Charge"<b class="num">{s.soc_percent}" %"</b></span>
                            <span>"Cells"<b class="num">{s.cell_mv.len()}</b></span>
                        </div>
                    }.into_any(),
                    None => view! {
                        <p class="busyline"><span class="spinner"></span>"Paired. Reading it…"</p>
                    }.into_any(),
                }}
                <div class="actions">
                    <button type="button" class="btn primary" on:click=move |_| close()>"Use this BMS"</button>
                    <button type="button" class="btn quiet" on:click=move |_| { forget(); step.set(Step::List); }>"Pick another"</button>
                </div>
            </div>
        }
        .into_any(),
        PairUi::Failed(why) => {
            let again = d.clone();
            view! {
                <p class="status bad" role="alert">{icon("alert")}<span>{why}</span></p>
                <div class="actions">
                    <button type="button" class="btn primary" on:click=move |_| pick(again.clone())>"Try again"</button>
                    <button type="button" class="btn quiet" on:click=move |_| step.set(Step::List)>"Pick another"</button>
                </div>
            }
            .into_any()
        }
        PairUi::Busy => view! {
            <p class="busyline" role="status">
                <span class="spinner"></span>
                {format!("Connecting to {} and reading it once. This can take up to 45 seconds…", device_name(&d))}
            </p>
        }
        .into_any(),
        // The board refused; the page says why.
        PairUi::None => view! {
            <div class="actions">
                <button type="button" class="btn" on:click=move |_| step.set(Step::List)>"Back to the list"</button>
            </div>
        }
        .into_any(),
    }
    };

    let asking = RwSignal::new(false);
    let now = move || {
        view! {
            {move || paired().map(|(kind, addr)| view! {
                <div class="row">
                    <span class="row-label">"Paired with"</span>
                    <span class="row-value">
                        {kind_label(kind)} " " <span class="muted-text num">{DisplayAddr(addr).to_string()}</span>
                        {ui.status.get().is_some_and(|s| s.pin).then_some(", PIN saved")}
                    </span>
                </div>
            })}
            <Show when=move || asking.get()>
                <div class="alert bad" role="alertdialog" aria-label="Forget this BMS?">
                    {icon("alert")}
                    <div>
                        <p><b>"Forget this BMS?"</b></p>
                        <p>"The board stops reading it and deletes its saved PIN. To use it again, pair it again."</p>
                        <div class="actions">
                            <button type="button" class="btn danger" on:click=move |_| { forget(); close(); }>"Forget it"</button>
                            <button type="button" class="btn quiet" on:click=move |_| asking.set(false)>"Cancel"</button>
                        </div>
                    </div>
                </div>
            </Show>
            <div class="actions">
                <Show when=wired>
                    <button type="button" class="btn primary" on:click=move |_| spawn_local(async move {
                        match use_bluetooth(ui).await {
                            Ok(()) => close(),
                            Err(e) => problem.set(Some(e)),
                        }
                    })>"Switch to Bluetooth"</button>
                </Show>
                <button type="button" class="btn" on:click=move |_| scan()>"Pair another BMS"</button>
                <button type="button" class="btn quiet" disabled=move || asking.get() on:click=move |_| asking.set(true)>"Forget this BMS"</button>
            </div>
        }
        .into_any()
    };

    view! {
        {move || problem.get().map(|p| view! { <p class="status bad" role="alert">{icon("alert")}<span>{p}</span></p> })}
        {move || match step.get() {
            Step::Paired => now(),
            Step::List => list(),
            Step::Pin(d) => ask_pin(d),
            Step::Try(d) => trying(d),
        }}
        <Show when=wired>
            <p class="hint">"Pairing over Bluetooth switches the wired UART off."</p>
        </Show>
    }
}

/// Switches the wired link off, if it is on: one BMS at a time.
async fn use_bluetooth(ui: Ui) -> Result<(), String> {
    if ui.link.get_untracked().is_none_or(|l| !l.wired) {
        return Ok(());
    }
    ui.change_pins(PinsUpdate::off(Feature::Uart)).await?;
    // The link follows by itself; without pins there was nothing to follow.
    let via_ble = Command::Link(bms_console::LinkUpdate {
        wired: Some(false),
        protocol: None,
    });
    ui.change(via_ble, |ui| {
        ui.link.get_untracked().is_some_and(|l| !l.wired)
    })
    .await
}
