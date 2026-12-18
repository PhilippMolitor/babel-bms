//! `commit-msg` and `commits`: the commit convention (AGENTS.md, Commits).
//!
//! `commit-msg <file>` checks one message as git hands it to the `commit-msg` hook; `commits
//! <range>` checks every non-merge commit in a range, for CI on pull requests. Both use [`check`]:
//!
//! - subject: capital first letter, imperative first word, no type prefix (`feat:`, `fix(ui):`),
//!   no trailing period, at most [`MAX_SUBJECT`] characters; a backlog id goes in parentheses at
//!   the end (`Add JK 32S frame layout (BMS-2)`);
//! - a blank line, then a body that says why;
//! - no agent attribution anywhere.
//!
//! Git's own messages pass untouched: merges, reverts, and `fixup!`/`squash!`/`amend!` commits
//! that an autosquash rebase folds away.

use std::path::Path;

use anyhow::Context as _;

use crate::{cmd::Cmd, gates::report};

/// Longest subject: where GitHub cuts it off with an ellipsis. Two subjects in early history are
/// longer; ranges checked in CI only cover new commits.
const MAX_SUBJECT: usize = 72;

/// Prefixes git writes itself; such messages are not ours to judge.
const GIT_PREFIXES: [&str; 5] = ["Merge ", "Revert \"", "fixup! ", "squash! ", "amend! "];

/// Lowercased fragments that mark agent attribution.
const ATTRIBUTION: [&str; 6] = [
    "generated with claude",
    "generated with [claude",
    "noreply@anthropic.com",
    "co-authored-by: claude",
    "co-authored-by: copilot",
    "\u{1f916}",
];

/// First words ending in `ed` that are imperative all the same.
const IMPERATIVE_ED: [&str; 9] = [
    "Embed", "Exceed", "Feed", "Need", "Proceed", "Seed", "Shed", "Speed", "Succeed",
];

/// Third-person forms of verbs a subject starts with, written instead of the imperative.
const THIRD_PERSON: [&str; 22] = [
    "Adds",
    "Allows",
    "Bumps",
    "Changes",
    "Cleans",
    "Creates",
    "Deletes",
    "Drops",
    "Enables",
    "Fixes",
    "Implements",
    "Improves",
    "Makes",
    "Moves",
    "Refactors",
    "Removes",
    "Renames",
    "Replaces",
    "Shows",
    "Supports",
    "Updates",
    "Uses",
];

/// Checks the message git left in `file` for the `commit-msg` hook.
pub fn message_file(file: &Path) -> anyhow::Result<()> {
    let raw = std::fs::read_to_string(file)
        .with_context(|| format!("cannot read the commit message in {}", file.display()))?;
    report("commit message", &check(&raw))
}

/// Checks every non-merge commit in `range` (`origin/main..HEAD`).
pub fn range(repo: &Path, range: &str) -> anyhow::Result<()> {
    // NUL after each message: bodies contain newlines, never NUL.
    let log = Cmd::new("git", repo)
        .args(["log", "--no-merges", "--format=%h%n%B%x00", range])
        .read()?;
    let findings: Vec<String> = log
        .split('\0')
        .filter_map(|entry| {
            let entry = entry.trim_start_matches('\n');
            let (hash, message) = entry.split_once('\n')?;
            let problems = check(message);
            (!problems.is_empty()).then(|| format!("{hash}: {}", problems.join("; ")))
        })
        .collect();
    report("commits", &findings)
}

/// Every way `raw` breaks the convention; empty when it follows it.
pub fn check(raw: &str) -> Vec<String> {
    let lines = message_lines(raw);
    let mut findings = Vec::new();
    let Some(subject) = lines.first().map(|s| s.trim_end()) else {
        return vec!["the message is empty".into()];
    };
    if GIT_PREFIXES.iter().any(|p| subject.starts_with(p)) {
        return findings;
    }
    findings.extend(subject_problems(subject));
    match lines.get(1) {
        None => findings.push("add a body that says why, after a blank line".into()),
        Some(second) if !second.trim().is_empty() => {
            findings.push("leave the second line blank, between subject and body".into());
        }
        Some(_) => {
            if lines.iter().skip(2).all(|l| l.trim().is_empty()) {
                findings.push("add a body that says why, after a blank line".into());
            }
        }
    }
    for line in &lines {
        let lower = line.to_lowercase();
        if ATTRIBUTION.iter().any(|a| lower.contains(a)) {
            findings.push(format!(
                "remove the agent attribution `{}` (AGENTS.md, Commits)",
                line.trim()
            ));
        }
    }
    findings
}

fn subject_problems(subject: &str) -> Vec<String> {
    let mut findings = Vec::new();
    let length = subject.chars().count();
    if length > MAX_SUBJECT {
        findings.push(format!(
            "shorten the subject to {MAX_SUBJECT} characters (it has {length})"
        ));
    }
    if subject.ends_with('.') {
        findings.push("drop the period at the end of the subject".into());
    }
    if let Some(prefix) = type_prefix(subject) {
        findings.push(format!(
            "drop the type prefix `{prefix}`: write the change in plain English"
        ));
        return findings;
    }
    let first = subject.split_whitespace().next().unwrap_or_default();
    if !first.chars().next().is_some_and(char::is_uppercase) {
        findings.push("start the subject with a capital letter".into());
    }
    if !is_imperative(first) {
        findings.push(format!(
            "start with the imperative (`Add`, `Fix`), not `{first}`"
        ));
    }
    findings
}

/// The `type:` or `type(scope)!:` prefix of a conventional commit, if `subject` has one.
fn type_prefix(subject: &str) -> Option<&str> {
    let colon = subject.find(':')?;
    let prefix = subject.get(..=colon)?;
    let head = prefix.trim_end_matches(':').trim_end_matches('!');
    let kind = head.split_once('(').map_or(
        head,
        |(kind, scope)| {
            if scope.ends_with(')') { kind } else { "" }
        },
    );
    let looks_like_type =
        !kind.is_empty() && kind.len() <= 12 && kind.bytes().all(|b| b.is_ascii_lowercase());
    looks_like_type.then_some(prefix)
}

/// Whether `word` reads as an imperative verb. A heuristic: it refuses the usual slips
/// (`Added`, `Adding`, `Adds`) and lets every real imperative through.
fn is_imperative(word: &str) -> bool {
    let word = word.trim_end_matches([',', ':']);
    let lower = word.to_lowercase();
    if lower.ends_with("ing") && lower.len() > 4 && !matches!(lower.as_str(), "bring" | "string") {
        return false;
    }
    if lower.ends_with("ed") && !IMPERATIVE_ED.contains(&word) {
        return false;
    }
    !THIRD_PERSON.contains(&word)
}

/// The message as git will store it: comment lines and everything below the scissors line of
/// `git commit -v` removed, trailing blank lines dropped.
fn message_lines(raw: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = raw
        .lines()
        .take_while(|l| !l.starts_with("# ------------------------ >8 ------------------------"))
        .filter(|l| !l.starts_with('#'))
        .collect();
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = "\n\nThe VESC needs the cell voltages to limit current.\n";

    fn ok(subject: &str) -> bool {
        check(&format!("{subject}{BODY}")).is_empty()
    }

    #[test]
    fn good_messages_pass() {
        for subject in [
            "Add VESC BMS telemetry",
            "Add JK 32S frame layout (BMS-2)",
            "Add CAN: settings over the setup console",
            "Embed the firmware version",
            "Speed up the gate",
            "Bring back the LED blink",
        ] {
            assert!(
                ok(subject),
                "{subject}: {:?}",
                check(&format!("{subject}{BODY}"))
            );
        }
    }

    #[test]
    fn type_prefixes_are_refused() {
        for subject in [
            "feat: add clock",
            "fix(ui): crash",
            "chore!: drop x",
            "docs: typo",
        ] {
            let findings = check(&format!("{subject}{BODY}"));
            assert!(
                findings.iter().any(|f| f.contains("type prefix")),
                "{subject}: {findings:?}"
            );
        }
    }

    #[test]
    fn non_imperative_subjects_are_refused() {
        for subject in [
            "Added clock",
            "Adding clock",
            "Adds clock",
            "Fixed crash",
            "Updates docs",
        ] {
            assert!(!ok(subject), "{subject}");
        }
    }

    #[test]
    fn subject_shape_is_checked() {
        assert!(!ok("add clock"), "lowercase");
        assert!(!ok("Add clock."), "period");
        assert!(!ok(&format!("Add {}", "x".repeat(MAX_SUBJECT))), "too long");
        assert!(
            ok(&format!("Add {}", "x".repeat(MAX_SUBJECT - 4))),
            "exactly the limit"
        );
    }

    #[test]
    fn a_body_after_a_blank_line_is_required() {
        assert_ne!(check("Add clock"), Vec::<String>::new());
        assert_ne!(check("Add clock\n\n\n"), Vec::<String>::new());
        assert_ne!(check("Add clock\nWhy it matters"), Vec::<String>::new());
        assert_eq!(check(""), ["the message is empty"]);
    }

    #[test]
    fn agent_attribution_is_refused() {
        for trailer in [
            "Co-Authored-By: Claude Opus <noreply@anthropic.com>",
            "\u{1f916} Generated with [Claude Code](https://claude.com/claude-code)",
            "co-authored-by: Copilot <x@y>",
        ] {
            let findings = check(&format!("Add clock{BODY}\n{trailer}\n"));
            assert!(
                findings.iter().any(|f| f.contains("agent attribution")),
                "{trailer}: {findings:?}"
            );
        }
        let human = check(&format!(
            "Add clock{BODY}\nCo-authored-by: Ada <ada@x.org>\n"
        ));
        assert_eq!(human, Vec::<String>::new(), "a human co-author is fine");
    }

    #[test]
    fn git_comments_and_scissors_are_ignored() {
        let raw = "# Please enter the commit message\n\nAdd clock\n\n# comment\nWhy.\n\
                   # ------------------------ >8 ------------------------\nfeat: diff below\n";
        assert!(check(raw).is_empty(), "{:?}", check(raw));
    }

    #[test]
    fn git_written_messages_pass() {
        for raw in [
            "Merge branch 'world-clock'",
            "Revert \"Add clock\"\n\nThis reverts commit abc.",
            "fixup! Add clock",
            "squash! Add clock",
        ] {
            assert!(check(raw).is_empty(), "{raw}");
        }
    }
}
