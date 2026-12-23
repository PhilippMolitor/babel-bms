//! What sits under the battery card: the board's features and pins, its
//! firmware, and the log (the firmware's own and the raw board messages).
//!
//! Every panel stays mounted and hidden tabs are only `hidden`, so what was
//! typed into one tab survives a look at another.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::firmware::{Firmware, Index};
use crate::logs::LogPanel;
use crate::setup::{Mismatch, Setup};
use crate::state::Ui;
use crate::view::icon;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Tab {
    Setup,
    Firmware,
    Log,
}

impl Tab {
    const ALL: [Tab; 3] = [Tab::Setup, Tab::Firmware, Tab::Log];

    fn label(self) -> &'static str {
        match self {
            Tab::Setup => "Setup",
            Tab::Firmware => "Firmware",
            Tab::Log => "Log",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Tab::Setup => "chip",
            Tab::Firmware => "download",
            Tab::Log => "terminal",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Tab::Setup => "setup",
            Tab::Firmware => "firmware",
            Tab::Log => "log",
        }
    }
}

/// The tabs there is something to show in. Setup needs a board; firmware is
/// always there, since installing it is how an old or silent board gets
/// fixed; the log shows with a board or once there are lines (and stays
/// after a disconnect: the last lines may say why).
pub(crate) fn tabs(connected: bool, log: bool) -> Vec<Tab> {
    Tab::ALL
        .into_iter()
        .filter(|t| match t {
            Tab::Setup => connected,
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
    let list = Memo::new(move |_| tabs(connected(), log()));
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
                {panel(Tab::Setup, view! {
                    {move || {
                        let c = caps.get()?;
                        Some(match board_pins::board(&c.board) {
                            _ if !c.pins => view! { <Mismatch ui=ui old_firmware=true /> }.into_any(),
                            Some(board) => view! { <Setup ui=ui board=board /> }.into_any(),
                            None => view! { <Mismatch ui=ui old_firmware=false /> }.into_any(),
                        })
                    }}
                }.into_any())}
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
    fn offers_setup_only_with_a_board() {
        assert_eq!(tabs(false, false), [Tab::Firmware]);
        assert_eq!(tabs(false, true), [Tab::Firmware, Tab::Log]);
        assert_eq!(tabs(true, true), Tab::ALL);
    }

    #[test]
    fn falls_back_to_the_first_tab_when_the_picked_one_goes() {
        assert_eq!(shown(Tab::Setup, &tabs(true, false)), Tab::Setup);
        // The board went away.
        assert_eq!(shown(Tab::Setup, &tabs(false, true)), Tab::Firmware);
        assert_eq!(shown(Tab::Log, &[]), Tab::Firmware);
    }

    #[test]
    fn arrow_keys_wrap_around() {
        let t = tabs(true, true);
        assert_eq!(step(&t, Tab::Setup, "ArrowRight"), Some(Tab::Firmware));
        assert_eq!(step(&t, Tab::Log, "ArrowRight"), Some(Tab::Setup));
        assert_eq!(step(&t, Tab::Setup, "ArrowLeft"), Some(Tab::Log));
        assert_eq!(step(&t, Tab::Firmware, "Home"), Some(Tab::Setup));
        assert_eq!(step(&t, Tab::Firmware, "End"), Some(Tab::Log));
        assert_eq!(step(&t, Tab::Firmware, "a"), None);
        assert_eq!(step(&[], Tab::Firmware, "End"), None);
    }
}
