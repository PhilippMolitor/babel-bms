//! A captive-portal DNS answer: every name is the board.
//!
//! Phones and laptops look up a vendor host after joining a WiFi network to
//! see whether it has internet. Answering every `A` question with the
//! board's address makes them find the board's page instead, which they
//! offer to open ("Sign in to network"). Other questions (`AAAA`, ...) get
//! an empty answer, so clients fall back to IPv4 quickly.

use checked_bytes::{ReadBytes, WriteBytes};

const HEADER_LEN: usize = 12;
const TYPE_A: u16 = 1;
const CLASS_IN: u16 = 1;
/// Seconds clients may keep the answer.
const TTL: u32 = 60;

/// Writes the answer to `query` into `out`; `None` for anything that isn't a
/// plain standard query with one question (those are dropped).
pub fn answer(query: &[u8], ip: [u8; 4], out: &mut [u8]) -> Option<usize> {
    let flags = query.be16_at(2)?;
    let is_response = flags & 0x8000 != 0;
    let opcode = (flags >> 11) & 0xF;
    let questions = query.be16_at(4)?;
    if is_response || opcode != 0 || questions != 1 {
        return None;
    }
    // The question: a name (labels, no compression in queries), type, class.
    let mut i = HEADER_LEN;
    loop {
        let len = usize::from(*query.get(i)?);
        if len == 0 {
            i += 1;
            break;
        }
        if len > 63 {
            return None;
        }
        i += 1 + len;
    }
    let question_end = i + 4;
    let with_a = query.be16_at(i)? == TYPE_A && query.be16_at(i + 2)? == CLASS_IN;

    let answer_len = if with_a { 16 } else { 0 };
    let total = question_end + answer_len;
    let out = out.get_mut(..total)?;
    out.put_at(0, query.get(..question_end)?)?;
    // Response, authoritative, recursion desired copied, no error.
    let rd = flags & 0x0100;
    out.put_at(2, &(0x8400 | rd).to_be_bytes())?;
    out.put_at(6, &u16::from(with_a).to_be_bytes())?; // answers
    out.put_at(8, &[0; 4])?; // authority, additional
    if with_a {
        let a = question_end;
        out.put_at(a, &0xC00Cu16.to_be_bytes())?; // name: the question's
        out.put_at(a + 2, &TYPE_A.to_be_bytes())?;
        out.put_at(a + 4, &CLASS_IN.to_be_bytes())?;
        out.put_at(a + 6, &TTL.to_be_bytes())?;
        out.put_at(a + 10, &4u16.to_be_bytes())?;
        out.put_at(a + 12, &ip)?;
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `connectivitycheck.gstatic.com`, type `qtype`, with an EDNS record.
    fn query(qtype: u16) -> ([u8; 64], usize) {
        let mut q = [0u8; 64];
        let mut n = 0;
        let mut put = |b: &[u8]| {
            q[n..n + b.len()].copy_from_slice(b);
            n += b.len();
        };
        put(&[0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 1]);
        for label in ["connectivitycheck", "gstatic", "com"] {
            put(&[label.len() as u8]);
            put(label.as_bytes());
        }
        put(&[0]);
        put(&qtype.to_be_bytes());
        put(&[0, 1]);
        put(&[0, 0, 41, 4, 0, 0, 0, 0, 0, 0, 0]); // OPT, dropped in the answer
        (q, n)
    }

    #[test]
    fn answers_a_questions_with_the_board() {
        let (q, n) = query(TYPE_A);
        let mut out = [0u8; 128];
        let len = answer(&q[..n], [192, 168, 4, 1], &mut out).unwrap();
        let qend = n - 11;
        assert_eq!(len, qend + 16);
        assert_eq!(&out[..2], &[0x12, 0x34]); // same id
        assert_eq!(&out[2..4], &[0x85, 0x00]); // response, AA, RD
        assert_eq!(&out[4..12], &[0, 1, 0, 1, 0, 0, 0, 0]);
        assert_eq!(&out[12..qend], &q[12..qend]);
        assert_eq!(&out[len - 4..len], &[192, 168, 4, 1]);
        assert_eq!(&out[qend..qend + 2], &[0xC0, 0x0C]);
    }

    #[test]
    fn answers_other_types_with_nothing() {
        let (q, n) = query(28); // AAAA
        let mut out = [0u8; 128];
        let len = answer(&q[..n], [192, 168, 4, 1], &mut out).unwrap();
        assert_eq!(len, n - 11);
        assert_eq!(&out[6..8], &[0, 0]);
    }

    #[test]
    fn drops_what_it_does_not_understand() {
        let mut out = [0u8; 128];
        let (mut q, n) = query(TYPE_A);
        assert_eq!(answer(&q[..5], [1; 4], &mut out), None);
        assert_eq!(answer(&q[..20], [1; 4], &mut out), None);
        q[2] |= 0x80; // a response
        assert_eq!(answer(&q[..n], [1; 4], &mut out), None);
        let (mut q, n) = query(TYPE_A);
        q[5] = 2; // two questions
        assert_eq!(answer(&q[..n], [1; 4], &mut out), None);
        let (mut q, n) = query(TYPE_A);
        q[12] = 0xC0; // a pointer in a query
        assert_eq!(answer(&q[..n], [1; 4], &mut out), None);
        // No room for the answer.
        let (q, n) = query(TYPE_A);
        assert_eq!(answer(&q[..n], [1; 4], &mut out[..20]), None);
    }

    #[test]
    fn garbage_never_panics() {
        let (a, a_len) = query(TYPE_A);
        let (aaaa, aaaa_len) = query(28);
        checked_bytes::garbage::feed(&[&a[..a_len], &aaaa[..aaaa_len]], |input| {
            // Into buffers too small for an answer, and one with room.
            for room in [0, 12, 40, 512] {
                let mut out = [0u8; 512];
                let len = answer(input, [192, 168, 4, 1], &mut out[..room]);
                assert!(len.is_none_or(|len| len <= room));
            }
        });
    }
}
