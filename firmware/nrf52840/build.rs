//! - Writes `memory.x` (from `memory.template.x`) onto the linker search path.
//!   The template is not named `memory.x`: the linker would find it in the
//!   package directory first. `BMS_HID_APP_ORIGIN` (e.g.
//!   `0x27000` for an S140 v7 bootloader) moves the application start.
//! - Writes the settings block (`src/config.rs`) from `BMS_HID_PINS`
//!   (comma-separated, at most 3), `BMS_HID_NAME`, `BMS_HID_MAC` and
//!   `BMS_HID_KIND` (`jbd` or `jk`). All are optional; `cargo xtask uf2`
//!   sets them from its flags.
use std::{env, fs, path::PathBuf};

/// End of the application region: the pairing page follows.
const APP_END: u32 = 0xF3000;

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for var in [
        "BMS_HID_APP_ORIGIN",
        "BMS_HID_PINS",
        "BMS_HID_NAME",
        "BMS_HID_MAC",
        "BMS_HID_KIND",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    println!("cargo:rerun-if-changed=memory.template.x");

    let mut memory = fs::read_to_string("memory.template.x").unwrap();
    if let Some(origin) = env::var("BMS_HID_APP_ORIGIN")
        .ok()
        .filter(|s| !s.is_empty())
    {
        let origin = u32::from_str_radix(origin.trim_start_matches("0x"), 16)
            .unwrap_or_else(|_| panic!("BMS_HID_APP_ORIGIN: expected hex, got {origin}"));
        assert!(
            origin < APP_END && origin % 0x1000 == 0,
            "bad BMS_HID_APP_ORIGIN"
        );
        let line = memory
            .lines()
            .find(|l| l.trim_start().starts_with("FLASH"))
            .expect("FLASH line in memory.template.x")
            .to_string();
        memory = memory.replace(
            &line,
            &format!(
                "  FLASH : ORIGIN = 0x{origin:08X}, LENGTH = 0x{:X}",
                APP_END - origin
            ),
        );
    }
    // One directory per layout: a changed search path makes cargo relink,
    // which a changed file in the same directory would not.
    let dir = out.join(format!("layout-{}", fnv(&memory)));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("memory.x"), memory).unwrap();
    println!("cargo:rustc-link-search={}", dir.display());

    let mut config = bms_config::Config::default();
    let var = |k: &str| env::var(k).ok().filter(|s| !s.trim().is_empty());
    if let Some(pins) = var("BMS_HID_PINS") {
        for pin in pins.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            config
                .add_pin(pin)
                .unwrap_or_else(|e| panic!("BMS_HID_PINS: {e}"));
        }
    }
    if let Some(name) = var("BMS_HID_NAME") {
        config
            .set_name(&name)
            .unwrap_or_else(|e| panic!("BMS_HID_NAME: {e}"));
    }
    if let Some(mac) = var("BMS_HID_MAC") {
        config.filter.mac =
            Some(bms_config::parse_mac(&mac).expect("BMS_HID_MAC: expected AA:BB:CC:DD:EE:FF"));
    }
    if let Some(kind) = var("BMS_HID_KIND") {
        config.filter.kind = Some(match kind.to_ascii_lowercase().as_str() {
            "jbd" => 1,
            "jk" => 2,
            other => panic!("BMS_HID_KIND: expected jbd or jk, got {other}"),
        });
    }
    let bytes = config.encode().unwrap_or_else(|e| panic!("settings: {e}"));
    fs::write(out.join("config.bin"), bytes).unwrap();
}

fn fnv(s: &str) -> String {
    let h = s.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
    });
    format!("{h:016x}")
}
