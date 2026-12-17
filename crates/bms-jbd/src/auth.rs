//! Password unlock for JBD Bluetooth modules.
//!
//! Newer JBD modules (2023+) ignore every read until the client has
//! authenticated. The flow, as implemented by syssi/esphome-jbd-bms:
//!
//! 1. Send the app key (`0x15`, `"000000"`). The answer says whether a
//!    password is set: `0x02` = no password, `0x00` = password required.
//! 2. Ask for a random byte (`0x17`).
//! 3. Send the 6-character user password (`0x18`), each byte encrypted as
//!    `(mac[i] ^ pin[i]) + random`. `0x00` = accepted.
//! 4. Ask for a new random byte and send the fixed root password (`0x1D`)
//!    encrypted the same way. `0x00` = authenticated.
//!
//! `mac` is the BMS's Bluetooth address in display order (as printed,
//! most significant byte first), i.e. the on-air little-endian bytes
//! reversed.
//!
//! Auth frames are `FF AA <cmd> <len> <data..> <sum8(cmd..data)>`, without
//! the `0x77` end byte, and always fit in one notification.
//!
//! [`Unlock`] is a sans-IO state machine: the caller writes the frames it
//! returns and feeds every notification back in.

use heapless::Vec;

pub const START: [u8; 2] = [0xFF, 0xAA];
pub const CMD_APP_KEY: u8 = 0x15;
pub const CMD_RANDOM: u8 = 0x17;
pub const CMD_PASSWORD: u8 = 0x18;
pub const CMD_ROOT_PASSWORD: u8 = 0x1D;

/// Length of a JBD user password.
pub const PIN_LEN: usize = 6;
/// Factory passwords, most common first.
pub const DEFAULT_PINS: [&str; 3] = ["123456", "123123", "000000"];

const APP_KEY: &[u8; 6] = b"000000";
const ROOT_PASSWORD: &[u8; 15] = b"JBDbtpwd!@#2023";

/// Longest auth frame we send (the root password).
pub const MAX_FRAME: usize = 5 + ROOT_PASSWORD.len();
pub type AuthFrame = Vec<u8, MAX_FRAME>;

fn sum8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |a, &b| a.wrapping_add(b))
}

/// Builds an auth frame.
pub fn frame(cmd: u8, data: &[u8]) -> AuthFrame {
    let mut f = AuthFrame::new();
    // Capacity holds every frame this module builds; longer data is a bug.
    assert!(data.len() + 5 <= MAX_FRAME);
    let _ = f.extend_from_slice(&START);
    let _ = f.push(cmd);
    let _ = f.push(data.len() as u8);
    let _ = f.extend_from_slice(data);
    let _ = f.push(sum8(&f[2..]));
    f
}

fn encrypt<const N: usize>(mac: &[u8; 6], secret: &[u8; N], random: u8) -> [u8; N] {
    let mut out = [0u8; N];
    for (i, (o, &s)) in out.iter_mut().zip(secret).enumerate() {
        let m = mac.get(i).copied().unwrap_or(0);
        *o = (m ^ s).wrapping_add(random);
    }
    out
}

pub fn app_key() -> AuthFrame {
    frame(CMD_APP_KEY, APP_KEY)
}

pub fn get_random() -> AuthFrame {
    frame(CMD_RANDOM, &[])
}

pub fn password(mac: &[u8; 6], pin: &[u8; PIN_LEN], random: u8) -> AuthFrame {
    frame(CMD_PASSWORD, &encrypt(mac, pin, random))
}

pub fn root_password(mac: &[u8; 6], random: u8) -> AuthFrame {
    frame(CMD_ROOT_PASSWORD, &encrypt(mac, ROOT_PASSWORD, random))
}

/// A decoded auth answer: the command it answers and its first data byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Reply {
    pub cmd: u8,
    pub value: u8,
}

/// Decodes one notification as an auth answer. Data frames (`DD ..`) and
/// corrupt frames give `None`.
pub fn parse(data: &[u8]) -> Option<Reply> {
    if data.len() < 6 || data[..2] != START {
        return None;
    }
    let len = data[3] as usize;
    let end = 4 + len;
    if len == 0 || data.len() <= end || sum8(&data[2..end]) != data[end] {
        return None;
    }
    Some(Reply {
        cmd: data[2],
        value: data[4],
    })
}

/// Result of an unlock attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Outcome {
    /// The BMS has no password; reads work as is.
    NoPassword,
    /// The PIN was accepted.
    Unlocked,
    /// The PIN was rejected; try the next one.
    WrongPin,
    /// The BMS answered something unexpected.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    AppKey,
    Random,
    Password,
    RootRandom,
    Root,
    Done(Outcome),
}

/// What to do after feeding a reply to [`Unlock::on_reply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Write this frame and keep listening.
    Send(AuthFrame),
    /// The attempt is over.
    Done(Outcome),
    /// The reply was not for us (e.g. a late data frame); keep listening.
    Ignore,
}

/// One unlock attempt with one PIN.
#[derive(Debug, Clone)]
pub struct Unlock {
    mac: [u8; 6],
    pin: [u8; PIN_LEN],
    state: State,
}

impl Unlock {
    /// Starts an attempt; write the returned frame (the app key) first.
    /// `mac` is in display order, see the module docs.
    pub fn start(mac: [u8; 6], pin: [u8; PIN_LEN]) -> (Self, AuthFrame) {
        let me = Self {
            mac,
            pin,
            state: State::AppKey,
        };
        (me, app_key())
    }

    pub fn outcome(&self) -> Option<Outcome> {
        match self.state {
            State::Done(o) => Some(o),
            _ => None,
        }
    }

    pub fn on_reply(&mut self, r: Reply) -> Step {
        let (next, step) = match (self.state, r.cmd, r.value) {
            (State::AppKey, CMD_APP_KEY, 0x02) => (
                State::Done(Outcome::NoPassword),
                Step::Done(Outcome::NoPassword),
            ),
            (State::AppKey, CMD_APP_KEY, 0x00) => (State::Random, Step::Send(get_random())),
            (State::Random, CMD_RANDOM, rnd) => (
                State::Password,
                Step::Send(password(&self.mac, &self.pin, rnd)),
            ),
            (State::Password, CMD_PASSWORD, 0x00) => (State::RootRandom, Step::Send(get_random())),
            (State::Password, CMD_PASSWORD, _) => (
                State::Done(Outcome::WrongPin),
                Step::Done(Outcome::WrongPin),
            ),
            (State::RootRandom, CMD_RANDOM, rnd) => {
                (State::Root, Step::Send(root_password(&self.mac, rnd)))
            }
            (State::Root, CMD_ROOT_PASSWORD, 0x00) => (
                State::Done(Outcome::Unlocked),
                Step::Done(Outcome::Unlocked),
            ),
            (State::Done(_), ..) => return Step::Ignore,
            (State::AppKey | State::Password | State::Root, c, _)
                if c == CMD_APP_KEY || c == CMD_PASSWORD || c == CMD_ROOT_PASSWORD =>
            {
                (State::Done(Outcome::Failed), Step::Done(Outcome::Failed))
            }
            _ => return Step::Ignore,
        };
        self.state = next;
        step
    }
}

/// Converts on-air (little-endian) address bytes to display order.
pub fn display_order(on_air: [u8; 6]) -> [u8; 6] {
    let mut m = on_air;
    m.reverse();
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: [u8; 6] = [0xA4, 0xC1, 0x37, 0x12, 0x34, 0x56];

    fn reply(cmd: u8, value: u8) -> Reply {
        let f = frame(cmd, &[value]);
        parse(&f).unwrap()
    }

    #[test]
    fn app_key_frame_matches_esphome() {
        assert_eq!(
            app_key().as_slice(),
            &[
                0xFF, 0xAA, 0x15, 0x06, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x3B
            ]
        );
        assert_eq!(get_random().as_slice(), &[0xFF, 0xAA, 0x17, 0x00, 0x17]);
    }

    #[test]
    fn password_encryption() {
        let f = password(&MAC, b"123456", 0x10);
        assert_eq!(f.len(), 11);
        assert_eq!(f[4], (0xA4 ^ b'1').wrapping_add(0x10));
        assert_eq!(f[9], (0x56 ^ b'6').wrapping_add(0x10));
        let r = root_password(&MAC, 0xF0);
        assert_eq!(r.len(), 20);
        assert_eq!(r[3], 15);
        // bytes past the MAC use 0
        assert_eq!(r[4 + 6], b'w'.wrapping_add(0xF0));
        assert_eq!(r[19], sum8(&r[2..19]));
    }

    #[test]
    fn parse_rejects_junk() {
        assert_eq!(parse(&[0xDD, 0x03, 0, 0, 0, 0]), None);
        let mut f = frame(CMD_PASSWORD, &[1]);
        assert_eq!(
            parse(&f),
            Some(Reply {
                cmd: 0x18,
                value: 1
            })
        );
        let n = f.len();
        f[n - 1] ^= 1;
        assert_eq!(parse(&f), None);
    }

    #[test]
    fn full_unlock() {
        let (mut u, first) = Unlock::start(MAC, *b"123123");
        assert_eq!(first, app_key());
        assert_eq!(u.on_reply(reply(CMD_APP_KEY, 0)), Step::Send(get_random()));
        assert_eq!(
            u.on_reply(reply(CMD_RANDOM, 7)),
            Step::Send(password(&MAC, b"123123", 7))
        );
        assert_eq!(u.on_reply(reply(CMD_PASSWORD, 0)), Step::Send(get_random()));
        assert_eq!(
            u.on_reply(reply(CMD_RANDOM, 9)),
            Step::Send(root_password(&MAC, 9))
        );
        assert_eq!(
            u.on_reply(reply(CMD_ROOT_PASSWORD, 0)),
            Step::Done(Outcome::Unlocked)
        );
        assert_eq!(u.outcome(), Some(Outcome::Unlocked));
    }

    #[test]
    fn no_password_and_wrong_pin() {
        let (mut u, _) = Unlock::start(MAC, *b"123456");
        assert_eq!(
            u.on_reply(reply(CMD_APP_KEY, 2)),
            Step::Done(Outcome::NoPassword)
        );
        let (mut u, _) = Unlock::start(MAC, *b"123456");
        u.on_reply(reply(CMD_APP_KEY, 0));
        u.on_reply(reply(CMD_RANDOM, 1));
        assert_eq!(
            u.on_reply(reply(CMD_PASSWORD, 1)),
            Step::Done(Outcome::WrongPin)
        );
        // stray answers are ignored
        let (mut u, _) = Unlock::start(MAC, *b"123456");
        assert_eq!(u.on_reply(reply(CMD_RANDOM, 1)), Step::Ignore);
        assert_eq!(
            u.on_reply(reply(CMD_APP_KEY, 1)),
            Step::Done(Outcome::Failed)
        );
    }

    #[test]
    fn mac_order() {
        assert_eq!(display_order([1, 2, 3, 4, 5, 6]), [6, 5, 4, 3, 2, 1]);
    }
}
