//! `cargo xtask <command>`: the single entry point for every gate and
//! firmware build (AGENTS.md, Commands).

mod cmd;
mod commits;
mod firmware;
mod gates;
mod web;

use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context as _, bail};

const USAGE: &str = "usage: cargo xtask <command>

gates:
  fix                      rustfmt and TOML format, in place
  check                    fast gate (pre-commit): fmt, TOML, typos, actionlint, zizmor, markers, clippy
  ci                       check + tests, no_std build, cargo-deny, cargo-shear, firmware build
  advisories               security advisories for every lock file (weekly in CI)
  commit-msg <file>        check one commit message (commit-msg hook)
  commits <range>          check every commit in a range (CI on pull requests)

firmware (ESP32-S3):
  setup                    install the Xtensa Rust toolchain (espup)
  build [--board B]        release build of the firmware ELF (default: the first board)
  flash [--board B]        build and flash over USB (espflash)
  image [--board B] [--out F] [--no-web]
                           merged image for offset 0, as the web app flashes it
                           (--no-web: stop after the app, for `dist --images`)
  web-bundle [--out F]     the web app packed for the board's `web` partition
  dist [--out DIR] [--bundle F --images DIR]
                           every board's image + index.json, for a release;
                           --bundle/--images join prebuilt parts (release.yml)
  boards                   list the boards";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn repo() -> PathBuf {
    let xtask = Path::new(env!("CARGO_MANIFEST_DIR"));
    xtask.parent().unwrap_or(xtask).to_path_buf()
}

/// The value after `flag` in `args`, if given.
fn flag<'a>(args: &'a [String], flag: &str) -> anyhow::Result<Option<&'a str>> {
    match args.iter().position(|a| a == flag) {
        None => Ok(None),
        Some(i) => args
            .get(i + 1)
            .map(|v| Some(v.as_str()))
            .with_context(|| format!("{flag} needs a value")),
    }
}

fn run(args: &[String]) -> anyhow::Result<()> {
    let repo = repo();
    let rest = args.get(1..).unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("fix") => gates::fix(&repo),
        Some("check") => gates::check(&repo),
        Some("ci") => gates::ci(&repo),
        Some("advisories") => gates::advisories(&repo),
        Some("commit-msg") => {
            let file = rest.first().context("commit-msg needs the message file")?;
            commits::message_file(Path::new(file))
        }
        Some("commits") => {
            let range = rest
                .first()
                .context("commits needs a range like origin/main..HEAD")?;
            commits::range(&repo, range)
        }
        Some("setup") => firmware::setup(&repo),
        Some("build") => {
            let board = firmware::find_board(flag(rest, "--board")?)?;
            let elf = firmware::build(&repo, board)?;
            eprintln!("built {}", elf.display());
            Ok(())
        }
        Some("flash") => firmware::flash(&repo, firmware::find_board(flag(rest, "--board")?)?),
        Some("image") => {
            let board = firmware::find_board(flag(rest, "--board")?)?;
            let out = flag(rest, "--out")?.map_or_else(
                || {
                    firmware::elf(&repo, board)
                        .with_file_name(format!("babel-bms-{}.bin", board.name))
                },
                PathBuf::from,
            );
            if rest.iter().any(|a| a == "--no-web") {
                firmware::image(&repo, board, &out, None)
            } else {
                let bundle = web::bundle(&repo)?;
                firmware::image(&repo, board, &out, Some(&bundle))
            }
        }
        Some("web-bundle") => {
            let out = flag(rest, "--out")?.map_or_else(
                || repo.join("target").join("web-onboard.bin"),
                PathBuf::from,
            );
            let bundle = web::bundle(&repo)?;
            std::fs::write(&out, &bundle).with_context(|| format!("{}", out.display()))?;
            eprintln!("{}: {} bytes", out.display(), bundle.len());
            Ok(())
        }
        Some("dist") => {
            let out = flag(rest, "--out")?.map_or_else(|| repo.join("dist"), PathBuf::from);
            let prebuilt = match (flag(rest, "--bundle")?, flag(rest, "--images")?) {
                (Some(b), Some(i)) => Some((Path::new(b), Path::new(i))),
                (None, None) => None,
                _ => bail!("dist takes --bundle and --images together"),
            };
            firmware::dist(&repo, &out, prebuilt)
        }
        Some("boards") => {
            for b in firmware::BOARDS {
                println!("{:22} {}", b.name, b.description);
            }
            Ok(())
        }
        _ => bail!("{USAGE}"),
    }
}
