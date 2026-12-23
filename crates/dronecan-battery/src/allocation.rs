//! Asking the autopilot for a node ID: the allocatee's side of
//! `uavcan.protocol.dynamic_node_id.Allocation`, by the rules in its
//! definition.
//!
//! The board has no ID yet, so it asks with anonymous frames, which carry six
//! bytes of its unique ID at most. The allocator repeats what it has so far,
//! the board sends the next part, and once all 16 bytes are there the answer
//! has the node ID in it. All delays are random, so that two boards that ask
//! at once don't stay in step.

use can_bus::{Frame, Id};
use heapless::Vec;

use crate::{DataType, PRIORITY, SERVICE, crc16, source};

const ALLOCATION: DataType = DataType {
    id: 1,
    signature: 0x0B2A_8126_20A1_1D40,
};

pub(crate) const UNIQUE_ID_LEN: usize = 16;
/// Most bytes of the unique ID in one request.
const PART: usize = 6;
/// The definition's ranges for the random delays, in milliseconds.
const REQUEST_MS: (u32, u32) = (600, 1000);
const FOLLOW_UP_MS: (u32, u32) = (0, 400);
/// The highest ID for a device: 126 and 127 are for DroneCAN's tools.
const MAX_NODE_ID: u8 = 125;
/// An answer: node ID, the unique ID, and the checksum in front.
const MAX_ANSWER: usize = 2 + 1 + UNIQUE_ID_LEN;

/// A transfer from an allocator, as far as it has arrived.
#[derive(Debug, Clone, Default)]
struct Incoming {
    from: u8,
    /// The transfer ID, and the toggle bit the next frame needs.
    next: u8,
    bytes: Vec<u8, MAX_ANSWER>,
}

impl Incoming {
    /// Adds a frame; the payload once it was the last of its transfer.
    fn push(&mut self, from: u8, frame: &Frame) -> Option<Vec<u8, MAX_ANSWER>> {
        let (&tail, data) = frame.data().split_last()?;
        let (start, end, rest) = (tail & 0x80 != 0, tail & 0x40 != 0, tail & 0x3F);
        if start {
            *self = Self {
                from,
                next: rest & 0x1F,
                bytes: Vec::new(),
            };
        }
        if from != self.from || rest != self.next || self.bytes.extend_from_slice(data).is_err() {
            // Not the next frame. The transfer can't be completed any more:
            // no source is node 0.
            *self = Self::default();
            return None;
        }
        self.next ^= 0x20;
        if !end {
            return None;
        }
        let whole = core::mem::take(self).bytes;
        if start {
            return Some(whole);
        }
        let (crc, payload) = whole.split_first_chunk()?;
        let seed = crc16(0xFFFF, &ALLOCATION.signature.to_le_bytes());
        (crc16(seed, payload) == u16::from_le_bytes(*crc))
            .then(|| Vec::from_slice(payload).ok())
            .flatten()
    }
}

/// A node ID being asked for.
#[derive(Debug, Clone)]
pub(crate) struct Allocation {
    unique_id: [u8; UNIQUE_ID_LEN],
    random: u32,
    /// When the next request goes out.
    due_ms: u64,
    /// How much of the unique ID the allocator has: the next request starts
    /// there.
    known: usize,
    transfer_id: u8,
    incoming: Incoming,
}

impl Allocation {
    pub(crate) fn new(unique_id: [u8; UNIQUE_ID_LEN], seed: u32, now_ms: u64) -> Self {
        let mut a = Self {
            unique_id,
            // The generator stays at 0 forever.
            random: seed.max(1),
            due_ms: 0,
            known: 0,
            transfer_id: 0,
            incoming: Incoming::default(),
        };
        a.start_over(now_ms);
        a
    }

    pub(crate) fn due_ms(&self) -> u64 {
        self.due_ms
    }

    /// Marsaglia's xorshift: good enough to keep boards apart.
    fn random(&mut self) -> u32 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        self.random
    }

    fn after(&mut self, now_ms: u64, (min, max): (u32, u32)) -> u64 {
        now_ms.saturating_add(u64::from(min + self.random() % (max - min + 1)))
    }

    pub(crate) fn start_over(&mut self, now_ms: u64) {
        self.known = 0;
        self.due_ms = self.after(now_ms, REQUEST_MS);
    }

    /// The request to send now, if one is due.
    pub(crate) fn poll(&mut self, now_ms: u64) -> Option<Frame> {
        if now_ms < self.due_ms {
            return None;
        }
        // Any node ID (0) will do; the lowest bit marks the first part.
        let mut data: Vec<u8, 8> = Vec::new();
        let _ = data.push((self.known == 0) as u8);
        data.extend(self.unique_id.iter().skip(self.known).take(PART).copied());
        let _ = data.push(0xC0 | self.transfer_id);
        self.transfer_id = (self.transfer_id + 1) % 32;
        // An anonymous frame has 14 random bits in its ID in place of a
        // sender, and only the lowest two of the data type.
        let discriminator = self.random() & 0x3FFF;
        let id = PRIORITY << 24 | discriminator << 10 | (ALLOCATION.id as u32 & 3) << 8;
        self.start_over(now_ms);
        Some(Frame::extended(id, &data))
    }

    /// Takes a frame from the bus; the node ID once it has one for us.
    pub(crate) fn receive(&mut self, frame: &Frame, now_ms: u64) -> Option<u8> {
        let Id::Extended(id) = frame.id else {
            return None;
        };
        if id & SERVICE != 0 {
            return None;
        }
        let Some(from) = source(frame) else {
            if id >> 8 & 3 == ALLOCATION.id as u32 & 3 {
                // Somebody else is asking: let them finish.
                self.start_over(now_ms);
            }
            return None;
        };
        if (id >> 8) as u16 != ALLOCATION.id {
            return None;
        }
        let answer = self.incoming.push(from, frame)?;
        self.start_over(now_ms);
        let (&first, known) = answer.split_first()?;
        if known.is_empty() || !self.unique_id.starts_with(known) {
            return None;
        }
        if known.len() < UNIQUE_ID_LEN {
            self.known = known.len();
            self.due_ms = self.after(now_ms, FOLLOW_UP_MS);
            return None;
        }
        Some(first >> 1).filter(|id| (1..=MAX_NODE_ID).contains(id))
    }
}
