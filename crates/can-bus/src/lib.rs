//! What every CAN output shares: the frame, which protocol the bus runs, and
//! the settings.
//!
//! The board has one CAN controller, so one [`Protocol`] runs at a time. Each
//! has a crate that turns a battery state into its frames: `vesc-can`,
//! `inverter-can` and `dronecan-battery`.
#![no_std]

/// A frame's ID. The two lengths are separate ID spaces on the bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Id {
    /// 11 bits.
    Standard(u16),
    /// 29 bits.
    Extended(u32),
}

/// A classic CAN frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Frame {
    pub id: Id,
    len: u8,
    data: [u8; 8],
}

impl Frame {
    /// A frame with the first eight bytes of `data`.
    pub fn new(id: Id, data: &[u8]) -> Self {
        let mut d = [0; 8];
        let mut len = 0;
        for (dst, &src) in d.iter_mut().zip(data) {
            *dst = src;
            len += 1;
        }
        Self { id, len, data: d }
    }

    pub fn standard(id: u16, data: &[u8]) -> Self {
        Self::new(Id::Standard(id), data)
    }

    pub fn extended(id: u32, data: &[u8]) -> Self {
        Self::new(Id::Extended(id), data)
    }

    pub fn data(&self) -> &[u8] {
        self.data.get(..self.len as usize).unwrap_or(&self.data)
    }
}

/// Node IDs of other devices, learnt from traffic on the bus.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SeenNodes([u32; 8]);

impl SeenNodes {
    pub fn record(&mut self, node: u8) {
        if let Some(word) = self.0.get_mut(node as usize / 32) {
            *word |= 1 << (node % 32);
        }
    }

    pub fn contains(&self, node: u8) -> bool {
        (self.0.get(node as usize / 32)).is_some_and(|word| word & (1 << (node % 32)) != 0)
    }

    pub fn count(&self) -> u8 {
        let n: u32 = self.0.iter().map(|word| word.count_ones()).sum();
        u8::try_from(n).unwrap_or(u8::MAX)
    }
}

/// What is connected to the bus, and so what the board says on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Protocol {
    /// A VESC motor controller: the board is a VESC BMS.
    #[default]
    Vesc = 0,
    /// A solar inverter: the board is a Pylontech low voltage battery.
    Inverter = 1,
    /// A drone's autopilot: the board is a DroneCAN smart battery.
    DroneCan = 2,
}

impl Protocol {
    pub const ALL: [Self; 3] = [Self::Vesc, Self::Inverter, Self::DroneCan];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vesc => "vesc",
            Self::Inverter => "inverter",
            Self::DroneCan => "dronecan",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == s)
    }

    /// The bitrate its devices use unless set otherwise.
    pub const fn default_kbps(self) -> u16 {
        match self {
            Self::Vesc | Self::Inverter => 500,
            Self::DroneCan => 1000,
        }
    }

    /// The board's node ID unless set otherwise.
    pub const fn default_node_id(self) -> u8 {
        match self {
            Self::Vesc | Self::Inverter => 10,
            Self::DroneCan => Settings::AUTO_NODE_ID,
        }
    }

    /// How often the board sends the battery in a second, unless set
    /// otherwise, and at most. An inverter's rate is fixed.
    pub const fn rates_hz(self) -> (u8, u8) {
        match self {
            Self::Vesc | Self::Inverter => (10, 50),
            // Its definition asks for 0.2 to 1 Hz. With 32 cells, 10 Hz
            // already fill a fifth of the slowest bus.
            Self::DroneCan => (1, 10),
        }
    }

    /// The node IDs the board can have on this bus, if it has one.
    pub const fn node_ids(self) -> Option<(u8, u8)> {
        match self {
            // 255 is VESC's broadcast ID.
            Self::Vesc => Some((0, 254)),
            Self::Inverter => None,
            // 0 is anonymous; 126 and 127 are for DroneCAN's own tools.
            Self::DroneCan => Some((1, 125)),
        }
    }
}

/// CAN bitrates to choose from (kbit/s).
pub const BITRATES_KBPS: [u16; 4] = [125, 250, 500, 1000];

/// What an inverter may do with the pack. It charges up to these numbers, so
/// they have no defaults: whoever built the pack has to enter them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Limits {
    /// Charge up to this pack voltage, in tenths of a volt.
    pub charge_dv: u16,
    /// Discharge down to this pack voltage, in tenths of a volt.
    pub discharge_dv: u16,
    /// Most charge current, in tenths of an amp.
    pub charge_da: u16,
    /// Most discharge current, in tenths of an amp.
    pub discharge_da: u16,
}

impl Limits {
    /// The most of any voltage: 32 cells at 4.5 V, more than a BMS here reads.
    pub const MAX_DV: u16 = 1440;
    /// The most of any current.
    pub const MAX_DA: u16 = 5000;

    /// Every limit is entered and in range.
    pub const fn is_complete(&self) -> bool {
        0 < self.discharge_dv
            && self.discharge_dv < self.charge_dv
            && self.charge_da > 0
            && self.discharge_da > 0
            && self.in_range()
    }

    const fn in_range(&self) -> bool {
        self.charge_dv <= Self::MAX_DV
            && self.discharge_dv <= Self::MAX_DV
            && self.charge_da <= Self::MAX_DA
            && self.discharge_da <= Self::MAX_DA
    }
}

/// User settings of the CAN bus, kept in flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Settings {
    /// Send at all.
    pub enabled: bool,
    pub protocol: Protocol,
    /// Our node ID, for a protocol that has them; must differ from every
    /// other device's on the bus. For DroneCAN also [`Self::AUTO_NODE_ID`].
    pub node_id: u8,
    /// Bus bitrate in kbit/s, one of [`BITRATES_KBPS`].
    pub kbps: u16,
    /// Rounds per second for a VESC or an autopilot, up to
    /// [`Protocol::rates_hz`].
    pub rate_hz: u8,
    /// For an autopilot: which of the vehicle's batteries this is.
    pub battery: u8,
    /// For an inverter.
    pub limits: Limits,
}

impl Default for Settings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Settings {
    /// Off: a board that lost its settings must not send a VESC's frames to
    /// whatever else it is wired to.
    pub const DEFAULT: Self = Self {
        enabled: false,
        protocol: Protocol::Vesc,
        node_id: Protocol::Vesc.default_node_id(),
        kbps: Protocol::Vesc.default_kbps(),
        rate_hz: Protocol::Vesc.rates_hz().0,
        battery: 0,
        limits: Limits {
            charge_dv: 0,
            discharge_dv: 0,
            charge_da: 0,
            discharge_da: 0,
        },
    };
    /// The autopilot gives the board its node ID.
    pub const AUTO_NODE_ID: u8 = 0;
    /// Size of the flash record.
    pub const LEN: usize = 18;
    const MAGIC: [u8; 2] = *b"CB";

    /// The board asks the autopilot for its node ID.
    pub fn has_auto_node_id(&self) -> bool {
        self.protocol == Protocol::DroneCan && self.node_id == Self::AUTO_NODE_ID
    }

    /// True if every field is in range, and an inverter that is switched on
    /// has its limits.
    pub fn is_valid(&self) -> bool {
        let id_fits = self.has_auto_node_id()
            || (self.protocol.node_ids())
                .is_none_or(|(min, max)| (min..=max).contains(&self.node_id));
        id_fits
            && BITRATES_KBPS.contains(&self.kbps)
            && (1..=self.protocol.rates_hz().1).contains(&self.rate_hz)
            && self.limits.in_range()
            && (!self.enabled || self.protocol != Protocol::Inverter || self.limits.is_complete())
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let [m0, m1] = Self::MAGIC;
        let [k0, k1] = self.kbps.to_le_bytes();
        let l = &self.limits;
        let [cv0, cv1] = l.charge_dv.to_le_bytes();
        let [dv0, dv1] = l.discharge_dv.to_le_bytes();
        let [ca0, ca1] = l.charge_da.to_le_bytes();
        let [da0, da1] = l.discharge_da.to_le_bytes();
        let mut b = [
            m0,
            m1,
            self.enabled as u8,
            self.protocol as u8,
            self.node_id,
            k0,
            k1,
            self.rate_hz,
            cv0,
            cv1,
            dv0,
            dv1,
            ca0,
            ca1,
            da0,
            da1,
            self.battery,
            0,
        ];
        let [data @ .., sum] = &mut b;
        *sum = checksum(data);
        b
    }

    /// Reads a record written by [`Self::to_bytes`]; `None` for erased flash
    /// or anything invalid.
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let b: &[u8; Self::LEN] = b.first_chunk()?;
        let [data @ .., sum] = b;
        let [m0, m1, on, protocol, node_id, k0, k1, rate_hz, rest @ ..] = data;
        if [*m0, *m1] != Self::MAGIC || *sum != checksum(data) {
            return None;
        }
        let [cv0, cv1, dv0, dv1, ca0, ca1, da0, da1, battery] = *rest;
        let s = Self {
            enabled: *on != 0,
            protocol: Protocol::ALL.into_iter().find(|p| *p as u8 == *protocol)?,
            node_id: *node_id,
            kbps: u16::from_le_bytes([*k0, *k1]),
            rate_hz: *rate_hz,
            battery,
            limits: Limits {
                charge_dv: u16::from_le_bytes([cv0, cv1]),
                discharge_dv: u16::from_le_bytes([dv0, dv1]),
                charge_da: u16::from_le_bytes([ca0, ca1]),
                discharge_da: u16::from_le_bytes([da0, da1]),
            },
        };
        s.is_valid().then_some(s)
    }
}

fn checksum(b: &[u8]) -> u8 {
    b.iter().fold(0x5Au8, |a, &x| a.rotate_left(1) ^ x)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        charge_dv: 560,
        discharge_dv: 480,
        charge_da: 500,
        discharge_da: 1000,
    };

    #[test]
    fn settings_roundtrip() {
        let s = Settings {
            node_id: 42,
            kbps: 250,
            rate_hz: 20,
            protocol: Protocol::Inverter,
            battery: 3,
            limits: LIMITS,
            ..Settings::default()
        };
        let mut b = s.to_bytes();
        assert_eq!(Settings::from_bytes(&b), Some(s));
        assert_eq!(Settings::from_bytes(&[0xFF; Settings::LEN]), None);
        b[4] ^= 1;
        assert_eq!(Settings::from_bytes(&b), None);
        assert!(Settings::default().is_valid());
        assert!(!Settings::default().enabled);
        assert!(!Settings { kbps: 300, ..s }.is_valid());
        let with = |protocol, node_id| Settings {
            protocol,
            node_id,
            rate_hz: 10,
            ..s
        };
        assert!(with(Protocol::Vesc, 0).is_valid());
        assert!(!with(Protocol::Vesc, 255).is_valid());
        // An inverter's bus has no node IDs.
        assert!(with(Protocol::Inverter, 255).is_valid());
        assert!(with(Protocol::DroneCan, 125).is_valid());
        assert!(!with(Protocol::DroneCan, 126).is_valid());
        // Given by the autopilot. A VESC's node 0 is just a node.
        assert!(with(Protocol::DroneCan, 0).has_auto_node_id());
        assert!(with(Protocol::DroneCan, 0).is_valid());
        assert!(!with(Protocol::Vesc, 0).has_auto_node_id());
        let faster = Settings {
            rate_hz: 11,
            ..with(Protocol::DroneCan, 0)
        };
        assert!(!faster.is_valid());
        assert!(!Settings { rate_hz: 0, ..s }.is_valid());
    }

    #[test]
    fn an_inverter_needs_every_limit() {
        let with = |limits| Settings {
            enabled: true,
            protocol: Protocol::Inverter,
            limits,
            ..Settings::default()
        };
        assert!(with(LIMITS).is_valid());
        for missing in [
            Limits {
                charge_dv: 0,
                ..LIMITS
            },
            Limits {
                discharge_dv: 0,
                ..LIMITS
            },
            Limits {
                charge_da: 0,
                ..LIMITS
            },
            Limits {
                discharge_da: 0,
                ..LIMITS
            },
            // Swapped.
            Limits {
                charge_dv: 480,
                discharge_dv: 560,
                ..LIMITS
            },
        ] {
            assert!(!with(missing).is_valid(), "{missing:?}");
            // Switched off, or for a VESC, they don't matter.
            assert!(
                Settings {
                    enabled: false,
                    ..with(missing)
                }
                .is_valid()
            );
            assert!(
                Settings {
                    protocol: Protocol::Vesc,
                    ..with(missing)
                }
                .is_valid()
            );
        }
        let too_much = Limits {
            charge_da: Limits::MAX_DA + 1,
            ..LIMITS
        };
        assert!(
            !Settings {
                enabled: false,
                ..with(too_much)
            }
            .is_valid()
        );
    }

    #[test]
    fn counts_the_nodes_it_saw() {
        let mut seen = SeenNodes::default();
        assert_eq!((seen.count(), seen.contains(7)), (0, false));
        for node in [7, 7, 0, 255] {
            seen.record(node);
        }
        assert_eq!((seen.count(), seen.contains(7)), (3, true));
        (0..=255).for_each(|n| seen.record(n));
        assert_eq!(seen.count(), 255);
    }

    #[test]
    fn a_frame_holds_eight_bytes() {
        assert_eq!(Frame::standard(1, &[1; 12]).data(), [1; 8]);
        assert_eq!(Frame::extended(1, &[]).data(), []);
        assert_ne!(Frame::standard(1, &[]), Frame::extended(1, &[]));
    }

    #[test]
    fn garbage_never_panics() {
        let saved = Settings::default().to_bytes();
        checked_bytes::garbage::feed(&[&saved], |input| {
            assert!(Settings::from_bytes(input).is_none_or(|s| s.is_valid()));
        });
    }
}
