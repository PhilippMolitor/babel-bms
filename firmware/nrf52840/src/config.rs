//! The settings block (BMS PINs and which BMS to pair with).
//!
//! `build.rs` fills it from `BMS_HID_*` variables, and the web tool can
//! rewrite it in a finished `.uf2`, so the firmware must read it from flash
//! at run time: a volatile read keeps the compiler from folding in the
//! build-time value. See `crates/bms-config` for the layout.

use bms_config::{Config, LEN};

#[repr(C, align(128))]
struct Block([u8; LEN]);

#[used]
#[unsafe(no_mangle)]
static BMS_HID_CONFIG: Block = Block(*include_bytes!(concat!(env!("OUT_DIR"), "/config.bin")));

pub fn load() -> Config {
    // SAFETY: plain read of an initialised static.
    let raw = unsafe { core::ptr::read_volatile(&BMS_HID_CONFIG.0) };
    match Config::decode(&raw) {
        Ok(c) => c,
        Err(e) => {
            defmt::warn!("settings block unreadable ({}), using defaults", e);
            Config::default()
        }
    }
}
