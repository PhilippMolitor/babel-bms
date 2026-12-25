//! What the public site says to someone without a board: what BabelBMS is
//! for, shown on a made-up pack, and the way into the demo (`demo`). Only in
//! the site's build; the board serves its own page to people who have one.

use bms_console::HidSettings;
use bms_core::BatteryState;
use bms_display::panel::Panel;
use bms_display::{Engine, defaults};
use board_pins::{BOARDS, Board};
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

/// What Home Assistant lists for it.
fn home(s: &BatteryState) -> String {
    let watts = i64::from(s.voltage_mv) * i64::from(s.current_ma) / 1_000_000;
    format!(
        "{} %, {}, {}, {watts} W",
        s.soc_percent,
        fmt_milli(s.voltage_mv.into(), "V"),
        fmt_milli(s.current_ma.into(), "A"),
    )
}

/// One pack and four that read it, live.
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
                {row("home", "Home Assistant", home)}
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

/// What a board can do that the others can't, after its name.
fn board_note(b: &Board) -> String {
    let mut notes: Vec<String> = b
        .built_in
        .iter()
        .map(|p| format!("{} built in", p.name()))
        .collect();
    // The C3 has no USB device, so it can't be a HID battery.
    if b.chip == "ESP32-C3" {
        notes.push("no battery for the computer".into());
    }
    notes.join(", ")
}

/// One thing BabelBMS does. `untried` marks what the docs say nobody has run
/// against the real device yet.
fn point(
    name: &'static str,
    title: &'static str,
    text: &'static str,
    untried: bool,
) -> impl IntoView {
    view! {
        <div class="point">
            {icon(name)}
            <h4>{title}</h4>
            <p>{text}</p>
            {untried.then(|| view! { <p class="hint">"Not tried on a real one yet."</p> })}
        </div>
    }
}

/// A part of the page: its heading and a line on it at the side, the rest
/// next to them.
#[component]
fn Band(
    title: &'static str,
    #[prop(optional)] id: &'static str,
    #[prop(optional)] about: &'static str,
    children: Children,
) -> impl IntoView {
    view! {
        <section class="band" id=(!id.is_empty()).then_some(id)>
            <header>
                <h2>{title}</h2>
                {(!about.is_empty()).then(|| view! { <p class="hint">{about}</p> })}
            </header>
            <div class="band-body">{children()}</div>
        </section>
    }
}

/// Outputs that reach the battery's readers the same way.
#[component]
fn Group(by: &'static str, children: Children) -> impl IntoView {
    view! {
        <div class="group">
            <h3>{by}</h3>
            <div class="points">{children()}</div>
        </div>
    }
}

#[component]
pub(crate) fn Landing() -> impl IntoView {
    let doc = |path: &str| format!("{REPO_URL}/blob/main/{path}");
    view! {
        <section class="hero">
            <div class="intro">
                <h1>"Let your battery talk to more than its phone app"</h1>
                <p>
                    "A battery management system (BMS) usually talks to nothing but its phone app. "
                    "BabelBMS is firmware for a small ESP32 board that reads the BMS and translates it: for your computer, a display, Home Assistant, a motor controller, a solar inverter and more."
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

        <Band title="Where the battery goes" about="Each one is off until you switch it on. Use one, or several at once.">
            <Group by="Over USB">
                {point("laptop", "Your computer",
                    "Windows shows the pack like a laptop battery, macOS and Linux as a UPS (Linux after a one-time setup). The computer warns you when the pack runs low and shuts down before it is empty.", false)}
            </Group>
            <Group by="On the board's pins">
                {point("display", "A display",
                    "Charge, power, graphs and more on a small OLED or color LCD, in a layout you arrange yourself.", false)}
                {point("bell", "A buzzer and a relay",
                    "Alarms such as “charge below 10 %” or “a cell above 3.6 V”: a buzzer beeps, and an output switches a relay, a lamp or a fan while the alarm lasts.", false)}
            </Group>
            <Group by="On the CAN bus, one of the three">
                {point("bus", "A VESC motor controller",
                    "The VESC sees a VESC BMS with every cell's voltage, the current, the temperatures and the charge, and can limit its power by them.", false)}
                {point("bolt", "A solar inverter",
                    "The inverter sees a Pylontech battery, and charges and discharges it within the limits you enter.", true)}
                {point("broadcast", "A drone's autopilot",
                    "ArduPilot and PX4 see a DroneCAN smart battery with charge, voltage, current and temperature.", true)}
            </Group>
            <Group by="Over Bluetooth">
                {point("home", "Home Assistant",
                    "The board broadcasts charge, voltage, current, power and temperature, encrypted. Home Assistant finds it by itself, without WiFi.", false)}
                {point("phone", "The BMS's phone app",
                    "A BMS takes one Bluetooth connection. BabelBMS holds it and passes the app through, so you keep using it.", false)}
            </Group>
            <Group by="On your home WiFi">
                {point("server", "An MQTT broker",
                    "The readings as JSON for any program that reads MQTT. Home Assistant sets the battery up as a device by itself.", true)}
                {point("plug", "A NAS and other computers",
                    "The board is a network UPS (NUT server): Synology, QNAP, Linux and others see the pack and shut down before it is empty.", true)}
            </Group>
        </Band>

        <Band title="Set up in the browser" about="This page is the setup app. There is nothing to install and no file to edit.">
            <div class="points">
                {point("chip", "Pins on a picture of your board",
                    "Every feature that needs wires gets its pins on a drawing of the board. The app shows which are free and which need care.", false)}
                {point("graph", "The display, pixel by pixel",
                    "Add numbers, bars, gauges and graphs, drag them into place on a preview of your display, and set their size and colors.", false)}
                {point("cells", "The pack, live",
                    "Charge, voltage, current, every cell and every temperature. Switch charging and discharging from the page, or with a switch on the board's pins.", false)}
                {point("wifi", "From a phone too",
                    "Press RESET three times and the board opens its own WiFi with the same app. On your home WiFi the app has an address of its own, with a password if you want one.", false)}
                {point("download", "Updates that keep your settings",
                    "New firmware installs from the page, over USB or WiFi. The paired BMS and everything you set up stay.", false)}
            </div>
            <div class="actions"><a class="btn" href="?demo">"See all of it in the demo"</a></div>
        </Band>

        <Band title="How it behaves">
            <div class="points">
                {point("switch", "Off until you switch it on",
                    "A new board does nothing. It never pairs by itself, so it can't pick up a neighbour's pack.", false)}
                {point("alert", "No made-up values",
                    "When the BMS stops answering, the computer sees the battery as missing after 30 seconds, and CAN data stops after 5.", false)}
                {point("link", "It finds the BMS again",
                    "The board remembers the BMS and reconnects on every start. Its light shows what it is doing.", false)}
            </div>
        </Band>

        <Band title="What you need" id="need">
            <div class="needs">
                <div>
                    <h3>"A BMS"</h3>
                    <ul>
                        <li>"JBD, also sold as Xiaoxiang or Jiabaida"</li>
                        <li>"JK (Jikong), firmware 10.x or newer"</li>
                        <li>"Daly smart BMS"</li>
                        <li>"ANT from 2021 on"</li>
                    </ul>
                    <p class="hint">"Over Bluetooth. A JBD or an older Daly also works on its UART port, through a digital isolator."</p>
                </div>
                <div>
                    <h3>"A board"</h3>
                    <ul>
                        {BOARDS.iter().map(|b| {
                            let note = board_note(b);
                            view! {
                                <li>
                                    {b.label}
                                    {(!note.is_empty()).then(|| view! { <small>{note}</small> })}
                                </li>
                            }
                        }).collect_view()}
                    </ul>
                </div>
                <div>
                    <h3>"Only if you use them"</h3>
                    <ul>
                        <li>"A display"<small>"OLED or color LCD"</small></li>
                        <li>"A CAN transceiver"<small>"SN65HVD230, for a VESC, inverter or autopilot"</small></li>
                        <li>"A buzzer or a relay board"<small>"for alarms"</small></li>
                        <li>"Switches or buttons"<small>"for charging and discharging"</small></li>
                    </ul>
                </div>
            </div>
            <p>
                <a href=format!("{REPO_URL}#what-you-need") target="_blank" rel="noopener">"Supported hardware in detail"</a>
                " and "
                <a href=doc("docs/wiring.md") target="_blank" rel="noopener">"how to wire it"</a>
            </p>
        </Band>

        <Band title="Get started">
            <ol>
                <li>"Open this page in Chrome or Edge on a computer. Hold the board's BOOT button while you plug it in, and install the firmware below."</li>
                <li>"Click “Connect board” at the top and pick “BabelBMS Battery”."</li>
                <li>"Pair your BMS, then switch on what you want."</li>
            </ol>
        </Band>

        <Band title="Where it stands">
            <p>
                "BabelBMS is at an early stage. Its logic is tested on a computer and the firmware runs on real boards, but most features have not been confirmed on real hardware yet, and nobody has tried the solar inverter, the autopilot, MQTT or the network UPS against a real device. Test a shutdown or a charge limit before you rely on it."
            </p>
            <p>
                "It is free for any noncommercial use, and the source is on "
                <a href=REPO_URL target="_blank" rel="noopener">"GitHub"</a>
                ". Hardware tests and bug reports "
                <a href=doc("CONTRIBUTING.md") target="_blank" rel="noopener">"help the most"</a>
                "."
            </p>
        </Band>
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
        assert_eq!(home(&s), "75 %, 48.12 V, -10.00 A, -481 W");
    }

    #[test]
    fn says_what_sets_a_board_apart() {
        let note = |name| board_pins::board(name).map(board_note);
        assert_eq!(note("esp32s3-supermini").as_deref(), Some(""));
        assert_eq!(note("esp32s3-lcd-147").as_deref(), Some("display built in"));
        assert_eq!(
            note("esp32c3-supermini").as_deref(),
            Some("no battery for the computer")
        );
    }
}
