//! - Writes `memory.x` (from `memory.template.x`) onto the linker search path.
//!   The template is not named `memory.x`: the linker would find it in the
//!   package directory first. `BMS_HID_APP_ORIGIN` (e.g. `0x27000` for an
//!   S140 v7 bootloader) moves the application start.
//! - `BMS_HID_VERSION` (the release tag) becomes the version reported to the
//!   setup app; it defaults to the crate version.
use std::{env, fs, path::PathBuf};

/// End of the application region: the pairing page follows.
const APP_END: u32 = 0xF3000;

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for var in ["BMS_HID_APP_ORIGIN", "BMS_HID_VERSION"] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    println!("cargo:rerun-if-changed=memory.template.x");

    let mut memory = fs::read_to_string("memory.template.x").unwrap();
    let origin = env::var("BMS_HID_APP_ORIGIN").unwrap_or_default();
    if !origin.is_empty() {
        let origin = u32::from_str_radix(origin.trim_start_matches("0x"), 16)
            .unwrap_or_else(|_| panic!("BMS_HID_APP_ORIGIN: expected hex, got {origin}"));
        assert!(
            origin < APP_END && origin.is_multiple_of(0x1000),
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

    let version = env::var("BMS_HID_VERSION")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| env::var("CARGO_PKG_VERSION").unwrap());
    println!("cargo:rustc-env=BMS_HID_VERSION={version}");
}

fn fnv(s: &str) -> String {
    let h = s.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
    });
    format!("{h:016x}")
}
