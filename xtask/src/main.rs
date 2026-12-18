//! `cargo xtask <command>`
//!
//! - `uf2 [--target <t>] [--out <file>] [--copy <UF2 drive>]`: release-build
//!   `firmware/nrf52840` for target `t` (default `nrf52840-s140v6`) and write
//!   a `.uf2` next to the ELF. With `--copy`, also copy it onto the board's
//!   bootloader drive (double-tap reset to mount it).
//! - `dist [--out <dir>]`: build every target into `dist/` for a release,
//!   with `targets.json` describing them.
//! - `targets`: list the targets.
//!
//! `BMS_HID_VERSION` (e.g. the release tag) is baked into the firmware and
//! reported to the setup app; it defaults to the crate version.

mod uf2;

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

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
  cargo xtask uf2 [--target <t>] [--out <file>] [--copy <drive>]
  cargo xtask dist [--out <dir>]
  cargo xtask targets";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("uf2") => cmd_uf2(&args[1..]),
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
                s if s.starts_with("--") => return Err(format!("unknown flag {s}\n{USAGE}")),
                s => f.positional.push(s.to_string()),
            }
        }
        Ok(f)
    }
}

fn find_target(name: Option<&str>) -> Result<&'static Target, String> {
    let name = name.unwrap_or(TARGETS[0].name);
    TARGETS.iter().find(|t| t.name == name).ok_or_else(|| {
        let names: Vec<_> = TARGETS.iter().map(|t| t.name).collect();
        format!("unknown target {name}; one of: {}", names.join(", "))
    })
}

/// Builds the firmware for `target` and returns the UF2 bytes.
fn build(target: &Target) -> Result<Vec<u8>, String> {
    let fw = root().join(FIRMWARE_DIR);
    let mut cmd = Command::new(env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cmd.args(["build", "--release"]).current_dir(&fw);
    if target.link != "ble" {
        cmd.args(["--no-default-features", "--features", target.link]);
    }
    let status = cmd
        // Don't leak the host workspace's target settings into the firmware build.
        .env_remove("CARGO_TARGET_DIR")
        .env("BMS_HID_APP_ORIGIN", format!("0x{:X}", target.app_origin))
        .env("BMS_HID_TARGET", target.name)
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
    let image = build(target)?;
    let out = flags
        .out
        .clone()
        .unwrap_or_else(|| elf_path().with_extension("uf2"));
    write(&out, &image)?;
    println!(
        "wrote {} ({}, {} blocks)",
        out.display(),
        target.name,
        image.len() / uf2::BLOCK_SIZE
    );
    if let Some(dir) = flags.copy {
        let dest = dir.join(format!("{BIN}.uf2"));
        fs::copy(&out, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        println!("copied to {}", dest.display());
    }
    Ok(())
}

fn cmd_dist(args: &[String]) -> Result<(), String> {
    let flags = Flags::parse(args)?;
    if !flags.positional.is_empty() {
        return Err(USAGE.into());
    }
    let dir = flags.out.unwrap_or_else(|| root().join("dist"));
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut manifest = Vec::new();
    for t in TARGETS {
        let image = build(t)?;
        let file = format!("bms-hid-{}.uf2", t.name);
        write(&dir.join(&file), &image)?;
        println!("wrote {file}");
        manifest.push(format!(
            "  {{\"target\": \"{}\", \"file\": \"{}\", \"description\": \"{}\", \"link\": \"{}\"}}",
            t.name, file, t.description, t.link
        ));
    }
    let json = format!("[\n{}\n]\n", manifest.join(",\n"));
    write(&dir.join("targets.json"), json.as_bytes())?;
    println!("wrote targets.json");
    Ok(())
}
