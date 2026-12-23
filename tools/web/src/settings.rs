//! The settings under the battery panel, one tab each: the BMS link, the
//! battery the computer sees, the VESC link, the display, the hotspot, firmware and the
//! log (the firmware's own log and the raw board messages).
//!
//! Every panel stays mounted and hidden tabs are only `hidden`, so a draft
//! typed into one tab survives a look at another.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::can::CanPanel;
use crate::computer::ComputerPanel;
use crate::display::DisplayPanel;
use crate::firmware::{Firmware, Index};
use crate::link::LinkPanel;
use crate::logs::LogPanel;
use crate::pairing::Pairing;
use crate::relay::RelayPanel;
use crate::state::{Conn, Ui};
use crate::view::icon;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Tab {
    Bms,
    Computer,
    Vesc,
    Display,
    Wifi,
    Firmware,
    Log,
}

impl Tab {
    const ALL: [Tab; 7] = [
        Tab::Bms,
        Tab::Computer,
        Tab::Vesc,
        Tab::Display,
        Tab::Wifi,
        Tab::Firmware,
        Tab::Log,
    ];

    fn label(self) -> &'static str {
        match self {
            Tab::Bms => "BMS",
            Tab::Computer => "Computer",
            Tab::Vesc => "VESC",
            Tab::Display => "Display",
            Tab::Wifi => "WiFi",
            Tab::Firmware => "Firmware",
            Tab::Log => "Log",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Tab::Bms => "link",
            Tab::Computer => "laptop",
            Tab::Vesc => "bus",
            Tab::Display => "screen",
            Tab::Wifi => "wifi",
            Tab::Firmware => "download",
            Tab::Log => "terminal",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Tab::Bms => "bms",
            Tab::Computer => "computer",
            Tab::Vesc => "vesc",
            Tab::Display => "display",
            Tab::Wifi => "wifi",
            Tab::Firmware => "firmware",
            Tab::Log => "log",
        }
    }
}

/// The tabs there is something to show in. Board settings need a board;
/// the computer and display tabs a board that has those settings (it answered
/// `HID` or `DISP`);
/// firmware is always there, since installing it is how an old or silent
/// board gets fixed; the log shows with a board or once there are lines
/// (and stays after a disconnect: the last lines may say why).
pub(crate) fn tabs(connected: bool, hid: bool, display: bool, log: bool) -> Vec<Tab> {
    Tab::ALL
        .into_iter()
        .filter(|t| match t {
            Tab::Bms | Tab::Vesc | Tab::Wifi => connected,
            Tab::Computer => connected && hid,
            Tab::Display => connected && display,
            Tab::Firmware => true,
            Tab::Log => log,
        })
        .collect()
}

/// The tab to show: the one picked, while it is there, else the first.
pub(crate) fn shown(picked: Tab, tabs: &[Tab]) -> Tab {
    if tabs.contains(&picked) {
        picked
    } else {
        tabs.first().copied().unwrap_or(Tab::Firmware)
    }
}

/// The tab an arrow, Home or End key moves to, wrapping around.
pub(crate) fn step(tabs: &[Tab], from: Tab, key: &str) -> Option<Tab> {
    let last = tabs.len().checked_sub(1)?;
    let at = tabs.iter().position(|&t| t == from).unwrap_or(0);
    let to = match key {
        "ArrowRight" => {
            if at >= last {
                0
            } else {
                at + 1
            }
        }
        "ArrowLeft" => at.checked_sub(1).unwrap_or(last),
        "Home" => 0,
        "End" => last,
        _ => return None,
    };
    tabs.get(to).copied()
}

#[component]
pub(crate) fn Settings(
    ui: Ui,
    index: RwSignal<Option<Result<Index, String>>>,
    onboard: Signal<bool>,
    wired: Signal<bool>,
) -> impl IntoView {
    let picked = RwSignal::new(Tab::Bms);
    let connected = move || matches!(ui.conn.get(), Conn::Connected { .. });
    let log = move || connected() || !ui.logs.with(Vec::is_empty) || !ui.log.with(Vec::is_empty);
    let hid = move || ui.hid.with(Option::is_some);
    let display = move || ui.screen.status.with(Option::is_some);
    let list = Memo::new(move |_| tabs(connected(), hid(), display(), log()));
    let active = Memo::new(move |_| list.with(|l| shown(picked.get(), l)));

    let keydown = move |ev: leptos::ev::KeyboardEvent| {
        let Some(to) = list.with(|l| step(l, active.get_untracked(), &ev.key())) else {
            return;
        };
        ev.prevent_default();
        picked.set(to);
        if let Some(el) = document()
            .get_element_by_id(&format!("tab-{}", to.id()))
            .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
        {
            let _ = el.focus();
        }
    };

    let panel = move |tab: Tab, body: AnyView| {
        view! {
            <div
                class="tabpanel"
                role="tabpanel"
                id=format!("panel-{}", tab.id())
                aria-labelledby=format!("tab-{}", tab.id())
                hidden=move || active.get() != tab
            >
                {body}
            </div>
        }
    };

    view! {
        <div class="settings">
            <div class="tabs" role="tablist" aria-label="Settings" on:keydown=keydown>
                <For each=move || list.get() key=|t| *t let:tab>
                    <button
                        class="tab"
                        role="tab"
                        type="button"
                        id=format!("tab-{}", tab.id())
                        aria-controls=format!("panel-{}", tab.id())
                        aria-selected=move || (active.get() == tab).to_string()
                        tabindex=move || if active.get() == tab { "0" } else { "-1" }
                        on:click=move |_| picked.set(tab)
                    >
                        {icon(tab.icon())}
                        {tab.label()}
                    </button>
                </For>
            </div>

            <Show when=connected>
                {panel(Tab::Bms, view! {
                    <Show when=move || ui.link.get().is_some()>
                        <LinkPanel ui=ui />
                    </Show>
                    <Show when=move || !wired.get()>
                        <Pairing ui=ui />
                    </Show>
                    <Show when=move || !wired.get() && ui.relay.with(Option::is_some)>
                        <RelayPanel ui=ui />
                    </Show>
                }.into_any())}
                {panel(Tab::Computer, view! { <ComputerPanel ui=ui /> }.into_any())}
                {panel(Tab::Vesc, view! { <CanPanel ui=ui /> }.into_any())}
                {panel(Tab::Display, view! { <DisplayPanel ui=ui /> }.into_any())}
                {panel(Tab::Wifi, view! { <crate::onboard::Hotspot ui=ui /> }.into_any())}
            </Show>
            {panel(Tab::Firmware, view! {
                {move || if onboard.get() {
                    view! { <crate::onboard::Firmware ui=ui index=index /> }.into_any()
                } else {
                    view! { <Firmware ui=ui index=index /> }.into_any()
                }}
            }.into_any())}
            <Show when=log>
                {panel(Tab::Log, view! { <LogPanel ui=ui /> }.into_any())}
            </Show>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_board_tabs_only_with_a_board() {
        assert_eq!(tabs(false, false, false, false), [Tab::Firmware]);
        assert_eq!(tabs(false, true, true, true), [Tab::Firmware, Tab::Log]);
        assert_eq!(
            tabs(true, true, false, false),
            [Tab::Bms, Tab::Computer, Tab::Vesc, Tab::Wifi, Tab::Firmware]
        );
        assert_eq!(tabs(true, true, true, true), Tab::ALL);
    }

    #[test]
    fn hides_the_computer_tab_without_the_setting() {
        // Older firmware, or a board without a USB battery.
        assert!(!tabs(true, false, true, true).contains(&Tab::Computer));
    }

    #[test]
    fn falls_back_to_the_first_tab_when_the_picked_one_goes() {
        assert_eq!(shown(Tab::Vesc, &tabs(true, true, false, false)), Tab::Vesc);
        // The board went away while its VESC tab was open.
        assert_eq!(
            shown(Tab::Vesc, &tabs(false, false, false, true)),
            Tab::Firmware
        );
        assert_eq!(shown(Tab::Log, &[]), Tab::Firmware);
    }

    #[test]
    fn arrow_keys_wrap_around() {
        let t = tabs(true, true, true, true);
        assert_eq!(step(&t, Tab::Bms, "ArrowRight"), Some(Tab::Computer));
        assert_eq!(step(&t, Tab::Log, "ArrowRight"), Some(Tab::Bms));
        assert_eq!(step(&t, Tab::Bms, "ArrowLeft"), Some(Tab::Log));
        assert_eq!(step(&t, Tab::Wifi, "Home"), Some(Tab::Bms));
        assert_eq!(step(&t, Tab::Wifi, "End"), Some(Tab::Log));
        assert_eq!(step(&t, Tab::Wifi, "a"), None);
        assert_eq!(step(&[], Tab::Wifi, "End"), None);
    }
}
