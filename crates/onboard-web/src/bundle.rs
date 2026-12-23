//! The web app's files as one blob in the `web` flash partition.
//!
//! Layout (little endian):
//!
//! | Bytes | Field |
//! |---|---|
//! | 0..4 | magic `BBWB` |
//! | 4..6 | format version (1) |
//! | 6..8 | number of files |
//! | 8..12 | length of the whole bundle, header included |
//! | 12..16 | CRC-32 of bytes 16..length |
//! | 16.. | one [`ENTRY_LEN`]-byte entry per file |
//! | .. | file contents |
//!
//! An entry holds the path (without a leading `/`, NUL padded), where the
//! contents start (from the start of the bundle), their length and flags.
//! Files are usually stored gzip compressed and sent with
//! `Content-Encoding: gzip`, so the browser unpacks them.
//!
//! Erased flash (`0xFF`) or a bundle whose CRC doesn't match reads as "no
//! web app": the firmware then serves a small built-in update page.

use checked_bytes::ReadBytes;

use crate::crc32::Crc32;

pub const MAGIC: [u8; 4] = *b"BBWB";
pub const VERSION: u16 = 1;
pub const HEADER_LEN: usize = 16;
pub const PATH_LEN: usize = 64;
pub const ENTRY_LEN: usize = PATH_LEN + 12;
/// More files than a Trunk build makes; bounds the work of a lookup.
pub const MAX_FILES: u16 = 64;

/// Flag: the contents are gzip compressed.
pub const GZIP: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Header {
    pub count: u16,
    /// Length of the whole bundle, header included.
    pub len: u32,
    pub crc: u32,
}

impl Header {
    /// The header, if `b` starts like a bundle of a known version.
    pub fn parse(b: &[u8]) -> Option<Self> {
        let b = b.get(..HEADER_LEN)?;
        if b.get(..4)? != MAGIC || b.le16_at(4)? != VERSION {
            return None;
        }
        let h = Self {
            count: b.le16_at(6)?,
            len: b.le32_at(8)?,
            crc: b.le32_at(12)?,
        };
        let table_end = HEADER_LEN + usize::from(h.count) * ENTRY_LEN;
        (h.count <= MAX_FILES && h.len as usize >= table_end).then_some(h)
    }

    /// Where entry `i` starts.
    pub fn entry_offset(&self, i: u16) -> Option<u32> {
        (i < self.count).then(|| (HEADER_LEN + usize::from(i) * ENTRY_LEN) as u32)
    }

    /// Whether `data` (bytes 16..len of the bundle, fed in order) matches.
    pub fn checker(&self) -> Checker {
        Checker {
            crc: Crc32::new(),
            want: self.crc,
            left: self.len.saturating_sub(HEADER_LEN as u32),
        }
    }
}

/// Checks a bundle's CRC as its bytes after the header go by.
#[derive(Debug, Clone, Copy)]
pub struct Checker {
    crc: Crc32,
    want: u32,
    left: u32,
}

impl Checker {
    /// Feeds the next bytes; anything past the bundle's end is ignored.
    pub fn update(&mut self, data: &[u8]) {
        let n = data.len().min(self.left as usize);
        if let Some(d) = data.get(..n) {
            self.crc.update(d);
        }
        self.left = self.left.saturating_sub(n as u32);
    }

    /// Bytes still expected.
    pub fn remaining(&self) -> u32 {
        self.left
    }

    pub fn ok(&self) -> bool {
        self.left == 0 && self.crc.finish() == self.want
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    path: [u8; PATH_LEN],
    pub offset: u32,
    pub len: u32,
    pub flags: u32,
}

impl Entry {
    /// An entry whose contents lie inside a bundle of `bundle_len` bytes.
    pub fn parse(b: &[u8], bundle_len: u32) -> Option<Self> {
        let b = b.get(..ENTRY_LEN)?;
        let e = Self {
            path: b.array_at(0)?,
            offset: b.le32_at(PATH_LEN)?,
            len: b.le32_at(PATH_LEN + 4)?,
            flags: b.le32_at(PATH_LEN + 8)?,
        };
        let end = e.offset.checked_add(e.len)?;
        (end <= bundle_len && core::str::from_utf8(e.path_bytes()).is_ok()).then_some(e)
    }

    fn path_bytes(&self) -> &[u8] {
        let n = self.path.iter().position(|&b| b == 0).unwrap_or(PATH_LEN);
        self.path.get(..n).unwrap_or_default()
    }

    pub fn path(&self) -> &str {
        core::str::from_utf8(self.path_bytes()).unwrap_or_default()
    }

    pub fn gzip(&self) -> bool {
        self.flags & GZIP != 0
    }

    /// Whether this entry serves the request path `p` (`/` is `index.html`).
    pub fn serves(&self, p: &str) -> bool {
        let p = p.trim_start_matches('/');
        let p = if p.is_empty() { "index.html" } else { p };
        self.path() == p
    }
}

/// The `Content-Type` for a file name.
pub fn mime(path: &str) -> &'static str {
    let ext = path.rsplit_once('.').map(|(_, e)| e).unwrap_or_default();
    match ext {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript",
        "wasm" => "application/wasm",
        "css" => "text/css",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// A file to put in a bundle.
#[cfg(any(feature = "std", test))]
#[derive(Debug, Clone)]
pub struct File {
    /// Path relative to the site root, `/` separated.
    pub path: String,
    pub data: Vec<u8>,
    /// `data` is gzip compressed.
    pub gzip: bool,
}

/// Builds a bundle.
#[cfg(any(feature = "std", test))]
pub fn pack(files: &[File]) -> Result<Vec<u8>, String> {
    let count = u16::try_from(files.len())
        .ok()
        .filter(|&n| n <= MAX_FILES)
        .ok_or_else(|| format!("{} files; a bundle holds at most {MAX_FILES}", files.len()))?;
    // The file table, then the files: everything the CRC covers.
    let table_end = HEADER_LEN + files.len() * ENTRY_LEN;
    let mut table = Vec::with_capacity(files.len() * ENTRY_LEN);
    let mut contents = Vec::new();
    for f in files {
        let path = f.path.trim_start_matches('/').as_bytes();
        if path.is_empty() || path.len() > PATH_LEN || path.contains(&0) {
            return Err(format!("{}: paths are 1 to {PATH_LEN} bytes", f.path));
        }
        let offset = u32::try_from(table_end + contents.len()).map_err(|e| e.to_string())?;
        let len = u32::try_from(f.data.len()).map_err(|e| e.to_string())?;
        let flags = if f.gzip { GZIP } else { 0 };
        table.extend_from_slice(path);
        table.resize(table.len() + PATH_LEN - path.len(), 0);
        table.extend_from_slice(&offset.to_le_bytes());
        table.extend_from_slice(&len.to_le_bytes());
        table.extend_from_slice(&flags.to_le_bytes());
        contents.extend_from_slice(&f.data);
    }
    let mut body = table;
    body.append(&mut contents);
    let len = u32::try_from(HEADER_LEN + body.len()).map_err(|e| e.to_string())?;

    let mut out = Vec::with_capacity(HEADER_LEN + body.len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&Crc32::of(&body).to_le_bytes());
    out.append(&mut body);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        pack(&[
            File {
                path: "index.html".into(),
                data: b"<html></html>".to_vec(),
                gzip: false,
            },
            File {
                path: "/app-0123456789abcdef_bg.wasm".into(),
                data: vec![1, 2, 3],
                gzip: true,
            },
        ])
        .unwrap()
    }

    fn find<'a>(b: &'a [u8], path: &str) -> Option<&'a [u8]> {
        let h = Header::parse(b)?;
        (0..h.count).find_map(|i| {
            let at = h.entry_offset(i)? as usize;
            let e = Entry::parse(&b[at..], h.len)?;
            e.serves(path)
                .then(|| &b[e.offset as usize..(e.offset + e.len) as usize])
        })
    }

    #[test]
    fn finds_files_and_serves_the_index_for_the_root() {
        let b = sample();
        assert_eq!(find(&b, "/"), Some(&b"<html></html>"[..]));
        assert_eq!(find(&b, "/index.html"), Some(&b"<html></html>"[..]));
        assert_eq!(
            find(&b, "/app-0123456789abcdef_bg.wasm"),
            Some(&[1, 2, 3][..])
        );
        assert_eq!(find(&b, "/missing.js"), None);
    }

    #[test]
    fn checks_the_crc() {
        let mut b = sample();
        let h = Header::parse(&b).unwrap();
        let mut c = h.checker();
        c.update(&b[HEADER_LEN..]);
        // Bytes after the bundle (the rest of the partition) don't count.
        c.update(&[0xFF; 100]);
        assert!(c.ok());

        let last = b.len() - 1;
        b[last] ^= 1;
        let mut c = h.checker();
        c.update(&b[HEADER_LEN..]);
        assert!(!c.ok());
    }

    #[test]
    fn a_truncated_bundle_is_not_ok() {
        let b = sample();
        let h = Header::parse(&b).unwrap();
        let mut c = h.checker();
        c.update(&b[HEADER_LEN..b.len() - 1]);
        assert!(!c.ok());
    }

    #[test]
    fn erased_flash_is_no_bundle() {
        assert_eq!(Header::parse(&[0xFF; 64]), None);
        assert_eq!(Header::parse(&[0; 64]), None);
        assert_eq!(Header::parse(b"BBWB"), None);
    }

    #[test]
    fn rejects_entries_outside_the_bundle() {
        let b = sample();
        let h = Header::parse(&b).unwrap();
        let at = h.entry_offset(0).unwrap() as usize;
        assert!(Entry::parse(&b[at..], h.len).is_some());
        assert!(Entry::parse(&b[at..], 20).is_none());
        let mut bad = b[at..at + ENTRY_LEN].to_vec();
        bad[PATH_LEN..PATH_LEN + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Entry::parse(&bad, u32::MAX).is_none());
    }

    #[test]
    fn rejects_a_header_whose_table_does_not_fit() {
        let mut b = sample();
        b[6..8].copy_from_slice(&MAX_FILES.to_le_bytes());
        assert_eq!(Header::parse(&b), None);
        b[6..8].copy_from_slice(&(MAX_FILES + 1).to_le_bytes());
        b[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(Header::parse(&b), None);
    }

    #[test]
    fn refuses_long_paths() {
        let r = pack(&[File {
            path: "a".repeat(PATH_LEN + 1),
            data: vec![],
            gzip: false,
        }]);
        assert!(r.is_err());
    }

    #[test]
    fn knows_the_types_trunk_emits() {
        assert_eq!(mime("x_bg.wasm"), "application/wasm");
        assert_eq!(mime("x.js"), "text/javascript");
        assert_eq!(mime("index.html"), "text/html; charset=utf-8");
        assert_eq!(mime("noext"), "application/octet-stream");
    }

    #[test]
    fn garbage_never_panics() {
        let bundle = sample();
        checked_bytes::garbage::feed(&[&bundle], |input| {
            let Some(h) = Header::parse(input) else {
                return;
            };
            // What the board does with a header it accepted: check the
            // contents against it and look every file up.
            let mut checker = h.checker();
            checker.update(input.get(HEADER_LEN..).unwrap_or_default());
            let _ = (checker.remaining(), checker.ok());
            for i in 0..=h.count {
                let at = h.entry_offset(i).map_or(usize::MAX, |at| at as usize);
                let entry = input.get(at..).and_then(|b| Entry::parse(b, h.len));
                if let Some(e) = entry {
                    let _ = (e.path(), e.serves("/"), mime(e.path()));
                }
            }
        });
    }
}
