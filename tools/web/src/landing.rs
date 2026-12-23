//! What the public site says to someone without a board: what BabelBMS is
//! for, shown on a made-up pack, and the way into the demo (`demo`). Only in
//! the site's build; the board serves its own page to people who have one.

use bms_console::HidSettings;
use bms_core::BatteryState;
use bms_display::panel::Panel;
use bms_display::{Engine, defaults};
use gloo_timers::callback::Interval;
use leptos::html;
use leptos::prelude::*;

use crate::REPO_URL;
use crate::board::serial_available;
use crate::demo::pack::{BIKE, Pack};
use crate::editor::paint;
use crate::state::now;
use crate::view::{fmt_milli, icon};

/// The display in the picture, as wide as its layout gets.
const PANEL: &str = "st7789-284x76";
const FRAME_MS: u32 = 100;
/// The past the display's graph starts with: all of its ten minutes, up to
/// where the pack has been in use for a while and its time left has settled.
const PAST_MS: u64 = 640_000;
const PAST_STEP_MS: u64 = 500;

/// What a computer shows of it, with the settings a board starts with.
fn computer(s: &BatteryState) -> String {
    let warning = HidSettings::default().warning_percent;
    format!("{} %, warns you at {warning} %", s.soc_percent)
}

/// What a motor controller limits its current by.
fn vesc(s: &BatteryState) -> String {
    let cell = |mv: Option<u16>| f64::from(mv.unwrap_or_default()) / 1000.0;
    format!(
        "{}, cells {:.3} to {:.3} V, {:.0} °C",
        fmt_milli(s.voltage_mv.into(), "V"),
        cell(s.min_cell_mv()),
        cell(s.max_cell_mv()),
        s.max_temperature().map_or(0.0, |t| f64::from(t.0) / 10.0),
    )
}

/// One pack and the three that read it, live.
#[component]
fn Readers() -> impl IntoView {
    let canvas = NodeRef::<html::Canvas>::new();
    let state = RwSignal::new(Pack::new(&BIKE).state());
    let (w, h) = Panel::find(PANEL).map_or((284, 76), |p| p.size(p.rotation));
    let mut pack = Pack::new(&BIKE);
    let mut engine = Engine::new(w, h, true, defaults::layout(w, h, true, false));
    let mut ms = 0;
    while ms < PAST_MS {
        ms += PAST_STEP_MS;
        pack.run(PAST_STEP_MS);
        engine.tick(ms, Some(&pack.state()));
    }
    let mut last = now();
    let mut shown = 0;
    let frame = move || {
        let at = now();
        let passed = (at - last).max(0.0) as u64;
        last = at;
        ms += passed;
        pack.run(passed);
        let s = pack.state();
        engine.tick(ms, Some(&s));
        if let Some(c) = canvas.get_untracked() {
            paint(&c, &mut engine);
        }
        // The figures once a second, to stay readable.
        if ms / 1000 != shown {
            shown = ms / 1000;
            state.set(s);
        }
    };
    let interval = StoredValue::new_local(Some(Interval::new(FRAME_MS, frame)));
    on_cleanup(move || {
        interval.try_update_value(Option::take);
    });
    let row = |name: &'static str, who: &'static str, says: fn(&BatteryState) -> String| {
        view! {
            <div class="reader">
                {icon(name)}
                <dt>{who}</dt>
                <dd class="num">{move || state.with(says)}</dd>
            </div>
        }
    };
    view! {
        <figure class="readers">
            <dl>
                {row("laptop", "Computer", computer)}
                {row("bus", "VESC motor controller", vesc)}
                <div class="reader">
                    {icon("display")}
                    <dt>"Display"</dt>
                    <dd>
                        <canvas node_ref=canvas width=w height=h role="img"
                            aria-label="The pack's charge, power and voltage on a small color display"></canvas>
                    </dd>
                </div>
            </dl>
            <figcaption class="hint">"One simulated e-bike pack, as each of them gets it"</figcaption>
        </figure>
    }
}

#[component]
pub(crate) fn Landing() -> impl IntoView {
    let does = |name: &'static str, title: &'static str, text: &'static str| {
        view! {
            <div>
                <h3>{icon(name)}{title}</h3>
                <p>{text}</p>
            </div>
        }
    };
    view! {
        <section class="hero">
            <div class="intro">
                <h1>"Show your battery to your computer, your VESC and a display"</h1>
                <p>
                    "A battery management system (BMS) usually talks to nothing but its phone app. "
                    "BabelBMS is firmware for a small ESP32 board that reads the BMS over Bluetooth and passes it on: to your computer, a small display and a VESC, the motor controller in many DIY e-bikes and e-skateboards."
                </p>
                <div class="actions">
                    <a class="btn primary" href="?demo">"Try the demo"</a>
                    {if serial_available() {
                        view! { <a class="btn" href="#settings">"Install the firmware"</a> }
                    } else {
                        view! { <a class="btn" href="#need">"What you need"</a> }
                    }}
                </div>
                <p class="hint">"The demo runs in this page and needs no hardware."</p>
            </div>
            <Readers />
        </section>
        <section class="does">
            <h2>"What BabelBMS does"</h2>
            <div class="does-list">
                {does("laptop", "Your computer sees a battery",
                    "Over USB, Windows shows the pack like a laptop battery, macOS and Linux as a UPS (Linux after a one-time setup). The computer warns you when the pack runs low and shuts down before it is empty.")}
                {does("bus", "Your VESC sees a VESC BMS",
                    "On the CAN bus, the motor controller gets every cell's voltage, the current and the temperatures, and can limit its power by them.")}
                {does("display", "A display shows what you choose",
                    "Charge, power, graphs and more on a small OLED or color LCD. You arrange the layout in the browser and see it pixel by pixel.")}
                {does("phone", "The BMS's phone app still works",
                    "A BMS takes one Bluetooth connection. BabelBMS holds it and passes the app through, so you can use both.")}
            </div>
            <h2 id="need">"What you need"</h2>
            <p>
                "A JBD, JK, Daly or ANT BMS with Bluetooth, and an ESP32-S3 board, such as the ESP32-S3 SuperMini. "
                "An ESP32-C3 works too, but can't be a battery for the computer. "
                <a href=format!("{REPO_URL}#what-you-need") target="_blank" rel="noopener">"Supported hardware in detail"</a>
            </p>
            <p>"BabelBMS is at an early stage, and most features have not been confirmed on real hardware yet. It is free for noncommercial use."</p>
            <h2>"Set it up"</h2>
            <ol>
                <li>"Open this page in Chrome or Edge on a computer, plug the board in and install the firmware below."</li>
                <li>"Click “Connect board” at the top and pick “BabelBMS Battery”."</li>
                <li>"Pair your BMS, then switch on what you want."</li>
            </ol>
            <p>"Once the firmware is on, a phone works too: press the board's RESET button three times in a row and join its WiFi “BabelBMS-…”."</p>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_each_reader_gets() {
        let s = BatteryState {
            voltage_mv: 48_120,
            current_ma: -10_000,
            soc_percent: 75,
            cell_mv: [3691, 3712].into_iter().collect(),
            temperatures: [bms_core::DeciCelsius(268)].into_iter().collect(),
            ..BatteryState::default()
        };
        assert_eq!(computer(&s), "75 %, warns you at 20 %");
        assert_eq!(vesc(&s), "48.12 V, cells 3.691 to 3.712 V, 27 °C");
    }
}
