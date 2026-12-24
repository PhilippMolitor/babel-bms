//! Firmware builds for the ESP32-S3 and ESP32-C3 (`firmware/esp32`, its own
//! workspace).
//!
//! The firmware needs Espressif's Rust fork (channel `esp`, Xtensa backend)
//! and the Xtensa GCC linker for the ESP32-S3; the ESP32-C3 (RISC-V) builds
//! with the same toolchain and links with rust-lld. `espup` installs both and writes
//! `~/export-esp.sh`, which puts the linker on `PATH`; every firmware cargo
//! call here reads that file instead of asking you to `source` it.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, bail};

use crate::cmd::Cmd;

pub const DIR: &str = "firmware/esp32";
const BIN: &str = "babel-bms";

/// A chip the firmware builds for.
#[derive(Debug, PartialEq, Eq)]
pub struct Chip {
    /// espflash's and espup's name for it; also `chip` in `index.json`.
    pub name: &'static str,
    pub rust_target: &'static str,
}

pub const ESP32S3: Chip = Chip {
    name: "esp32s3",
    rust_target: "xtensa-esp32s3-none-elf",
};
pub const ESP32C3: Chip = Chip {
    name: "esp32c3",
    rust_target: "riscv32imc-unknown-none-elf",
};
/// The `esp` toolchain release `cargo xtask setup` installs (esp-rs/rust-build).
const ESP_TOOLCHAIN: &str = "1.100.0.0";
/// The flash layout (two OTA app slots, settings at the end of flash).
const PARTITIONS: &str = "partitions.csv";
/// Where the partition table goes. Said out loud because espflash otherwise
/// picks its own spot (0xC000 for this layout, just below `otadata`), while
/// the bootloader and the firmware read it at 0x8000: a board flashed so
/// finds no table and restarts forever (docs/pitfalls.md).
const TABLE_OFFSET: &str = "0x8000";
/// The first bytes of a partition table entry (ESP-IDF `ESP_PARTITION_MAGIC`).
const TABLE_MAGIC: [u8; 2] = [0xAA, 0x50];

/// The partition table where the bootloader looks for it, in a merged image.
fn check_table(merged: &[u8]) -> anyhow::Result<()> {
    let at = onboard_web::update::TABLE_OFFSET as usize;
    if merged.get(at..at + TABLE_MAGIC.len()) != Some(&TABLE_MAGIC[..]) {
        bail!("the merged image has no partition table at 0x{at:X}, where the bootloader reads it");
    }
    Ok(())
}

/// A board a release ships a firmware image for.
pub struct Board {
    pub name: &'static str,
    pub description: &'static str,
    /// Written into the bootloader header. The flash layout uses the first
    /// 4 MB on every board (`partitions.csv`), so settings sit at the same
    /// place whatever the chip's size.
    pub flash_size: &'static str,
    /// The firmware's Cargo feature that picks this board's pins and chip
    /// (`firmware/esp32/src/board.rs`).
    pub feature: &'static str,
    pub chip: &'static Chip,
}

/// The first board is the default for `build`, `flash` and `image`.
pub const BOARDS: &[Board] = &[
    Board {
        name: "esp32s3-supermini",
        description: "ESP32-S3 SuperMini (4 MB flash), Bluetooth BMS, USB battery, VESC CAN",
        flash_size: "4mb",
        feature: "board-supermini",
        chip: &ESP32S3,
    },
    Board {
        name: "esp32s3-zero",
        description: "Waveshare ESP32-S3-Zero (4 MB flash), Bluetooth BMS, USB battery, VESC CAN",
        flash_size: "4mb",
        feature: "board-s3-zero",
        chip: &ESP32S3,
    },
    Board {
        name: "esp32s3-lcd-147",
        description: "Waveshare ESP32-S3-LCD-1.47 (USB-A plug, 16 MB flash), Bluetooth BMS, USB battery, VESC CAN, built-in display",
        flash_size: "16mb",
        feature: "board-s3-lcd-147",
        chip: &ESP32S3,
    },
    Board {
        name: "esp32s3-devkitc",
        description: "ESP32-S3-DevKitC-1 (8 MB flash or more), Bluetooth BMS, USB battery, VESC CAN",
        flash_size: "8mb",
        feature: "board-devkitc",
        chip: &ESP32S3,
    },
    Board {
        name: "esp32c3-supermini",
        description: "ESP32-C3 SuperMini (4 MB flash), Bluetooth BMS, VESC CAN, no USB battery",
        flash_size: "4mb",
        feature: "board-c3-supermini",
        chip: &ESP32C3,
    },
];

/// `--target <chip's target> --no-default-features --features <board>`:
/// exactly one board's pins, built for its chip.
pub fn board_args(board: &Board) -> [&'static str; 5] {
    [
        "--target",
        board.chip.rust_target,
        "--no-default-features",
        "--features",
        board.feature,
    ]
}

fn home() -> Option<PathBuf> {
    env::var_os("HOME").map(PathBuf::from)
}

/// `PATH` with the directories `~/export-esp.sh` adds, and `LIBCLANG_PATH`.
fn esp_env() -> anyhow::Result<Vec<(String, String)>> {
    let file = home()
        .map(|h| h.join("export-esp.sh"))
        .filter(|f| f.exists())
        .context("the ESP32 toolchain is not installed: run `cargo xtask setup`")?;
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

pub fn elf(repo: &Path, board: &Board) -> PathBuf {
    repo.join(DIR)
        .join("target")
        .join(board.chip.rust_target)
        .join("release")
        .join(BIN)
}

/// What the firmware's and the web app's build scripts read their version from.
pub const VERSION_VAR: &str = "BABEL_BMS_VERSION";

/// The version every part of a build reports, the firmware, its web app and
/// `index.json` alike: the release tag where the release workflow sets
/// `BABEL_BMS_VERSION`, else what git says.
pub fn version(repo: &Path) -> String {
    let described = Cmd::new("git", repo)
        .args(["describe", "--tags", "--always", "--dirty"])
        .read();
    pick_version(env::var(VERSION_VAR).ok(), described.ok())
}

fn pick_version(tag: Option<String>, described: Option<String>) -> String {
    [tag, described]
        .into_iter()
        .flatten()
        .map(|v| v.trim().to_owned())
        .find(|v| !v.is_empty())
        .unwrap_or_else(|| "dev".into())
}

/// Release build for one board. Every board of a chip builds to the same ELF path, so
/// use it before building the next.
pub fn build(repo: &Path, board: &Board) -> anyhow::Result<PathBuf> {
    cargo(repo)?
        .args(["build", "--release", "--locked"])
        .args(board_args(board))
        .env(VERSION_VAR, version(repo))
        .run()?;
    Ok(elf(repo, board))
}

/// One image to write at offset 0: bootloader, partition table, app and
/// the web app bundle in the `web` partition (the on-board web UI).
///
/// The web app installs this file over USB, and the board itself takes the
/// same file over WiFi (`onboard_web::update`). It covers everything up to
/// the end of the `web` partition, so a USB install also erases `otadata`
/// (the board boots the first app slot) and leaves the settings at the end
/// of flash alone.
///
/// With no `bundle`, the image stops after the app: the release builds
/// boards and the web app in separate jobs and joins them in `dist`.
pub fn image(repo: &Path, board: &Board, out: &Path, bundle: Option<&[u8]>) -> anyhow::Result<()> {
    let elf = build(repo, board)?;
    Cmd::new("espflash", repo)
        .args([
            "save-image",
            "--chip",
            board.chip.name,
            "--merge",
            "--skip-padding",
        ])
        .args(["--flash-size", board.flash_size])
        .args(["--partition-table-offset", TABLE_OFFSET])
        .args([
            std::ffi::OsStr::new("--partition-table"),
            repo.join(DIR).join(PARTITIONS).as_os_str(),
        ])
        .args([elf.as_os_str(), out.as_os_str()])
        .run()?;
    check_table(&fs::read(out).with_context(|| format!("{}", out.display()))?)?;
    match bundle {
        Some(bundle) => add_web(repo, out, out, bundle),
        None => Ok(()),
    }
}

/// Writes `app` (a merged image without the web app) with the web app
/// bundle placed in the `web` partition to `out`.
fn add_web(repo: &Path, app: &Path, out: &Path, bundle: &[u8]) -> anyhow::Result<()> {
    let (web_offset, web_len) = partition(repo, "web")?;
    let merged = fs::read(app).with_context(|| format!("{}", app.display()))?;
    let merged = with_web(merged, bundle, web_offset, web_len)?;
    fs::write(out, &merged).with_context(|| format!("{}", out.display()))?;
    eprintln!(
        "{}: {} bytes, web app {} bytes at 0x{web_offset:X}",
        out.display(),
        merged.len(),
        bundle.len()
    );
    Ok(())
}

/// `merged` padded with erased flash up to `web_offset`, then `bundle`.
fn with_web(
    mut merged: Vec<u8>,
    bundle: &[u8],
    web_offset: u32,
    web_len: u32,
) -> anyhow::Result<Vec<u8>> {
    if merged.len() > web_offset as usize {
        bail!(
            "the merged image ({} bytes) runs into the web partition at 0x{web_offset:X}",
            merged.len()
        );
    }
    if bundle.len() > web_len as usize {
        bail!(
            "the web app bundle ({} bytes) is larger than the web partition ({web_len} bytes)",
            bundle.len()
        );
    }
    merged.resize(web_offset as usize, 0xFF);
    merged.extend_from_slice(bundle);
    Ok(merged)
}

/// Offset and size of a partition in `partitions.csv`.
pub fn partition(repo: &Path, name: &str) -> anyhow::Result<(u32, u32)> {
    let file = repo.join(DIR).join(PARTITIONS);
    let csv = fs::read_to_string(&file).with_context(|| format!("{}", file.display()))?;
    let row = csv
        .lines()
        .map(|l| l.split('#').next().unwrap_or_default())
        .map(|l| l.split(',').map(str::trim).collect::<Vec<_>>())
        .find(|cols| cols.first() == Some(&name))
        .with_context(|| format!("no `{name}` partition in {}", file.display()))?;
    let num = |i: usize| -> anyhow::Result<u32> {
        let v = row.get(i).context("short partition row")?;
        let hex = v.strip_prefix("0x").or_else(|| v.strip_prefix("0X"));
        Ok(match hex {
            Some(h) => u32::from_str_radix(h, 16)?,
            None => v.parse()?,
        })
    };
    Ok((num(3)?, num(4)?))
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
pub fn flash(repo: &Path, board: &Board) -> anyhow::Result<()> {
    let elf = build(repo, board)?;
    Cmd::new("espflash", repo)
        .args(["flash", "--chip", board.chip.name])
        .args(["--partition-table-offset", TABLE_OFFSET])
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
/// files into the built site as they are, so nothing rewrites them.
///
/// The web app is built once for all boards. `prebuilt` joins what the
/// release's parallel jobs built instead: the bundle file from `web-bundle`
/// and a folder of `image --no-web` files named as in the release.
pub fn dist(repo: &Path, out: &Path, prebuilt: Option<(&Path, &Path)>) -> anyhow::Result<()> {
    fs::create_dir_all(out).with_context(|| format!("{}", out.display()))?;
    match prebuilt {
        None => {
            let bundle = crate::web::bundle(repo)?;
            for b in BOARDS {
                image(repo, b, &out.join(image_name(b)), Some(&bundle))?;
            }
        }
        Some((bundle, images)) => {
            let bundle = fs::read(bundle).with_context(|| format!("{}", bundle.display()))?;
            for b in BOARDS {
                let app = images.join(image_name(b));
                if !app.exists() {
                    bail!(
                        "no image for board {} in {}: does the release build every board?",
                        b.name,
                        images.display()
                    );
                }
                add_web(repo, &app, &out.join(image_name(b)), &bundle)?;
            }
        }
    }
    // Set in GitHub Actions; a local dist has no release page to link.
    let repo_name = env::var("GITHUB_REPOSITORY").unwrap_or_default();
    let server = env::var("GITHUB_SERVER_URL").unwrap_or_else(|_| "https://github.com".into());
    let json = index_json(&repo_name, &server, &version(repo), BOARDS);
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
                json_str(b.chip.name),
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

/// Installs the Xtensa Rust toolchain and linker with espup. The ESP32-C3
/// needs nothing more: the `esp` toolchain builds RISC-V too (`build-std`)
/// and rust-lld links it.
pub fn setup(repo: &Path) -> anyhow::Result<()> {
    Cmd::new("espup", repo)
        .args([
            "install",
            "--targets",
            ESP32S3.name,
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
        feature: "board-supermini",
        chip: &ESP32S3,
    };

    #[test]
    fn finds_the_partition_table_only_where_the_bootloader_reads_it() {
        let mut image = vec![0xFF; 0x10000];
        // Where espflash put it when not told: the bootloader never looks there.
        image[0xC000..0xC002].copy_from_slice(&TABLE_MAGIC);
        assert!(check_table(&image).is_err());
        image[0x8000..0x8002].copy_from_slice(&TABLE_MAGIC);
        assert!(check_table(&image).is_ok());
        assert!(check_table(&image[..0x8001]).is_err());
    }

    #[test]
    fn table_offset_matches_the_firmware() {
        let offset = u32::from_str_radix(TABLE_OFFSET.trim_start_matches("0x"), 16);
        assert_eq!(offset.ok(), Some(onboard_web::update::TABLE_OFFSET));
    }

    #[test]
    fn board_names_are_unique_and_match_the_firmware() {
        let board_rs = include_str!("../../firmware/esp32/src/board.rs");
        let cargo = include_str!("../../firmware/esp32/Cargo.toml");
        for (i, b) in BOARDS.iter().enumerate() {
            assert!(
                BOARDS.iter().skip(i + 1).all(|o| o.name != b.name),
                "{} twice",
                b.name
            );
            // The pin table the firmware and the web app share.
            let pins =
                board_pins::board(b.name).unwrap_or_else(|| panic!("{} has no pins", b.name));
            assert_eq!(pins.chip.replace('-', "").to_lowercase(), b.chip.name);
            let table = b.name.replace('-', "_").to_uppercase();
            assert!(
                board_rs.contains(&format!(
                    "#[cfg(feature = \"{}\")]\npub use board_pins::{table} as PINS;",
                    b.feature
                )),
                "{} uses {table}",
                b.feature
            );
            assert!(
                board_rs.contains(&format!("feature = \"{}\"", b.feature)),
                "{}",
                b.feature
            );
            assert!(
                cargo.contains(&format!("{} = [\"{}\"]", b.feature, b.chip.name)),
                "{} picks {}",
                b.feature,
                b.chip.name
            );
        }
        assert_eq!(board_pins::BOARDS.len(), BOARDS.len());
    }

    #[test]
    fn release_builds_every_board() {
        // release.yml builds each board in its own job from a fixed list;
        // `dist` refuses a missing image, but catch it before a release.
        let release = include_str!("../../.github/workflows/release.yml");
        let line = release
            .lines()
            .find(|l| l.trim_start().starts_with("board: ["))
            .expect("release.yml has a board matrix");
        let listed: Vec<&str> = line
            .split_once('[')
            .and_then(|(_, rest)| rest.split_once(']'))
            .map(|(list, _)| list.split(',').map(str::trim).collect())
            .unwrap_or_default();
        let boards: Vec<&str> = BOARDS.iter().map(|b| b.name).collect();
        assert_eq!(listed, boards, "release.yml's board matrix");
    }

    #[test]
    fn web_app_goes_at_the_web_partition() {
        let merged = with_web(vec![1, 2], &[7, 8], 4, 3).unwrap();
        assert_eq!(merged, [1, 2, 0xFF, 0xFF, 7, 8]);
        // An app that reaches into the web partition, a bundle that doesn't fit.
        assert!(with_web(vec![1; 5], &[7], 4, 3).is_err());
        assert!(with_web(vec![1], &[7; 4], 4, 3).is_err());
    }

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
    fn version_is_the_tag_then_what_git_says() {
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(pick_version(some("v0.2.0"), some("abc1234\n")), "v0.2.0");
        assert_eq!(
            pick_version(some(""), some("v0.1.0-3-gabc1234\n")),
            "v0.1.0-3-gabc1234"
        );
        // Never a number no release has.
        assert_eq!(pick_version(None, None), "dev");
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
