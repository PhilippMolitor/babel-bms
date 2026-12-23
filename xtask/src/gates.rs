//! The gates: `fix`, `check` (pre-commit) and `ci` (pre-push and CI).
//!
//! Three Cargo workspaces are checked: the host crates (root, with xtask),
//! the firmware (`firmware/esp32`, `esp` toolchain) and the web app
//! (`tools/web`, wasm32).

use std::{path::Path, time::Instant};

use anyhow::{Context as _, bail};

use crate::{cmd::Cmd, firmware, web::DIR as WEB};

/// TrouBLE with a fix of ours (its `PATCHED.md`).
const TROUBLE: &str = "firmware/esp32/vendor/trouble-host";

type Step = fn(&Path) -> anyhow::Result<()>;

/// rustfmt and TOML formatting, in place.
pub fn fix(repo: &Path) -> anyhow::Result<()> {
    run_steps(
        repo,
        &[
            ("rustfmt", |r| {
                Cmd::new("cargo", r).args(["fmt", "--all"]).run()?;
                Cmd::new("cargo", &r.join(WEB)).args(["fmt"]).run()?;
                firmware::fmt(r, false)
            }),
            ("toml", |r| Cmd::new("tombi", r).args(["format"]).run()),
        ],
    )
}

const CHECK: &[(&str, Step)] = &[
    ("rustfmt", |r| {
        Cmd::new("cargo", r)
            .args(["fmt", "--all", "--check"])
            .run()?;
        Cmd::new("cargo", &r.join(WEB))
            .args(["fmt", "--check"])
            .run()?;
        firmware::fmt(r, true)
    }),
    ("toml", |r| {
        Cmd::new("tombi", r).args(["format", "--check"]).run()?;
        Cmd::new("tombi", r).args(["lint"]).run()
    }),
    ("typos", |r| Cmd::new("typos", r).run()),
    ("actionlint", |r| Cmd::new("actionlint", r).run()),
    ("zizmor", |r| {
        // Offline: the same result with and without a GitHub token.
        Cmd::new("zizmor", r)
            .args(["--offline", "--quiet", ".github"])
            .run()
    }),
    ("markers", markers),
    ("clippy host", |r| {
        Cmd::new("cargo", r)
            .args(["clippy", "--workspace", "--all-targets", "--locked", "--"])
            .args(["-D", "warnings"])
            .run()
    }),
    ("clippy web", |r| {
        // As the board serves it, and as the public site does.
        for features in [&[][..], &["--features", "site"]] {
            Cmd::new("cargo", &r.join(WEB))
                .args(["clippy", "--locked"])
                .args(features)
                .args(["--", "-D", "warnings"])
                .run()?;
        }
        Ok(())
    }),
    ("clippy firmware", |r| {
        // Every board: each picks its own pins (firmware/esp32/src/board.rs).
        for b in firmware::BOARDS {
            firmware::cargo(r)?
                .args(["clippy", "--release", "--locked"])
                .args(firmware::board_args(b))
                .args(["--", "-D", "warnings"])
                .run()?;
        }
        Ok(())
    }),
];

const CI_EXTRA: &[(&str, Step)] = &[
    ("tests", |r| {
        Cmd::new("cargo", r)
            .args(["nextest", "run", "--workspace", "--locked"])
            .args([
                "--profile",
                if crate::cmd::on_ci() { "ci" } else { "default" },
            ])
            .run()
    }),
    ("web tests", |r| {
        // The web app builds for wasm32 by default; its tests run on the host.
        Cmd::new("cargo", &r.join(WEB))
            .args(["test", "--locked", "--all-features"])
            .args(["--target", &host_target(r)?])
            .run()
    }),
    ("trouble tests", |r| {
        // The vendored TrouBLE's own tests, the regression test of its
        // patch included. The firmware's cargo config would build them for
        // the chip; they run on the host.
        Cmd::new("cargo", &r.join(TROUBLE))
            .args(["test", "--locked", "--lib", "--target", &host_target(r)?])
            .run()
    }),
    ("doctests", |r| {
        Cmd::new("cargo", r)
            .args(["test", "--workspace", "--doc", "--locked"])
            .run()
    }),
    ("no_std", |r| {
        // The shared crates must build for a bare-metal target (and the
        // firmware's Xtensa one, which the firmware build covers).
        // Every workspace crate but xtask, so a new crate is covered without
        // being listed here.
        Cmd::new("cargo", r)
            .args(["build", "--locked", "--target", "thumbv7em-none-eabihf"])
            .args(["--workspace", "--exclude", "xtask"])
            .run()
    }),
    ("deny", |r| {
        Cmd::new("cargo", r)
            .args(["deny", "--locked", "check"])
            .run()?;
        Cmd::new("cargo", &r.join(WEB))
            .args(["deny", "--locked", "check"])
            .run()?;
        firmware::cargo(r)?
            .args(["deny", "--locked", "check"])
            .run()
    }),
    ("shear", |r| {
        Cmd::new("cargo", r).args(["shear"]).run()?;
        Cmd::new("cargo", &r.join(WEB)).args(["shear"]).run()?;
        Cmd::new("cargo", &r.join(firmware::DIR))
            .args(["shear"])
            .run()
    }),
    // One board links here; the others compile in clippy, and `dist`
    // (release) links them all.
    ("firmware", |r| {
        let board = firmware::find_board(None)?;
        firmware::build(r, board).map(|_| ())
    }),
];

/// The fast gate the pre-commit hook runs.
pub fn check(repo: &Path) -> anyhow::Result<()> {
    run_steps(repo, CHECK)
}

/// `check`, then tests, dependency policy and the firmware build: the
/// pre-push hook and CI.
pub fn ci(repo: &Path) -> anyhow::Result<()> {
    let steps: Vec<_> = CHECK.iter().chain(CI_EXTRA).copied().collect();
    run_steps(repo, &steps)
}

/// Checks every lock file against the advisory database: the weekly run
/// (`advisories.yml`), which needs no firmware toolchain.
pub fn advisories(repo: &Path) -> anyhow::Result<()> {
    for dir in [".", WEB, firmware::DIR] {
        // Inherits the host toolchain from rustup, in the firmware's folder
        // too: reading its lock file doesn't take the `esp` one.
        Cmd::new("cargo", &repo.join(dir))
            .args(["deny", "--locked", "check", "advisories"])
            .run()?;
    }
    Ok(())
}

/// The target triple of the host toolchain.
fn host_target(repo: &Path) -> anyhow::Result<String> {
    let info = Cmd::new("rustc", repo).args(["-vV"]).read()?;
    Ok(info
        .lines()
        .find_map(|l| l.strip_prefix("host: "))
        .context("rustc -vV names no host")?
        .to_owned())
}

/// No unfinished-work markers in tracked files: open work goes to
/// `docs/backlog.md` with an id (AGENTS.md).
fn markers(repo: &Path) -> anyhow::Result<()> {
    // Spelled in pieces so this file does not match itself.
    let words = [
        concat!("TO", "DO"),
        concat!("FIX", "ME"),
        concat!("X", "XX"),
    ];
    let files = Cmd::new("git", repo).args(["ls-files"]).read()?;
    let mut findings = Vec::new();
    // Vendored third-party code is kept byte for byte as upstream ships it.
    for file in files.lines().filter(|f| !f.contains("/vendor/")) {
        let Ok(text) = std::fs::read_to_string(repo.join(file)) else {
            continue; // binary or deleted
        };
        for (n, line) in text.lines().enumerate() {
            if words.iter().any(|w| line.contains(w)) {
                findings.push(format!("{file}:{}: {}", n + 1, line.trim()));
            }
        }
    }
    report("markers (use docs/backlog.md)", &findings)
}

/// Runs `steps` in order, stops at the first failure, and prints a timed summary.
fn run_steps(repo: &Path, steps: &[(&str, Step)]) -> anyhow::Result<()> {
    let started = Instant::now();
    let mut done = Vec::new();
    for (name, step) in steps {
        eprintln!("\n== {name}");
        let t = Instant::now();
        let result = step(repo);
        done.push((*name, result.is_ok(), t.elapsed()));
        if let Err(err) = result {
            summary(&done);
            return Err(err.context(format!("step `{name}` failed")));
        }
    }
    summary(&done);
    eprintln!(
        "all {} steps passed in {:.1?}",
        done.len(),
        started.elapsed()
    );
    Ok(())
}

fn summary(done: &[(&str, bool, std::time::Duration)]) {
    eprintln!("\n== summary");
    for (name, ok, took) in done {
        eprintln!(
            "{:>4}  {name:<18} {took:>8.1?}",
            if *ok { "ok" } else { "FAIL" }
        );
    }
}

/// Fails with every finding listed, or prints a one-line pass.
pub fn report(what: &str, findings: &[String]) -> anyhow::Result<()> {
    if findings.is_empty() {
        eprintln!("{what}: ok");
        return Ok(());
    }
    bail!("{what}:\n  {}", findings.join("\n  "))
}
