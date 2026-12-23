//! The MQTT 3.1.1 packets of a client that only publishes, at QoS 0.
//!
//! Source: the OASIS standard, *MQTT Version 3.1.1*, section 3 (CONNECT 3.1,
//! CONNACK 3.2, PUBLISH 3.3, PINGREQ 3.12, DISCONNECT 3.14).

use heapless::Vec;

use crate::settings::{MAX_PASS, MAX_USER, Settings};
use crate::{KEEP_ALIVE_SECS, MAX_TOPIC, OFFLINE};

pub const PINGREQ: [u8; 2] = [0xC0, 0];
pub const DISCONNECT: [u8; 2] = [0xE0, 0];

/// Fixed and variable header, the client ID, the will, and the login, each
/// text with two bytes for its length.
const MAX_CONNECT: usize =
    3 + 10 + (2 + 16) + (2 + MAX_TOPIC) + (2 + OFFLINE.len()) + (2 + MAX_USER) + (2 + MAX_PASS);
pub type Connect = Vec<u8, MAX_CONNECT>;

/// Everything of a PUBLISH but its payload.
pub type PublishHead = Vec<u8, { 5 + 2 + MAX_TOPIC }>;

/// Logs in as `client`. When the board goes silent, the broker publishes
/// [`OFFLINE`], retained, on `available`.
pub fn connect(s: &Settings, client: &str, available: &str) -> Option<Connect> {
    const CLEAN_SESSION: u8 = 1 << 1;
    const WILL: u8 = 1 << 2 | 1 << 5;
    const PASSWORD: u8 = 1 << 6;
    const USER: u8 = 1 << 7;

    // Without a user name a password isn't allowed (3.1.2.9).
    let user = Some(s.user.as_str()).filter(|u| !u.is_empty());
    let pass = user.and(Some(s.pass.as_str()).filter(|p| !p.is_empty()));
    let flags = CLEAN_SESSION | WILL | user.map_or(0, |_| USER) | pass.map_or(0, |_| PASSWORD);
    let texts = [Some(client), Some(available), Some(OFFLINE), user, pass];
    let len: usize = texts.iter().flatten().map(|t| 2 + t.len()).sum();

    let mut p = Connect::new();
    p.push(0x10).ok()?;
    put_length(&mut p, 10 + len)?;
    put_text(&mut p, "MQTT")?;
    p.extend_from_slice(&[4, flags]).ok()?;
    p.extend_from_slice(&KEEP_ALIVE_SECS.to_be_bytes()).ok()?;
    for text in texts.into_iter().flatten() {
        put_text(&mut p, text)?;
    }
    Some(p)
}

/// The start of a message of `len` bytes on `topic`; the payload follows as
/// it is. `retain`: the broker keeps it for those who subscribe later.
pub fn publish(topic: &str, retain: bool, len: usize) -> Option<PublishHead> {
    let mut p = PublishHead::new();
    p.push(0x30 | retain as u8).ok()?;
    put_length(&mut p, 2 + topic.len() + len)?;
    put_text(&mut p, topic)?;
    Some(p)
}

fn put_text<const N: usize>(p: &mut Vec<u8, N>, text: &str) -> Option<()> {
    let len = u16::try_from(text.len()).ok()?;
    p.extend_from_slice(&len.to_be_bytes()).ok()?;
    p.extend_from_slice(text.as_bytes()).ok()
}

/// The remaining length: seven bits a byte, the lowest first (2.2.3).
fn put_length<const N: usize>(p: &mut Vec<u8, N>, mut len: usize) -> Option<()> {
    if len >= 1 << 28 {
        return None;
    }
    loop {
        let low = (len & 0x7F) as u8;
        len >>= 7;
        p.push(if len > 0 { low | 0x80 } else { low }).ok()?;
        if len == 0 {
            return Some(());
        }
    }
}

/// What the broker sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Incoming {
    /// Logged in.
    Accepted,
    /// The user name or password is wrong, or this user may not log in.
    Denied,
    /// The broker refuses for another reason, by its return code.
    Refused(u8),
    /// Not MQTT: hang up.
    Broken,
}

/// Reads the broker's packets byte by byte. Only the answer to the login
/// says something; the rest (answers to pings) is skipped at any length.
#[derive(Debug, Clone, Default)]
pub struct Reader(Part);

#[derive(Debug, Clone, Copy, Default)]
enum Part {
    #[default]
    Kind,
    Length {
        kind: u8,
        len: u32,
        shift: u8,
    },
    Body {
        kind: u8,
        left: u32,
    },
}

const CONNACK: u8 = 0x20;

impl Reader {
    pub const fn new() -> Self {
        Self(Part::Kind)
    }

    pub fn push(&mut self, byte: u8) -> Option<Incoming> {
        match self.0 {
            Part::Kind => {
                self.0 = Part::Length {
                    kind: byte,
                    len: 0,
                    shift: 0,
                };
            }
            Part::Length { kind, len, shift } => {
                let len = len | u32::from(byte & 0x7F) << shift;
                self.0 = match (byte & 0x80 != 0, shift) {
                    (true, 21..) => return Some(Incoming::Broken),
                    (true, _) => Part::Length {
                        kind,
                        len,
                        shift: shift + 7,
                    },
                    (false, _) if kind == CONNACK && len != 2 => return Some(Incoming::Broken),
                    (false, _) if len == 0 => Part::Kind,
                    (false, _) => Part::Body { kind, left: len },
                };
            }
            Part::Body { kind, left } => {
                self.0 = match left {
                    0 | 1 => Part::Kind,
                    _ => Part::Body {
                        kind,
                        left: left - 1,
                    },
                };
                // The return code is the last byte.
                if kind == CONNACK && left == 1 {
                    return Some(match byte {
                        0 => Incoming::Accepted,
                        4 | 5 => Incoming::Denied,
                        code => Incoming::Refused(code),
                    });
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec as StdVec;

    use super::*;

    fn settings(user: &str, pass: &str) -> Settings {
        Settings {
            enabled: true,
            host: "broker".try_into().unwrap(),
            user: user.try_into().unwrap(),
            pass: pass.try_into().unwrap(),
            ..Settings::DEFAULT
        }
    }

    fn read(bytes: &[u8]) -> StdVec<Incoming> {
        let mut r = Reader::new();
        bytes.iter().filter_map(|&b| r.push(b)).collect()
    }

    #[test]
    fn logs_in_with_a_will() {
        let p = connect(&settings("", ""), "bb", "bb/a").unwrap();
        let expected = [
            &[0x10, 10 + 4 + 6 + 9][..],
            &[0, 4],
            b"MQTT",
            &[4, 0b0010_0110, 0, 30],
            &[0, 2],
            b"bb",
            &[0, 4],
            b"bb/a",
            &[0, 7],
            b"offline",
        ]
        .concat();
        assert_eq!(p, expected[..]);
    }

    #[test]
    fn logs_in_with_a_name_and_password() {
        let flags = |user, pass| connect(&settings(user, pass), "bb", "bb/a").unwrap()[9];
        assert_eq!(flags("me", "secret"), 0b1110_0110);
        assert_eq!(flags("me", ""), 0b1010_0110);
        // A password alone breaks the protocol.
        assert_eq!(flags("", "secret"), 0b0010_0110);
        let p = connect(&settings("me", "secret"), "bb", "bb/a").unwrap();
        assert!(p.ends_with(b"\0\x02me\0\x06secret"));
    }

    #[test]
    fn the_longest_login_fits() {
        let s = settings(&"u".repeat(MAX_USER), &"p".repeat(MAX_PASS));
        let p = connect(&s, &"c".repeat(16), &"t".repeat(MAX_TOPIC)).unwrap();
        assert_eq!(p.len(), MAX_CONNECT);
    }

    #[test]
    fn publishes_with_the_length_of_what_follows() {
        assert_eq!(publish("a/b", true, 2).unwrap(), *b"\x31\x07\0\x03a/b");
        // 2 + 3 + 316 = 321 = 65 + 2 * 128, the standard's own example.
        assert_eq!(
            publish("a/b", false, 316).unwrap(),
            *b"\x30\xC1\x02\0\x03a/b"
        );
        assert_eq!(publish(&"t".repeat(MAX_TOPIC + 5), false, 0), None);
        assert_eq!(publish("a/b", false, 1 << 28), None);
    }

    #[test]
    fn reads_the_answer_to_the_login() {
        assert_eq!(read(&[0x20, 2, 0, 0]), [Incoming::Accepted]);
        assert_eq!(read(&[0x20, 2, 0, 4]), [Incoming::Denied]);
        assert_eq!(read(&[0x20, 2, 0, 5]), [Incoming::Denied]);
        assert_eq!(read(&[0x20, 2, 0, 3]), [Incoming::Refused(3)]);
        assert_eq!(read(b"\x20\x03\0\0\0")[0], Incoming::Broken);
    }

    #[test]
    fn skips_the_rest() {
        let long = [&[0x30, 0x80, 0x01][..], &[0x20; 128]].concat();
        let bytes = [&[0xD0, 0][..], &long, &[0xD0, 0, 0x20, 2, 0, 0]].concat();
        assert_eq!(read(&bytes), [Incoming::Accepted]);
        // A web server's answer: a length that never ends, or no answer.
        assert_eq!(read(&[0x48, 0xFF, 0xFF, 0xFF, 0xFF]), [Incoming::Broken]);
    }

    #[test]
    fn garbage_never_panics() {
        checked_bytes::garbage::feed(
            &[&[0x20, 2, 0, 0], &[0xD0, 0], &[0x30, 0x80, 0x01, 1, 2, 3]],
            |input| {
                let mut r = Reader::new();
                for &b in input {
                    let _ = r.push(b);
                }
            },
        );
    }
}
