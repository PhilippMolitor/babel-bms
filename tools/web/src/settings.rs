//! What sits under the battery section: a tab for the BMS, one for each thing
//! its data goes to, the board, its firmware, and the log (the firmware's own
//! and the raw board messages).
//!
//! Every panel stays mounted and hidden tabs are only `hidden`, so what was
//! typed into one tab survives a look at another.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::firmware::{Firmware, Index};
use crate::logs::LogPanel;
use crate::setup::{Info, SetupTab, UnknownBoard, poll_states, poll_wifi, tab_info};
use crate::state::Ui;
use crate::view::icon;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Tab {
    Bms,
    Computer,
    Can,
    Display,
    Network,
    Alarms,
    Board,
    Firmware,
    Log,
}

impl Tab {
    const ALL: [Tab; 9] = [
        Tab::Bms,
        Tab::Computer,
        Tab::Can,
        Tab::Display,
        Tab::Network,
        Tab::Alarms,
        Tab::Board,
        Tab::Firmware,
        Tab::Log,
    ];

    fn label(self) -> &'static str {
        match self {
            Tab::Bms => "BMS",
            Tab::Computer => "Computer",
            Tab::Can => "CAN",
            Tab::Display => "Display",
            Tab::Network => "Network",
            Tab::Alarms => "Alarms",
            Tab::Board => "Board",
            Tab::Firmware => "Firmware",
            Tab::Log => "Log",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Tab::Bms => "battery",
            Tab::Computer => "laptop",
            Tab::Can => "bus",
            Tab::Display => "display",
            Tab::Network => "wifi",
            Tab::Alarms => "bell",
            Tab::Board => "chip",
            Tab::Firmware => "download",
            Tab::Log => "terminal",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Tab::Bms => "bms",
            Tab::Computer => "computer",
            Tab::Can => "can",
            Tab::Display => "display",
            Tab::Network => "network",
            Tab::Alarms => "alarms",
            Tab::Board => "board",
            Tab::Firmware => "firmware",
            Tab::Log => "log",
        }
    }
}

/// What the connected board can be set up for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Offer {
    NoBoard,
    /// A board this page has no pin table for.
    Unknown,
    Setup {
        /// It can be a USB battery.
        hid: bool,
    },
}

/// The tabs there is something to show in. Setup needs a board; firmware is
/// always there, since installing it is how a new or silent board gets
/// going; the log shows with a board or once there are lines (and stays
/// after a disconnect: the last lines may say why).
pub(crate) fn tabs(offer: Offer, log: bool) -> Vec<Tab> {
    let setup = matches!(offer, Offer::Setup { .. });
    Tab::ALL
        .into_iter()
        .filter(|t| match t {
            Tab::Bms | Tab::Can | Tab::Display | Tab::Network | Tab::Alarms => setup,
            Tab::Computer => offer == Offer::Setup { hid: true },
            Tab::Board => offer != Offer::NoBoard,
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
) -> impl IntoView {
    let picked = ui.tab;
    let connected = move || ui.caps.with(Option::is_some);
    let log = move || connected() || !ui.logs.with(Vec::is_empty) || !ui.log.with(Vec::is_empty);
    // Only a different board starts the tab over, not its return from a restart.
    let caps = Memo::new(move |_| ui.caps.get());
    let offer = Memo::new(move |_| match caps.get() {
        None => Offer::NoBoard,
        Some(c) if board_pins::board(&c.board).is_none() => Offer::Unknown,
        Some(c) => Offer::Setup { hid: c.hid },
    });
    let list = Memo::new(move |_| tabs(offer.get(), log()));
    let busy = RwSignal::new(false);
    poll_states(ui);
    poll_wifi(ui);
    let active = Memo::new(move |_| list.with(|l| shown(picked.get(), l)));

    // With many tabs the row scrolls sideways: the one shown stays in view.
    Effect::new(move || {
        let id = format!("tab-{}", active.get().id());
        let (Some(tab), Some(row)) = (
            document()
                .get_element_by_id(&id)
                .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()),
            document().query_selector(".tabs").ok().flatten(),
        ) else {
            return;
        };
        let (left, right) = (tab.offset_left(), tab.offset_left() + tab.offset_width());
        if left < row.scroll_left() {
            row.set_scroll_left(left);
        } else if right > row.scroll_left() + row.client_width() {
            row.set_scroll_left(right - row.client_width());
        }
    });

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
        <div class="settings" id="settings">
            // One tab is no choice; its panel has its own title.
            <div class="tabs" role="tablist" aria-label="Settings" hidden=move || list.with(Vec::len) < 2 on:keydown=keydown>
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
                        // What is on shows without opening its tab.
                        {move || match tab_info(ui, tab) {
                            Some(Info::On(tone, text)) => Some(view! {
                                <i class=format!("dot {}", tone.class()) title=text></i>
                                <span class="sr-only">", on"</span>
                            }),
                            _ => None,
                        }}
                    </button>
                </For>
            </div>

            {move || {
                let c = caps.get()?;
                let Some(board) = board_pins::board(&c.board) else {
                    return Some(panel(Tab::Board, view! { <UnknownBoard /> }.into_any()).into_any());
                };
                Some(Tab::ALL.into_iter().filter(|t| !matches!(t, Tab::Firmware | Tab::Log)).map(|tab| {
                    let there = Memo::new(move |_| list.with(|l| l.contains(&tab)));
                    view! {
                        <Show when=move || there.get()>
                            {panel(tab, view! { <SetupTab ui=ui board=board tab=tab busy=busy /> }.into_any())}
                        </Show>
                    }
                }).collect_view().into_any())
            }}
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

    const ALL: Offer = Offer::Setup { hid: true };

    #[test]
    fn offers_setup_only_with_a_board() {
        assert_eq!(tabs(Offer::NoBoard, false), [Tab::Firmware]);
        assert_eq!(tabs(Offer::NoBoard, true), [Tab::Firmware, Tab::Log]);
        assert_eq!(
            tabs(Offer::Unknown, true),
            [Tab::Board, Tab::Firmware, Tab::Log]
        );
        assert_eq!(tabs(ALL, true), Tab::ALL);
    }

    #[test]
    fn offers_only_what_the_board_can_do() {
        let c3 = Offer::Setup { hid: false };
        assert_eq!(
            tabs(c3, false),
            [
                Tab::Bms,
                Tab::Can,
                Tab::Display,
                Tab::Network,
                Tab::Alarms,
                Tab::Board,
                Tab::Firmware
            ]
        );
    }

    #[test]
    fn falls_back_to_the_first_tab_when_the_picked_one_goes() {
        assert_eq!(shown(Tab::Can, &tabs(ALL, false)), Tab::Can);
        // The board went away.
        assert_eq!(shown(Tab::Can, &tabs(Offer::NoBoard, true)), Tab::Firmware);
        // A board the page doesn't know says so first.
        assert_eq!(shown(Tab::Bms, &tabs(Offer::Unknown, true)), Tab::Board);
        assert_eq!(shown(Tab::Log, &[]), Tab::Firmware);
    }

    #[test]
    fn arrow_keys_wrap_around() {
        let t = tabs(ALL, true);
        assert_eq!(step(&t, Tab::Bms, "ArrowRight"), Some(Tab::Computer));
        assert_eq!(step(&t, Tab::Log, "ArrowRight"), Some(Tab::Bms));
        assert_eq!(step(&t, Tab::Bms, "ArrowLeft"), Some(Tab::Log));
        assert_eq!(step(&t, Tab::Firmware, "Home"), Some(Tab::Bms));
        assert_eq!(step(&t, Tab::Firmware, "End"), Some(Tab::Log));
        assert_eq!(step(&t, Tab::Firmware, "a"), None);
        assert_eq!(step(&[], Tab::Firmware, "End"), None);
    }
}
