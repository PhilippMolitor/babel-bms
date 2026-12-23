//! A phone app's requests to a wired JBD BMS.
//!
//! JBD's app speaks the same frames over Bluetooth as the BMS does on its
//! UART, so the board can stand in for a Bluetooth module (`bms_ble::relay`)
//! and pass them on. The wire carries one request and its answer at a time,
//! shared with the board's own polls, so nothing crosses byte by byte:
//! [`AppRequests`] puts the app's writes together into whole requests, the
//! firmware sends each between two polls, and [`AppAnswer`] picks its answer
//! from what comes back.

use bms_jbd::{MAX_FRAME, Reassembler};
use heapless::Vec;

/// One whole request, as it goes on the wire.
pub type Frame = Vec<u8, MAX_FRAME>;

/// Second byte of a request: read a register, or write it.
const READ: u8 = 0xA5;
const WRITE: u8 = 0x5A;

/// Puts an app's writes together into requests.
#[derive(Debug, Default)]
pub struct AppRequests {
    frames: Reassembler<MAX_FRAME>,
}

impl AppRequests {
    pub const fn new() -> Self {
        Self {
            frames: Reassembler::new(),
        }
    }

    /// Whether the start of a request is waiting for the rest. If that
    /// doesn't come soon, [`reset`](Self::reset): otherwise the piece would
    /// swallow the next request.
    pub fn is_partial(&self) -> bool {
        self.frames.is_partial()
    }

    pub fn reset(&mut self) {
        self.frames.reset();
    }

    /// Feeds one write; returns the request it completed. Anything that is
    /// not a valid request is dropped. Apps wait for each answer, so a write
    /// never ends two requests; if one did, the second would be dropped.
    pub fn push(&mut self, write: &[u8]) -> Option<Frame> {
        let mut request = None;
        self.frames.push_raw(write, |raw| {
            if request.is_none() && matches!(raw.get(1), Some(&(READ | WRITE))) {
                request = Vec::from_slice(raw).ok();
            }
        });
        request
    }
}

/// Waits for the answer to one request.
#[derive(Debug)]
pub struct AppAnswer {
    frames: Reassembler<MAX_FRAME>,
    register: Option<u8>,
    answered: bool,
}

impl AppAnswer {
    /// The answer to `request`, a whole request from [`AppRequests`].
    pub fn to(request: &[u8]) -> Self {
        Self {
            frames: Reassembler::new(),
            register: request.get(2).copied(),
            answered: false,
        }
    }

    /// Feeds received bytes. Hands `on_answer` the whole answer once it is
    /// there, also one with an error status (the app shows it), and returns
    /// `true` from then on. Answers for another register, such as a late one
    /// to a poll, don't count.
    pub fn push(&mut self, data: &[u8], mut on_answer: impl FnMut(&[u8])) -> bool {
        let (register, answered) = (self.register, &mut self.answered);
        self.frames.push_raw(data, |raw| {
            if !*answered && raw.get(1).copied() == register {
                *answered = true;
                on_answer(raw);
            }
        });
        self.answered
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec::Vec as StdVec;

    use bms_jbd::{Register, checksum, mos_control_request, read_request};

    use super::*;

    const CELLS: [u8; 15] = [
        0xDD, 0x04, 0x00, 0x08, 0x0D, 0x66, 0x0D, 0x61, 0x0D, 0x68, 0x0D, 0x59, 0xFE, 0x3C, 0x77,
    ];

    /// A frame with the given two bytes after the start.
    fn frame(a: u8, b: u8, data: &[u8]) -> StdVec<u8> {
        let mut f = std::vec![0xDD, a, b, data.len() as u8];
        f.extend_from_slice(data);
        let chk = checksum(&f[2..]);
        f.extend_from_slice(&chk.to_be_bytes());
        f.push(0x77);
        f
    }

    fn answer(request: &[u8], received: &[u8]) -> StdVec<StdVec<u8>> {
        let mut a = AppAnswer::to(request);
        let mut out = StdVec::new();
        for c in received.chunks(7) {
            a.push(c, |f| out.push(f.to_vec()));
        }
        out
    }

    #[test]
    fn reads_and_writes_pass_unchanged() {
        let mut r = AppRequests::new();
        let read = read_request(Register::CellVoltages);
        assert_eq!(r.push(&read).unwrap(), read);
        let write = mos_control_request(true, false);
        assert_eq!(r.push(&write).unwrap(), write);
        assert!(!r.is_partial());
    }

    #[test]
    fn a_request_split_over_writes_goes_out_whole() {
        // The longest frame there is.
        let long = frame(WRITE, 0xA0, &[0x31; 255]);
        assert_eq!(long.len(), MAX_FRAME);
        let mut r = AppRequests::new();
        let (start, end) = long.split_at(260);
        for piece in start.chunks(20) {
            assert_eq!(r.push(piece), None);
            assert!(r.is_partial());
        }
        assert_eq!(r.push(end).unwrap(), long[..]);
    }

    #[test]
    fn half_a_request_does_not_swallow_the_next_after_a_reset() {
        let read = read_request(Register::BasicInfo);
        let mut r = AppRequests::new();
        assert_eq!(r.push(&[0xDD, WRITE, 0xA0, 200, 1]), None);
        r.reset();
        assert_eq!(r.push(&read).unwrap(), read);
    }

    #[test]
    fn only_valid_requests_reach_the_wire() {
        let mut r = AppRequests::new();
        assert_eq!(r.push(b"AT+NAME?\r\n"), None);
        // An answer is not a request.
        assert_eq!(r.push(&CELLS), None);
        let mut bad = read_request(Register::BasicInfo);
        bad[5] ^= 1;
        assert_eq!(r.push(&bad), None);
    }

    #[test]
    fn the_app_gets_the_answer_to_its_request_only() {
        let basic = frame(0x03, 0, &[7; 27]);
        let late_poll = [&basic[..], &CELLS].concat();
        let request = read_request(Register::CellVoltages);
        assert_eq!(answer(&request, &late_poll), [CELLS]);
        // A damaged answer is dropped, not passed on.
        let mut bad = CELLS;
        bad[6] ^= 1;
        assert!(answer(&request, &bad).is_empty());
        // Only the first counts.
        assert_eq!(answer(&request, &[CELLS, CELLS].concat()), [CELLS]);
    }

    #[test]
    fn errors_and_long_answers_reach_the_app() {
        let refused = frame(0xE1, 0x80, &[]);
        assert_eq!(
            answer(&mos_control_request(true, true), &refused),
            [refused.as_slice()]
        );
        let long = frame(0xA0, 0, &[0x42; 255]);
        assert_eq!(answer(&frame(READ, 0xA0, &[]), &long), [long.as_slice()]);
    }

    #[test]
    fn hostile_bytes_never_panic() {
        let read = read_request(Register::BasicInfo);
        let valid: [&[u8]; 2] = [&read, &CELLS];
        let mut r = AppRequests::new();
        checked_bytes::garbage::feed(&valid, |input| {
            if let Some(f) = r.push(input) {
                assert!(matches!(f[1], READ | WRITE));
            }
            AppAnswer::to(input).push(input, |f| assert_eq!(f[0], 0xDD));
        });
    }
}
