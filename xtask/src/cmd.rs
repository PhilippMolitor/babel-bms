//! The only way xtask spawns processes: every command is echoed and its exit code checked.
#![allow(clippy::disallowed_methods)] // this module is the wrapper clippy.toml points to

use std::{
    ffi::OsStr,
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{Context as _, bail};

/// A command that is printed before it runs and fails loudly on a non-zero exit.
pub struct Cmd {
    inner: Command,
    display: String,
}

impl Cmd {
    /// Starts building a command for `program`, run in `dir`.
    pub fn new(program: &str, dir: &Path) -> Self {
        let mut inner = Command::new(program);
        inner.current_dir(dir).stdin(Stdio::null());
        Self {
            inner,
            display: program.to_owned(),
        }
    }

    /// Appends arguments.
    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        for arg in args {
            let arg = arg.as_ref();
            self.display.push(' ');
            self.display.push_str(&arg.to_string_lossy());
            self.inner.arg(arg);
        }
        self
    }

    /// Sets an environment variable for the process.
    #[must_use]
    pub fn env(mut self, key: &str, value: impl AsRef<OsStr>) -> Self {
        self.inner.env(key, value);
        self
    }

    /// Removes an inherited environment variable from the process.
    #[must_use]
    pub fn env_remove(mut self, key: &str) -> Self {
        self.inner.env_remove(key);
        self
    }

    /// Hands the terminal's stdin to the process (`espflash` asks which port to use).
    #[must_use]
    pub fn stdin_inherit(mut self) -> Self {
        self.inner.stdin(Stdio::inherit());
        self
    }

    /// Runs with inherited stdout and stderr; fails on a non-zero exit.
    pub fn run(mut self) -> anyhow::Result<()> {
        eprintln!("$ {}", self.display);
        let status = self
            .inner
            .status()
            .with_context(|| format!("failed to start `{}` (run `mise install`?)", self.display))?;
        if !status.success() {
            bail!("`{}` failed with {status}", self.display);
        }
        Ok(())
    }

    /// Runs quietly and returns stdout as UTF-8. Fails on a non-zero exit, including stderr.
    pub fn read(mut self) -> anyhow::Result<String> {
        let out = self
            .inner
            .output()
            .with_context(|| format!("failed to start `{}`", self.display))?;
        if !out.status.success() {
            bail!(
                "`{}` failed with {}:\n{}",
                self.display,
                out.status,
                String::from_utf8_lossy(&out.stderr)
            );
        }
        String::from_utf8(out.stdout)
            .with_context(|| format!("`{}` printed non-UTF-8", self.display))
    }
}

/// Whether we run on CI (`CI` set and not empty).
pub fn on_ci() -> bool {
    std::env::var_os("CI").is_some_and(|v| !v.is_empty())
}
