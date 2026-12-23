//! Choosing pins: a slot per wire, and the board drawn with its pins. The
//! tables behind it are the firmware's own (`board-pins`).

use board_pins::{Board, Feature, MAX_ROLES, Pad, Pins, Role, Rule, Slots, UsbEnd, Wires, Wiring};
use leptos::prelude::*;

use crate::state::Ui;
use crate::view::icon;

/// The pins of one feature while they are being chosen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Draft {
    pub(crate) wiring: Wiring,
    slots: Slots,
    /// The wire the next pin tapped on the board goes to.
    active: usize,
}

impl Draft {
    /// The pins `wiring` has now, or the suggested ones.
    pub(crate) fn new(wiring: Wiring, board: &Board, pins: &Pins) -> Self {
        let slots = pins
            .get(wiring.feature())
            .filter(|w| w.wiring() == wiring)
            .map_or_else(|| wiring.suggest(board, pins), |w| w.slots());
        Self {
            wiring,
            slots,
            active: 0,
        }
    }

    /// The chosen pins, once every wire that needs one has one.
    pub(crate) fn wires(&self) -> Option<Wires> {
        Wires::new(self.wiring, self.slots)
    }

    fn slot(&self, i: usize) -> Option<u8> {
        self.slots.get(i).copied().flatten()
    }

    fn role(&self) -> Option<&'static Role> {
        self.wiring.roles().get(self.active)
    }

    fn activate(&mut self, i: usize) {
        self.active = i.min(MAX_ROLES - 1);
    }

    /// Puts the active wire on `gpio`. A wire already there swaps places.
    /// Then moves on to the next wire that still needs a pin.
    fn pick(&mut self, gpio: u8) {
        let old = self.slot(self.active);
        for s in &mut self.slots {
            if *s == Some(gpio) {
                *s = old;
            }
        }
        if let Some(s) = self.slots.get_mut(self.active) {
            *s = Some(gpio);
        }
        let missing = |(i, r): &(usize, &Role)| !r.optional && self.slot(*i).is_none();
        if let Some((i, _)) = self.wiring.roles().iter().enumerate().find(missing) {
            self.active = i;
        }
    }

    fn clear(&mut self, i: usize) {
        if let Some(s) = self.slots.get_mut(i) {
            *s = None;
        }
        self.active = i;
    }

    /// The wire on `gpio`.
    fn wire_on(&self, gpio: u8) -> Option<&'static Role> {
        let i = self.slots.iter().position(|s| *s == Some(gpio))?;
        self.wiring.roles().get(i)
    }

    /// Whether no other feature has one of the chosen pins in `pins`.
    pub(crate) fn fits(&self, board: &Board, pins: &Pins) -> bool {
        let own = self.wiring.feature();
        self.slots
            .iter()
            .flatten()
            .all(|&g| pins.owner(board, g).is_none_or(|(f, _)| f == own))
    }

    /// What to know about the chosen pins, one line each.
    fn cares(&self, board: &Board) -> Vec<String> {
        self.slots
            .iter()
            .flatten()
            // The start-up messages are no news on the log's own pin.
            .filter(|&&g| !(self.wiring == Wiring::Log && g == board.log))
            .filter_map(|&g| match board.rule(g) {
                Some(Rule::Care(why)) => Some(format!("GPIO{g}: {why}")),
                _ => None,
            })
            .collect()
    }
}

/// How a pin looks on the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Free,
    Care,
    /// Another feature's.
    Used,
    /// Of the feature being set up.
    Mine,
    Reserved,
}

impl Look {
    fn class(self) -> &'static str {
        match self {
            Look::Free => "gpio",
            Look::Care => "gpio care",
            Look::Used => "gpio used",
            Look::Mine => "gpio mine",
            Look::Reserved => "gpio off",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Look::Free => "free",
            Look::Care => "free, take care",
            Look::Used => "in use",
            Look::Mine => "chosen",
            Look::Reserved => "not available",
        }
    }
}

/// A wire's name with its feature: `CAN TX`. A display has the most wires,
/// and their names say enough.
fn wire_label(f: Feature, wire: &str) -> String {
    match f {
        Feature::Display | Feature::Light => {
            if wire.is_empty() {
                f.name().into()
            } else {
                wire.into()
            }
        }
        Feature::Switch(_) | Feature::Buzzer | Feature::AlarmOut => f.name().into(),
        _ => format!("{} {wire}", f.name()),
    }
}

/// How `gpio` looks and what is written next to it.
fn look(board: &Board, pins: &Pins, draft: Option<&Draft>, gpio: u8) -> (Look, String) {
    if let Some(role) = draft.and_then(|d| d.wire_on(gpio)) {
        return (Look::Mine, role.name.into());
    }
    let others = draft.map_or(*pins, |d| pins.without(d.wiring.feature()));
    if let Some((f, wire)) = others.owner(board, gpio) {
        return (Look::Used, wire_label(f, wire));
    }
    match board.rule(gpio) {
        Some(Rule::Free) => (Look::Free, String::new()),
        Some(Rule::Care(_)) => (Look::Care, String::new()),
        Some(Rule::Reserved(why)) => {
            let tag = ["BOOT", "USB"].into_iter().find(|t| why.contains(t));
            (Look::Reserved, tag.unwrap_or_default().into())
        }
        // Its feature is off, but nothing else gets the pin.
        Some(Rule::BuiltIn(b)) => {
            let wire = b.wires().iter().find(|(g, _)| *g == gpio);
            // Else it is one the part needs held (`Hold`).
            let name = wire.map_or("Power", |(_, r)| r.name);
            (Look::Reserved, wire_label(b.feature(), name))
        }
        None => (Look::Reserved, String::new()),
    }
}

/// The line under the map about the pin last tapped.
fn about(board: &Board, pins: &Pins, draft: Option<&Draft>, gpio: u8) -> (String, String) {
    let (look, tag) = look(board, pins, draft, gpio);
    let title = match look {
        Look::Mine | Look::Used => format!("GPIO{gpio}, {tag}"),
        Look::Reserved => format!("GPIO{gpio} can't be used"),
        Look::Free | Look::Care => format!("GPIO{gpio} is free"),
    };
    const CAN_DO: &str = "Can do CAN, UART, SPI, I²C and a switch or button.";
    let text = match board.rule(gpio) {
        Some(Rule::Care(why)) => format!("{why} {CAN_DO}"),
        Some(Rule::Reserved(why)) => why.into(),
        Some(Rule::BuiltIn(b)) => format!("Wired to the board's {}.", b.name()),
        _ => CAN_DO.into(),
    };
    (title, text)
}

/// The wires of the feature being set up, each with its pin.
#[component]
pub(crate) fn PinSlots(
    ui: Ui,
    board: &'static Board,
    draft: RwSignal<Option<Draft>>,
    seen: RwSignal<Option<u8>>,
) -> impl IntoView {
    let edit = move |f: &dyn Fn(&mut Draft)| {
        draft.update(|d| {
            if let Some(d) = d {
                f(d);
            }
        })
    };
    view! {
        <h3>"Pins"</h3>
        <p class="hint">"Suggested pins are filled in. To change one, select it, then pick a pin on the board."</p>
        <div class="slots">
            {move || draft.get().map(|d| d.wiring.roles().iter().enumerate().map(|(i, role)| {
                let pin = d.slot(i);
                view! {
                    <div class="slot-row">
                        <button
                            type="button"
                            class="slot"
                            class:active=d.active == i
                            aria-pressed=(d.active == i).to_string()
                            on:click=move |_| edit(&|d| d.activate(i))
                        >
                            <span><b>{role.name}</b><small>{role.wire}</small></span>
                            <em class:none=pin.is_none()>{pin.map_or("Not used".into(), |g| format!("GPIO{g}"))}</em>
                        </button>
                        {(role.optional && pin.is_some()).then(|| view! {
                            <button type="button" class="btn quiet" aria-label=format!("Clear {}", role.name)
                                on:click=move |_| edit(&|d| d.clear(i))>"Clear"</button>
                        })}
                    </div>
                }
            }).collect_view())}
        </div>
        {move || {
            let cares = draft.get().map(|d| d.cares(board)).unwrap_or_default();
            (!cares.is_empty()).then(|| view! {
                <p class="status warn">{icon("alert")}<span>{cares.join(" ")}</span></p>
            })
        }}
        // On a narrow screen the board sits here, next to the wires.
        <div class="inmap"><PinMap ui=ui board=board draft=draft seen=seen /></div>
    }
}

/// The board and its pins. While a feature is set up, a tap gives its
/// active wire that pin; otherwise it says what the pin does.
#[component]
pub(crate) fn PinMap(
    ui: Ui,
    board: &'static Board,
    draft: RwSignal<Option<Draft>>,
    seen: RwSignal<Option<u8>>,
) -> impl IntoView {
    let pins = move || ui.pins.get().map(|p| p.pins).unwrap_or_default();
    let tap = move |g: u8| {
        seen.set(Some(g));
        draft.update(|d| {
            if let Some(d) = d {
                d.pick(g);
            }
        });
    };
    let pin = move |g: u8| {
        let state = Memo::new(move |_| {
            let d = draft.get();
            let (l, tag) = look(board, &pins(), d.as_ref(), g);
            // Only pins the active wire can take, while there is one.
            let shut = d.is_some() && matches!(l, Look::Used | Look::Reserved);
            (l, tag, shut)
        });
        view! {
            <button
                type="button"
                class=move || state.get().0.class()
                class:sel=move || draft.with(Option::is_none) && seen.get() == Some(g)
                disabled=move || state.get().2
                aria-label=move || {
                    let (l, tag, _) = state.get();
                    let tag = if tag.is_empty() { tag } else { format!(": {tag}") };
                    format!("GPIO{g}, {}{tag}", l.label())
                }
                on:click=move |_| tap(g)
            >{g}</button>
        }
    };
    let tag = move |pad: Option<&Pad>, class: &'static str| {
        let gpio = match pad {
            Some(Pad::Gpio(g)) => Some(*g),
            _ => None,
        };
        view! {
            <span class=class aria-hidden="true">
                {move || gpio.map(|g| look(board, &pins(), draft.get().as_ref(), g).1)}
            </span>
        }
    };
    let pad = move |p: Option<&Pad>| match p {
        Some(Pad::Gpio(g)) => pin(*g).into_any(),
        Some(Pad::Fixed(name)) => view! { <span class="gpio off">{*name}</span> }.into_any(),
        None => view! { <span></span> }.into_any(),
    };
    let rows = board.left.len().max(board.right.len());
    let role = move || draft.get().and_then(|d| d.role());
    view! {
        <div class="side">
            <h2>{move || if draft.with(Option::is_some) { "Pick a pin" } else { "Pins in use" }}</h2>
            {move || role().map(|r| view! {
                <p class="side-hint">{format!("Choose a free pin for {}", r.name)}</p>
            })}
            <div class="map">
                <div class="pcb"></div>
                <div class="usb" class:bottom=board.usb == UsbEnd::Bottom>"USB"</div>
                <div class="soc">{board.chip}</div>
                {(0..rows).map(|i| view! {
                    <div class="pin-row">
                        {tag(board.left.get(i), "tag-left")}
                        {pad(board.left.get(i))}
                        <span></span>
                        {pad(board.right.get(i))}
                        {tag(board.right.get(i), "tag-right")}
                    </div>
                }).collect_view()}
            </div>
            {(!board.pads.is_empty()).then(|| view! {
                <div class="back-pads">
                    <h3>"Solder pads"</h3>
                    <div>{board.pads.iter().map(|g| pin(*g)).collect_view()}</div>
                </div>
            })}
            <div class="about" aria-live="polite">
                {move || {
                    seen.get().map_or_else(
                        || view! { "Tap a pin to see what it can do." }.into_any(),
                        |g| {
                            let (title, text) = about(board, &pins(), draft.get().as_ref(), g);
                            view! { <b>{title}</b><br />{text} }.into_any()
                        },
                    )
                }}
            </div>
            <div class="key" aria-hidden="true">
                <span><i></i>"Free"</span>
                <span><i class="used"></i>"In use"</span>
                <span><i class="care"></i>"Take care"</span>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use board_pins::ESP32S3_SUPERMINI as S3;

    fn can(tx: u8, rx: u8) -> Pins {
        let mut d = Draft::new(Wiring::Can, &S3, &Pins::default());
        d.pick(tx);
        d.activate(1);
        d.pick(rx);
        Pins::default().with(d.wires().unwrap())
    }

    #[test]
    fn starts_from_the_suggested_or_the_saved_pins() {
        let d = Draft::new(Wiring::Can, &S3, &Pins::default());
        assert_eq!((d.slot(0), d.slot(1)), (Some(4), Some(5)));
        assert!(d.wires().is_some());
        let d = Draft::new(Wiring::Can, &S3, &can(1, 2));
        assert_eq!((d.slot(0), d.slot(1)), (Some(1), Some(2)));
    }

    #[test]
    fn picking_a_wires_own_pin_swaps() {
        let mut d = Draft::new(Wiring::Can, &S3, &Pins::default());
        d.pick(5);
        assert_eq!((d.slot(0), d.slot(1)), (Some(5), Some(4)));
    }

    #[test]
    fn clearing_an_optional_wire_keeps_the_rest() {
        let mut d = Draft::new(Wiring::Spi, &S3, &Pins::default());
        d.clear(3);
        assert_eq!(d.slot(3), None);
        assert!(d.wires().is_some());
        // The cleared wire takes the next pin.
        d.pick(1);
        assert_eq!(d.slot(3), Some(1));
        // A wire that needs a pin.
        d.clear(0);
        assert!(d.wires().is_none());
    }

    #[test]
    fn a_choice_stands_until_another_feature_takes_its_pin() {
        let mut d = Draft::new(Wiring::Uart, &S3, &Pins::default());
        d.pick(1);
        assert!(d.fits(&S3, &can(4, 5)));
        assert!(!d.fits(&S3, &can(1, 5)));
        // The light is a feature too.
        d.pick(S3.led_gpio().unwrap());
        assert!(!d.fits(&S3, &Pins::default()));
        // Its own saved pins are no conflict.
        assert!(Draft::new(Wiring::Can, &S3, &can(1, 2)).fits(&S3, &can(1, 2)));
    }

    #[test]
    fn the_map_names_what_uses_a_pin() {
        let pins = can(4, 5);
        let of = |d: Option<&Draft>, g| look(&S3, &pins, d, g);
        assert_eq!(of(None, 4), (Look::Used, "CAN TX".into()));
        assert_eq!(of(None, 48), (Look::Used, "Light".into()));
        assert_eq!(of(None, 6).0, Look::Free);
        assert_eq!(of(None, 3).0, Look::Care);
        assert_eq!(of(None, 45).0, Look::Reserved);
        // Moving CAN: its old pins are up for grabs.
        let mut d = Draft::new(Wiring::Can, &S3, &pins);
        d.pick(1);
        assert_eq!(of(Some(&d), 1), (Look::Mine, "TX".into()));
        assert_eq!(of(Some(&d), 4).0, Look::Free);
        let kit = &board_pins::ESP32S3_DEVKITC;
        assert_eq!(look(kit, &pins, None, 0), (Look::Reserved, "BOOT".into()));
        assert_eq!(look(kit, &pins, None, 19), (Look::Reserved, "USB".into()));
    }

    #[test]
    fn the_map_says_what_is_built_in() {
        let board = &board_pins::EXAMPLE;
        let off = Pins::default();
        assert_eq!(
            look(board, &off, None, 4),
            (Look::Reserved, "CAN TX".into())
        );
        assert_eq!(look(board, &off, None, 12).1, "Clock");
        assert_eq!(
            look(board, &off, None, 13),
            (Look::Reserved, "Power".into())
        );
        let can = board.built_in(Feature::Can).unwrap().wires();
        assert_eq!(look(board, &off.with(can), None, 4).0, Look::Used);
        let (title, text) = about(board, &off, None, 4);
        assert_eq!(title, "GPIO4 can't be used");
        assert_eq!(text, "Wired to the board's CAN transceiver.");
    }

    #[test]
    fn warns_about_start_up_pins_but_not_the_logs_own() {
        let mut d = Draft::new(Wiring::Can, &S3, &Pins::default());
        assert!(d.cares(&S3).is_empty());
        d.pick(3);
        assert_eq!(d.cares(&S3).len(), 1);
        assert!(
            Draft::new(Wiring::Log, &S3, &Pins::default())
                .cares(&S3)
                .is_empty()
        );
    }
}
