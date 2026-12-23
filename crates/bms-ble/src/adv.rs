//! Advertising data: what a device says about itself before we connect.

use heapless::String;

use crate::BmsKind;

// AD types (Bluetooth Core Supplement, Part A).
pub(crate) const AD_UUID16_INCOMPLETE: u8 = 0x02;
pub(crate) const AD_UUID16_COMPLETE: u8 = 0x03;
pub(crate) const AD_UUID128_INCOMPLETE: u8 = 0x06;
pub(crate) const AD_UUID128_COMPLETE: u8 = 0x07;
pub(crate) const AD_NAME_SHORT: u8 = 0x08;
pub(crate) const AD_NAME_COMPLETE: u8 = 0x09;
pub(crate) const AD_MANUFACTURER: u8 = 0xFF;

/// Bluetooth base UUID `0000xxxx-0000-1000-8000-00805F9B34FB`, little-endian,
/// with the 16-bit part (bytes 12..14) zeroed.
const BASE_UUID_LE: [u8; 16] = [
    0xFB, 0x34, 0x9B, 0x5F, 0x80, 0x00, 0x00, 0x80, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Iterates the `(type, payload)` AD structures in advertising data.
/// Stops at the first malformed entry.
pub fn ad_structures(mut data: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    core::iter::from_fn(move || {
        loop {
            let (&len, rest) = data.split_first()?;
            let len = len as usize;
            if len == 0 {
                // Zero-length entries are padding.
                data = rest;
                continue;
            }
            let Some((entry, tail)) = rest.split_at_checked(len) else {
                data = &[];
                return None;
            };
            data = tail;
            return entry.split_first().map(|(&ty, payload)| (ty, payload));
        }
    })
}

/// What we learned about one device from its advertisements.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct AdvSummary {
    pub has_jbd_service: bool,
    pub has_jk_service: bool,
    pub has_jk_manufacturer: bool,
    /// One of Daly's manufacturer IDs, with Daly's marker in its data.
    pub has_daly_manufacturer: bool,
    pub name: String<32>,
}

impl AdvSummary {
    /// Merges one advertisement or scan response.
    pub fn merge(&mut self, data: &[u8]) {
        for (ty, payload) in ad_structures(data) {
            match ty {
                AD_UUID16_INCOMPLETE | AD_UUID16_COMPLETE => {
                    for &u in payload.as_chunks::<2>().0 {
                        self.add_service(u16::from_le_bytes(u));
                    }
                }
                AD_UUID128_INCOMPLETE | AD_UUID128_COMPLETE => {
                    for &u in payload.as_chunks::<16>().0 {
                        let mut base = u;
                        let short = u16::from_le_bytes([base[12], base[13]]);
                        base[12] = 0;
                        base[13] = 0;
                        if base == BASE_UUID_LE {
                            self.add_service(short);
                        }
                    }
                }
                AD_NAME_SHORT | AD_NAME_COMPLETE => {
                    // A complete name replaces a shortened one.
                    if ty == AD_NAME_COMPLETE || self.name.is_empty() {
                        self.name.clear();
                        for &b in payload {
                            let c = if b.is_ascii_graphic() || b == b' ' {
                                b as char
                            } else {
                                '?'
                            };
                            if self.name.push(c).is_err() {
                                break;
                            }
                        }
                    }
                }
                AD_MANUFACTURER => {
                    let Some((&id, data)) = payload.split_first_chunk() else {
                        continue;
                    };
                    let id = u16::from_le_bytes(id);
                    if bms_jk::MANUFACTURER_IDS.contains(&id) {
                        self.has_jk_manufacturer = true;
                    }
                    if bms_daly::MANUFACTURER_IDS.contains(&id)
                        && bms_daly::MANUFACTURER_MARKERS
                            .iter()
                            .any(|m| data.windows(m.len()).any(|w| w == *m))
                    {
                        self.has_daly_manufacturer = true;
                    }
                }
                _ => {}
            }
        }
    }

    fn add_service(&mut self, uuid: u16) {
        match uuid {
            bms_jbd::SERVICE_UUID => self.has_jbd_service = true,
            bms_jk::SERVICE_UUID => self.has_jk_service = true,
            _ => {}
        }
    }

    /// Which BMS this device most likely is, if any.
    pub fn classify(&self) -> Option<BmsKind> {
        let name = self.name.as_bytes();
        let jk_name = name.get(..2).is_some_and(|p| p.eq_ignore_ascii_case(b"JK"));
        if self.has_jk_service && (self.has_jk_manufacturer || jk_name) {
            return Some(BmsKind::Jk);
        }
        if self.has_jk_service && is_ant_name(name) {
            return Some(BmsKind::Ant);
        }
        if name.starts_with(bms_daly::NAME_PREFIX) || self.has_daly_manufacturer {
            return Some(BmsKind::Daly);
        }
        if self.has_jbd_service && !is_other_ff00_name(name) {
            return Some(BmsKind::Jbd);
        }
        None
    }
}

/// `ANT-BLE…`, `ANT@BLE…` and similar: aiobmsble matches `ANT?BLE`.
fn is_ant_name(name: &[u8]) -> bool {
    name.starts_with(b"ANT") && name.get(4..7).is_some_and(|m| m == b"BLE")
}

/// Names of BMSes that advertise the JBD service `0xFF00` but speak another
/// protocol: Seplos V2 (`BP` and two digits, the first 0 to 2) and TianPower
/// (`TP_`).
fn is_other_ff00_name(name: &[u8]) -> bool {
    let seplos = matches!(name, [b'B', b'P', b'0'..=b'2', b'0'..=b'9', ..]);
    seplos || name.starts_with(b"TP_")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::ad;

    #[test]
    fn jbd_by_service_uuid() {
        // Flags, 16-bit UUID list with 0xFF00, name in the scan response.
        let adv = ad(&[(0x01, &[0x06]), (AD_UUID16_COMPLETE, &[0x00, 0xFF])]);
        let rsp = ad(&[(AD_NAME_COMPLETE, b"SP04S034L4S200A")]);
        let mut s = AdvSummary::default();
        s.merge(&adv);
        assert_eq!(s.classify(), Some(BmsKind::Jbd));
        s.merge(&rsp);
        assert_eq!(s.name, "SP04S034L4S200A");
    }

    #[test]
    fn jbd_by_128_bit_uuid() {
        let mut uuid = BASE_UUID_LE;
        uuid[12] = 0x00;
        uuid[13] = 0xFF;
        let mut s = AdvSummary::default();
        s.merge(&ad(&[(AD_UUID128_COMPLETE, &uuid)]));
        assert_eq!(s.classify(), Some(BmsKind::Jbd));
    }

    #[test]
    fn jk_needs_more_than_ffe0() {
        let mut s = AdvSummary::default();
        s.merge(&ad(&[(AD_UUID16_COMPLETE, &[0xE0, 0xFF])]));
        assert_eq!(s.classify(), None, "an HM-10 module is not a BMS");

        let mut m = s.clone();
        m.merge(&ad(&[(AD_MANUFACTURER, &[0x65, 0x0B, 0x88, 0xA0])]));
        assert_eq!(m.classify(), Some(BmsKind::Jk));

        let mut n = s.clone();
        n.merge(&ad(&[(AD_NAME_COMPLETE, b"JK-B2A24S15P")]));
        assert_eq!(n.classify(), Some(BmsKind::Jk));

        let mut other = AdvSummary::default();
        other.merge(&ad(&[(AD_MANUFACTURER, &[0x4A, 0x4B])]));
        assert_eq!(
            other.classify(),
            None,
            "manufacturer ID alone is not enough"
        );
    }

    #[test]
    fn ff00_with_another_brands_name_is_not_jbd() {
        // Seplos V2 and TianPower advertise the JBD service but speak their
        // own protocol.
        for name in [&b"BP02"[..], b"BP21-0815", b"TP_12V100"] {
            let mut s = AdvSummary::default();
            s.merge(&ad(&[
                (AD_UUID16_COMPLETE, &[0x00, 0xFF]),
                (AD_NAME_COMPLETE, name),
            ]));
            assert_eq!(s.classify(), None, "{name:?}");
        }
        // Names that merely look similar stay JBD.
        for name in [&b"BP3"[..], b"BPX01", b"TP-1", b"SP04S034L4S200A"] {
            let mut s = AdvSummary::default();
            s.merge(&ad(&[
                (AD_UUID16_COMPLETE, &[0x00, 0xFF]),
                (AD_NAME_COMPLETE, name),
            ]));
            assert_eq!(s.classify(), Some(BmsKind::Jbd), "{name:?}");
        }
    }

    #[test]
    fn ant_by_name_and_ffe0() {
        // Advertisements from aiobmsble's test data.
        for name in [&b"ANT-BLE24C-001"[..], b"ANT@BLE24CBUB-1231\r"] {
            let mut s = AdvSummary::default();
            s.merge(&ad(&[
                (AD_UUID16_COMPLETE, &[0xE0, 0xFF]),
                (AD_NAME_COMPLETE, name),
                (AD_MANUFACTURER, &[0x13, 0x23, 0x88, 0xA0]),
            ]));
            assert_eq!(s.classify(), Some(BmsKind::Ant), "{name:?}");
        }
        let mut s = AdvSummary::default();
        s.merge(&ad(&[(AD_NAME_COMPLETE, b"ANT-BLE24C-001")]));
        assert_eq!(s.classify(), None, "the name alone is not enough");
    }

    #[test]
    fn daly_by_name_or_manufacturer_data() {
        // Advertisements from aiobmsble's test data.
        let mut s = AdvSummary::default();
        s.merge(&ad(&[(AD_NAME_COMPLETE, b"DL-40160901534C")]));
        assert_eq!(s.classify(), Some(BmsKind::Daly));

        let cases: [(&[u8], &[u8]); 3] = [
            (
                b"BT270-2",
                &[
                    0x02, 0x03, 0x16, 0x40, 0x17, 0x12, 0x01, 0x11, 0x97, 0x44, 0x4C,
                ],
            ),
            (
                b"Randomname",
                &[
                    0x04, 0x01, 0x01, 0x50, 0x18, 0x12, 0x01, 0xA4, 0x94, 0x4A, 0x48, 0x42,
                ],
            ),
            (
                b"MyName",
                &[
                    0x03, 0x03, 0x00, 0xB4, 0xC2, 0xE0, 0x00, 0x00, 0x00, 0x44, 0x4C, 0x00,
                ],
            ),
        ];
        for (name, mfr) in cases {
            let mut s = AdvSummary::default();
            s.merge(&ad(&[(AD_NAME_COMPLETE, name), (AD_MANUFACTURER, mfr)]));
            assert_eq!(s.classify(), Some(BmsKind::Daly), "{name:?}");
        }

        // The same company ID without Daly's marker is someone else.
        let mut s = AdvSummary::default();
        s.merge(&ad(&[(AD_MANUFACTURER, &[0x02, 0x03, 0x01, 0x02, 0x03])]));
        assert_eq!(s.classify(), None);
    }

    #[test]
    fn malformed_ad_is_ignored() {
        let mut s = AdvSummary::default();
        s.merge(&[0x05, 0x03, 0x00]); // length runs past the end
        s.merge(&[0x00, 0x00, 0x03, 0x03, 0x00, 0xFF]); // padding, then valid
        assert_eq!(s.classify(), Some(BmsKind::Jbd));
    }

    #[test]
    fn complete_name_wins_over_short_name() {
        let mut s = AdvSummary::default();
        s.merge(&ad(&[(AD_NAME_COMPLETE, b"JK-full")]));
        s.merge(&ad(&[(AD_NAME_SHORT, b"x")]));
        assert_eq!(s.name, "JK-full");
    }
}
