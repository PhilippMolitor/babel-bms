//! The board this firmware is built for, picked by a Cargo feature
//! (`xtask/src/firmware.rs` `BOARDS` names the feature per board). Each
//! board's feature also picks its chip (`esp32s3` or `esp32c3`).
//!
//! Every board uses the same CAN (GPIO4/5) and BMS UART (GPIO6/7) pins, so
//! the wiring is the same. The ESP32-S3 boards differ only in the WS2812
//! status LED. The ESP32-C3 SuperMini has no USB device controller (no USB
//! battery, setup over its USB-Serial-JTAG port), a one-colour LED, BOOT on
//! GPIO9 and its log on GPIO21.
//!
//! | Board | Feature | LED | BOOT |
//! |---|---|---|---|
//! | ESP32-S3 SuperMini | `board-supermini` (default) | WS2812, GPIO48 | GPIO0 |
//! | ESP32-S3-DevKitC-1 v1.1 | `board-devkitc` | WS2812, GPIO38 | GPIO0 |
//! | ESP32-C3 SuperMini | `board-c3-supermini` | blue, GPIO8, lit when low | GPIO9 |
//!
//! The DevKitC-1 v1.0 had its LED on GPIO48; on that board the LED stays
//! dark with this build, everything else works.

// Exactly one board: two would pick pins twice, none would pick none.
#[cfg(any(
    all(feature = "board-supermini", feature = "board-devkitc"),
    all(feature = "board-supermini", feature = "board-c3-supermini"),
    all(feature = "board-devkitc", feature = "board-c3-supermini"),
))]
compile_error!("enable one board feature, not two");
#[cfg(not(any(
    feature = "board-supermini",
    feature = "board-devkitc",
    feature = "board-c3-supermini"
)))]
compile_error!("enable a board feature: board-supermini, board-devkitc or board-c3-supermini");
// The chip comes with the board; a stray chip feature would mix two.
#[cfg(all(feature = "esp32s3", feature = "esp32c3"))]
compile_error!("one chip only: pick a board feature, not a chip feature");

/// The board's name, as in the release image names (`babel-bms-<board>.bin`).
/// The setup app reads it from `HELLO` to offer the right image.
#[cfg(feature = "board-supermini")]
pub const NAME: &str = "esp32s3-supermini";
#[cfg(feature = "board-devkitc")]
pub const NAME: &str = "esp32s3-devkitc";
#[cfg(feature = "board-c3-supermini")]
pub const NAME: &str = "esp32c3-supermini";

/// Whether the board shows the computer a USB battery (USB-OTG, ESP32-S3).
pub const HID: bool = cfg!(feature = "esp32s3");

/// The chip id in the board's app image header; a WiFi update for another
/// chip is refused (`onboard_web::update`).
#[cfg(feature = "esp32s3")]
pub const CHIP_ID: u16 = onboard_web::update::CHIP_ID_ESP32S3;
#[cfg(feature = "esp32c3")]
pub const CHIP_ID: u16 = onboard_web::update::CHIP_ID_ESP32C3;

/// The status LED's pin, taken out of the peripherals.
#[cfg(feature = "board-supermini")]
macro_rules! led_pin {
    ($p:expr) => {
        $p.GPIO48
    };
}
#[cfg(feature = "board-devkitc")]
macro_rules! led_pin {
    ($p:expr) => {
        $p.GPIO38
    };
}
#[cfg(feature = "board-c3-supermini")]
macro_rules! led_pin {
    ($p:expr) => {
        $p.GPIO8
    };
}
pub(crate) use led_pin;

/// The BOOT button's pin.
#[cfg(feature = "esp32s3")]
macro_rules! button_pin {
    ($p:expr) => {
        $p.GPIO0
    };
}
#[cfg(feature = "esp32c3")]
macro_rules! button_pin {
    ($p:expr) => {
        $p.GPIO9
    };
}
pub(crate) use button_pin;
