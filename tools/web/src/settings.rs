//! The pages of the app and the list that leads to them, in three groups:
//! the battery (its readings, its BMS, its alarms), everything the battery
//! is sent to, and the board itself.
//!
//! On a wide screen the list stands beside the page. On a narrow one it is
//! the first screen and a page replaces it. The address says which page
//! shows (`#/can`), so the browser's back button works and a link can name
//! a page.
//!
//! Every page stays mounted and the ones not shown are only `hidden`, so
//! what was typed into one survives a look at another.

use leptos::ev;
use leptos::prelude::*;

use crate::firmware::{Firmware, Index};
use crate::live::{FirstStep, LiveData};
use crate::logs::LogPanel;
use crate::setup::{DebugLog, SetupPage, UnknownBoard, has_bms, page_line, poll_states, poll_wifi};
use crate::state::Ui;
use crate::view::icon;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Page {
    Overview,
    Bms,
    Alarms,
    Computer,
    Can,
    Display,
    HomeAssistant,
    Mqtt,
    Nut,
    Wifi,
    Pins,
    Backup,
    Firmware,
    Log,
}

/// What a page is about; the list is grouped by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Group {
    Battery,
    SendsTo,
    Board,
}

impl Group {
    const ALL: [Group; 3] = [Group::Battery, Group::SendsTo, Group::Board];

    fn label(self) -> &'static str {
        match self {
            Group::Battery => "Battery",
            Group::SendsTo => "Sends to",
            Group::Board => "Board",
        }
    }
}

impl Page {
    const ALL: [Page; 14] = [
        Page::Overview,
        Page::Bms,
        Page::Alarms,
        Page::Computer,
        Page::Can,
        Page::Display,
        Page::HomeAssistant,
        Page::Mqtt,
        Page::Nut,
        Page::Wifi,
        Page::Pins,
        Page::Backup,
        Page::Firmware,
        Page::Log,
    ];

    fn group(self) -> Group {
        match self {
            Page::Overview | Page::Bms | Page::Alarms => Group::Battery,
            Page::Computer
            | Page::Can
            | Page::Display
            | Page::HomeAssistant
            | Page::Mqtt
            | Page::Nut => Group::SendsTo,
            Page::Wifi | Page::Pins | Page::Backup | Page::Firmware | Page::Log => Group::Board,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Page::Overview => "Overview",
            Page::Bms => "BMS",
            Page::Alarms => "Alarms",
            Page::Computer => "Computer",
            Page::Can => "CAN bus",
            Page::Display => "Display",
            Page::HomeAssistant => "Home Assistant",
            Page::Mqtt => "MQTT",
            Page::Nut => "Network UPS",
            Page::Wifi => "WiFi",
            Page::Pins => "Pins and light",
            Page::Backup => "Backup",
            Page::Firmware => "Firmware",
            Page::Log => "Log",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Page::Overview => "gauge",
            Page::Bms => "battery",
            Page::Alarms => "bell",
            Page::Computer => "laptop",
            Page::Can => "bus",
            Page::Display => "display",
            Page::HomeAssistant => "home",
            Page::Mqtt => "broadcast",
            Page::Nut => "server",
            Page::Wifi => "wifi",
            Page::Pins => "chip",
            Page::Backup => "file",
            Page::Firmware => "download",
            Page::Log => "terminal",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Page::Overview => "overview",
            Page::Bms => "bms",
            Page::Alarms => "alarms",
            Page::Computer => "computer",
            Page::Can => "can",
            Page::Display => "display",
            Page::HomeAssistant => "home-assistant",
            Page::Mqtt => "mqtt",
            Page::Nut => "network-ups",
            Page::Wifi => "wifi",
            Page::Pins => "pins",
            Page::Backup => "backup",
            Page::Firmware => "firmware",
            Page::Log => "log",
        }
    }

    /// The address that opens the page.
    pub(crate) fn href(self) -> String {
        format!("#/{}", self.id())
    }

    /// The page an address names. Other fragments, such as the landing
    /// page's own, name none.
    fn of_hash(hash: &str) -> Option<Page> {
        let id = hash.strip_prefix("#/")?;
        Page::ALL.into_iter().find(|p| p.id() == id)
    }
}

/// The address that opens the list, where it is a screen of its own.
const LIST: &str = "#/";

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

/// The pages there is something to show on. Setup needs a board this page
/// knows; the overview also a BMS to read, since without one the first step
/// stands above the list instead; firmware is always there, since installing it is
/// how a new or silent board gets going; the log shows with a board or once
/// there are lines (and stays after a disconnect: the last lines may say
/// why).
pub(crate) fn pages(offer: Offer, bms: bool, log: bool) -> Vec<Page> {
    let setup = matches!(offer, Offer::Setup { .. });
    Page::ALL
        .into_iter()
        .filter(|p| match p {
            Page::Overview => setup && bms,
            Page::Computer => offer == Offer::Setup { hid: true },
            Page::Pins => offer != Offer::NoBoard,
            Page::Firmware => true,
            Page::Log => log,
            _ => setup,
        })
        .collect()
}

/// The page to show: the one picked, while it is there, else the first.
pub(crate) fn shown(picked: Option<Page>, pages: &[Page]) -> Page {
    picked
        .filter(|p| pages.contains(p))
        .or(pages.first().copied())
        .unwrap_or(Page::Firmware)
}

/// Opens a page, as a link to it would.
pub(crate) fn go(page: Page) {
    let _ = window().location().set_hash(&page.href());
}

#[component]
pub(crate) fn Settings(
    ui: Ui,
    index: RwSignal<Option<Result<Index, String>>>,
    onboard: Signal<bool>,
) -> impl IntoView {
    let picked = ui.page;
    let read = move || {
        let hash = window().location().hash().unwrap_or_default();
        picked.set(Page::of_hash(&hash));
    };
    read();
    let listener = window_event_listener(ev::hashchange, move |_| {
        read();
        // A page opens at its top, also when the list was scrolled.
        window().scroll_to_with_x_and_y(0.0, 0.0);
    });
    on_cleanup(move || listener.remove());

    let connected = move || ui.caps.with(Option::is_some);
    let log = move || connected() || !ui.logs.with(Vec::is_empty) || !ui.log.with(Vec::is_empty);
    // Only a different board starts the pages over, not its return from a restart.
    let caps = Memo::new(move |_| ui.caps.get());
    let offer = Memo::new(move |_| match caps.get() {
        None => Offer::NoBoard,
        Some(c) if board_pins::board(&c.board).is_none() => Offer::Unknown,
        Some(c) => Offer::Setup { hid: c.hid },
    });
    let board = Memo::new(move |_| caps.get().and_then(|c| board_pins::board(&c.board)));
    // Before the board said what it is linked to, nothing asks for a BMS.
    let no_bms = Memo::new(move |_| ui.status.with(Option::is_some) && !has_bms(ui));
    let list = Memo::new(move |_| pages(offer.get(), !no_bms.get(), log()));
    let busy = RwSignal::new(false);
    poll_states(ui);
    poll_wifi(ui);
    let active = Memo::new(move |_| list.with(|l| shown(picked.get(), l)));
    // One page is no choice, and needs no list.
    let choice = Memo::new(move |_| list.with(Vec::len) > 1);
    // On a narrow screen the list shows alone until a page is picked.
    let listing = Memo::new(move |_| {
        choice.get() && !picked.get().is_some_and(|p| list.with(|l| l.contains(&p)))
    });

    let pane = move |page: Page, card: bool, body: AnyView| {
        view! {
            <section
                class="pane"
                class:card=card
                id=format!("page-{}", page.id())
                aria-label=page.label()
                hidden=move || active.get() != page
            >
                {body}
            </section>
        }
    };

    view! {
        <Show when=move || connected() && no_bms.get()><FirstStep ui=ui /></Show>
        <div class="shell" id="settings" class:listing=listing class:single=move || !choice.get()>
            <nav class="nav" aria-label="Pages" hidden=move || !choice.get()>
                {Group::ALL.into_iter().map(|group| view! {
                    <Show when=move || list.with(|l| l.iter().any(|p| p.group() == group))>
                        <div class="nav-group">
                            <h2>{group.label()}</h2>
                            <For each=move || list.get().into_iter().filter(move |p| p.group() == group) key=|p| *p let:page>
                                <a
                                    href=page.href()
                                    class:current=move || active.get() == page
                                    // The list alone has no page open.
                                    aria-current=move || (active.get() == page && !listing.get()).then_some("page")
                                >
                                    {icon(page.icon())}
                                    <span class="nav-name">
                                        <b>{page.label()}</b>
                                        // What it is doing, where the list has room for it.
                                        <small>{move || page_line(ui, board.get(), page).map(|l| l.text)}</small>
                                    </span>
                                    {move || page_line(ui, board.get(), page).and_then(|l| l.tone).map(|tone| view! {
                                        <i class=format!("dot {}", tone.class())></i>
                                        <span class="sr-only">", on"</span>
                                    })}
                                    <span class="nav-more">{icon("chevron")}</span>
                                </a>
                            </For>
                        </div>
                    </Show>
                }).collect_view()}
            </nav>
            <div class="content">
                <Show when=move || choice.get()>
                    <a class="back small-link" href=LIST>{icon("left")}"All pages"</a>
                </Show>
                <Show when=move || list.with(|l| l.contains(&Page::Overview))>
                    {pane(Page::Overview, false, view! { <LiveData ui=ui /> }.into_any())}
                </Show>
                {move || {
                    let c = caps.get()?;
                    let Some(board) = board_pins::board(&c.board) else {
                        return Some(pane(Page::Pins, true, view! { <UnknownBoard /> }.into_any()).into_any());
                    };
                    Some(Page::ALL.into_iter().filter(|p| !matches!(p, Page::Overview | Page::Firmware | Page::Log)).map(|page| {
                        let there = Memo::new(move |_| list.with(|l| l.contains(&page)));
                        view! {
                            <Show when=move || there.get()>
                                {pane(page, true, view! { <SetupPage ui=ui board=board page=page busy=busy /> }.into_any())}
                            </Show>
                        }
                    }).collect_view().into_any())
                }}
                {pane(Page::Firmware, true, view! {
                    {move || if onboard.get() {
                        view! { <crate::onboard::Firmware ui=ui index=index /> }.into_any()
                    } else {
                        view! { <Firmware ui=ui index=index /> }.into_any()
                    }}
                }.into_any())}
                <Show when=log>
                    {pane(Page::Log, true, view! {
                        <LogPanel ui=ui />
                        {move || board.get().map(|board| view! { <DebugLog ui=ui board=board busy=busy /> })}
                    }.into_any())}
                </Show>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Offer = Offer::Setup { hid: true };

    #[test]
    fn offers_only_what_there_is_something_to_show_for() {
        assert_eq!(pages(Offer::NoBoard, true, false), [Page::Firmware]);
        assert_eq!(
            pages(Offer::NoBoard, true, true),
            [Page::Firmware, Page::Log]
        );
        // A board the page doesn't know says so first.
        assert_eq!(
            pages(Offer::Unknown, true, true),
            [Page::Pins, Page::Firmware, Page::Log]
        );
        assert_eq!(pages(ALL, true, true), Page::ALL);
        // Nothing to look at before there is a BMS.
        assert!(!pages(ALL, false, true).contains(&Page::Overview));
        // An ESP32-C3 can't be a USB battery.
        assert!(!pages(Offer::Setup { hid: false }, true, true).contains(&Page::Computer));
    }

    #[test]
    fn shows_the_first_page_when_the_picked_one_is_gone() {
        let all = pages(ALL, true, false);
        assert_eq!(shown(Some(Page::Can), &all), Page::Can);
        assert_eq!(shown(None, &all), Page::Overview);
        assert_eq!(shown(None, &pages(ALL, false, false)), Page::Bms);
        assert_eq!(
            shown(Some(Page::Can), &pages(Offer::NoBoard, true, true)),
            Page::Firmware
        );
        assert_eq!(shown(Some(Page::Log), &[]), Page::Firmware);
    }

    #[test]
    fn every_page_has_its_own_address() {
        for page in Page::ALL {
            assert_eq!(Page::of_hash(&page.href()), Some(page));
        }
        assert_eq!(Page::of_hash(LIST), None);
        assert_eq!(Page::of_hash("#need"), None);
        assert_eq!(Page::of_hash(""), None);
    }
}
