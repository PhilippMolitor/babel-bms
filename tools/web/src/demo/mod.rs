//! The demo: the whole setup app on a board and a battery that exist only in
//! the page, for people who have neither. Opened with `?demo`, and left by
//! loading the page without it.
//!
//! Only in the build for the public site (the `site` feature), as is the
//! page that leads to it (`landing.rs`).

mod board;
pub(crate) mod pack;

use std::cell::RefCell;

use gloo_timers::callback::Interval;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::settings::Tab;
use crate::setup::Row;
use crate::state::{Ui, now};
use crate::view::icon;
use board::DemoBoard;

/// How often the board gets to say something.
const POLL_MS: u32 = 100;

struct Demo {
    board: DemoBoard,
    started: f64,
    ui: Ui,
}

thread_local! {
    static DEMO: RefCell<Option<Demo>> = const { RefCell::new(None) };
}

/// Whether this page is the demo.
pub(crate) fn on() -> bool {
    let query = window().location().search().unwrap_or_default();
    is_demo(&query)
}

fn is_demo(query: &str) -> bool {
    query
        .trim_start_matches('?')
        .split('&')
        .any(|p| p == "demo" || p.starts_with("demo="))
}

/// The release the page was built after, as its board's firmware: what
/// `git describe` adds is left out, or the page would offer an update.
fn version() -> &'static str {
    let page = env!("BABEL_BMS_WEB_VERSION");
    page.split('-').next().unwrap_or(page)
}

/// Switches the board on, for as long as the page is open.
pub(crate) fn start(ui: Ui) {
    document().set_title("BabelBMS demo");
    DEMO.with(|d| {
        d.replace(Some(Demo {
            board: DemoBoard::new(version()),
            started: now(),
            ui,
        }))
    });
    Interval::new(POLL_MS, || deliver(None)).forget();
}

/// Sends the board a line.
pub(crate) fn send(line: String) {
    // Not right away: the page may be in the middle of reading an answer.
    spawn_local(async move { deliver(Some(&line)) });
}

fn deliver(line: Option<&str>) {
    let said = DEMO.with(|d| {
        let mut d = d.borrow_mut();
        let d = d.as_mut()?;
        if let Some(l) = line {
            d.board.receive(l);
        }
        let ms = (now() - d.started).max(0.0) as u64;
        Some((d.board.poll(ms), d.ui))
    });
    // As text, like from any board.
    if let Some((replies, ui)) = said {
        for r in replies {
            ui.on_line(r.to_line().trim_end().to_string());
        }
    }
}

/// Says that nothing here is real, and where to look.
#[component]
pub(crate) fn Notice(ui: Ui) -> impl IntoView {
    let go = move |tab: Tab, row: Option<Row>, label: &'static str| {
        let open = move |_| {
            ui.tab.set(tab);
            ui.open.set(row);
        };
        view! { <a href="#settings" on:click=open>{label}</a> }
    };
    view! {
        <aside class="demo" aria-label="Demo">
            <p>
                <b>"This is a demo with a simulated board and battery."</b>
                " Try anything, nothing real is switched. Choose what "
                {go(Tab::Computer, None, "your computer")} ", " {go(Tab::Vesc, None, "a VESC")} ", "
                {go(Tab::Display, None, "a display")} " and " {go(Tab::Network, None, "Home Assistant")} " get, or " {go(Tab::Bms, Some(Row::Bluetooth), "pair another BMS")} "."
            </p>
            <a class="btn" href="./">{icon("x")}"Leave the demo"</a>
        </aside>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_only_when_asked() {
        assert!(is_demo("?demo"));
        assert!(is_demo("?utm=x&demo=1"));
        assert!(!is_demo(""));
        assert!(!is_demo("?demolition"));
    }
}
