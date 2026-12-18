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

/// Every board's image and `index.json` into `out`, for a release.
///
/// `index.json` is the firmware list the web app reads (`tools/web`,
/// `firmware/index.json`): the Pages build downloads the latest release's
/// files into that folder as they are, so nothing rewrites them.
pub fn dist(repo: &Path, out: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(out).with_context(|| format!("{}", out.display()))?;
    for b in BOARDS {
        image(repo, b, &out.join(image_name(b)))?;
    }
    // Same fallback as the firmware's build.rs, so the list names the
    // version the images report.
    let version = env::var("BABEL_BMS_VERSION")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| format!("v{}", env!("CARGO_PKG_VERSION")));
    // Set in GitHub Actions; a local dist has no release page to link.
    let repo_name = env::var("GITHUB_REPOSITORY").unwrap_or_default();
    let server = env::var("GITHUB_SERVER_URL").unwrap_or_else(|_| "https://github.com".into());
    let json = index_json(&repo_name, &server, &version, BOARDS);
    fs::write(out.join("index.json"), json).context("index.json")?;
    eprintln!("wrote {}", out.display());
    Ok(())
}

fn image_name(b: &Board) -> String {
    format!("{BIN}-{}.bin", b.name)
}

/// The web app's firmware list for one release (`Index` in `tools/web`).
/// Image paths are relative to the page, which serves them from `firmware/`.
fn index_json(repo: &str, server: &str, version: &str, boards: &[Board]) -> String {
    let url = if repo.is_empty() {
        String::new()
    } else {
        format!("{server}/{repo}/releases/tag/{version}")
    };
    // Tags like v0.2.0-rc.1 are published as pre-releases (release.yml).
    let prerelease = version.contains('-');
    let targets: Vec<String> = boards
        .iter()
        .map(|b| {
            format!(
                "    {{\"target\": {}, \"description\": {}, \"chip\": {}, \"offset\": 0, \"path\": {}}}",
                json_str(b.name),
                json_str(b.description),
                json_str(CHIP),
                json_str(&format!("firmware/{}", image_name(b))),
            )
        })
        .collect();
    format!(
        "{{\"repo\": {}, \"releases\": [{{\n  \"tag\": {}, \"prerelease\": {prerelease}, \"url\": {}, \"targets\": [\n{}\n  ]\n}}]}}\n",
        json_str(repo),
        json_str(version),
        json_str(&url),
        targets.join(",\n"),
    )
}

/// A JSON string literal. The version comes from the environment, so quote it
/// properly rather than trust it.
fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    const BOARD: Board = Board {
        name: "esp32s3-supermini",
        description: "SuperMini",
        flash_size: "4mb",
    };

    #[test]
    fn index_lists_every_board_under_firmware() {
        let json = index_json("o/babel-bms", "https://github.com", "v0.2.0", &[BOARD]);
        assert_eq!(
            json,
            r#"{"repo": "o/babel-bms", "releases": [{
  "tag": "v0.2.0", "prerelease": false, "url": "https://github.com/o/babel-bms/releases/tag/v0.2.0", "targets": [
    {"target": "esp32s3-supermini", "description": "SuperMini", "chip": "esp32s3", "offset": 0, "path": "firmware/babel-bms-esp32s3-supermini.bin"}
  ]
}]}
"#
        );
    }

    #[test]
    fn index_marks_rc_tags_and_local_builds() {
        let json = index_json("", "https://github.com", "v0.3.0-rc.1", &[BOARD]);
        assert!(json.contains(r#""prerelease": true"#));
        assert!(json.contains(r#""url": """#));
    }

    #[test]
    fn json_strings_are_escaped() {
        assert_eq!(json_str("a\"b\\c\n"), r#""a\"b\\c\u000a""#);
    }
}
