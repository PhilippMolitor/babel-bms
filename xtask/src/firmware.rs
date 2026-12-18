//! Firmware builds for the ESP32-S3 (`firmware/esp32s3`, its own workspace).
//!
//! The firmware needs Espressif's Rust fork (channel `esp`, Xtensa backend)
//! and the Xtensa GCC linker. `espup` installs both and writes
//! `~/export-esp.sh`, which puts the linker on `PATH`; every firmware cargo
//! call here reads that file instead of asking you to `source` it.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, bail};

use crate::cmd::Cmd;

pub const DIR: &str = "firmware/esp32s3";
const BIN: &str = "babel-bms";
const RUST_TARGET: &str = "xtensa-esp32s3-none-elf";
const CHIP: &str = "esp32s3";
/// The `esp` toolchain release `cargo xtask setup` installs (esp-rs/rust-build).
const ESP_TOOLCHAIN: &str = "1.100.0.0";
/// The flash layout (two OTA app slots, settings at the end of flash).
const PARTITIONS: &str = "partitions.csv";

/// A board a release ships a firmware image for.
pub struct Board {
    pub name: &'static str,
    pub description: &'static str,
    pub flash_size: &'static str,
}

pub const BOARDS: &[Board] = &[Board {
    name: "esp32s3-supermini",
    description: "ESP32-S3 SuperMini (4 MB flash), Bluetooth BMS, USB battery, VESC CAN",
    flash_size: "4mb",
}];

fn home() -> Option<PathBuf> {
    env::var_os("HOME").map(PathBuf::from)
}

/// `PATH` with the directories `~/export-esp.sh` adds, and `LIBCLANG_PATH`.
fn esp_env() -> anyhow::Result<Vec<(String, String)>> {
    let file = home()
        .map(|h| h.join("export-esp.sh"))
        .filter(|f| f.exists())
        .context("the ESP32-S3 toolchain is not installed: run `cargo xtask setup`")?;
    let text = fs::read_to_string(&file).with_context(|| format!("{}", file.display()))?;
    let home = home().unwrap_or_default();
    let mut path = env::var("PATH").unwrap_or_default();
    let mut out = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = line
            .trim()
            .strip_prefix("export ")
            .and_then(|l| l.split_once('='))
        else {
            continue;
        };
        let value = value
            .trim_matches('"')
            .replace("$HOME", &home.to_string_lossy());
        match key {
            "PATH" => {
                let added = value.trim_end_matches("$PATH").trim_end_matches(':');
                path = format!("{added}:{path}");
            }
            _ => out.push((key.to_owned(), value)),
        }
    }
    out.push(("PATH".into(), path));
    Ok(out)
}

/// `cargo` in the firmware workspace with the `esp` toolchain and linker.
pub fn cargo(repo: &Path) -> anyhow::Result<Cmd> {
    let mut cmd = Cmd::new("cargo", &repo.join(DIR))
        // Set by rustup for the host toolchain; it would override the
        // firmware's rust-toolchain.toml (channel `esp`).
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("CARGO")
        .env_remove("RUSTC")
        .env_remove("RUSTDOC")
        // The firmware keeps its own target dir next to its own lock file.
        .env_remove("CARGO_TARGET_DIR");
    for (k, v) in esp_env()? {
        cmd = cmd.env(&k, v);
    }
    Ok(cmd)
}

/// `cargo fmt` in the firmware workspace: needs only rustfmt, not the linker.
pub fn fmt(repo: &Path, check: bool) -> anyhow::Result<()> {
    let mut cmd = cargo(repo)?.args(["fmt"]);
    if check {
        cmd = cmd.args(["--check"]);
    }
    cmd.run()
}

pub fn elf(repo: &Path) -> PathBuf {
    repo.join(DIR)
        .join("target")
        .join(RUST_TARGET)
        .join("release")
        .join(BIN)
}

/// Release build; `BABEL_BMS_VERSION` (the release tag) passes through.
pub fn build(repo: &Path) -> anyhow::Result<PathBuf> {
    cargo(repo)?
        .args(["build", "--release", "--locked"])
        .run()?;
    Ok(elf(repo))
}

/// One image to write at offset 0: bootloader, partition table and app.
/// The web app flashes this file. It covers everything up to the end of the
/// first app slot, so it also erases `otadata` (the board boots that slot)
/// and leaves the settings at the end of flash alone.
pub fn image(repo: &Path, board: &Board, out: &Path) -> anyhow::Result<()> {
    let elf = build(repo)?;
    Cmd::new("espflash", repo)
        .args(["save-image", "--chip", CHIP, "--merge", "--skip-padding"])
        .args(["--flash-size", board.flash_size])
        .args([
            std::ffi::OsStr::new("--partition-table"),
            repo.join(DIR).join(PARTITIONS).as_os_str(),
        ])
        .args([elf.as_os_str(), out.as_os_str()])
        .run()
}

pub fn find_board(name: Option<&str>) -> anyhow::Result<&'static Board> {
    let Some(name) = name else {
        return BOARDS.first().context("no boards");
    };
    match BOARDS.iter().find(|b| b.name == name) {
        Some(b) => Ok(b),
        None => {
            let names: Vec<_> = BOARDS.iter().map(|b| b.name).collect();
            bail!("unknown board {name}; one of: {}", names.join(", "))
        }
    }
}

/// Builds and flashes over USB. A board running this firmware is switched
/// to download mode from the web app, or by holding BOOT while plugging in.
pub fn flash(repo: &Path) -> anyhow::Result<()> {
    let elf = build(repo)?;
    Cmd::new("espflash", repo)
        .args(["flash", "--chip", CHIP])
        .args([
            std::ffi::OsStr::new("--partition-table"),
            repo.join(DIR).join(PARTITIONS).as_os_str(),
        ])
        .args([elf.as_os_str()])
        .stdin_inherit()
        .run()
}

/// Every board's image and `targets.json` into `out`, for a release.
pub fn dist(repo: &Path, out: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(out).with_context(|| format!("{}", out.display()))?;
    let mut entries = Vec::new();
    for b in BOARDS {
        let file = format!("{BIN}-{}.bin", b.name);
        image(repo, b, &out.join(&file))?;
        entries.push(format!(
            "  {{\"target\": \"{}\", \"file\": \"{file}\", \"description\": \"{}\", \"chip\": \"{CHIP}\", \"offset\": 0}}",
            b.name, b.description
        ));
    }
    let json = format!("[\n{}\n]\n", entries.join(",\n"));
    fs::write(out.join("targets.json"), json).context("targets.json")?;
    eprintln!("wrote {}", out.display());
    Ok(())
}

/// Installs the Xtensa Rust toolchain and linker with espup.
pub fn setup(repo: &Path) -> anyhow::Result<()> {
    Cmd::new("espup", repo)
        .args([
            "install",
            "--targets",
            CHIP,
            "--toolchain-version",
            ESP_TOOLCHAIN,
        ])
        .run()
}
