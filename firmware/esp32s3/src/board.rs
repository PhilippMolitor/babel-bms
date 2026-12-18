//! The board this firmware is built for, picked by a Cargo feature
//! (`xtask/src/firmware.rs` `BOARDS` names the feature per board).
//!
//! Both boards use the same CAN, USB, BOOT and log pins; only the WS2812
//! status LED moves.
//!
//! | Board | Feature | LED |
//! |---|---|---|
//! | ESP32-S3 SuperMini | `board-supermini` (default) | GPIO48 |
//! | ESP32-S3-DevKitC-1 v1.1 | `board-devkitc` | GPIO38 |
//!
//! The DevKitC-1 v1.0 had its LED on GPIO48; on that board the LED stays
//! dark with this build, everything else works.

// Exactly one board: two would pick pins twice, none would pick none.
#[cfg(all(feature = "board-supermini", feature = "board-devkitc"))]
compile_error!("enable one board feature, not both");
#[cfg(not(any(feature = "board-supermini", feature = "board-devkitc")))]
compile_error!("enable a board feature: board-supermini or board-devkitc");

/// The board's name, as in the release image names (`babel-bms-<board>.bin`).
/// The setup app reads it from `HELLO` to offer the right image.
#[cfg(feature = "board-supermini")]
pub const NAME: &str = "esp32s3-supermini";
#[cfg(feature = "board-devkitc")]
pub const NAME: &str = "esp32s3-devkitc";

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
pub(crate) use led_pin;
