//! The boards: where each pin sits and what may use it.
//!
//! CAN, UART, SPI and I²C all go through the chips' GPIO matrix, so any pin
//! that reaches a header or a solder pad can carry any of them. What is left
//! to say per board is which pins there are, which ones already have a job,
//! and which ones the chip reads while it starts.
//!
//! A board can also come with parts of its own, such as a display or a CAN
//! transceiver ([`BuiltIn`]). Their wires are traces on the board, so nobody
//! chooses their pins, and nothing else can have them.
//!
//! Sources: ESP32-S3 and ESP32-C3 datasheets and hardware design guidelines
//! (strapping pins), Espressif's ESP32-S3-DevKitC-1 v1.1 guide (headers J1
//! and J3), Waveshare's ESP32-S3-Zero page and pinout, the pinout,
//! schematic and demo code of its ESP32-S3-LCD-1.47, and the published
//! SuperMini pinouts.

use bms_display::panel::{Panel, PanelSettings};
use status_light::{ColorOrder, Kind};

use crate::{DisplayPins, Feature, Pins, Slots, Wires, Wiring};

/// One position on a header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pad {
    Gpio(u8),
    /// Power, ground or reset.
    Fixed(&'static str),
}

use Pad::{Fixed, Gpio};

/// Which end of the board the USB port is on, with the headers read top down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbEnd {
    Top,
    Bottom,
}

/// What may use a pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    Free,
    /// Usable, with something to know first.
    Care(&'static str),
    /// Not for a feature: the board needs it.
    Reserved(&'static str),
    /// Wired to a part on the board, and only for that part's feature.
    BuiltIn(&'static BuiltIn),
}

/// A pin the firmware holds at a level while a part is on: it switches the
/// part's power, or takes it out of standby.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    Low(u8),
    High(u8),
}

impl Hold {
    pub fn gpio(self) -> u8 {
        match self {
            Self::Low(g) | Self::High(g) => g,
        }
    }
}

/// A part soldered to the board that one feature uses. The feature is still
/// off until someone switches it on, but there is nothing to choose: it runs
/// on these pins or not at all.
#[derive(Debug, PartialEq, Eq)]
pub struct BuiltIn {
    wires: Wires,
    /// A display's kind and settings.
    panel: Option<PanelSettings>,
    hold: &'static [Hold],
}

impl BuiltIn {
    /// A CAN transceiver.
    pub const fn can(tx: u8, rx: u8) -> Self {
        Self::part(Wiring::Can, [Some(tx), Some(rx), None, None, None, None])
    }

    /// A UART port for the BMS. Only for one with its isolator on the board:
    /// the setup app then doesn't ask for one.
    pub const fn uart(tx: u8, rx: u8) -> Self {
        Self::part(Wiring::Uart, [Some(tx), Some(rx), None, None, None, None])
    }

    /// A display on SPI: clock, data, DC, then CS, reset and backlight where
    /// the board has them. `panel` holds whatever the module needs that is
    /// not usual for its kind, and how it sits on the board.
    pub const fn spi_display(panel: PanelSettings, pins: Slots) -> Self {
        assert!(panel.panel.is_some(), "a built-in display is a known one");
        Self {
            panel: Some(panel),
            ..Self::part(Wiring::Spi, pins)
        }
    }

    /// An OLED on I²C.
    pub const fn i2c_display(panel: PanelSettings, sda: u8, scl: u8, reset: Option<u8>) -> Self {
        assert!(
            matches!(panel.panel, Some(p) if !p.color),
            "only OLEDs have I²C"
        );
        Self {
            panel: Some(panel),
            ..Self::part(Wiring::I2c, [Some(sda), Some(scl), reset, None, None, None])
        }
    }

    /// This part, which also needs these pins held to work.
    pub const fn holding(self, hold: &'static [Hold]) -> Self {
        Self { hold, ..self }
    }

    /// Fails the build when a wire that needs a pin has none.
    const fn part(wiring: Wiring, slots: Slots) -> Self {
        match Wires::new(wiring, slots) {
            Some(wires) => Self {
                wires,
                panel: None,
                hold: &[],
            },
            None => panic!("a built-in part has a pin for every wire it needs"),
        }
    }

    pub fn wires(&self) -> Wires {
        self.wires
    }

    /// The pins to hold while it is on.
    pub fn holds(&self) -> &'static [Hold] {
        self.hold
    }

    /// Every pin that goes to it.
    pub fn gpios(&self) -> impl Iterator<Item = u8> + '_ {
        let wires = self.wires.iter().map(|(g, _)| g);
        wires.chain(self.hold.iter().map(|h| h.gpio()))
    }

    /// The settings a built-in display starts with.
    pub fn panel(&self) -> Option<&PanelSettings> {
        self.panel.as_ref()
    }

    pub fn feature(&self) -> Feature {
        self.wires.wiring().feature()
    }

    /// Whether the board can dim it (a display on SPI).
    pub fn has_backlight(&self) -> bool {
        matches!(
            Pins::default().with(self.wires).display(),
            Some(DisplayPins::Spi { bl: Some(_), .. })
        )
    }

    /// What it is called, as in "wired to the board's display".
    pub fn name(&self) -> &'static str {
        match self.feature() {
            Feature::Can => "CAN transceiver",
            Feature::Uart => "BMS port",
            Feature::Display => "display",
            Feature::Log => "log port",
            Feature::Light => "light",
            Feature::Switch(_) => "switch",
            Feature::Buzzer => "buzzer",
            Feature::AlarmOut => "relay",
        }
    }
}

/// The usual settings of the display called `id`. A board that needs others
/// changes them in its table: the brightness it starts with, for one.
const fn display(id: &str) -> PanelSettings {
    match Panel::find(id) {
        Some(p) => PanelSettings::for_panel(p),
        None => panic!("no such display"),
    }
}

/// The light on a board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Light {
    pub gpio: u8,
    pub kind: Kind,
}

impl Light {
    const fn rgb(gpio: u8, order: ColorOrder) -> Self {
        Self {
            gpio,
            kind: Kind::Rgb(order),
        }
    }

    /// A plain LED between its pin and 3V3.
    const fn lit_low(gpio: u8) -> Self {
        Self {
            gpio,
            kind: Kind::Single { lit_low: true },
        }
    }
}

/// A board's pins.
#[derive(Debug, PartialEq, Eq)]
pub struct Board {
    /// As in the firmware's `HELLO` and `xtask`'s `BOARDS`.
    pub name: &'static str,
    pub label: &'static str,
    pub chip: &'static str,
    pub usb: UsbEnd,
    /// The headers, top down.
    pub left: &'static [Pad],
    pub right: &'static [Pad],
    /// Solder pads, most of them on the back.
    pub pads: &'static [u8],
    /// Parts on the board, at most one per feature.
    pub built_in: &'static [BuiltIn],
    /// The light on the board, if it has one.
    pub led: Option<Light>,
    /// UART0's default TX: the ROM prints its start-up messages there.
    pub log: u8,
    pub(crate) care: &'static [(u8, &'static str)],
    pub(crate) reserved: &'static [(u8, &'static str)],
    /// Pins suggested for a display on SPI and on I²C, in role order.
    pub(crate) spi: [Option<u8>; 6],
    pub(crate) i2c: [Option<u8>; 2],
}

const JTAG_STRAP: &str = "Start-up pin: it can pick the JTAG source when the board powers on.";
const LOW_STRAP: &str = "Start-up pin: keep it low or open while the board powers on.";
const HIGH_STRAP: &str = "Start-up pin: keep it high or open while the board powers on.";
const FLASH_STRAP: &str =
    "Sets the flash voltage at start-up: a wrong level stops the board from booting.";
const ROM_LOG: &str = "The chip prints a few start-up messages here at every power-on.";
const OCTAL: &str = "Taken by the memory on modules with octal PSRAM (N8R8, N16R8).";
const BOOT: &str = "The BOOT button.";
const USB: &str = "USB data line.";
/// Said about the light's pin on every board.
pub(crate) const LED: &str = "Wired to the light on the board, which flickers along.";

pub static ESP32S3_SUPERMINI: Board = Board {
    name: "esp32s3-supermini",
    label: "ESP32-S3 SuperMini",
    chip: "ESP32-S3",
    usb: UsbEnd::Top,
    left: &[
        Gpio(43),
        Gpio(44),
        Gpio(1),
        Gpio(2),
        Gpio(3),
        Gpio(4),
        Gpio(5),
        Gpio(6),
        Gpio(7),
    ],
    right: &[
        Fixed("5V"),
        Fixed("GND"),
        Fixed("3V3"),
        Gpio(13),
        Gpio(12),
        Gpio(11),
        Gpio(10),
        Gpio(9),
        Gpio(8),
    ],
    pads: &[
        14, 15, 16, 17, 18, 21, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 45, 46, 47, 48,
    ],
    built_in: &[],
    led: Some(Light::rgb(48, ColorOrder::Grb)),
    log: 43,
    care: &[(3, JTAG_STRAP), (46, LOW_STRAP), (43, ROM_LOG)],
    reserved: &[(45, FLASH_STRAP)],
    spi: S3_SPI,
    i2c: S3_I2C,
};

/// Waveshare's board. It looks like a SuperMini, but its headers, its solder
/// pads and its light are different.
pub static ESP32S3_ZERO: Board = Board {
    name: "esp32s3-zero",
    label: "ESP32-S3-Zero (Waveshare)",
    chip: "ESP32-S3",
    usb: UsbEnd::Top,
    left: &[
        Fixed("5V"),
        Fixed("GND"),
        Fixed("3V3"),
        Gpio(1),
        Gpio(2),
        Gpio(3),
        Gpio(4),
        Gpio(5),
        Gpio(6),
    ],
    right: &[
        Gpio(43),
        Gpio(44),
        Gpio(13),
        Gpio(12),
        Gpio(11),
        Gpio(10),
        Gpio(9),
        Gpio(8),
        Gpio(7),
    ],
    // 14 to 16 are on the front.
    pads: &[14, 15, 16, 17, 18, 38, 39, 40, 41, 42, 45],
    built_in: &[],
    // GPIO21 reaches no header or pad. Red comes first here, not green.
    led: Some(Light::rgb(21, ColorOrder::Rgb)),
    log: 43,
    care: &[(3, JTAG_STRAP), (43, ROM_LOG)],
    reserved: &[(45, FLASH_STRAP)],
    spi: S3_SPI,
    i2c: S3_I2C,
};

/// Waveshare's USB stick with a display (the ESP32-S3-LCD-1.47 with a USB-A
/// plug). The 1.47B with USB-C is another board: its backlight is on GPIO46
/// and its headers differ.
///
/// The headers are as seen from the back, where the chip is. The pins of the
/// memory card slot (14 to 18, 21) reach no header.
pub static ESP32S3_LCD_147: Board = Board {
    name: "esp32s3-lcd-147",
    label: "ESP32-S3-LCD-1.47 (Waveshare)",
    chip: "ESP32-S3",
    usb: UsbEnd::Top,
    left: &[
        Fixed("5V"),
        Fixed("GND"),
        Fixed("3V3"),
        Gpio(1),
        Gpio(2),
        Gpio(3),
        Gpio(4),
        Gpio(5),
        Gpio(6),
    ],
    right: &[
        Gpio(43),
        Gpio(44),
        Gpio(13),
        Gpio(12),
        Gpio(11),
        Gpio(10),
        Gpio(9),
        Gpio(8),
        Gpio(7),
    ],
    pads: &[],
    built_in: &[BuiltIn::spi_display(
        PanelSettings {
            // As in Waveshare's own test firmware.
            brightness: 50,
            ..display("st7789-320x172")
        },
        [Some(40), Some(45), Some(41), Some(42), Some(39), Some(48)],
    )],
    // GPIO38 reaches no header. Waveshare doesn't say which color comes
    // first; owners who drive it as GRB get red and green swapped.
    led: Some(Light::rgb(38, ColorOrder::Rgb)),
    log: 43,
    care: &[(3, JTAG_STRAP), (43, ROM_LOG)],
    reserved: &[],
    spi: S3_SPI,
    i2c: S3_I2C,
};

pub static ESP32S3_DEVKITC: Board = Board {
    name: "esp32s3-devkitc",
    label: "ESP32-S3-DevKitC-1",
    chip: "ESP32-S3",
    usb: UsbEnd::Bottom,
    left: &[
        Fixed("3V3"),
        Fixed("3V3"),
        Fixed("RST"),
        Gpio(4),
        Gpio(5),
        Gpio(6),
        Gpio(7),
        Gpio(15),
        Gpio(16),
        Gpio(17),
        Gpio(18),
        Gpio(8),
        Gpio(3),
        Gpio(46),
        Gpio(9),
        Gpio(10),
        Gpio(11),
        Gpio(12),
        Gpio(13),
        Gpio(14),
        Fixed("5V"),
        Fixed("GND"),
    ],
    right: &[
        Fixed("GND"),
        Gpio(43),
        Gpio(44),
        Gpio(1),
        Gpio(2),
        Gpio(42),
        Gpio(41),
        Gpio(40),
        Gpio(39),
        Gpio(38),
        Gpio(37),
        Gpio(36),
        Gpio(35),
        Gpio(0),
        Gpio(45),
        Gpio(48),
        Gpio(47),
        Gpio(21),
        Gpio(20),
        Gpio(19),
        Fixed("GND"),
        Fixed("GND"),
    ],
    pads: &[],
    built_in: &[],
    led: Some(Light::rgb(38, ColorOrder::Grb)),
    log: 43,
    care: &[
        (3, JTAG_STRAP),
        (46, LOW_STRAP),
        (43, ROM_LOG),
        (35, OCTAL),
        (36, OCTAL),
        (37, OCTAL),
    ],
    reserved: &[(0, BOOT), (19, USB), (20, USB), (45, FLASH_STRAP)],
    spi: S3_SPI,
    i2c: S3_I2C,
};

pub static ESP32C3_SUPERMINI: Board = Board {
    name: "esp32c3-supermini",
    label: "ESP32-C3 SuperMini",
    chip: "ESP32-C3",
    usb: UsbEnd::Top,
    left: &[
        Gpio(5),
        Gpio(6),
        Gpio(7),
        Gpio(8),
        Gpio(9),
        Gpio(10),
        Gpio(20),
        Gpio(21),
    ],
    right: &[
        Fixed("5V"),
        Fixed("GND"),
        Fixed("3V3"),
        Gpio(4),
        Gpio(3),
        Gpio(2),
        Gpio(1),
        Gpio(0),
    ],
    pads: &[],
    built_in: &[],
    led: Some(Light::lit_low(8)),
    log: 21,
    // GPIO8 is a start-up pin too, but the light on it already pulls it
    // the way the chip wants; `LED` covers it.
    care: &[(2, HIGH_STRAP), (8, HIGH_STRAP), (21, ROM_LOG)],
    reserved: &[(9, BOOT)],
    spi: [Some(10), Some(3), Some(1), Some(0), Some(20), None],
    i2c: [Some(3), Some(10)],
};

/// A made-up board with a display and a CAN transceiver of its own, for
/// tests: not in [`BOARDS`], and no firmware is built for it. It shows what
/// such a board's table looks like. Its display differs from the usual one of
/// its kind, some of its pins reach a header, and it has no light.
#[cfg(any(test, feature = "example"))]
pub static EXAMPLE: Board = Board {
    name: "example",
    label: "Example with display and CAN",
    chip: "ESP32-S3",
    usb: UsbEnd::Top,
    left: &[
        Gpio(1),
        Gpio(2),
        Gpio(3),
        Gpio(4),
        Gpio(5),
        Gpio(6),
        Gpio(7),
    ],
    right: &[
        Fixed("5V"),
        Fixed("GND"),
        Fixed("3V3"),
        Gpio(43),
        Gpio(44),
        Gpio(13),
        Gpio(12),
    ],
    pads: &[],
    built_in: &[
        BuiltIn::can(4, 5),
        BuiltIn::spi_display(
            PanelSettings {
                rotation: 3,
                bgr: Some(true),
                backlight_low: true,
                brightness: 60,
                ..display("st7789-320x170")
            },
            [Some(12), Some(11), Some(9), Some(10), None, Some(38)],
        )
        .holding(&[Hold::Low(13), Hold::High(21)]),
    ],
    led: None,
    log: 43,
    care: &[(3, JTAG_STRAP), (43, ROM_LOG)],
    reserved: &[],
    spi: S3_SPI,
    i2c: S3_I2C,
};

pub static BOARDS: [&Board; 5] = [
    &ESP32S3_SUPERMINI,
    &ESP32S3_ZERO,
    &ESP32S3_LCD_147,
    &ESP32S3_DEVKITC,
    &ESP32C3_SUPERMINI,
];

/// SPI2's own pins on the ESP32-S3 (clock 12, data 11, CS 10), and three
/// neighbours on the same header.
const S3_SPI: [Option<u8>; 6] = [Some(12), Some(11), Some(9), Some(10), Some(8), Some(13)];
const S3_I2C: [Option<u8>; 2] = [Some(8), Some(9)];

/// The board called `name`, as in `HELLO`.
pub fn board(name: &str) -> Option<&'static Board> {
    BOARDS.into_iter().find(|b| b.name == name)
}

impl Board {
    /// Every GPIO that reaches a header or a solder pad.
    pub fn gpios(&self) -> impl Iterator<Item = u8> + '_ {
        self.left
            .iter()
            .chain(self.right)
            .filter_map(|p| match p {
                Gpio(n) => Some(*n),
                Fixed(_) => None,
            })
            .chain(self.pads.iter().copied())
    }

    /// The light's pin.
    pub fn led_gpio(&self) -> Option<u8> {
        self.led.map(|l| l.gpio)
    }

    /// The part on the board that `f` uses, if there is one.
    pub fn built_in(&self, f: Feature) -> Option<&'static BuiltIn> {
        self.built_in.iter().find(|b| b.feature() == f)
    }

    /// The pins to hold for the built-in parts that `pins` switches on.
    pub fn holds(&self, pins: &Pins) -> impl Iterator<Item = Hold> {
        let on = |b: &&BuiltIn| pins.get(b.feature()) == Some(b.wires);
        self.built_in
            .iter()
            .filter(on)
            .flat_map(|b| b.hold)
            .copied()
    }

    /// The display settings to run with, given the saved ones. A built-in
    /// display is what it is: only how it is turned and how bright it is are
    /// the user's. Settings saved for another display don't count.
    pub fn panel(&self, saved: PanelSettings) -> PanelSettings {
        let Some(own) = self
            .built_in(Feature::Display)
            .and_then(|b| b.panel.clone())
        else {
            return saved;
        };
        if saved.panel != own.panel {
            return own;
        }
        PanelSettings {
            rotation: saved.rotation,
            brightness: saved.brightness,
            ..own
        }
    }

    /// Whether the display can have these settings on this board.
    pub fn allows_panel(&self, settings: &PanelSettings) -> bool {
        self.panel(settings.clone()) == *settings
    }

    /// What may use `gpio`; `None` when the board doesn't bring it out.
    pub fn rule(&self, gpio: u8) -> Option<Rule> {
        let wired = |b: &&BuiltIn| b.gpios().any(|g| g == gpio);
        if let Some(b) = self.built_in.iter().find(wired) {
            return Some(Rule::BuiltIn(b));
        }
        if !self.gpios().any(|g| g == gpio) {
            return None;
        }
        let find = |list: &[(u8, &'static str)]| list.iter().find(|(g, _)| *g == gpio).map(|e| e.1);
        Some(match (find(self.reserved), find(self.care)) {
            (Some(why), _) => Rule::Reserved(why),
            (None, Some(why)) => Rule::Care(why),
            (None, None) if self.led_gpio() == Some(gpio) => Rule::Care(LED),
            (None, None) => Rule::Free,
        })
    }

    /// Whether a feature may be given `gpio`.
    pub fn usable(&self, gpio: u8) -> bool {
        matches!(self.rule(gpio), Some(Rule::Free | Rule::Care(_)))
    }
}
