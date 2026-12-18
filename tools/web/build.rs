//! Build info for the page's footer and its link to the source.

use std::env;
use std::process::Command;

fn main() {
    for var in [
        "BABEL_BMS_VERSION",
        "GITHUB_SHA",
        "GITHUB_REPOSITORY",
        "GITHUB_SERVER_URL",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    // A new commit or tag changes what `git describe` says.
    if let Some(dir) = git(&["rev-parse", "--git-dir"]) {
        println!("cargo:rerun-if-changed={dir}/HEAD");
        println!("cargo:rerun-if-changed={dir}/refs/tags");
        println!("cargo:rerun-if-changed={dir}/packed-refs");
    }

    // The release tag in release builds, as the firmware reports it; else
    // the nearest tag and commits since (`v0.3.0-4-gabc1234`), else unknown.
    let version = env::var("BABEL_BMS_VERSION")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| git(&["describe", "--tags", "--always", "--dirty"]))
        .unwrap_or_else(|| "dev".into());
    // Actions checks out one commit without tags; GITHUB_SHA names it.
    let commit = env::var("GITHUB_SHA")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| git(&["rev-parse", "HEAD"]))
        .unwrap_or_default();
    // The commit's date, not the build's, so the same commit builds the same page.
    let date = git(&["log", "-1", "--format=%cs"]).unwrap_or_default();
    // Forks built in Actions link to themselves.
    let repo = match (env::var("GITHUB_SERVER_URL"), env::var("GITHUB_REPOSITORY")) {
        (Ok(server), Ok(repo)) if !server.is_empty() && !repo.is_empty() => {
            format!("{server}/{repo}")
        }
        _ => "https://github.com/PhilippMolitor/babel-bms".into(),
    };

    println!("cargo:rustc-env=BABEL_BMS_WEB_VERSION={version}");
    println!("cargo:rustc-env=BABEL_BMS_WEB_COMMIT={commit}");
    println!("cargo:rustc-env=BABEL_BMS_WEB_DATE={date}");
    println!("cargo:rustc-env=BABEL_BMS_REPO_URL={repo}");
}

/// One line of git's output, or `None` without git or a repository.
// The xtask-only `Cmd` wrapper isn't reachable from a build script, and a
// missing git must not fail the build, only leave the footer shorter.
#[allow(clippy::disallowed_methods)]
fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}
