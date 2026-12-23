//! Answers `babelbms-1a2b.local` on the home network (multicast DNS,
//! RFC 6762), so the setup page has a name there.
//!
//! Only the board's own IPv4 address. Questions about its other records
//! get an NSEC record, "there is only an A record": without it, clients
//! that also ask for an IPv6 address wait for one that never comes.

use checked_bytes::{ReadBytes, WriteBytes};

pub const PORT: u16 = 5353;
pub const GROUP: [u8; 4] = [224, 0, 0, 251];
/// Longest answer [`answer`] writes.
pub const MAX_ANSWER: usize = 128;

const HEADER_LEN: usize = 12;
const TYPE_A: u16 = 1;
const TYPE_NSEC: u16 = 47;
const TYPE_ANY: u16 = 255;
const CLASS_IN: u16 = 1;
/// In a question's class: a unicast answer is fine. In a record's: this is
/// the only holder of the name.
const TOP_BIT: u16 = 0x8000;
/// Seconds clients may keep the address (RFC 6762, section 10).
const TTL: u32 = 120;
/// Most questions read in one packet.
const MAX_QUESTIONS: u16 = 16;
/// Most compression pointers followed in one name.
const MAX_JUMPS: u8 = 4;

/// What a query asks of this board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asked {
    id: u16,
    a: bool,
    /// The asker takes the answer at its own address.
    pub unicast: bool,
}

/// Whether `query` asks for `host` under `.local`; `None` if not, or for
/// anything that isn't a well-formed query.
pub fn asked(query: &[u8], host: &str) -> Option<Asked> {
    let flags = query.be16_at(2)?;
    let is_response = flags & 0x8000 != 0;
    let opcode = (flags >> 11) & 0xF;
    if is_response || opcode != 0 {
        return None;
    }
    let mut found: Option<Asked> = None;
    let mut at = HEADER_LEN;
    for _ in 0..query.be16_at(4)?.min(MAX_QUESTIONS) {
        let (ours, end) = name_at(query, at, host)?;
        let kind = query.be16_at(end)?;
        let class = query.be16_at(end + 2)?;
        at = end + 4;
        if !ours || class & !TOP_BIT != CLASS_IN {
            continue;
        }
        let a = kind == TYPE_A || kind == TYPE_ANY;
        let unicast = class & TOP_BIT != 0;
        found = Some(match found {
            Some(f) => Asked {
                a: f.a || a,
                unicast: f.unicast && unicast,
                ..f
            },
            None => Asked {
                id: query.be16_at(0)?,
                a,
                unicast,
            },
        });
    }
    found
}

/// Reads the name at `at`: whether it is `host.local`, and where it ends.
fn name_at(p: &[u8], mut at: usize, host: &str) -> Option<(bool, usize)> {
    let mut wanted = [host, "local"].into_iter();
    let mut ours = true;
    let mut end = None;
    let mut jumps = 0;
    loop {
        let len = *p.get(at)?;
        match len {
            0 => {
                let ours = ours && wanted.next().is_none();
                return Some((ours, end.unwrap_or(at + 1)));
            }
            1..=63 => {
                let from = at + 1;
                at = from + usize::from(len);
                let label = p.get(from..at)?;
                ours &= wanted
                    .next()
                    .is_some_and(|w| w.as_bytes().eq_ignore_ascii_case(label));
            }
            0xC0.. => {
                jumps += 1;
                if jumps > MAX_JUMPS {
                    return None;
                }
                end.get_or_insert(at + 2);
                at = usize::from(p.be16_at(at)? & 0x3FFF);
            }
            _ => return None,
        }
    }
}

/// Writes the answer into `out`. A `legacy` asker is a plain DNS client
/// (it didn't ask from port 5353): it wants its id and question back.
pub fn answer(q: Asked, legacy: bool, host: &str, ip: [u8; 4], out: &mut [u8]) -> Option<usize> {
    let mut w = Writer { out, at: 0 };
    w.u16(if legacy { q.id } else { 0 })?;
    w.u16(0x8400)?; // response, authoritative
    w.u16(u16::from(legacy))?; // questions
    w.u16(1)?; // answers
    w.u16(0)?; // authority
    w.u16(u16::from(q.a))?; // additional: the NSEC next to the address
    // Every record's name points to the first one.
    let name = w.at as u16 | 0xC000;
    let mut first = true;
    let mut put_name = |w: &mut Writer<'_>| {
        if core::mem::take(&mut first) {
            w.name(host)
        } else {
            w.u16(name)
        }
    };
    if legacy {
        put_name(&mut w)?;
        w.u16(if q.a { TYPE_A } else { TYPE_ANY })?;
        w.u16(CLASS_IN)?;
    }
    let class = if legacy { CLASS_IN } else { CLASS_IN | TOP_BIT };
    if q.a {
        put_name(&mut w)?;
        w.u16(TYPE_A)?;
        w.u16(class)?;
        w.bytes(&TTL.to_be_bytes())?;
        w.u16(4)?;
        w.bytes(&ip)?;
    }
    put_name(&mut w)?;
    w.u16(TYPE_NSEC)?;
    w.u16(class)?;
    w.bytes(&TTL.to_be_bytes())?;
    w.u16(5)?;
    w.u16(name)?;
    // Bitmap of the types there are: window 0, one byte, bit 1 (A).
    w.bytes(&[0, 1, 0x40])?;
    Some(w.at)
}

/// The unasked answer a board sends once it has joined.
pub fn announcement(host: &str, ip: [u8; 4], out: &mut [u8]) -> Option<usize> {
    let q = Asked {
        id: 0,
        a: true,
        unicast: false,
    };
    answer(q, false, host, ip, out)
}

struct Writer<'a> {
    out: &'a mut [u8],
    at: usize,
}

impl Writer<'_> {
    fn bytes(&mut self, b: &[u8]) -> Option<()> {
        self.out.put_at(self.at, b)?;
        self.at += b.len();
        Some(())
    }

    fn u16(&mut self, v: u16) -> Option<()> {
        self.bytes(&v.to_be_bytes())
    }

    fn name(&mut self, host: &str) -> Option<()> {
        for label in [host, "local"] {
            let len = u8::try_from(label.len()).ok().filter(|l| *l < 64)?;
            self.bytes(&[len])?;
            self.bytes(label.as_bytes())?;
        }
        self.bytes(&[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    const HOST: &str = "babelbms-1a2b";
    const IP: [u8; 4] = [192, 168, 1, 23];
    const TYPE_AAAA: u16 = 28;

    fn query(questions: &[(&str, u16, u16)]) -> Vec<u8> {
        let mut q = std::vec![0x12, 0x34, 0, 0, 0, questions.len() as u8, 0, 0, 0, 0, 0, 0];
        for (name, kind, class) in questions {
            for label in name.split('.') {
                q.push(label.len() as u8);
                q.extend(label.as_bytes());
            }
            q.push(0);
            q.extend(kind.to_be_bytes());
            q.extend(class.to_be_bytes());
        }
        q
    }

    #[test]
    fn answers_its_name_with_its_address() {
        let q = query(&[("BabelBMS-1A2B.local", TYPE_A, CLASS_IN)]);
        let asked = asked(&q, HOST).unwrap();
        assert!(!asked.unicast);
        let mut out = [0; MAX_ANSWER];
        let n = answer(asked, false, HOST, IP, &mut out).unwrap();
        let mut want = std::vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 1];
        want.extend(b"\x0dbabelbms-1a2b\x05local\x00");
        want.extend([0, 1, 0x80, 1, 0, 0, 0, 120, 0, 4, 192, 168, 1, 23]);
        want.extend([0xC0, 12, 0, 47, 0x80, 1, 0, 0, 0, 120, 0, 5]);
        want.extend([0xC0, 12, 0, 1, 0x40]);
        assert_eq!(&out[..n], want);
        let m = announcement(HOST, IP, &mut out).unwrap();
        assert_eq!(&out[..m], want);
    }

    #[test]
    fn says_that_it_has_no_ipv6_address() {
        let q = query(&[("babelbms-1a2b.local", TYPE_AAAA, CLASS_IN)]);
        let mut out = [0; MAX_ANSWER];
        let n = answer(asked(&q, HOST).unwrap(), false, HOST, IP, &mut out).unwrap();
        assert_eq!(out[4..12], [0, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(out[33..35], [0, 47]);
        assert_eq!(out[n - 5..n], [0xC0, 12, 0, 1, 0x40]);
    }

    #[test]
    fn a_plain_dns_client_gets_its_question_back() {
        let q = query(&[("babelbms-1a2b.local", TYPE_A, CLASS_IN)]);
        let mut out = [0; MAX_ANSWER];
        answer(asked(&q, HOST).unwrap(), true, HOST, IP, &mut out).unwrap();
        assert_eq!(out[..12], [0x12, 0x34, 0x84, 0, 0, 1, 0, 1, 0, 0, 0, 1]);
        assert_eq!(out[12..q.len()], q[12..]);
        // The record's class without the mDNS bit.
        assert_eq!(out[q.len()..q.len() + 6], [0xC0, 12, 0, 1, 0, 1]);
    }

    #[test]
    fn finds_its_name_among_several_questions() {
        let q = query(&[
            ("printer.local", TYPE_A, CLASS_IN),
            ("babelbms-1a2b.local", TYPE_AAAA, CLASS_IN | TOP_BIT),
            ("babelbms-1a2b.local", TYPE_A, CLASS_IN | TOP_BIT),
        ]);
        let asked = asked(&q, HOST).unwrap();
        assert!(asked.a && asked.unicast);
    }

    #[test]
    fn follows_a_compressed_name() {
        // `babelbms-1a2b` followed by a pointer to `local` of the first name.
        let mut q = query(&[("x.local", TYPE_A, CLASS_IN)]);
        q[5] = 2;
        q.extend(b"\x0dbabelbms-1a2b\xC0\x0E");
        q.extend([0, 1, 0, 1]);
        assert!(asked(&q, HOST).unwrap().a);
    }

    #[test]
    fn leaves_other_packets_alone() {
        for name in [
            "babelbms-1a2c.local",
            "babelbms-1a2b.example",
            "babelbms-1a2b",
            "www.babelbms-1a2b.local",
            "babelbms-1a2b.local.example",
        ] {
            let q = query(&[(name, TYPE_A, CLASS_IN)]);
            assert_eq!(asked(&q, HOST), None, "{name}");
        }
        let mut q = query(&[("babelbms-1a2b.local", TYPE_A, CLASS_IN)]);
        assert_eq!(asked(&q[..q.len() - 1], HOST), None);
        q[2] = 0x84; // an answer
        assert_eq!(asked(&q, HOST), None);
        // A name that points at itself ends.
        let mut q = std::vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        q.extend([0xC0, 12, 0, 1, 0, 1]);
        assert_eq!(asked(&q, HOST), None);
    }

    #[test]
    fn a_short_buffer_gives_no_answer() {
        let mut out = [0; MAX_ANSWER];
        let n = announcement(HOST, IP, &mut out).unwrap();
        assert!(n <= MAX_ANSWER);
        assert_eq!(announcement(HOST, IP, &mut out[..n - 1]), None);
    }

    #[test]
    fn garbage_never_panics() {
        let q = query(&[
            ("babelbms-1a2b.local", TYPE_A, CLASS_IN),
            ("babelbms-1a2b.local", TYPE_AAAA, CLASS_IN),
        ]);
        checked_bytes::garbage::feed(&[&q], |input| {
            if let Some(a) = asked(input, HOST) {
                for legacy in [false, true] {
                    assert!(answer(a, legacy, HOST, IP, &mut [0; MAX_ANSWER]).is_some());
                }
            }
        });
    }
}
