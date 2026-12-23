//! Reads and writes on byte buffers that can't panic, and the small pieces
//! more than one protocol needs: two checksums and a text cleaner.
//!
//! Hard rule 1: bytes from a BMS, the CAN bus, the console or flash never
//! crash the board. `b[i]` and `b[a..b]` panic when a length check is
//! missing or off by one, so the crates deny `clippy::indexing_slicing`
//! (the workspace `Cargo.toml`) and read through [`ReadBytes`] instead:
//! past the end is `None`, and a parser passes that on with `?`.
#![no_std]

#[cfg(any(feature = "garbage", test))]
pub mod garbage;

use heapless::String;

/// Reads at a byte offset. Past the end is `None`.
pub trait ReadBytes {
    /// The `N` bytes from `at` on.
    fn array_at<const N: usize>(&self, at: usize) -> Option<[u8; N]>;

    fn u8_at(&self, at: usize) -> Option<u8> {
        self.array_at(at).map(|[b]| b)
    }
    fn be16_at(&self, at: usize) -> Option<u16> {
        self.array_at(at).map(u16::from_be_bytes)
    }
    fn le16_at(&self, at: usize) -> Option<u16> {
        self.array_at(at).map(u16::from_le_bytes)
    }
    fn be32_at(&self, at: usize) -> Option<u32> {
        self.array_at(at).map(u32::from_be_bytes)
    }
    fn le32_at(&self, at: usize) -> Option<u32> {
        self.array_at(at).map(u32::from_le_bytes)
    }
}

impl ReadBytes for [u8] {
    fn array_at<const N: usize>(&self, at: usize) -> Option<[u8; N]> {
        self.get(at..)?.first_chunk().copied()
    }
}

/// Writes at a byte offset.
pub trait WriteBytes {
    /// Copies `bytes` to `at`. `None`, with nothing written, when they
    /// don't fit.
    fn put_at(&mut self, at: usize, bytes: &[u8]) -> Option<()>;
}

impl WriteBytes for [u8] {
    fn put_at(&mut self, at: usize, bytes: &[u8]) -> Option<()> {
        self.get_mut(at..)?
            .get_mut(..bytes.len())?
            .copy_from_slice(bytes);
        Some(())
    }
}

/// Low byte of the sum of `bytes`: the checksum of JK frames, Daly's `A5`
/// frames and JBD's auth frames.
pub const fn sum8(mut bytes: &[u8]) -> u8 {
    let mut sum: u8 = 0;
    while let [b, rest @ ..] = bytes {
        sum = sum.wrapping_add(*b);
        bytes = rest;
    }
    sum
}

/// CRC-16/MODBUS, as ANT frames and Daly's `D2` frames carry it.
pub const fn crc16_modbus(mut bytes: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    while let [b, rest @ ..] = bytes {
        crc ^= *b as u16;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
            bit += 1;
        }
        bytes = rest;
    }
    crc
}

/// Text a BMS sent, such as a model name: up to the first NUL and at most
/// `N` characters, with `?` for anything that isn't printable ASCII.
pub fn ascii<const N: usize>(bytes: &[u8]) -> String<N> {
    let mut s = String::new();
    for &b in bytes.iter().take_while(|&&b| b != 0) {
        let c = if b.is_ascii_graphic() || b == b' ' {
            b as char
        } else {
            '?'
        };
        if s.push(c).is_err() {
            break;
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: [u8; 5] = [0x12, 0x34, 0x56, 0x78, 0x9A];

    #[test]
    fn reads_inside_the_buffer() {
        assert_eq!(B.u8_at(4), Some(0x9A));
        assert_eq!(B.be16_at(0), Some(0x1234));
        assert_eq!(B.le16_at(3), Some(0x9A78));
        assert_eq!(B.be32_at(1), Some(0x3456_789A));
        assert_eq!(B.le32_at(0), Some(0x7856_3412));
        assert_eq!(B.array_at(2), Some([0x56, 0x78]));
        assert_eq!(B.array_at::<0>(5), Some([]));
    }

    #[test]
    fn a_read_past_the_end_is_none() {
        assert_eq!(B.u8_at(5), None);
        assert_eq!(B.be16_at(4), None);
        assert_eq!(B.le32_at(2), None);
        assert_eq!(B.array_at::<6>(0), None);
        // Offsets no buffer has, where `at + N` would overflow.
        assert_eq!(B.le32_at(usize::MAX), None);
        assert_eq!([0u8; 0].u8_at(0), None);
    }

    #[test]
    fn writes_only_what_fits() {
        let mut b = [0u8; 4];
        assert_eq!(b.put_at(1, &[1, 2, 3]), Some(()));
        assert_eq!(b, [0, 1, 2, 3]);
        assert_eq!(b.put_at(2, &[9, 9, 9]), None);
        assert_eq!(b.put_at(5, &[9]), None);
        assert_eq!(b.put_at(usize::MAX, &[9, 9]), None);
        assert_eq!(b, [0, 1, 2, 3]);
        assert_eq!(b.put_at(4, &[]), Some(()));
    }

    #[test]
    fn checksums_match_their_check_values() {
        assert_eq!(sum8(&[]), 0);
        assert_eq!(sum8(&[0xFF, 0x02, 0x10]), 0x11);
        // The catalogue's check value for CRC-16/MODBUS.
        assert_eq!(crc16_modbus(b"123456789"), 0x4B37);
        assert_eq!(crc16_modbus(&[]), 0xFFFF);
    }

    #[test]
    fn text_is_cut_and_cleaned() {
        assert_eq!(ascii::<16>(b"JK_B2A8S20P\0\0junk"), "JK_B2A8S20P");
        assert_eq!(ascii::<4>(b"123456"), "1234");
        assert_eq!(ascii::<8>(&[b'a', 0x80, b'\n', b' ', b'z']), "a?? z");
        assert_eq!(ascii::<8>(&[]), "");
    }
}
