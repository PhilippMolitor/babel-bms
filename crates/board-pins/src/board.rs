//! The boards: where each pin sits and what may use it.
//!
//! CAN, UART, SPI and I²C all go through the chips' GPIO matrix, so any pin
//! that reaches a header or a solder pad can carry any of them. What is left
//! to say per board is which pins there are, which ones already have a job,
//! and which ones the chip reads while it starts.
//!
//! Sources: ESP32-S3 and ESP32-C3 datasheets and hardware design guidelines
//! (strapping pins), Espressif's ESP32-S3-DevKitC-1 v1.1 guide (headers J1
//! and J3), and the published SuperMini pinouts.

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
    /// Solder pads on the back.
    pub back: &'static [u8],
    /// The light on the board.
    pub led: u8,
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
    back: &[
        14, 15, 16, 17, 18, 21, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 45, 46, 47, 48,
    ],
    led: 48,
    log: 43,
    care: &[(3, JTAG_STRAP), (46, LOW_STRAP), (43, ROM_LOG)],
    reserved: &[(45, FLASH_STRAP)],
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
    back: &[],
    led: 38,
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
    back: &[],
    led: 8,
    log: 21,
    // GPIO8 is a start-up pin too, but the light on it already pulls it
    // the way the chip wants; `LED` covers it.
    care: &[(2, HIGH_STRAP), (8, HIGH_STRAP), (21, ROM_LOG)],
    reserved: &[(9, BOOT)],
    spi: [Some(10), Some(3), Some(1), Some(0), Some(20), None],
    i2c: [Some(3), Some(10)],
};

pub static BOARDS: [&Board; 3] = [&ESP32S3_SUPERMINI, &ESP32S3_DEVKITC, &ESP32C3_SUPERMINI];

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
            .chain(self.back.iter().copied())
    }

    /// What may use `gpio`; `None` when the board doesn't bring it out.
    pub fn rule(&self, gpio: u8) -> Option<Rule> {
        if !self.gpios().any(|g| g == gpio) {
            return None;
        }
        let find = |list: &[(u8, &'static str)]| list.iter().find(|(g, _)| *g == gpio).map(|e| e.1);
        Some(match (find(self.reserved), find(self.care)) {
            (Some(why), _) => Rule::Reserved(why),
            (None, Some(why)) => Rule::Care(why),
            (None, None) if gpio == self.led => Rule::Care(LED),
            (None, None) => Rule::Free,
        })
    }

    /// Whether a feature may use `gpio`.
    pub fn usable(&self, gpio: u8) -> bool {
        matches!(self.rule(gpio), Some(Rule::Free | Rule::Care(_)))
    }
}
