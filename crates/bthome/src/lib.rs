//! The battery as BTHome v2 advertisements, which Home Assistant finds by
//! itself (<https://bthome.io/format>, <https://bthome.io/encryption>).
//!
//! An advertisement every receiver understands holds 31 bytes. All values
//! fit into one, but not next to the 8 bytes encryption adds, so an
//! encrypted broadcast alternates between two packets ([`Broadcast`]).
//!
//! | Object | Value |
//! |---|---|
//! | `0x00` | packet id, a new one for each new packet |
//! | `0x01` | charge in percent |
//! | `0x16` | charging |
//! | `0x26` | problem: any protection of the BMS is active |
//! | `0x45` | temperature of the warmest probe, 0.1 °C |
//! | `0x4A` | voltage, 0.1 V (the 1 mV object ends at 65.5 V) |
//! | `0x5C` | power, 0.01 W, positive while charging |
//! | `0x5D` | current, 1 mA, positive while charging, at most 32.767 A |
//!
//! A larger current is sent as the end of its range ([`MAX_CURRENT_MA`]);
//! the setup app says so. Power is exact.
#![no_std]

mod settings;

use core::fmt::Write;

use aes::Aes128;
use bms_core::BatteryState;
use ccm::aead::{AeadInOut, KeyInit};
use ccm::consts::{U4, U13};
use heapless::{String, Vec};

pub use settings::{Key, Settings};

/// The largest current the format can carry, in either direction.
pub const MAX_CURRENT_MA: i32 = i16::MAX as i32;

/// An advertisement's data.
pub type Packet = Vec<u8, 31>;
/// Objects of one packet: what 31 bytes leave after the flags and the
/// service data's own five.
type Objects = Vec<u8, 23>;

/// General discoverable, no classic Bluetooth.
const FLAGS: [u8; 3] = [0x02, 0x01, 0x06];
const SERVICE_DATA: u8 = 0x16;
/// BTHome's service UUID, `0xFCD2`, as sent.
const UUID: [u8; 2] = [0xD2, 0xFC];
/// Version 2, regular broadcasts; bit 0: encrypted.
const DEVICE_INFO: u8 = 0x40;
const ENCRYPTED: u8 = 0x01;

/// Turns until the values have been sent anew, one turn a second. A packet
/// is repeated for its share of them, so a receiver may miss some.
const CYCLE: u8 = 6;

type Cipher = ccm::Ccm<Aes128, U4, U13>;

/// `BabelBMS 1A2B`: the name Home Assistant shows, with the same digits as
/// the hotspot's default name.
pub type DeviceName = String<16>;

pub fn device_name(mac: [u8; 6]) -> DeviceName {
    let mut n = DeviceName::new();
    let _ = write!(n, "BabelBMS {:02X}{:02X}", mac[4], mac[5]);
    n
}

/// The answer to a receiver that asks for more: the name.
pub fn scan_response(name: &DeviceName) -> Packet {
    let mut p = Packet::new();
    let _ = p.extend_from_slice(&[name.len() as u8 + 1, 0x09]);
    let _ = p.extend_from_slice(name.as_bytes());
    p
}

/// The values of a reading, in the format's units.
struct Values {
    soc: u8,
    charging: bool,
    problem: bool,
    temperature: Option<i16>,
    voltage: u16,
    power: i32,
    current: i16,
}

impl Values {
    fn new(s: &BatteryState) -> Self {
        let clamped = s.current_ma.clamp(-MAX_CURRENT_MA, MAX_CURRENT_MA);
        Self {
            soc: s.soc_percent.min(100),
            charging: s.is_charging(),
            problem: s.faults.any(),
            temperature: s.max_temperature().map(|t| t.0),
            voltage: u16::try_from(s.voltage_mv.saturating_add(50) / 100).unwrap_or(u16::MAX),
            power: (s.power_mw() / 10).clamp(i32::MIN.into(), i32::MAX.into()) as i32,
            current: clamped as i16,
        }
    }

    /// The objects that say how the pack is. Ids go up, as the format asks.
    fn state(&self, out: &mut Objects) {
        let _ = out.extend_from_slice(&[0x01, self.soc]);
        let _ = out.extend_from_slice(&[0x16, self.charging as u8]);
        let _ = out.extend_from_slice(&[0x26, self.problem as u8]);
        if let Some(t) = self.temperature {
            let _ = out.push(0x45);
            let _ = out.extend_from_slice(&t.to_le_bytes());
        }
        let _ = out.push(0x4A);
        let _ = out.extend_from_slice(&self.voltage.to_le_bytes());
    }

    /// The objects that say what flows.
    fn flow(&self, out: &mut Objects) {
        let _ = out.push(0x5C);
        let _ = out.extend_from_slice(&self.power.to_le_bytes());
        let _ = out.push(0x5D);
        let _ = out.extend_from_slice(&self.current.to_le_bytes());
    }
}

/// What an encrypted broadcast needs.
struct Encryption {
    cipher: Cipher,
    /// The address the board advertises from, in display order.
    address: [u8; 6],
    /// The next counter value, and the last one it may use.
    next: Option<u32>,
    last: u32,
}

impl Encryption {
    /// The service data after the UUID; `None` when the counter ran out.
    fn seal(&mut self, objects: &Objects) -> Option<Packet> {
        let counter = self.next?;
        self.next = (counter < self.last).then(|| counter.wrapping_add(1));
        let info = DEVICE_INFO | ENCRYPTED;
        let mut nonce = Vec::<u8, 13>::new();
        nonce.extend_from_slice(&self.address).ok()?;
        nonce.extend_from_slice(&UUID).ok()?;
        nonce.push(info).ok()?;
        nonce.extend_from_slice(&counter.to_le_bytes()).ok()?;
        let nonce: [u8; 13] = nonce.into_array().ok()?;
        let mut data = objects.clone();
        let tag = self
            .cipher
            .encrypt_inout_detached(&nonce.into(), &[], data.as_mut_slice().into())
            .ok()?;
        let mut out = Packet::new();
        out.push(info).ok()?;
        out.extend_from_slice(&data).ok()?;
        out.extend_from_slice(&counter.to_le_bytes()).ok()?;
        out.extend_from_slice(&tag).ok()?;
        Some(out)
    }
}

/// Makes the packet for each turn on air, one turn a second.
///
/// The counter of an encrypted packet must only ever go up, also across
/// restarts, or Home Assistant takes it for a replay. Its upper half is
/// saved ([`Settings::claim`]) before any value with it is used: a new
/// `Broadcast` has none and asks for one ([`Self::needs_counter`]), and asks
/// again when the lower half has run out, after days.
pub struct Broadcast {
    encryption: Option<Encryption>,
    packet_id: u8,
    /// The next packet is the second of the two.
    second: bool,
    /// The packet on air, its flags, and the turns it has left.
    current: Option<(Packet, (bool, bool), u8)>,
}

impl core::fmt::Debug for Broadcast {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Broadcast")
            .field("encrypted", &self.encryption.is_some())
            .field("packet_id", &self.packet_id)
            .finish_non_exhaustive()
    }
}

impl Broadcast {
    /// `address`: the one the board advertises from, in display order.
    /// Without a key the broadcast isn't encrypted.
    pub fn new(address: [u8; 6], key: Option<&Key>) -> Self {
        Self {
            encryption: key.map(|k| Encryption {
                cipher: Cipher::new(&k.0.into()),
                address,
                next: None,
                last: 0,
            }),
            packet_id: 0,
            second: false,
            current: None,
        }
    }

    /// Whether [`Self::turn`] needs a counter first.
    pub fn needs_counter(&self) -> bool {
        self.encryption.as_ref().is_some_and(|e| e.next.is_none())
    }

    /// Counts on with the upper half that [`Settings::claim`] gave out.
    pub fn grant(&mut self, upper: u16) {
        if let Some(e) = &mut self.encryption {
            let first = u32::from(upper) << 16;
            e.next = Some(first);
            e.last = first | 0xFFFF;
        }
    }

    /// The packet for this turn. A change of charging or problem goes out at
    /// once, other values with the next packet. `None` only while a counter
    /// is needed.
    pub fn turn(&mut self, state: &BatteryState) -> Option<Packet> {
        let v = Values::new(state);
        let flags = (v.charging, v.problem);
        match &mut self.current {
            Some((packet, sent, left)) if *sent == flags && *left > 0 => {
                *left -= 1;
                return Some(packet.clone());
            }
            Some((_, sent, _)) if *sent != flags => self.second = false,
            _ => {}
        }
        let mut objects = Objects::new();
        objects.extend_from_slice(&[0x00, self.packet_id]).ok()?;
        let (data, turns) = match &mut self.encryption {
            Some(e) => {
                if self.second {
                    v.flow(&mut objects);
                } else {
                    v.state(&mut objects);
                }
                (e.seal(&objects)?, CYCLE / 2)
            }
            None => {
                v.state(&mut objects);
                v.flow(&mut objects);
                let mut data = Packet::new();
                data.push(DEVICE_INFO).ok()?;
                data.extend_from_slice(&objects).ok()?;
                (data, CYCLE)
            }
        };
        self.packet_id = self.packet_id.wrapping_add(1);
        self.second = !self.second;
        let mut packet = Packet::new();
        packet.extend_from_slice(&FLAGS).ok()?;
        packet
            .extend_from_slice(&[data.len() as u8 + 3, SERVICE_DATA])
            .ok()?;
        packet.extend_from_slice(&UUID).ok()?;
        packet.extend_from_slice(&data).ok()?;
        self.current = Some((packet.clone(), flags, turns - 1));
        Some(packet)
    }

    /// Drops the packet on air: there is no fresh reading, and the next one
    /// must not start with old values.
    pub fn pause(&mut self) {
        self.current = None;
        self.second = false;
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use bms_core::{DeciCelsius, Faults};
    use std::string::String as StdString;

    const ADDRESS: [u8; 6] = [0x54, 0x48, 0xE6, 0x8F, 0x80, 0xA5];

    fn key() -> Key {
        Key::parse("231d39c1d7cc1ab1aee224cd096db932").unwrap()
    }

    fn hex(b: &[u8]) -> StdString {
        b.iter().map(|b| std::format!("{b:02x}")).collect()
    }

    fn pack() -> BatteryState {
        let mut s = BatteryState {
            voltage_mv: 52_340,
            current_ma: -12_500,
            soc_percent: 76,
            ..Default::default()
        };
        let _ = s.temperatures.push(DeciCelsius(214));
        let _ = s.temperatures.push(DeciCelsius(236));
        s
    }

    /// The published example (<https://bthome.io/encryption>).
    #[test]
    fn seals_the_published_example() {
        let mut b = Broadcast::new(ADDRESS, Some(&key()));
        let e = b.encryption.as_mut().unwrap();
        (e.next, e.last) = (Some(0x0011_2233), u32::MAX);
        let objects = Objects::from_slice(&[0x02, 0xCA, 0x09, 0x03, 0xBF, 0x13]).unwrap();
        assert_eq!(
            hex(&e.seal(&objects).unwrap()),
            "41e445f3c9962b332211006c7c4519"
        );
    }

    /// Home Assistant's parser (`bthome-ble` 3.27.1) reads this packet as
    /// 76 %, not charging, no problem, 23.6 °C, 52.3 V, -654.25 W, -12.5 A.
    #[test]
    fn plain_packet() {
        let mut b = Broadcast::new(ADDRESS, None);
        assert!(!b.needs_counter());
        let p = b.turn(&pack()).unwrap();
        assert_eq!(
            hex(&p),
            "0201061a16d2fc400000014c1600260045ec004a0b025c6f00ffff5d2ccf"
        );
        assert_eq!(p.len(), 30);
    }

    /// The same values in two packets, read the same by `bthome-ble`.
    #[test]
    fn encrypted_packets() {
        let mut b = Broadcast::new(ADDRESS, Some(&key()));
        assert!(b.needs_counter());
        assert_eq!(b.turn(&pack()), None);
        b.grant(1);
        let packets: std::vec::Vec<_> = (0..CYCLE).map(|_| b.turn(&pack()).unwrap()).collect();
        assert_eq!(packets[0], packets[2]);
        assert_eq!(packets[3], packets[5]);
        assert_eq!(
            hex(&packets[0]),
            "0201061a16d2fc413038a813b012cb99cb490f2055df000001006fc22e7e"
        );
        assert_eq!(
            hex(&packets[3]),
            "0201061616d2fc418f62ba020adec794c32001000100045bb399"
        );
    }

    #[test]
    fn current_stops_at_the_end_of_its_range() {
        for (ma, sent) in [
            (32_767, 32_767),
            (32_768, 32_767),
            (120_000, 32_767),
            (-46_800, -32_767),
            (i32::MIN, -32_767),
        ] {
            let s = BatteryState {
                current_ma: ma,
                ..pack()
            };
            let v = Values::new(&s);
            assert_eq!(v.current, sent, "{ma}");
        }
        // Power isn't held back with it.
        let s = BatteryState {
            current_ma: -46_800,
            ..pack()
        };
        assert_eq!(Values::new(&s).power, -244_951);
    }

    #[test]
    fn leaves_out_a_temperature_nobody_measured() {
        let s = BatteryState {
            temperatures: Default::default(),
            ..pack()
        };
        let mut out = Objects::new();
        Values::new(&s).state(&mut out);
        assert_eq!(hex(&out), "014c160026004a0b02");
    }

    #[test]
    fn repeats_a_packet_until_its_turns_are_over() {
        let mut b = Broadcast::new(ADDRESS, None);
        let first = b.turn(&pack()).unwrap();
        let mut s = pack();
        s.soc_percent = 75;
        for _ in 1..CYCLE {
            assert_eq!(b.turn(&s).as_ref(), Some(&first));
        }
        assert_ne!(b.turn(&s).as_ref(), Some(&first));
    }

    #[test]
    fn charging_and_problems_go_out_at_once() {
        for key in [None, Some(key())] {
            let mut b = Broadcast::new(ADDRESS, key.as_ref());
            b.grant(1);
            let first = b.turn(&pack()).unwrap();
            let mut s = pack();
            s.faults = Faults {
                short_circuit: true,
                ..Faults::default()
            };
            let problem = b.turn(&s).unwrap();
            assert_ne!(problem, first);
            // The packet with the flags, not the other one of the two.
            assert_eq!(problem.len(), first.len());
            s.current_ma = 5_000;
            assert_ne!(b.turn(&s).unwrap(), problem);
        }
    }

    #[test]
    fn old_values_are_not_sent_after_a_pause() {
        let mut b = Broadcast::new(ADDRESS, None);
        let first = b.turn(&pack()).unwrap();
        b.pause();
        let mut s = pack();
        s.soc_percent = 20;
        assert_ne!(b.turn(&s).unwrap(), first);
    }

    #[test]
    fn asks_for_a_new_counter_when_the_lower_half_ran_out() {
        let mut b = Broadcast::new(ADDRESS, Some(&key()));
        b.grant(7);
        let e = b.encryption.as_mut().unwrap();
        assert_eq!(e.next, Some(0x0007_0000));
        e.next = Some(0x0007_FFFF);
        assert!(b.turn(&pack()).is_some());
        assert!(b.needs_counter());
        // The last packet stays on air meanwhile; nothing new is sealed.
        b.pause();
        assert_eq!(b.turn(&pack()), None);
        b.grant(8);
        assert!(b.turn(&pack()).is_some());
        // The very last value doesn't wrap to zero.
        b.grant(u16::MAX);
        b.encryption.as_mut().unwrap().next = Some(u32::MAX);
        b.pause();
        assert!(b.turn(&pack()).is_some());
        assert!(b.needs_counter());
    }

    #[test]
    fn name() {
        let n = device_name([0, 0, 0, 0, 0x1A, 0x2B]);
        assert_eq!(n, "BabelBMS 1A2B");
        assert_eq!(hex(&scan_response(&n)[..2]), "0e09");
    }
}
