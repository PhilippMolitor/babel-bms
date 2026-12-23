//! The pairing record kept in flash.

use checked_bytes::{ReadBytes, WriteBytes};
use heapless::String;

use crate::{Addr, BmsKind};

/// Longest PIN stored with a pairing.
pub const MAX_PIN_LEN: usize = 16;
pub type Pin = String<MAX_PIN_LEN>;

/// The BMS this device is paired with, as stored in flash.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Pairing {
    pub kind: BmsKind,
    pub addr: Addr,
    /// The PIN that unlocked the BMS, if it needed one.
    pub pin: Option<Pin>,
}

impl Pairing {
    /// Size of the stored record (a multiple of the flash write size).
    pub const LEN: usize = 32;
    const MAGIC: [u8; 4] = *b"BMSP";
    const VERSION: u8 = 2;
    /// Version 1 records (16 bytes, no PIN) are still read.
    const V1_LEN: usize = 16;

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        b[..4].copy_from_slice(&Self::MAGIC);
        b[4] = Self::VERSION;
        b[5] = self.kind as u8;
        b[6] = self.addr.random as u8;
        b[7..13].copy_from_slice(&self.addr.bytes);
        // A PIN is at most `MAX_PIN_LEN` bytes, which the record has room for.
        if let Some(pin) = &self.pin
            && b.put_at(14, pin.as_bytes()).is_some()
        {
            b[13] = pin.len() as u8;
        }
        let crc = crc16(&b[..30]);
        b[30..].copy_from_slice(&crc.to_le_bytes());
        b
    }

    /// Decodes a stored record. Erased flash (all `0xFF`), an unknown
    /// version or a bad checksum all read as "not paired".
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        // What both versions start with.
        let [m0, m1, m2, m3, version, kind, random] = b.array_at(0)?;
        if [m0, m1, m2, m3] != Self::MAGIC {
            return None;
        }
        let (crc_at, pin) = match version {
            1 => (Self::V1_LEN - 2, None),
            2 => {
                let n = b.u8_at(13)? as usize;
                if n > MAX_PIN_LEN {
                    return None;
                }
                let pin = core::str::from_utf8(b.get(14..14 + n)?).ok()?;
                (
                    Self::LEN - 2,
                    (n > 0).then(|| Pin::try_from(pin).ok()).flatten(),
                )
            }
            _ => return None,
        };
        if crc16(b.get(..crc_at)?).to_le_bytes() != b.array_at(crc_at)? {
            return None;
        }
        Some(Self {
            kind: BmsKind::from_u8(kind)?,
            addr: Addr {
                bytes: b.array_at(7)?,
                random: random != 0,
            },
            pin,
        })
    }
}

/// CRC-16/CCITT-FALSE.
pub(crate) fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{ADDR_A, ADDR_B};

    #[test]
    fn crc_check_value() {
        assert_eq!(crc16(b"123456789"), 0x29B1);
    }

    #[test]
    fn pairing_keeps_new_kinds() {
        for kind in [BmsKind::Daly, BmsKind::Ant] {
            let p = Pairing {
                kind,
                addr: ADDR_A,
                pin: None,
            };
            assert_eq!(Pairing::from_bytes(&p.to_bytes()), Some(p));
            assert!(!kind.uses_pin());
        }
        assert_eq!(BmsKind::from_u8(5), None);
    }

    #[test]
    fn pairing_roundtrip() {
        let p = Pairing {
            kind: BmsKind::Jk,
            addr: ADDR_B,
            pin: None,
        };
        let b = p.to_bytes();
        assert_eq!(Pairing::from_bytes(&b), Some(p.clone()));
        assert_eq!(Pairing::from_bytes(&[0xFF; 32]), None);
        let mut bad = b;
        bad[8] ^= 1;
        assert_eq!(Pairing::from_bytes(&bad), None);
        assert_eq!(Pairing::from_bytes(&b[..10]), None);

        let with_pin = Pairing {
            pin: Some(Pin::try_from("123123").unwrap()),
            ..p
        };
        assert_eq!(Pairing::from_bytes(&with_pin.to_bytes()), Some(with_pin));
    }

    #[test]
    fn pairing_v1_still_reads() {
        // A record written by the first firmware release.
        let mut b = [0u8; 16];
        b[..4].copy_from_slice(b"BMSP");
        b[4] = 1;
        b[5] = 1;
        b[7..13].copy_from_slice(&ADDR_A.bytes);
        let crc = crc16(&b[..14]);
        b[14..].copy_from_slice(&crc.to_le_bytes());
        let p = Pairing::from_bytes(&b).unwrap();
        assert_eq!((p.kind, p.addr, p.pin), (BmsKind::Jbd, ADDR_A, None));
        assert_eq!(ADDR_A.display(), [6, 5, 4, 3, 2, 1]);
    }
}
