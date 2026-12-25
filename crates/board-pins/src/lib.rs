//! The boards: their pins, what is built into them, and which feature uses
//! which pin.
//!
//! One firmware image per board serves every wiring: features that need pins
//! (CAN, the wired UART, a display, switches and buttons, a buzzer and an
//! output for alarms, the debug log) start switched off, and giving one its
//! pins in the setup app switches it on.
//!
//! - [`Board`]: the pins a board brings out, and what each may be used for.
//!   A board with parts of its own (a display, a CAN transceiver) lists them
//!   as [`BuiltIn`]s: their pins, the levels they need held ([`Hold`]) and
//!   the display's settings are fixed.
//! - [`Wiring`]: what a feature needs, as a list of [`Role`]s. A display
//!   comes in two wirings, SPI and I²C, a switch or button in one per kind
//!   of [`Contact`], a buzzer in one per kind of [`Buzzer`], and the alarm
//!   output in one per level that switches it on ([`Active`]).
//! - [`Pins`]: the pins every feature has, as saved in flash and sent over
//!   the setup protocol (`PINS`). [`Pins::check`] refuses a pin used twice,
//!   pins the board needs itself, and other pins for a built-in part.
#![no_std]

mod board;

use core::fmt::{self, Write};

pub use bms_alarms::{Active, Buzzer};
pub use bms_switches::{Contact, Function, Kind, Pull};
#[cfg(any(test, feature = "example"))]
pub use board::EXAMPLE;
pub use board::{
    BOARDS, Board, BuiltIn, ESP32C3_SUPERMINI, ESP32S3_DEVKITC, ESP32S3_LCD_147, ESP32S3_SUPERMINI,
    ESP32S3_ZERO, Hold, Light, Pad, Rule, UsbEnd, board,
};

/// The most pins one feature takes.
pub const MAX_ROLES: usize = 6;

/// Something that uses pins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Feature {
    Can,
    Uart,
    Display,
    Log,
    /// The light on the board. Its pin is fixed.
    Light,
    /// A switch or button that switches something at the BMS.
    Switch(Function),
    /// Sounds the alarms.
    Buzzer,
    /// A relay or anything else that alarms switch on.
    AlarmOut,
}

impl Feature {
    /// Short name, for a pin's label and for messages.
    pub fn name(self) -> &'static str {
        match self {
            Self::Can => "CAN",
            Self::Uart => "UART",
            Self::Display => "Display",
            Self::Log => "Log",
            Self::Light => "Light",
            Self::Switch(Function::Charge) => "Charge",
            Self::Switch(Function::Discharge) => "Discharge",
            Self::Switch(Function::Balancer) => "Balance",
            Self::Buzzer => "Buzzer",
            Self::AlarmOut => "Alarm out",
        }
    }
}

/// One wire of a feature.
#[derive(Debug, PartialEq, Eq)]
pub struct Role {
    pub name: &'static str,
    /// What it connects to.
    pub wire: &'static str,
    pub optional: bool,
}

const fn role(name: &'static str, wire: &'static str) -> Role {
    Role {
        name,
        wire,
        optional: false,
    }
}

const fn optional(name: &'static str, wire: &'static str) -> Role {
    Role {
        name,
        wire,
        optional: true,
    }
}

const CAN: &[Role] = &[
    role("TX", "To the transceiver's CTX (D)"),
    role("RX", "From the transceiver's CRX (R)"),
];
const UART: &[Role] = &[
    role("TX", "Through the isolator to the BMS's RX"),
    role("RX", "Through the isolator from the BMS's TX"),
];
const SPI: &[Role] = &[
    role("Clock", "SCL or SCK on the display"),
    role("Data", "SDA or MOSI on the display"),
    role("DC", "Data or command"),
    optional("CS", "Optional: some modules tie it low"),
    optional("Reset", "Optional"),
    optional("Backlight", "Optional: lets the board dim it"),
];
const I2C: &[Role] = &[
    role("SDA", "Data"),
    role("SCL", "Clock"),
    optional("Reset", "Optional"),
];
const LOG: &[Role] = &[role("TX", "To a serial adapter's RX, 115200 baud")];
const TO_GND: &[Role] = &[role("Switch", "To one side of it; the other side to GND")];
const TO_3V3: &[Role] = &[role("Switch", "To one side of it; the other side to 3V3")];
const BUZZER: &[Role] = &[role("Signal", "To the buzzer module's I/O or S")];
const ALARM_OUT: &[Role] = &[role("Signal", "To the relay module's IN")];

/// A set of wires a feature can be connected with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Wiring {
    Can,
    Uart,
    Spi,
    I2c,
    Log,
    Contact(Function, Contact),
    Buzzer(Buzzer),
    AlarmOut(Active),
}

impl Wiring {
    pub const fn roles(self) -> &'static [Role] {
        match self {
            Self::Can => CAN,
            Self::Uart => UART,
            Self::Spi => SPI,
            Self::I2c => I2C,
            Self::Log => LOG,
            Self::Contact(_, c) => match c.pull {
                Pull::Up => TO_GND,
                Pull::Down => TO_3V3,
            },
            Self::Buzzer(_) => BUZZER,
            Self::AlarmOut(_) => ALARM_OUT,
        }
    }

    pub const fn feature(self) -> Feature {
        match self {
            Self::Can => Feature::Can,
            Self::Uart => Feature::Uart,
            Self::Spi | Self::I2c => Feature::Display,
            Self::Log => Feature::Log,
            Self::Contact(f, _) => Feature::Switch(f),
            Self::Buzzer(_) => Feature::Buzzer,
            Self::AlarmOut(_) => Feature::AlarmOut,
        }
    }

    /// The pins it gets on `board` when nothing else has them.
    fn usual(self, board: &Board) -> Slots {
        let mut usual: Slots = [None; MAX_ROLES];
        let from: &[Option<u8>] = match self {
            // The pins every board used before they could be chosen.
            Self::Can => &[Some(4), Some(5)],
            Self::Uart => &[Some(6), Some(7)],
            Self::Spi => &board.spi,
            Self::I2c => &board.i2c,
            Self::Log => &[Some(board.log)],
            Self::Contact(..) | Self::Buzzer(_) | Self::AlarmOut(_) => &[],
        };
        for (to, from) in usual.iter_mut().zip(from) {
            *to = *from;
        }
        usual
    }

    /// Pins for this wiring on `board`: those of the part built into it, or
    /// else the usual ones where they are free in `pins`, else free ones that need no care. An optional wire whose
    /// usual pin is taken is left out. What `pins` holds for the same
    /// feature counts as free.
    pub fn suggest(self, board: &Board, pins: &Pins) -> Slots {
        let part = board.built_in(self.feature()).map(|b| b.wires());
        if let Some(w) = part.filter(|w| w.wiring == self) {
            return w.slots;
        }
        let usual = self.usual(board);
        let wanted = |g: &u8| {
            [Self::Can, Self::Uart, Self::Spi, Self::I2c]
                .into_iter()
                .any(|w| w.usual(board).contains(&Some(*g)))
        };
        let others = pins.without(self.feature());
        let taken = |g: u8| others.owner(board, g).is_some();
        let mut out: Slots = [None; MAX_ROLES];
        for (i, role) in self.roles().iter().enumerate() {
            let used = |g: u8, out: &Slots| taken(g) || out.contains(&Some(g));
            let own = usual.get(i).copied().flatten();
            let own = own.filter(|&g| board.usable(g) && !used(g, &out));
            let pin = own.or_else(|| {
                if role.optional {
                    return None;
                }
                let free = |g: &u8| board.rule(*g) == Some(Rule::Free) && !used(*g, &out);
                // Not another feature's or wire's usual pin, unless nothing
                // else is left.
                board
                    .gpios()
                    .find(|g| free(g) && !wanted(g))
                    .or_else(|| {
                        let mut free = board.gpios().filter(free);
                        free.find(|g| !usual.contains(&Some(*g)))
                    })
                    .or_else(|| board.gpios().find(free))
            });
            if let Some(slot) = out.get_mut(i) {
                *slot = pin;
            }
        }
        out
    }
}

/// A pin per role, in the order of [`Wiring::roles`].
pub type Slots = [Option<u8>; MAX_ROLES];

/// A feature's wires, each required one with a pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Wires {
    wiring: Wiring,
    slots: Slots,
}

impl Wires {
    /// `None` when a required wire has no pin or a slot without a role has one.
    pub const fn new(wiring: Wiring, slots: Slots) -> Option<Self> {
        let mut roles = wiring.roles();
        let mut pins: &[Option<u8>] = &slots;
        while let [pin, more @ ..] = pins {
            match roles {
                [role, rest @ ..] => {
                    if !role.optional && pin.is_none() {
                        return None;
                    }
                    roles = rest;
                }
                [] if pin.is_some() => return None,
                [] => {}
            }
            pins = more;
        }
        Some(Self { wiring, slots })
    }

    pub fn wiring(&self) -> Wiring {
        self.wiring
    }

    pub fn slots(&self) -> Slots {
        self.slots
    }

    /// The pins in use, with the wire each one is.
    pub fn iter(&self) -> impl Iterator<Item = (u8, &'static Role)> + '_ {
        self.slots
            .iter()
            .zip(self.wiring.roles())
            .filter_map(|(p, r)| p.map(|p| (p, r)))
    }

    /// The first two pins, for the wirings with exactly two (CAN and UART: TX, RX).
    fn pair(&self) -> Option<(u8, u8)> {
        match self.slots {
            [Some(a), Some(b), ..] => Some((a, b)),
            _ => None,
        }
    }

    /// `4,5`, or `12,11,9,-,8,-` with optional wires left out.
    fn write(&self, w: &mut impl Write) -> fmt::Result {
        for (i, (pin, _)) in self.slots.iter().zip(self.wiring.roles()).enumerate() {
            if i > 0 {
                w.write_char(',')?;
            }
            match pin {
                Some(p) => write!(w, "{p}")?,
                None => w.write_char('-')?,
            }
        }
        Ok(())
    }

    fn parse(wiring: Wiring, s: &str) -> Option<Self> {
        let mut slots = [None; MAX_ROLES];
        for (i, part) in s.split(',').enumerate() {
            *slots.get_mut(i)? = match part {
                "-" => None,
                p => Some(p.parse().ok()?),
            };
        }
        Self::new(wiring, slots)
    }
}

/// A display's pins, for its driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DisplayPins {
    Spi {
        sclk: u8,
        mosi: u8,
        dc: u8,
        cs: Option<u8>,
        rst: Option<u8>,
        bl: Option<u8>,
    },
    I2c {
        sda: u8,
        scl: u8,
        rst: Option<u8>,
    },
}

/// Why a set of pins can't be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum PinError {
    /// Not on this board, or the board needs it itself.
    Unavailable(u8),
    /// Two wires on one pin.
    Twice(u8),
    /// The part this feature uses is built into the board, on other pins.
    BuiltIn(Feature),
}

/// At most 32 characters: the longest error the setup protocol carries.
impl fmt::Display for PinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(g) => write!(f, "GPIO{g} can't be used"),
            Self::Twice(g) => write!(f, "GPIO{g} is already in use"),
            Self::BuiltIn(x) => write!(f, "{}: the pins are built in", x.name()),
        }
    }
}

/// The pins of every feature; a feature without pins is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Pins {
    can: Option<Wires>,
    uart: Option<Wires>,
    display: Option<Wires>,
    log: Option<Wires>,
    /// In the order of [`Function::ALL`].
    switches: [Option<Wires>; 3],
    buzzer: Option<Wires>,
    alarm_out: Option<Wires>,
    /// The light on the board shows the state of the link.
    pub light: bool,
}

/// A new board: every feature off. The light stays on, as the one sign of
/// life a board without a computer has.
impl Default for Pins {
    fn default() -> Self {
        Self {
            can: None,
            uart: None,
            display: None,
            log: None,
            switches: [None; 3],
            buzzer: None,
            alarm_out: None,
            light: true,
        }
    }
}

const FEATURES: [Feature; 9] = [
    Feature::Can,
    Feature::Uart,
    Feature::Display,
    Feature::Log,
    Feature::Switch(Function::Charge),
    Feature::Switch(Function::Discharge),
    Feature::Switch(Function::Balancer),
    Feature::Buzzer,
    Feature::AlarmOut,
];

impl Pins {
    /// Bytes in flash (a multiple of 4: flash writes whole words).
    pub const LEN: usize = 28;
    const MAGIC: [u8; 3] = *b"PB2";

    pub fn get(&self, f: Feature) -> Option<Wires> {
        match f {
            Feature::Can => self.can,
            Feature::Uart => self.uart,
            Feature::Display => self.display,
            Feature::Log => self.log,
            Feature::Switch(f) => self.switches.get(f as usize).copied().flatten(),
            Feature::Buzzer => self.buzzer,
            Feature::AlarmOut => self.alarm_out,
            Feature::Light => None,
        }
    }

    fn slot(&mut self, f: Feature) -> Option<&mut Option<Wires>> {
        match f {
            Feature::Can => Some(&mut self.can),
            Feature::Uart => Some(&mut self.uart),
            Feature::Display => Some(&mut self.display),
            Feature::Log => Some(&mut self.log),
            Feature::Switch(f) => self.switches.get_mut(f as usize),
            Feature::Buzzer => Some(&mut self.buzzer),
            Feature::AlarmOut => Some(&mut self.alarm_out),
            Feature::Light => None,
        }
    }

    /// These pins with `wires` given to the feature they are for.
    #[must_use]
    pub fn with(mut self, wires: Wires) -> Self {
        if let Some(s) = self.slot(wires.wiring.feature()) {
            *s = Some(wires);
        }
        self
    }

    /// These pins without those of `f`.
    #[must_use]
    pub fn without(mut self, f: Feature) -> Self {
        if let Some(s) = self.slot(f) {
            *s = None;
        }
        self
    }

    /// CAN's TX and RX.
    pub fn can(&self) -> Option<(u8, u8)> {
        self.can?.pair()
    }

    /// The BMS UART's TX and RX.
    pub fn uart(&self) -> Option<(u8, u8)> {
        self.uart?.pair()
    }

    /// The debug log's TX.
    pub fn log(&self) -> Option<u8> {
        self.log?.slots[0]
    }

    /// The switches and buttons: what each does, how it is wired, its pin.
    pub fn switches(&self) -> impl Iterator<Item = (Function, Contact, u8)> {
        self.switches
            .into_iter()
            .flatten()
            .filter_map(|w| match (w.wiring, w.slots) {
                (Wiring::Contact(f, c), [Some(pin), ..]) => Some((f, c, pin)),
                _ => None,
            })
    }

    /// What kind of buzzer there is, and its pin.
    pub fn buzzer(&self) -> Option<(Buzzer, u8)> {
        let w = self.buzzer?;
        match (w.wiring, w.slots) {
            (Wiring::Buzzer(b), [Some(pin), ..]) => Some((b, pin)),
            _ => None,
        }
    }

    /// The alarm output's level while it is on, and its pin.
    pub fn alarm_out(&self) -> Option<(Active, u8)> {
        let w = self.alarm_out?;
        match (w.wiring, w.slots) {
            (Wiring::AlarmOut(a), [Some(pin), ..]) => Some((a, pin)),
            _ => None,
        }
    }

    pub fn display(&self) -> Option<DisplayPins> {
        let w = self.display?;
        match (w.wiring, w.slots) {
            (Wiring::Spi, [Some(sclk), Some(mosi), Some(dc), cs, rst, bl]) => {
                Some(DisplayPins::Spi {
                    sclk,
                    mosi,
                    dc,
                    cs,
                    rst,
                    bl,
                })
            }
            (Wiring::I2c, [Some(sda), Some(scl), rst, ..]) => {
                Some(DisplayPins::I2c { sda, scl, rst })
            }
            _ => None,
        }
    }

    fn wires(&self) -> impl Iterator<Item = Wires> + '_ {
        FEATURES.into_iter().filter_map(|f| self.get(f))
    }

    /// What uses `gpio`, and as which wire.
    pub fn owner(&self, board: &Board, gpio: u8) -> Option<(Feature, &'static str)> {
        self.wires()
            .find_map(|w| {
                w.iter()
                    .find(|(p, _)| *p == gpio)
                    .map(|(_, r)| (w.wiring.feature(), r.name))
            })
            .or_else(|| {
                (self.light && board.led_gpio() == Some(gpio)).then_some((Feature::Light, ""))
            })
    }

    /// Whether `board` can run these pins.
    pub fn check(&self, board: &Board) -> Result<(), PinError> {
        for w in self.wires() {
            let feature = w.wiring.feature();
            match board.built_in(feature) {
                Some(b) if b.wires() != w => return Err(PinError::BuiltIn(feature)),
                Some(_) => {}
                None => {
                    if let Some((g, _)) = w.iter().find(|(g, _)| !board.usable(*g)) {
                        return Err(PinError::Unavailable(g));
                    }
                }
            }
        }
        let all = || {
            self.wires()
                .flat_map(|w| w.slots.into_iter().flatten())
                .chain(board.led_gpio().filter(|_| self.light))
        };
        for (i, g) in all().enumerate() {
            if all().take(i).any(|other| other == g) {
                return Err(PinError::Twice(g));
            }
        }
        Ok(())
    }

    /// Whether going from the pins taken at start-up to these needs a
    /// restart. Pins are handed out once, at start-up. CAN, the UART and
    /// the light can stop without one; the display, the log, the switches and
    /// the alarm pins can't.
    pub fn needs_restart(&self, running: &Pins) -> bool {
        (self.light && !running.light)
            || FEATURES
                .into_iter()
                .any(|f| match (self.get(f), running.get(f)) {
                    (None, Some(_)) => !matches!(f, Feature::Can | Feature::Uart),
                    (new, old) => new != old,
                })
    }

    /// The `key=value` pairs of a `PINS` line.
    pub fn write(&self, w: &mut impl Write) -> fmt::Result {
        for (i, f) in FEATURES.into_iter().enumerate() {
            if i > 0 {
                w.write_char(' ')?;
            }
            write_change(w, f, self.get(f))?;
        }
        write!(w, " light={}", self.light as u8)
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [NONE; Self::LEN];
        b[..3].copy_from_slice(&Self::MAGIC);
        b[3] = self.light as u8;
        let display = self.display.map_or([NONE; 7], |d| {
            let mut out = [if d.wiring == Wiring::I2c {
                I2C_BYTE
            } else {
                SPI_BYTE
            }; 7];
            for (o, p) in out[1..].iter_mut().zip(d.slots) {
                *o = p.unwrap_or(NONE);
            }
            out
        });
        let (can, uart) = (self.can(), self.uart());
        let two = |p: Option<(u8, u8)>| p.map_or([NONE; 2], |(a, b)| [a, b]);
        b[4..6].copy_from_slice(&two(can));
        b[6..8].copy_from_slice(&two(uart));
        b[8..15].copy_from_slice(&display);
        b[15] = self.log().unwrap_or(NONE);
        for (to, w) in b[SWITCHES]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(self.switches)
        {
            if let Some((Wiring::Contact(_, c), Some(pin))) = w.map(|w| (w.wiring, w.slots[0])) {
                to.copy_from_slice(&[c.to_byte(), pin]);
            }
        }
        if let Some((kind, pin)) = self.buzzer() {
            let kind = Buzzer::ALL.iter().take_while(|k| **k != kind).count();
            b[22..24].copy_from_slice(&[kind as u8, pin]);
        }
        if let Some((on, pin)) = self.alarm_out() {
            b[24..26].copy_from_slice(&[(on == Active::Low) as u8, pin]);
        }
        let crc = checksum(&b[..Self::LEN - 1]);
        b[Self::LEN - 1] = crc;
        b
    }

    /// Whether these bytes are, or once were, a pins record: a damaged one
    /// must not read as a board that never had one.
    pub fn is_record(b: &[u8; Self::LEN]) -> bool {
        b[..3] == Self::MAGIC
    }

    /// `None` for erased, foreign or damaged bytes.
    pub fn from_bytes(b: &[u8; Self::LEN]) -> Option<Self> {
        if b[..3] != Self::MAGIC || b[Self::LEN - 1] != checksum(&b[..Self::LEN - 1]) || b[3] > 1 {
            return None;
        }
        let pin = |b: u8| (b != NONE).then_some(b);
        // All pins missing: the feature is off. Some missing: `Wires::new`
        // refuses the record.
        let wires = |wiring, bytes: &[u8]| -> Option<Option<Wires>> {
            if bytes.iter().all(|&b| b == NONE) {
                return Some(None);
            }
            let mut slots = [None; MAX_ROLES];
            for (s, b) in slots.iter_mut().zip(bytes) {
                *s = pin(*b);
            }
            Wires::new(wiring, slots).map(Some)
        };
        let display = match b[8] {
            NONE => None,
            SPI_BYTE => wires(Wiring::Spi, &b[9..15])?,
            I2C_BYTE => wires(Wiring::I2c, &b[9..15])?,
            _ => return None,
        };
        // A kind and one pin; `None` for a kind without a pin or an unknown one.
        let kind_and_pin =
            |[kind, pin]: [u8; 2], wiring: &dyn Fn(u8) -> Option<Wiring>| match (kind, pin) {
                (NONE, NONE) => Some(None),
                (_, NONE) => None,
                _ => wires(wiring(kind)?, &[pin]),
            };
        let mut switches = [None; 3];
        let (saved, _) = b[SWITCHES].as_chunks::<2>();
        for ((f, s), saved) in Function::ALL.into_iter().zip(&mut switches).zip(saved) {
            let contact = |k| Some(Wiring::Contact(f, Contact::from_byte(k)?));
            *s = kind_and_pin(*saved, &contact)?;
        }
        let buzzer = |k: u8| Some(Wiring::Buzzer(*Buzzer::ALL.get(usize::from(k))?));
        let alarm_out = |k: u8| Some(Wiring::AlarmOut(*Active::ALL.get(usize::from(k))?));
        Some(Self {
            can: wires(Wiring::Can, &b[4..6])?,
            uart: wires(Wiring::Uart, &b[6..8])?,
            display,
            log: wires(Wiring::Log, &b[15..16])?,
            switches,
            buzzer: kind_and_pin([b[22], b[23]], &buzzer)?,
            alarm_out: kind_and_pin([b[24], b[25]], &alarm_out)?,
            light: b[3] == 1,
        })
    }
}

/// "No pin" in flash: also what erased flash reads as.
const NONE: u8 = 0xFF;
/// How a display is wired, in flash.
const SPI_BYTE: u8 = 3;
const I2C_BYTE: u8 = 4;
/// Where the switches are in flash: a contact and its pin for each.
const SWITCHES: core::ops::Range<usize> = 16..22;

fn checksum(b: &[u8]) -> u8 {
    b.iter().fold(0x3Du8, |a, &x| a.rotate_left(1) ^ x)
}

fn key(f: Feature) -> &'static str {
    match f {
        Feature::Can => "can",
        Feature::Uart => "uart",
        Feature::Display => "display",
        Feature::Log => "log",
        Feature::Light => "light",
        Feature::Switch(Function::Charge) => "charge",
        Feature::Switch(Function::Discharge) => "discharge",
        Feature::Switch(Function::Balancer) => "balancer",
        Feature::Buzzer => "buzzer",
        Feature::AlarmOut => "alarm-out",
    }
}

fn write_change(w: &mut impl Write, f: Feature, wires: Option<Wires>) -> fmt::Result {
    write!(w, "{}=", key(f))?;
    match wires {
        None => w.write_str("off"),
        Some(x) => {
            match x.wiring {
                Wiring::Spi => w.write_str("spi:")?,
                Wiring::I2c => w.write_str("i2c:")?,
                Wiring::Contact(_, c) => write!(w, "{}:", c.as_str())?,
                Wiring::Buzzer(b) => write!(w, "{}:", b.as_str())?,
                Wiring::AlarmOut(a) => write!(w, "{}:", a.as_str())?,
                _ => {}
            }
            x.write(w)
        }
    }
}

/// `off`, `4,5`, `spi:12,11,9,10,8,13`, `i2c:8,9,-`, `button-up:1`, `tone:2`
/// or `high:3`.
fn parse_wires(f: Feature, s: &str) -> Option<Option<Wires>> {
    if s == "off" {
        return Some(None);
    }
    let (wiring, pins) = match f {
        Feature::Can => (Wiring::Can, s),
        Feature::Uart => (Wiring::Uart, s),
        Feature::Log => (Wiring::Log, s),
        Feature::Display => match s.split_once(':')? {
            ("spi", p) => (Wiring::Spi, p),
            ("i2c", p) => (Wiring::I2c, p),
            _ => return None,
        },
        Feature::Switch(f) => {
            let (contact, pin) = s.split_once(':')?;
            (Wiring::Contact(f, Contact::parse(contact)?), pin)
        }
        Feature::Buzzer => {
            let (kind, pin) = s.split_once(':')?;
            (Wiring::Buzzer(Buzzer::parse(kind)?), pin)
        }
        Feature::AlarmOut => {
            let (on, pin) = s.split_once(':')?;
            (Wiring::AlarmOut(Active::parse(on)?), pin)
        }
        Feature::Light => return None,
    };
    Wires::parse(wiring, pins).map(Some)
}

/// Changes to the pins; `None` keeps a feature as it is, `Some(None)`
/// switches it off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct PinsUpdate {
    can: Option<Option<Wires>>,
    uart: Option<Option<Wires>>,
    display: Option<Option<Wires>>,
    log: Option<Option<Wires>>,
    /// In the order of [`Function::ALL`].
    switches: [Option<Option<Wires>>; 3],
    buzzer: Option<Option<Wires>>,
    alarm_out: Option<Option<Wires>>,
    light: Option<bool>,
}

impl PinsUpdate {
    /// Gives the feature `wires` are for its pins.
    pub fn assign(wires: Wires) -> Self {
        let mut u = Self::default();
        if let Some(s) = u.slot(wires.wiring.feature()) {
            *s = Some(Some(wires));
        }
        u
    }

    /// Makes the pins `pins`: a feature without any there is switched off.
    pub fn all(pins: Pins) -> Self {
        Self {
            can: Some(pins.can),
            uart: Some(pins.uart),
            display: Some(pins.display),
            log: Some(pins.log),
            switches: pins.switches.map(Some),
            buzzer: Some(pins.buzzer),
            alarm_out: Some(pins.alarm_out),
            light: Some(pins.light),
        }
    }

    /// Switches `f` off.
    pub fn off(f: Feature) -> Self {
        let mut u = Self::default();
        match u.slot(f) {
            Some(s) => *s = Some(None),
            None => u.light = Some(false),
        }
        u
    }

    pub fn light(on: bool) -> Self {
        Self {
            light: Some(on),
            ..Self::default()
        }
    }

    fn slot(&mut self, f: Feature) -> Option<&mut Option<Option<Wires>>> {
        match f {
            Feature::Can => Some(&mut self.can),
            Feature::Uart => Some(&mut self.uart),
            Feature::Display => Some(&mut self.display),
            Feature::Log => Some(&mut self.log),
            Feature::Switch(f) => self.switches.get_mut(f as usize),
            Feature::Buzzer => Some(&mut self.buzzer),
            Feature::AlarmOut => Some(&mut self.alarm_out),
            Feature::Light => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `pins` with these changes.
    pub fn apply(&self, pins: Pins) -> Pins {
        let mut switches = pins.switches;
        for (to, change) in switches.iter_mut().zip(self.switches) {
            *to = change.unwrap_or(*to);
        }
        Pins {
            can: self.can.unwrap_or(pins.can),
            uart: self.uart.unwrap_or(pins.uart),
            display: self.display.unwrap_or(pins.display),
            log: self.log.unwrap_or(pins.log),
            switches,
            buzzer: self.buzzer.unwrap_or(pins.buzzer),
            alarm_out: self.alarm_out.unwrap_or(pins.alarm_out),
            light: self.light.unwrap_or(pins.light),
        }
    }

    /// Reads the `key=value` pairs of a `PINS` line through `arg`; `None`
    /// for a malformed value.
    pub fn parse<'a>(arg: impl Fn(&str) -> Option<&'a str>) -> Option<Self> {
        let mut u = Self::default();
        for f in FEATURES {
            if let (Some(v), Some(slot)) = (arg(key(f)), u.slot(f)) {
                *slot = Some(parse_wires(f, v)?);
            }
        }
        u.light = match arg(key(Feature::Light)) {
            None => None,
            Some("0") => Some(false),
            Some("1") => Some(true),
            Some(_) => return None,
        };
        Some(u)
    }

    /// The changes as ` key=value` pairs, each with a space in front.
    pub fn write(&self, w: &mut impl Write) -> fmt::Result {
        let switches = Function::ALL.map(Feature::Switch);
        let wired = [
            (Feature::Can, self.can),
            (Feature::Uart, self.uart),
            (Feature::Display, self.display),
            (Feature::Log, self.log),
            (Feature::Buzzer, self.buzzer),
            (Feature::AlarmOut, self.alarm_out),
        ];
        for (f, change) in wired
            .into_iter()
            .chain(switches.into_iter().zip(self.switches))
        {
            if let Some(c) = change {
                w.write_char(' ')?;
                write_change(w, f, c)?;
            }
        }
        match self.light {
            Some(on) => write!(w, " light={}", on as u8),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;
