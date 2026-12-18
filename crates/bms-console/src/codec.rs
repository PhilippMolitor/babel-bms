//! Line encoding shared by commands and replies: words, `key=value`
//! pairs, percent-encoded values, BMS kinds and addresses.

use core::fmt::{self, Write};

use bms_ble::{Addr, BmsKind};
use heapless::{String, Vec};

use crate::Line;

pub(crate) fn encode_into<W: Write>(w: &mut W, value: &str) -> fmt::Result {
    for b in value.bytes() {
        if b.is_ascii_graphic() && b != b'%' && b != b'=' {
            w.write_char(b as char)?;
        } else {
            write!(w, "%{b:02X}")?;
        }
    }
    Ok(())
}

/// Decodes a percent-encoded value.
pub fn decode<const N: usize>(value: &str) -> Option<String<N>> {
    let mut out: Vec<u8, N> = Vec::new();
    let b = value.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let byte = if b[i] == b'%' {
            let hex = core::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            i += 3;
            u8::from_str_radix(hex, 16).ok()?
        } else {
            i += 1;
            b[i - 1]
        };
        out.push(byte).ok()?;
    }
    String::from_utf8(out).ok()
}

/// The `key=value` pairs of a line after its first word.
pub(crate) fn args(line: &str) -> impl Iterator<Item = (&str, &str)> {
    line.split_ascii_whitespace()
        .skip(1)
        .filter_map(|t| t.split_once('='))
}

pub(crate) fn arg<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    args(line).find(|(k, _)| *k == key).map(|(_, v)| v)
}

pub(crate) fn word(line: &str) -> &str {
    line.split_ascii_whitespace().next().unwrap_or("")
}

pub fn kind_str(k: BmsKind) -> &'static str {
    match k {
        BmsKind::Jbd => "jbd",
        BmsKind::Jk => "jk",
        BmsKind::Daly => "daly",
        BmsKind::Ant => "ant",
    }
}

pub fn parse_kind(s: &str) -> Option<BmsKind> {
    match s {
        "jbd" => Some(BmsKind::Jbd),
        "jk" => Some(BmsKind::Jk),
        "daly" => Some(BmsKind::Daly),
        "ant" => Some(BmsKind::Ant),
        _ => None,
    }
}

/// `A4:C1:37:12:34:56` (display order) for an on-air address.
#[derive(Debug)]
pub struct DisplayAddr(pub Addr);

impl fmt::Display for DisplayAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, b) in self.0.display().iter().enumerate() {
            if i > 0 {
                f.write_char(':')?;
            }
            write!(f, "{b:02X}")?;
        }
        Ok(())
    }
}

/// Parses `A4:C1:37:12:34:56` into an on-air address.
pub fn parse_addr(s: &str, random: bool) -> Option<Addr> {
    let mut bytes = [0u8; 6];
    let mut parts = s.split(':');
    for b in bytes.iter_mut().rev() {
        let p = parts.next()?;
        if p.len() != 2 {
            return None;
        }
        *b = u8::from_str_radix(p, 16).ok()?;
    }
    parts.next().is_none().then_some(Addr { bytes, random })
}

pub(crate) fn parse_bool(s: &str) -> Option<bool> {
    match s {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

pub(crate) fn line(f: impl FnOnce(&mut Line) -> fmt::Result) -> Line {
    let mut l = Line::new();
    // A line that doesn't fit is cut; MAX_LINE is sized for the longest one.
    let _ = f(&mut l);
    let _ = l.push('\n');
    l
}
