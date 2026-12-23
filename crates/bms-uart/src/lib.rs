//! A wired UART link to the BMS, as an alternative to Bluetooth.
//!
//! - [`LinkSettings`]: which link the board uses (Bluetooth or UART) and,
//!   for UART, which protocol the BMS speaks. Saved in flash.
//! - [`Poller`]: one poll cycle as a sans-IO state machine. The firmware
//!   sends [`Poller::request`], feeds what comes back to [`Poller::push`]
//!   until it says the request is answered (or a timeout passes, then
//!   [`Poller::timed_out`]), and reads the result from [`Poller::finish`].
//! - [`app`]: a phone app's own requests, sent to the BMS between polls.
//!
//! Both protocols run at [`BAUD`] 8N1.
//!
//! The BMS's UART ground is the pack's B-, on the cell side of the low-side
//! FETs. If the computer runs from the same pack, wiring it straight to the
//! board bridges the FETs and defeats over-current and short-circuit
//! protection: the link must go through a digital isolator (see
//! `docs/wiring.md`).
#![no_std]

pub mod app;

use bms_core::{BatteryState, FetUpdate, MAX_CELLS};
use bms_daly::a5::{self, DataId};
use bms_jbd::{BasicInfo, MosControl, Reassembler, Register, parse_cell_voltages, read_request};
use heapless::Vec;

/// Bit rate of both protocols (8N1).
pub const BAUD: u32 = 9600;

/// The protocol spoken on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Protocol {
    /// JBD / Xiaoxiang: the same `DD .. 77` frames as over Bluetooth.
    #[default]
    Jbd,
    /// Daly's older `A5` frames (also answered by many smart Daly boards).
    DalyA5,
}

impl Protocol {
    pub const ALL: [Self; 2] = [Self::Jbd, Self::DalyA5];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Jbd => "jbd",
            Self::DalyA5 => "daly",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == s)
    }
}

/// How the board reaches the BMS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LinkSettings {
    /// Wired UART instead of Bluetooth.
    pub wired: bool,
    /// The UART protocol, kept while on Bluetooth.
    pub protocol: Protocol,
}

impl LinkSettings {
    pub const LEN: usize = 5;
    const MAGIC: [u8; 2] = *b"LK";

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [
            Self::MAGIC[0],
            Self::MAGIC[1],
            self.wired as u8,
            self.protocol as u8,
            0,
        ];
        b[4] = checksum(&b[..4]);
        b
    }

    /// `None` for erased, foreign or damaged bytes.
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let b: &[u8; Self::LEN] = b.first_chunk()?;
        if b[..2] != Self::MAGIC || b[4] != checksum(&b[..4]) || b[2] > 1 {
            return None;
        }
        Some(Self {
            wired: b[2] == 1,
            protocol: *Protocol::ALL.get(b[3] as usize)?,
        })
    }
}

fn checksum(b: &[u8]) -> u8 {
    b.iter().fold(0xA7u8, |a, &x| a.rotate_left(1) ^ x)
}

/// Bytes of one request.
pub type Request = Vec<u8, { a5::FRAME_LEN }>;

/// Tries at reading the Daly rated capacity (`0x50`), which some boards
/// don't answer, before full capacity is worked out from SoC instead.
const RATED_TRIES: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Jbd(Register),
    Daly(DataId),
}

const JBD_STEPS: [Step; 2] = [
    Step::Jbd(Register::BasicInfo),
    Step::Jbd(Register::CellVoltages),
];
const DALY_STEPS: [Step; 6] = [
    Step::Daly(DataId::Rated),
    Step::Daly(DataId::Soc),
    Step::Daly(DataId::Mos),
    Step::Daly(DataId::Status),
    Step::Daly(DataId::Cells),
    Step::Daly(DataId::Temps),
];

/// One poll cycle after another; see the crate docs.
#[derive(Debug)]
pub struct Poller {
    protocol: Protocol,
    /// Index into the protocol's steps.
    step: usize,
    /// The current step got its answer.
    answered: bool,
    /// Some step of this cycle got an answer.
    heard: bool,
    jbd: Reassembler<128>,
    basic: Option<BasicInfo>,
    cells: Option<Vec<u16, MAX_CELLS>>,
    daly: a5::Reader,
    cycle: a5::Cycle,
    /// Index into [`a5::HOST_ADDRS`].
    daly_addr: usize,
    rated_mah: Option<u32>,
    rated_tries: u8,
    jbd_mos: MosControl,
}

impl Poller {
    pub fn new(protocol: Protocol) -> Self {
        Self {
            protocol,
            step: 0,
            answered: false,
            heard: false,
            jbd: Reassembler::new(),
            basic: None,
            cells: None,
            daly: a5::Reader::new(),
            cycle: a5::Cycle::new(),
            daly_addr: 0,
            rated_mah: None,
            rated_tries: 0,
            jbd_mos: MosControl::new(),
        }
    }

    pub fn protocol(&self) -> Protocol {
        self.protocol
    }

    fn steps(&self) -> &'static [Step] {
        match self.protocol {
            Protocol::Jbd => &JBD_STEPS,
            Protocol::DalyA5 => &DALY_STEPS,
        }
    }

    fn current(&self) -> Option<Step> {
        self.steps().get(self.step).copied()
    }

    /// Whether this step is worth sending in this cycle.
    fn wanted(&self, s: Step) -> bool {
        match s {
            Step::Daly(DataId::Rated) => self.rated_mah.is_none() && self.rated_tries < RATED_TRIES,
            Step::Daly(DataId::Temps) => self.cycle.has_sensors(),
            _ => true,
        }
    }

    /// Steps that may go unanswered without failing the cycle.
    fn optional(s: Step) -> bool {
        s == Step::Daly(DataId::Rated)
    }

    /// The next request of this cycle, or `None` once the cycle is over
    /// (then call [`finish`](Self::finish)). Clear the receive buffer
    /// before sending it: bytes from an earlier answer don't count.
    pub fn request(&mut self) -> Option<Request> {
        while let Some(s) = self.current() {
            if self.wanted(s) {
                break;
            }
            self.step += 1;
        }
        self.answered = false;
        self.jbd.reset();
        self.daly.reset();
        match self.current()? {
            Step::Jbd(r) => Vec::from_slice(&read_request(r)).ok(),
            Step::Daly(id) => {
                if id == DataId::Rated {
                    self.rated_tries = self.rated_tries.saturating_add(1);
                }
                let addr = a5::HOST_ADDRS.get(self.daly_addr).copied().unwrap_or(0x80);
                Vec::from_slice(&a5::request(addr, id)).ok()
            }
        }
    }

    /// Feeds received bytes. `true` once the current request is answered;
    /// the next [`request`](Self::request) moves on.
    pub fn push(&mut self, data: &[u8]) -> bool {
        let Some(step) = self.current() else {
            return true;
        };
        if self.answered {
            return true;
        }
        match step {
            Step::Jbd(reg) => {
                let (mut basic, mut cells) = (None, None);
                self.jbd.push(data, |f| {
                    if f.register != reg as u8 {
                        return;
                    }
                    match reg {
                        Register::BasicInfo => basic = Some(BasicInfo::parse(f.data).ok()),
                        Register::CellVoltages => cells = Some(parse_cell_voltages(f.data).ok()),
                        Register::HardwareVersion => {}
                    }
                });
                // A valid frame with a payload we can't read still ends the
                // wait: asking again won't change it.
                if let Some(b) = basic {
                    self.basic = b;
                    self.answered = true;
                }
                if let Some(c) = cells {
                    self.cells = c;
                    self.answered = true;
                }
            }
            Step::Daly(id) => {
                let (cycle, rated) = (&mut self.cycle, &mut self.rated_mah);
                let mut got = false;
                self.daly.push(data, |f| {
                    if id == DataId::Rated {
                        if f.id == DataId::Rated as u8 {
                            *rated = a5::parse_rated(&f);
                            got = true;
                        }
                    } else if cycle.apply(id, &f) {
                        got = true;
                    }
                });
                if got {
                    self.heard = true;
                }
                self.answered = match id {
                    DataId::Rated => got,
                    _ => self.cycle.complete(id),
                };
            }
        }
        if self.answered {
            self.heard = true;
            self.step += 1;
        }
        self.answered
    }

    /// The writes that switch the FETs as `update` asks, given the last
    /// reading. Send them between poll cycles; their answers need no
    /// reading, the next cycle shows the result.
    pub fn fet_requests(&mut self, update: FetUpdate, reading: &BatteryState) -> Vec<Request, 2> {
        let mut out = Vec::new();
        match self.protocol {
            Protocol::Jbd => {
                // JBD has no balancer write; a request for that alone writes nothing.
                if update.has_fets() {
                    let f = self.jbd_mos.request(update, reading);
                    let _ = out.push(Vec::from_slice(&f).unwrap_or_default());
                }
            }
            Protocol::DalyA5 => {
                let addr = a5::HOST_ADDRS.get(self.daly_addr).copied().unwrap_or(0x80);
                for (charge, on) in [(true, update.charge), (false, update.discharge)] {
                    if let Some(on) = on {
                        let f = a5::mos_request(addr, charge, on);
                        let _ = out.push(Vec::from_slice(&f).unwrap_or_default());
                    }
                }
            }
        }
        out
    }

    /// The current request went unanswered. `true` if the cycle goes on
    /// (the request was optional), `false` if it failed (call
    /// [`finish`](Self::finish)).
    pub fn timed_out(&mut self) -> bool {
        match self.current() {
            Some(s) if Self::optional(s) => {
                self.step += 1;
                true
            }
            _ => false,
        }
    }

    /// Ends the cycle and starts the next: the pack state if every answer
    /// came in, else `None`.
    pub fn finish(&mut self) -> Option<BatteryState> {
        let state = match self.protocol {
            Protocol::Jbd => match (self.basic.take(), self.cells.take()) {
                (Some(b), Some(cells)) => {
                    let mut s = BatteryState::default();
                    b.apply(&mut s);
                    s.cell_mv = cells;
                    Some(s)
                }
                _ => None,
            },
            Protocol::DalyA5 => self.cycle.state(self.rated_mah),
        };
        // A Daly board that never answers may want the other host address.
        if self.protocol == Protocol::DalyA5 && !self.heard {
            self.daly_addr = (self.daly_addr + 1) % a5::HOST_ADDRS.len();
            self.rated_tries = 0;
        }
        self.cycle.reset();
        self.step = 0;
        self.heard = false;
        self.answered = false;
        state
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec::Vec as StdVec;

    use super::*;

    #[test]
    fn settings_roundtrip_and_reject_junk() {
        for wired in [false, true] {
            for protocol in Protocol::ALL {
                let s = LinkSettings { wired, protocol };
                assert_eq!(LinkSettings::from_bytes(&s.to_bytes()), Some(s));
                assert_eq!(Protocol::parse(protocol.as_str()), Some(protocol));
            }
        }
        assert_eq!(LinkSettings::from_bytes(&[0xFF; 8]), None);
        assert_eq!(LinkSettings::from_bytes(&[0; 8]), None);
        assert_eq!(LinkSettings::from_bytes(b"LK"), None);
        let mut b = LinkSettings::default().to_bytes();
        b[3] = 9;
        b[4] = checksum(&b[..4]);
        assert_eq!(LinkSettings::from_bytes(&b), None);
        assert!(!LinkSettings::default().wired);
    }

    /// Captured over BLE (aiobmsble test suite); UART carries the same frames.
    const JBD_BASIC: [u8; 36] = [
        0xDD, 0x03, 0x00, 0x1D, 0x06, 0x18, 0xFE, 0xE1, 0x01, 0xF2, 0x01, 0xF4, 0x00, 0x2A, 0x2C,
        0x7C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x64, 0x03, 0x04, 0x03, 0x0B, 0x8B, 0x0B,
        0x8A, 0x0B, 0x84, 0xF8, 0x84, 0x77,
    ];
    const JBD_CELLS: [u8; 15] = [
        0xDD, 0x04, 0x00, 0x08, 0x0D, 0x66, 0x0D, 0x61, 0x0D, 0x68, 0x0D, 0x59, 0xFE, 0x3C, 0x77,
    ];

    /// Runs one cycle against `bms`, which maps a request to its answer
    /// (`None`: silence). Answers arrive a few bytes at a time.
    fn cycle(
        p: &mut Poller,
        mut bms: impl FnMut(&[u8]) -> Option<StdVec<u8>>,
    ) -> (Option<BatteryState>, StdVec<StdVec<u8>>) {
        let mut sent = StdVec::new();
        while let Some(req) = p.request() {
            sent.push(req.to_vec());
            let answered = match bms(&req) {
                Some(bytes) => bytes.chunks(4).any(|c| p.push(c)),
                None => false,
            };
            if !answered && !p.timed_out() {
                break;
            }
        }
        (p.finish(), sent)
    }

    #[test]
    fn jbd_cycle() {
        let mut p = Poller::new(Protocol::Jbd);
        let (s, sent) = cycle(&mut p, |req| {
            Some(match req[2] {
                0x03 => [&[0x00, 0x13][..], &JBD_BASIC].concat(),
                0x04 => JBD_CELLS.to_vec(),
                _ => return None,
            })
        });
        assert_eq!(sent.len(), 2);
        let s = s.unwrap();
        assert_eq!(s.voltage_mv, 15_600);
        assert_eq!(s.cell_mv.as_slice(), &[3430, 3425, 3432, 3417]);
        assert_eq!(s.temperatures.len(), 3);
    }

    #[test]
    fn jbd_silence_fails_the_cycle_without_asking_for_cells() {
        let mut p = Poller::new(Protocol::Jbd);
        let (s, sent) = cycle(&mut p, |_| None);
        assert_eq!((s, sent.len()), (None, 1));
        // The next cycle starts over.
        let (s, _) = cycle(&mut p, |req| match req[2] {
            0x03 => Some(JBD_BASIC.to_vec()),
            _ => Some(JBD_CELLS.to_vec()),
        });
        assert!(s.is_some());
    }

    #[test]
    fn jbd_answer_to_another_register_does_not_count() {
        let mut p = Poller::new(Protocol::Jbd);
        let (s, sent) = cycle(&mut p, |_| Some(JBD_CELLS.to_vec()));
        assert_eq!((s, sent.len()), (None, 1));
    }

    fn daly_answer(req: &[u8]) -> Option<StdVec<u8>> {
        let all = bms_daly_frames();
        let out: StdVec<u8> = all
            .iter()
            .filter(|f| f[2] == req[2])
            .flat_map(|f| f.iter().copied())
            .collect();
        (!out.is_empty()).then_some(out)
    }

    /// A 7-cell pack with two sensors (as in `bms_daly::a5`'s tests).
    fn bms_daly_frames() -> StdVec<[u8; 13]> {
        let answer = |id: u8, data: [u8; 8]| {
            let mut f = [0u8; 13];
            f[..4].copy_from_slice(&[0xA5, 0x01, id, 8]);
            f[4..12].copy_from_slice(&data);
            f[12] = a5::sum8(&f[..12]);
            f
        };
        std::vec![
            answer(0x90, [0x01, 0x07, 0, 0, 0x75, 0x49, 0x03, 0x10]),
            answer(0x93, [2, 1, 1, 5, 0, 0, 0x3D, 0x40]),
            answer(0x94, [7, 2, 0, 1, 0, 0, 42, 0]),
            answer(0x95, [1, 0x0E, 0xD8, 0x0E, 0xD9, 0x0E, 0xDA, 0]),
            answer(0x95, [2, 0x0E, 0xDB, 0x0E, 0xDC, 0x0E, 0xDD, 0]),
            answer(0x95, [3, 0x0E, 0xDE, 0, 0, 0, 0, 0]),
            answer(0x96, [1, 65, 63, 0, 0, 0, 0, 0]),
        ]
    }

    #[test]
    fn daly_cycle_skips_rated_capacity_after_a_few_tries() {
        let mut p = Poller::new(Protocol::DalyA5);
        for i in 0..5 {
            let (s, sent) = cycle(&mut p, daly_answer);
            let ids: StdVec<u8> = sent.iter().map(|r| r[2]).collect();
            if i < RATED_TRIES {
                assert_eq!(ids, [0x50, 0x90, 0x93, 0x94, 0x95, 0x96]);
            } else {
                assert_eq!(ids, [0x90, 0x93, 0x94, 0x95, 0x96]);
            }
            assert!(sent.iter().all(|r| r[1] == 0x80));
            let s = s.unwrap();
            assert_eq!(s.cell_mv.len(), 7);
            assert_eq!(s.current_ma, -2_500);
            assert_eq!(s.full_charge_mah, 20_000);
        }
    }

    #[test]
    fn daly_rated_capacity_is_used_and_asked_once() {
        let mut p = Poller::new(Protocol::DalyA5);
        let bms = |req: &[u8]| match req[2] {
            0x50 => {
                let mut f = [0xA5, 0x01, 0x50, 8, 0, 0, 0x50, 0x14, 0, 0, 0x0C, 0xE4, 0];
                f[12] = a5::sum8(&f[..12]);
                Some(f.to_vec())
            }
            _ => daly_answer(req),
        };
        let (s, _) = cycle(&mut p, bms);
        assert_eq!(s.unwrap().design_mah, 20_500);
        let (s, sent) = cycle(&mut p, bms);
        assert_eq!(sent[0][2], 0x90);
        assert_eq!(s.unwrap().full_charge_mah, 20_500);
    }

    #[test]
    fn daly_silence_tries_the_other_host_address() {
        let mut p = Poller::new(Protocol::DalyA5);
        let (s, sent) = cycle(&mut p, |_| None);
        assert_eq!(s, None);
        // Rated capacity is optional, SoC is not.
        assert_eq!(
            sent.iter().map(|r| r[2]).collect::<StdVec<_>>(),
            [0x50, 0x90]
        );
        assert_eq!(sent[0][1], 0x80);
        // Only answers to 0x40.
        let (s, sent) = cycle(&mut p, |req| {
            if req[1] == 0x40 {
                daly_answer(req)
            } else {
                None
            }
        });
        assert!(sent.iter().all(|r| r[1] == 0x40));
        assert!(s.is_some());
        // A board that answers keeps its address.
        let (_, sent) = cycle(&mut p, daly_answer);
        assert!(sent.iter().all(|r| r[1] == 0x40));
    }

    #[test]
    fn daly_without_sensors_skips_temperatures() {
        let mut p = Poller::new(Protocol::DalyA5);
        let bms = |req: &[u8]| {
            if req[2] == 0x94 {
                let mut f = [0xA5, 0x01, 0x94, 8, 7, 0, 0, 1, 0, 0, 42, 0, 0];
                f[12] = a5::sum8(&f[..12]);
                return Some(f.to_vec());
            }
            daly_answer(req)
        };
        let (s, sent) = cycle(&mut p, bms);
        assert!(!sent.iter().any(|r| r[2] == 0x96));
        assert!(s.unwrap().temperatures.is_empty());
    }

    #[test]
    fn fet_writes_per_protocol() {
        let reading = BatteryState {
            charge_fet_on: true,
            discharge_fet_on: true,
            ..Default::default()
        };
        let dsg_off = FetUpdate {
            charge: None,
            discharge: Some(false),
            balancer: None,
        };
        let mut jbd = Poller::new(Protocol::Jbd);
        let w = jbd.fet_requests(dsg_off, &reading);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0][..], bms_jbd::mos_control_request(true, false));
        assert!(jbd.fet_requests(FetUpdate::default(), &reading).is_empty());
        let bal_only = FetUpdate {
            balancer: Some(false),
            ..FetUpdate::default()
        };
        assert!(jbd.fet_requests(bal_only, &reading).is_empty());
        assert!(
            Poller::new(Protocol::DalyA5)
                .fet_requests(bal_only, &reading)
                .is_empty()
        );

        let mut daly = Poller::new(Protocol::DalyA5);
        let both = FetUpdate {
            charge: Some(true),
            discharge: Some(false),
            balancer: None,
        };
        let w = daly.fet_requests(both, &reading);
        assert_eq!(w.len(), 2);
        assert_eq!(w[0][..], a5::mos_request(a5::HOST_ADDRS[0], true, true));
        assert_eq!(w[1][..], a5::mos_request(a5::HOST_ADDRS[0], false, false));
    }

    #[test]
    fn hostile_bytes_never_panic() {
        let daly = bms_daly_frames().concat();
        let settings = LinkSettings {
            wired: true,
            protocol: Protocol::DalyA5,
        }
        .to_bytes();
        let valid: [&[u8]; 4] = [&JBD_BASIC, &JBD_CELLS, &daly, &settings];
        checked_bytes::garbage::feed(&valid, |input| {
            // One poller per protocol, kept across inputs: what one answer
            // leaves behind meets the next.
            for protocol in Protocol::ALL {
                let mut p = Poller::new(protocol);
                let _ = cycle(&mut p, |_| Some(input.to_vec()));
                let _ = cycle(&mut p, |_| Some(input.to_vec()));
            }
            let _ = LinkSettings::from_bytes(input);
        });
    }
}
