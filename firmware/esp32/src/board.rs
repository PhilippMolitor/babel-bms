//! The board this firmware is built for, picked by a Cargo feature
//! (`xtask/src/firmware.rs` `BOARDS` names the feature per board). Each
//! board's feature also picks its chip (`esp32s3` or `esp32c3`).
//!
//! Which pins a board brings out and what each may be used for is in the
//! `board-pins` crate; the setup app shows the same tables. The ESP32-C3
//! SuperMini has no USB device controller (no USB battery, setup over its
//! USB-Serial-JTAG port).
//!
//! | Board | Feature | LED | BOOT |
//! |---|---|---|---|
//! | ESP32-S3 SuperMini | `board-supermini` (default) | WS2812, GPIO48 | GPIO0 |
//! | Waveshare ESP32-S3-Zero | `board-s3-zero` | WS2812 (RGB order), GPIO21 | GPIO0 |
//! | Waveshare ESP32-S3-LCD-1.47 | `board-s3-lcd-147` | WS2812 (RGB order), GPIO38 | GPIO0 |
//! | ESP32-S3-DevKitC-1 v1.1 | `board-devkitc` | WS2812, GPIO38 | GPIO0 |
//! | ESP32-C3 SuperMini | `board-c3-supermini` | blue, GPIO8, lit when low | GPIO9 |
//!
//! The DevKitC-1 v1.0 had its LED on GPIO48; on that board the LED stays
//! dark with this build, everything else works.

// Exactly one board: two would pick pins twice, none would pick none.
#[cfg(any(
    all(feature = "board-supermini", feature = "board-s3-zero"),
    all(feature = "board-supermini", feature = "board-s3-lcd-147"),
    all(feature = "board-supermini", feature = "board-devkitc"),
    all(feature = "board-supermini", feature = "board-c3-supermini"),
    all(feature = "board-s3-zero", feature = "board-s3-lcd-147"),
    all(feature = "board-s3-zero", feature = "board-devkitc"),
    all(feature = "board-s3-zero", feature = "board-c3-supermini"),
    all(feature = "board-s3-lcd-147", feature = "board-devkitc"),
    all(feature = "board-s3-lcd-147", feature = "board-c3-supermini"),
    all(feature = "board-devkitc", feature = "board-c3-supermini"),
))]
compile_error!("enable one board feature, not two");
#[cfg(not(any(
    feature = "board-supermini",
    feature = "board-s3-zero",
    feature = "board-s3-lcd-147",
    feature = "board-devkitc",
    feature = "board-c3-supermini"
)))]
compile_error!(
    "enable a board feature: board-supermini, board-s3-zero, board-s3-lcd-147, board-devkitc or board-c3-supermini"
);
// The chip comes with the board; a stray chip feature would mix two.
#[cfg(all(feature = "esp32s3", feature = "esp32c3"))]
compile_error!("one chip only: pick a board feature, not a chip feature");

/// The board's pins.
#[cfg(feature = "board-c3-supermini")]
pub use board_pins::ESP32C3_SUPERMINI as PINS;
#[cfg(feature = "board-devkitc")]
pub use board_pins::ESP32S3_DEVKITC as PINS;
#[cfg(feature = "board-s3-lcd-147")]
pub use board_pins::ESP32S3_LCD_147 as PINS;
#[cfg(feature = "board-supermini")]
pub use board_pins::ESP32S3_SUPERMINI as PINS;
#[cfg(feature = "board-s3-zero")]
pub use board_pins::ESP32S3_ZERO as PINS;

/// Whether the board shows the computer a USB battery (USB-OTG, ESP32-S3).
pub const HID: bool = cfg!(feature = "esp32s3");

/// The chip id in the board's app image header; a WiFi update for another
/// chip is refused (`onboard_web::update`).
#[cfg(feature = "esp32s3")]
pub const CHIP_ID: u16 = onboard_web::update::CHIP_ID_ESP32S3;
#[cfg(feature = "esp32c3")]
pub const CHIP_ID: u16 = onboard_web::update::CHIP_ID_ESP32C3;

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
