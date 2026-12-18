//! `cargo xtask <command>`
//!
//! - `uf2 [--target <t>] [settings] [--out <file>] [--copy <UF2 drive>]`:
//!   release-build `firmware/nrf52840` for target `t` (default
//!   `nrf52840-s140v6`) and write a `.uf2` next to the ELF. With `--copy`,
//!   also copy it onto the board's bootloader drive (double-tap reset).
//! - `settings <file.uf2> [settings] [--out <file>]`: show the settings
//!   block of a finished `.uf2`, or rewrite it (in place unless `--out`).
//! - `dist [--out <dir>]`: build every target into `dist/` for a release,
//!   with `targets.json` describing them.
//! - `targets`: list the targets.
//!
//! Settings flags (see `crates/bms-config`):
//! - `--pin <PIN>`: a BLE PIN to try, up to 3 times (JBD PINs have 6 characters)
//! - `--name <NAME>`: only pair with the BMS advertising this name
//! - `--mac <AA:BB:CC:DD:EE:FF>`: only pair with this address
//! - `--kind <jbd|jk>`: only pair with this BMS type

mod uf2;

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use bms_config::Config;

const FIRMWARE_DIR: &str = "firmware/nrf52840";
const BIN: &str = "bms-hid-nrf52840";
const RUST_TARGET: &str = "thumbv7em-none-eabihf";

/// A firmware variant published in releases.
struct Target {
    name: &'static str,
    description: &'static str,
    /// Application start (after MBR + SoftDevice of the bootloader).
    app_origin: u32,
    /// `ble` (default) or `uart`.
    link: &'static str,
}

const TARGETS: &[Target] = &[
    Target {
        name: "nrf52840-s140v6",
        description: "nRF52840, Adafruit UF2 bootloader with S140 v6 (nice!nano, SuperMini, most clones), Bluetooth",
        app_origin: 0x26000,
        link: "ble",
    },
    Target {
        name: "nrf52840-s140v7",
        description: "nRF52840, Adafruit UF2 bootloader with S140 v7, Bluetooth",
        app_origin: 0x27000,
        link: "ble",
    },
    Target {
        name: "nrf52840-s140v6-uart",
        description: "nRF52840, S140 v6 bootloader, wired JBD UART (isolated UART only)",
        app_origin: 0x26000,
        link: "uart",
    },
    Target {
        name: "nrf52840-s140v7-uart",
        description: "nRF52840, S140 v7 bootloader, wired JBD UART (isolated UART only)",
        app_origin: 0x27000,
        link: "uart",
    },
];

const USAGE: &str = "usage:
  cargo xtask uf2 [--target <t>] [--pin <PIN>]... [--name <NAME>] [--mac <MAC>] [--kind jbd|jk] [--out <file>] [--copy <drive>]
  cargo xtask settings <file.uf2> [--pin <PIN>]... [--name <NAME>] [--mac <MAC>] [--kind jbd|jk] [--clear] [--out <file>]
  cargo xtask dist [--out <dir>]
  cargo xtask targets";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("uf2") => cmd_uf2(&args[1..]),
        Some("settings") => cmd_settings(&args[1..]),
        Some("dist") => cmd_dist(&args[1..]),
        Some("targets") => {
            for t in TARGETS {
                println!("{:24} {}", t.name, t.description);
            }
            Ok(())
        }
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

/// Parsed command-line flags.
#[derive(Default)]
struct Flags {
    positional: Vec<String>,
    target: Option<String>,
    out: Option<PathBuf>,
    copy: Option<PathBuf>,
    pins: Vec<String>,
    name: Option<String>,
    mac: Option<String>,
    kind: Option<String>,
    clear: bool,
}

impl Flags {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut f = Flags::default();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let mut value = || {
                it.next()
                    .cloned()
                    .ok_or_else(|| format!("{a} needs a value"))
            };
            match a.as_str() {
                "--target" => f.target = Some(value()?),
                "--out" => f.out = Some(value()?.into()),
                "--copy" => f.copy = Some(value()?.into()),
                "--pin" => f.pins.push(value()?),
                "--name" => f.name = Some(value()?),
                "--mac" => f.mac = Some(value()?),
                "--kind" => f.kind = Some(value()?),
                "--clear" => f.clear = true,
                s if s.starts_with("--") => return Err(format!("unknown flag {s}\n{USAGE}")),
                s => f.positional.push(s.to_string()),
            }
        }
        Ok(f)
    }

    fn has_settings(&self) -> bool {
        !self.pins.is_empty() || self.name.is_some() || self.mac.is_some() || self.kind.is_some()
    }

    /// Applies the settings flags on top of `base`.
    fn apply(&self, mut c: Config) -> Result<Config, String> {
        if !self.pins.is_empty() {
            c.pins.clear();
            for p in &self.pins {
                c.add_pin(p).map_err(|e| format!("--pin: {e}"))?;
            }
        }
        if let Some(n) = &self.name {
            c.set_name(n).map_err(|e| format!("--name: {e}"))?;
        }
        if let Some(m) = &self.mac {
            c.filter.mac = if m.is_empty() {
                None
            } else {
                Some(bms_config::parse_mac(m).ok_or("--mac: expected AA:BB:CC:DD:EE:FF")?)
            };
        }
        if let Some(k) = &self.kind {
            c.filter.kind = parse_kind(k)?;
        }
        Ok(c)
    }
}

fn parse_kind(k: &str) -> Result<Option<u8>, String> {
    match k.to_ascii_lowercase().as_str() {
        "" | "any" => Ok(None),
        "jbd" => Ok(Some(1)),
        "jk" => Ok(Some(2)),
        _ => Err("--kind: expected jbd, jk or any".into()),
    }
}

fn kind_name(k: Option<u8>) -> &'static str {
    match k {
        None => "any",
        Some(1) => "JBD",
        Some(2) => "JK",
        Some(_) => "?",
    }
}

fn find_target(name: Option<&str>) -> Result<&'static Target, String> {
    let name = name.unwrap_or(TARGETS[0].name);
    TARGETS.iter().find(|t| t.name == name).ok_or_else(|| {
        let names: Vec<_> = TARGETS.iter().map(|t| t.name).collect();
        format!("unknown target {name}; one of: {}", names.join(", "))
    })
}

/// Builds the firmware for `target` with `config` baked in and returns the UF2 bytes.
fn build(target: &Target, config: &Config) -> Result<Vec<u8>, String> {
    let fw = root().join(FIRMWARE_DIR);
    let pins: Vec<&str> = config.pins.iter().map(|p| p.as_str()).collect();
    if pins.iter().any(|p| p.contains(',')) {
        return Err("PINs can't contain ','".into());
    }
    let mut cmd = Command::new(env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cmd.args(["build", "--release"]).current_dir(&fw);
    if target.link != "ble" {
        cmd.args(["--no-default-features", "--features", target.link]);
    }
    let mac = config
        .filter
        .mac
        .map(|m| {
            m.iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(":")
        })
        .unwrap_or_default();
    let kind = match config.filter.kind {
        Some(1) => "jbd",
        Some(2) => "jk",
        _ => "",
    };
    let status = cmd
        // Don't leak the host workspace's target settings into the firmware build.
        .env_remove("CARGO_TARGET_DIR")
        .env("BMS_HID_APP_ORIGIN", format!("0x{:X}", target.app_origin))
        .env("BMS_HID_PINS", pins.join(","))
        .env("BMS_HID_NAME", config.filter.name.as_str())
        .env("BMS_HID_MAC", mac)
        .env("BMS_HID_KIND", kind)
        .status()
        .map_err(|e| format!("running cargo: {e}"))?;
    if !status.success() {
        return Err("firmware build failed".into());
    }
    let elf_path = elf_path();
    let elf = fs::read(&elf_path).map_err(|e| format!("{}: {e}", elf_path.display()))?;
    let segments = uf2::load_segments(&elf)?;
    if segments[0].0 != target.app_origin {
        return Err(format!(
            "image starts at 0x{:X}, expected 0x{:X}",
            segments[0].0, target.app_origin
        ));
    }
    Ok(uf2::encode(&segments, uf2::FAMILY_NRF52840))
}

fn elf_path() -> PathBuf {
    root()
        .join(FIRMWARE_DIR)
        .join("target")
        .join(RUST_TARGET)
        .join("release")
        .join(BIN)
}

fn write(path: &Path, data: &[u8]) -> Result<(), String> {
    fs::write(path, data).map_err(|e| format!("{}: {e}", path.display()))
}

fn cmd_uf2(args: &[String]) -> Result<(), String> {
    let flags = Flags::parse(args)?;
    if !flags.positional.is_empty() {
        return Err(USAGE.into());
    }
    let target = find_target(flags.target.as_deref())?;
    let config = flags.apply(Config::default())?;
    let image = build(target, &config)?;
    let out = flags
        .out
        .clone()
        .unwrap_or_else(|| elf_path().with_extension("uf2"));
    write(&out, &image)?;
    println!(
        "wrote {} ({}, {} blocks, {} PIN(s))",
        out.display(),
        target.name,
        image.len() / uf2::BLOCK_SIZE,
        config.pins.len()
    );
    if let Some(dir) = flags.copy {
        let dest = dir.join(format!("{BIN}.uf2"));
        fs::copy(&out, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        println!("copied to {}", dest.display());
    }
    Ok(())
}

fn cmd_settings(args: &[String]) -> Result<(), String> {
    let flags = Flags::parse(args)?;
    let [file] = flags.positional.as_slice() else {
        return Err(USAGE.into());
    };
    let mut image = fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    let (loc, current) = bms_config::find_in_uf2(&image).map_err(|e| e.to_string())?;
    if !flags.has_settings() && !flags.clear {
        println!("settings block at 0x{:X}:", loc.flash_addr);
        print_config(&current);
        return Ok(());
    }
    let base = if flags.clear {
        Config::default()
    } else {
        current
    };
    let new = flags.apply(base)?;
    bms_config::patch_uf2(&mut image, &new).map_err(|e| e.to_string())?;
    let out = flags.out.clone().unwrap_or_else(|| PathBuf::from(file));
    write(&out, &image)?;
    println!("wrote {}:", out.display());
    print_config(&new);
    Ok(())
}

fn print_config(c: &Config) {
    println!("  PINs: {}", c.pins.len());
    for (i, p) in c.pins.iter().enumerate() {
        println!("    #{}: {}", i + 1, p.as_str());
    }
    println!("  pair only with type: {}", kind_name(c.filter.kind));
    let name = c.filter.name.as_str();
    println!(
        "  pair only with name: {}",
        if name.is_empty() { "any" } else { name }
    );
    match c.filter.mac {
        Some(m) => println!(
            "  pair only with address: {}",
            m.iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(":")
        ),
        None => println!("  pair only with address: any"),
    }
}

fn cmd_dist(args: &[String]) -> Result<(), String> {
    let flags = Flags::parse(args)?;
    if flags.has_settings() || !flags.positional.is_empty() {
        return Err("dist builds release images without settings".into());
    }
    let dir = flags.out.unwrap_or_else(|| root().join("dist"));
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut manifest = Vec::new();
    for t in TARGETS {
        let image = build(t, &Config::default())?;
        let file = format!("bms-hid-{}.uf2", t.name);
        write(&dir.join(&file), &image)?;
        let settings = bms_config::find_in_uf2(&image).is_ok();
        if (t.link == "ble") != settings {
            return Err(format!("{}: settings block present = {settings}", t.name));
        }
        println!("wrote {file}");
        manifest.push(format!(
            "  {{\"target\": \"{}\", \"file\": \"{}\", \"description\": \"{}\", \"settings\": {}}}",
            t.name, file, t.description, settings
        ));
    }
    let json = format!("[\n{}\n]\n", manifest.join(",\n"));
    write(&dir.join("targets.json"), json.as_bytes())?;
    println!("wrote targets.json");
    Ok(())
}
