//! The web app as the board serves it from its `web` partition.
//!
//! Built with Trunk like the Pages site, then every file gzip compressed and
//! packed into one bundle (`onboard_web::bundle`). Left out: the firmware
//! mirror and esptool-js, which only the USB install on the Pages site uses,
//! and the site's landing page and demo (the web app's `site` feature).

use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use flate2::{Compression, write::GzEncoder};
use onboard_web::bundle::{self, File};

use crate::{cmd::Cmd, firmware};

pub const DIR: &str = "tools/web";

/// Files of the Pages build the board doesn't serve (and Trunk's lock file).
fn left_out(path: &str) -> bool {
    path.starts_with("firmware/") || path == "esptool.js" || path.starts_with('.')
}

/// Builds the web app and packs it for the `web` partition.
pub fn bundle(repo: &Path) -> anyhow::Result<Vec<u8>> {
    let dist = repo.join("target").join("web-onboard");
    Cmd::new("trunk", &repo.join(DIR))
        .args(["build", "--release", "--locked", "--dist"])
        .args([dist.as_os_str()])
        .env(firmware::VERSION_VAR, firmware::version(repo))
        .run()?;
    let mut paths = Vec::new();
    walk(&dist, &mut paths)?;
    paths.sort();
    let mut files = Vec::new();
    for p in paths {
        let rel = p
            .strip_prefix(&dist)?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        if left_out(&rel) {
            continue;
        }
        let data = fs::read(&p).with_context(|| format!("{}", p.display()))?;
        let mut gz = GzEncoder::new(Vec::new(), Compression::best());
        gz.write_all(&data)?;
        files.push(File {
            path: rel,
            data: gz.finish()?,
            gzip: true,
        });
    }
    bundle::pack(&files).map_err(anyhow::Error::msg)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    for e in fs::read_dir(dir).with_context(|| format!("{}", dir.display()))? {
        let p = e?.path();
        if p.is_dir() {
            walk(&p, out)?;
        } else {
            out.push(p);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_out_what_only_the_usb_install_needs() {
        assert!(left_out("firmware/index.json"));
        assert!(left_out("esptool.js"));
        assert!(left_out(".trunk-lock"));
        assert!(!left_out("index.html"));
        assert!(!left_out("snippets/babel-bms-web-0123/src/platform.js"));
    }
}
