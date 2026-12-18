//! The setup protocol spoken over the board's USB serial port.
//!
//! The setup web app (Web Serial) sends commands, the board answers with
//! replies and, while watching, a `DATA` line per reading. Both directions
//! are text lines ending in `\n`, so the port can also be used from any
//! serial terminal (any baud rate).
//!
//! A line is a word followed by `key=value` pairs. Values are
//! percent-encoded (`%20` for a space), so names and PINs may hold any byte.
//!
//! Commands (app to board):
//!
//! | Line | Does |
//! |---|---|
//! | `HELLO` | → `HELLO version=.. link=ble\|uart` |
//! | `STATUS` | → `STATUS ..` (also sent on every change) |
//! | `SCAN secs=8` | scan for BMSes: one `DEV ..` per BMS, then `SCAN count=N` |
//! | `PAIR kind=jbd addr=A4:C1:37:12:34:56 rnd=0 pin=123456` | connect, unlock, read once; on success save → `PAIR ok=1 ..` or `PAIR ok=0 reason=..` |
//! | `FORGET` | drop the pairing and stop pairing automatically until the next `PAIR` or reboot |
//! | `WATCH on=1` | send `DATA ..` lines with every reading (`on=0` stops) |
//! | `BOOTLOADER` | restart into the chip's download mode (for a firmware update) |
//! | `CAN` | → `CAN ..`: VESC BMS emulation settings and bus state |
//! | `CAN on=1 id=10 kbps=500 hz=10` | change and save any of those settings → `CAN ..` |
//! | `WIFI` | → `WIFI name=.. secured=0\|1 custom=0\|1 on=0\|1`: the hotspot's name, whether it has a password, whether the name was set, whether it is on |
//! | `WIFI name=Garage%20pack pass=secret123` | change and save either (empty `name` = default, empty `pass` = open); used from the next hotspot start → `WIFI ..` |
//!
//! The same lines travel over the board's WiFi hotspot, one per WebSocket
//! text message.
//!
//! Errors come back as `ERR msg=..`.
#![no_std]

use core::fmt::{self, Write};

use bms_ble::{Addr, BmsKind, Pin};
use bms_core::{BatteryState, DeciCelsius};
use heapless::{String, Vec};
pub use onboard_web::wifi::{Name as WifiName, Pass as WifiPass};
pub use vesc_can::Settings as CanSettings;

/// Longest line either side sends (a `DATA` line with 32 cells fits).
pub const MAX_LINE: usize = 512;
pub type Line = String<MAX_LINE>;
pub type Name = String<32>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    UnknownCommand,
    /// A required `key=value` is missing or malformed.
    BadArgument,
    TooLong,
}

impl Error {
    pub fn as_str(self) -> &'static str {
        match self {
            Error::UnknownCommand => "unknown command",
            Error::BadArgument => "bad or missing argument",
            Error::TooLong => "line too long",
        }
    }
}

// --- encoding helpers ------------------------------------------------------

fn encode_into<W: Write>(w: &mut W, value: &str) -> fmt::Result {
    for b in value.bytes() {
        if b.is_ascii_graphic() && b != b'%' && b != b'=' {
            w.write_char(b as char)?;
        } else {
            write!(w, "%{b:02X}")?;
        }
    }
    Ok(())
}

/// Decodes a percent-encoded value.
pub fn decode<const N: usize>(value: &str) -> Option<String<N>> {
    let mut out: Vec<u8, N> = Vec::new();
    let b = value.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let byte = if b[i] == b'%' {
            let hex = core::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            i += 3;
            u8::from_str_radix(hex, 16).ok()?
        } else {
            i += 1;
            b[i - 1]
        };
        out.push(byte).ok()?;
    }
    String::from_utf8(out).ok()
}

/// The `key=value` pairs of a line after its first word.
fn args(line: &str) -> impl Iterator<Item = (&str, &str)> {
    line.split_ascii_whitespace()
        .skip(1)
        .filter_map(|t| t.split_once('='))
}

fn arg<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    args(line).find(|(k, _)| *k == key).map(|(_, v)| v)
}

fn word(line: &str) -> &str {
    line.split_ascii_whitespace().next().unwrap_or("")
}

pub fn kind_str(k: BmsKind) -> &'static str {
    match k {
        BmsKind::Jbd => "jbd",
        BmsKind::Jk => "jk",
        BmsKind::Daly => "daly",
        BmsKind::Ant => "ant",
    }
}

pub fn parse_kind(s: &str) -> Option<BmsKind> {
    match s {
        "jbd" => Some(BmsKind::Jbd),
        "jk" => Some(BmsKind::Jk),
        "daly" => Some(BmsKind::Daly),
        "ant" => Some(BmsKind::Ant),
        _ => None,
    }
}

/// `A4:C1:37:12:34:56` (display order) for an on-air address.
#[derive(Debug)]
pub struct DisplayAddr(pub Addr);

impl fmt::Display for DisplayAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, b) in self.0.display().iter().enumerate() {
            if i > 0 {
                f.write_char(':')?;
            }
            write!(f, "{b:02X}")?;
        }
        Ok(())
    }
}

/// Parses `A4:C1:37:12:34:56` into an on-air address.
pub fn parse_addr(s: &str, random: bool) -> Option<Addr> {
    let mut bytes = [0u8; 6];
    let mut parts = s.split(':');
    for b in bytes.iter_mut().rev() {
        let p = parts.next()?;
        if p.len() != 2 {
            return None;
        }
        *b = u8::from_str_radix(p, 16).ok()?;
    }
    parts.next().is_none().then_some(Addr { bytes, random })
}

fn parse_bool(s: &str) -> Option<bool> {
    match s {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

fn line(f: impl FnOnce(&mut Line) -> fmt::Result) -> Line {
    let mut l = Line::new();
    // A line that doesn't fit is cut; MAX_LINE is sized for the longest one.
    let _ = f(&mut l);
    let _ = l.push('\n');
    l
}

// --- commands --------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Command {
    Hello,
    Status,
    Scan {
        secs: u8,
    },
    Pair {
        kind: BmsKind,
        addr: Addr,
        pin: Option<Pin>,
    },
    Forget,
    Watch(bool),
    Bootloader,
    /// `CAN` alone reads the CAN settings; with arguments it changes them.
    Can(CanUpdate),
    /// `WIFI` alone reads the hotspot settings; with arguments it changes them.
    Wifi(WifiUpdate),
}

/// Changes to the hotspot settings; `None` keeps a setting as it is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct WifiUpdate {
    /// Empty: back to the default name.
    pub name: Option<WifiName>,
    /// Empty: an open network.
    pub pass: Option<WifiPass>,
}

impl WifiUpdate {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The hotspot's settings and state, as in a `WIFI` line.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct WifiStatus {
    /// The name it uses (the default one unless `custom`).
    pub name: WifiName,
    /// It has a password (WPA2); else it is open.
    pub secured: bool,
    /// The name was set in the app.
    pub custom: bool,
    /// The hotspot is on right now.
    pub on: bool,
}

/// Changes to the CAN settings; `None` keeps a setting as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanUpdate {
    pub enabled: Option<bool>,
    pub node_id: Option<u8>,
    pub kbps: Option<u16>,
    pub rate_hz: Option<u8>,
}

impl CanUpdate {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `settings` with these changes, if the result is valid.
    pub fn apply(&self, settings: CanSettings) -> Option<CanSettings> {
        let s = CanSettings {
            enabled: self.enabled.unwrap_or(settings.enabled),
            node_id: self.node_id.unwrap_or(settings.node_id),
            kbps: self.kbps.unwrap_or(settings.kbps),
            rate_hz: self.rate_hz.unwrap_or(settings.rate_hz),
        };
        s.is_valid().then_some(s)
    }
}

impl Command {
    pub const DEFAULT_SCAN_SECS: u8 = 8;
    pub const MAX_SCAN_SECS: u8 = 30;

    pub fn parse(l: &str) -> Result<Self, Error> {
        let l = l.trim();
        Ok(match word(l) {
            "HELLO" => Self::Hello,
            "STATUS" => Self::Status,
            "SCAN" => Self::Scan {
                secs: match arg(l, "secs") {
                    None => Self::DEFAULT_SCAN_SECS,
                    Some(s) => s
                        .parse::<u8>()
                        .ok()
                        .filter(|s| (1..=Self::MAX_SCAN_SECS).contains(s))
                        .ok_or(Error::BadArgument)?,
                },
            },
            "PAIR" => {
                let kind = arg(l, "kind")
                    .and_then(parse_kind)
                    .ok_or(Error::BadArgument)?;
                let random = arg(l, "rnd")
                    .and_then(parse_bool)
                    .ok_or(Error::BadArgument)?;
                let addr = arg(l, "addr")
                    .and_then(|a| parse_addr(a, random))
                    .ok_or(Error::BadArgument)?;
                let pin = match arg(l, "pin") {
                    None | Some("") => None,
                    Some(p) => Some(decode(p).ok_or(Error::BadArgument)?),
                };
                Self::Pair { kind, addr, pin }
            }
            "FORGET" => Self::Forget,
            "WATCH" => Self::Watch(
                arg(l, "on")
                    .and_then(parse_bool)
                    .ok_or(Error::BadArgument)?,
            ),
            "BOOTLOADER" => Self::Bootloader,
            "CAN" => {
                fn num<T: core::str::FromStr>(l: &str, k: &str) -> Result<Option<T>, Error> {
                    arg(l, k)
                        .map(|v| v.parse().map_err(|_| Error::BadArgument))
                        .transpose()
                }
                let u = CanUpdate {
                    enabled: arg(l, "on")
                        .map(|v| parse_bool(v).ok_or(Error::BadArgument))
                        .transpose()?,
                    node_id: num(l, "id")?,
                    kbps: num(l, "kbps")?,
                    rate_hz: num(l, "hz")?,
                };
                if u.apply(CanSettings::default()).is_none() {
                    return Err(Error::BadArgument);
                }
                Self::Can(u)
            }
            "WIFI" => {
                let name = match arg(l, "name") {
                    None => None,
                    Some(v) => Some(
                        decode::<{ onboard_web::wifi::MAX_NAME }>(v)
                            .filter(|n| onboard_web::wifi::valid_name(n))
                            .ok_or(Error::BadArgument)?,
                    ),
                };
                let pass = match arg(l, "pass") {
                    None => None,
                    Some(v) => Some(
                        decode::<{ onboard_web::wifi::MAX_PASS }>(v)
                            .filter(|p| onboard_web::wifi::valid_pass(p))
                            .ok_or(Error::BadArgument)?,
                    ),
                };
                Self::Wifi(WifiUpdate { name, pass })
            }
            _ => return Err(Error::UnknownCommand),
        })
    }

    pub fn to_line(&self) -> Line {
        line(|w| match self {
            Self::Hello => w.write_str("HELLO"),
            Self::Status => w.write_str("STATUS"),
            Self::Scan { secs } => write!(w, "SCAN secs={secs}"),
            Self::Pair { kind, addr, pin } => {
                write!(
                    w,
                    "PAIR kind={} addr={} rnd={}",
                    kind_str(*kind),
                    DisplayAddr(*addr),
                    addr.random as u8
                )?;
                if let Some(p) = pin {
                    w.write_str(" pin=")?;
                    encode_into(w, p)?;
                }
                Ok(())
            }
            Self::Forget => w.write_str("FORGET"),
            Self::Watch(on) => write!(w, "WATCH on={}", *on as u8),
            Self::Bootloader => w.write_str("BOOTLOADER"),
            Self::Can(u) => {
                w.write_str("CAN")?;
                if let Some(v) = u.enabled {
                    write!(w, " on={}", v as u8)?;
                }
                if let Some(v) = u.node_id {
                    write!(w, " id={v}")?;
                }
                if let Some(v) = u.kbps {
                    write!(w, " kbps={v}")?;
                }
                if let Some(v) = u.rate_hz {
                    write!(w, " hz={v}")?;
                }
                Ok(())
            }
            Self::Wifi(u) => {
                w.write_str("WIFI")?;
                if let Some(n) = &u.name {
                    w.write_str(" name=")?;
                    encode_into(w, n)?;
                }
                if let Some(p) = &u.pass {
                    w.write_str(" pass=")?;
                    encode_into(w, p)?;
                }
                Ok(())
            }
        })
    }
}

/// What the CAN side is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum CanBus {
    /// Emulation switched off in the settings.
    Off,
    /// On, but no BMS data to send yet.
    Waiting,
    /// Telemetry goes out and is acknowledged.
    Ok,
    /// Frames aren't acknowledged: nothing else on the bus, wrong bitrate,
    /// or the transceiver isn't wired up.
    NoAck,
    /// Too many errors: the controller went bus-off and is recovering.
    BusOff,
}

impl CanBus {
    const ALL: [Self; 5] = [
        Self::Off,
        Self::Waiting,
        Self::Ok,
        Self::NoAck,
        Self::BusOff,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Waiting => "waiting",
            Self::Ok => "ok",
            Self::NoAck => "no-ack",
            Self::BusOff => "bus-off",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// Settings and state of the VESC BMS emulation, as in a `CAN` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanStatus {
    pub settings: CanSettings,
    pub bus: CanBus,
    /// Another device on the bus sends with our node ID.
    pub id_conflict: bool,
    /// VESC controllers heard on the bus (node IDs that sent a status).
    pub vescs: u8,
}

// --- replies ---------------------------------------------------------------

/// What the board's Bluetooth side is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum LinkState {
    /// Not paired and not looking (after `FORGET`).
    Idle,
    /// Looking for a BMS to pair with automatically.
    Discovering,
    /// Scanning for the app (`SCAN`).
    Scanning,
    /// Trying a BMS for the app (`PAIR`).
    Pairing,
    Connecting,
    Connected,
    /// The paired BMS is password protected and no PIN worked.
    Locked,
    /// Wired UART build.
    Uart,
}

impl LinkState {
    const ALL: [Self; 8] = [
        Self::Idle,
        Self::Discovering,
        Self::Scanning,
        Self::Pairing,
        Self::Connecting,
        Self::Connected,
        Self::Locked,
        Self::Uart,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Discovering => "discovering",
            Self::Scanning => "scanning",
            Self::Pairing => "pairing",
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Locked => "locked",
            Self::Uart => "uart",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// The board's state, as in a `STATUS` line.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Status {
    pub state: LinkState,
    pub paired: Option<(BmsKind, Addr)>,
    /// A PIN is saved with the pairing.
    pub pin: bool,
}

/// Why a `PAIR` failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum PairError {
    /// Couldn't connect (out of range, or another device is connected).
    Connect,
    /// The device lacks the BMS's Bluetooth service.
    NotABms,
    /// Connected, but no valid data came back.
    NoData,
    /// Password protected, and neither the given PIN nor the factory PINs worked.
    WrongPin,
    /// A Bluetooth error, or it took too long.
    Failed,
}

impl PairError {
    const ALL: [Self; 5] = [
        Self::Connect,
        Self::NotABms,
        Self::NoData,
        Self::WrongPin,
        Self::Failed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::NotABms => "not-a-bms",
            Self::NoData => "no-data",
            Self::WrongPin => "wrong-pin",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Reply {
    Hello {
        version: Name,
        link: Name,
    },
    Status(Status),
    /// A BMS seen during `SCAN`.
    Device {
        kind: BmsKind,
        addr: Addr,
        rssi: i8,
        name: Name,
    },
    ScanDone {
        count: u8,
    },
    Paired {
        kind: BmsKind,
        addr: Addr,
        /// The BMS needed a PIN (now saved).
        pin: bool,
    },
    PairFailed(PairError),
    Data(BatteryState),
    Can(CanStatus),
    Wifi(WifiStatus),
    Ok,
    Err(Name),
}

impl Reply {
    pub fn error(msg: &str) -> Self {
        let mut n = Name::new();
        for c in msg.chars() {
            if n.push(c).is_err() {
                break;
            }
        }
        Self::Err(n)
    }

    pub fn to_line(&self) -> Line {
        line(|w| match self {
            Self::Hello { version, link } => {
                w.write_str("HELLO version=")?;
                encode_into(w, version)?;
                w.write_str(" link=")?;
                encode_into(w, link)
            }
            Self::Status(s) => {
                write!(w, "STATUS state={}", s.state.as_str())?;
                match s.paired {
                    Some((kind, addr)) => write!(
                        w,
                        " kind={} addr={} rnd={} pin={}",
                        kind_str(kind),
                        DisplayAddr(addr),
                        addr.random as u8,
                        s.pin as u8
                    ),
                    None => w.write_str(" kind=none"),
                }
            }
            Self::Device {
                kind,
                addr,
                rssi,
                name,
            } => {
                write!(
                    w,
                    "DEV kind={} addr={} rnd={} rssi={} name=",
                    kind_str(*kind),
                    DisplayAddr(*addr),
                    addr.random as u8,
                    rssi
                )?;
                encode_into(w, name)
            }
            Self::ScanDone { count } => write!(w, "SCAN count={count}"),
            Self::Paired { kind, addr, pin } => write!(
                w,
                "PAIR ok=1 kind={} addr={} rnd={} pin={}",
                kind_str(*kind),
                DisplayAddr(*addr),
                addr.random as u8,
                *pin as u8
            ),
            Self::PairFailed(e) => write!(w, "PAIR ok=0 reason={}", e.as_str()),
            Self::Data(s) => write_data(w, s),
            Self::Can(c) => write!(
                w,
                "CAN on={} id={} kbps={} hz={} bus={} conflict={} vescs={}",
                c.settings.enabled as u8,
                c.settings.node_id,
                c.settings.kbps,
                c.settings.rate_hz,
                c.bus.as_str(),
                c.id_conflict as u8,
                c.vescs
            ),
            Self::Wifi(s) => {
                w.write_str("WIFI name=")?;
                encode_into(w, &s.name)?;
                write!(
                    w,
                    " secured={} custom={} on={}",
                    s.secured as u8, s.custom as u8, s.on as u8
                )
            }
            Self::Ok => w.write_str("OK"),
            Self::Err(m) => {
                w.write_str("ERR msg=")?;
                encode_into(w, m)
            }
        })
    }

    pub fn parse(l: &str) -> Option<Self> {
        let l = l.trim();
        let kind_addr = |l: &str| -> Option<(BmsKind, Addr)> {
            let kind = parse_kind(arg(l, "kind")?)?;
            let random = parse_bool(arg(l, "rnd")?)?;
            Some((kind, parse_addr(arg(l, "addr")?, random)?))
        };
        Some(match word(l) {
            "HELLO" => Self::Hello {
                version: decode(arg(l, "version")?)?,
                link: decode(arg(l, "link")?)?,
            },
            "STATUS" => Self::Status(Status {
                state: LinkState::parse(arg(l, "state")?)?,
                paired: kind_addr(l),
                pin: arg(l, "pin").and_then(parse_bool).unwrap_or(false),
            }),
            "DEV" => {
                let (kind, addr) = kind_addr(l)?;
                Self::Device {
                    kind,
                    addr,
                    rssi: arg(l, "rssi")?.parse().ok()?,
                    name: decode(arg(l, "name").unwrap_or(""))?,
                }
            }
            "SCAN" => Self::ScanDone {
                count: arg(l, "count")?.parse().ok()?,
            },
            "PAIR" if arg(l, "ok") == Some("1") => {
                let (kind, addr) = kind_addr(l)?;
                Self::Paired {
                    kind,
                    addr,
                    pin: parse_bool(arg(l, "pin")?)?,
                }
            }
            "PAIR" => Self::PairFailed(PairError::parse(arg(l, "reason")?)?),
            "DATA" => Self::Data(parse_data(l)?),
            "CAN" => Self::Can(CanStatus {
                settings: CanSettings {
                    enabled: parse_bool(arg(l, "on")?)?,
                    node_id: arg(l, "id")?.parse().ok()?,
                    kbps: arg(l, "kbps")?.parse().ok()?,
                    rate_hz: arg(l, "hz")?.parse().ok()?,
                },
                bus: CanBus::parse(arg(l, "bus")?)?,
                id_conflict: parse_bool(arg(l, "conflict")?)?,
                vescs: arg(l, "vescs")?.parse().ok()?,
            }),
            "WIFI" => Self::Wifi(WifiStatus {
                name: decode(arg(l, "name")?)?,
                secured: parse_bool(arg(l, "secured")?)?,
                custom: parse_bool(arg(l, "custom")?)?,
                on: parse_bool(arg(l, "on")?)?,
            }),
            "OK" => Self::Ok,
            "ERR" => Self::Err(decode(arg(l, "msg").unwrap_or(""))?),
            _ => return None,
        })
    }
}

fn write_list<W: Write, T: fmt::Display>(
    w: &mut W,
    key: &str,
    items: impl Iterator<Item = T>,
) -> fmt::Result {
    write!(w, " {key}=")?;
    for (i, v) in items.enumerate() {
        if i > 0 {
            w.write_char(',')?;
        }
        write!(w, "{v}")?;
    }
    Ok(())
}

fn write_data<W: Write>(w: &mut W, s: &BatteryState) -> fmt::Result {
    write!(
        w,
        "DATA mv={} ma={} soc={} rem={} full={} design={} cycles={} chg={} dsg={} fault={}",
        s.voltage_mv,
        s.current_ma,
        s.soc_percent,
        s.remaining_mah,
        s.full_charge_mah,
        s.design_mah,
        s.cycle_count,
        s.charge_fet_on as u8,
        s.discharge_fet_on as u8,
        s.faults.any() as u8
    )?;
    write_list(w, "cells", s.cell_mv.iter())?;
    write_list(w, "temps", s.temperatures.iter().map(|t| t.0))
}

fn parse_list<T: core::str::FromStr, const N: usize>(v: &str) -> Option<Vec<T, N>> {
    let mut out = Vec::new();
    for p in v.split(',').filter(|p| !p.is_empty()) {
        out.push(p.parse().ok()?).ok()?;
    }
    Some(out)
}

fn parse_data(l: &str) -> Option<BatteryState> {
    let mut s = BatteryState::default();
    for (k, v) in args(l) {
        let n = || v.parse::<u32>().ok();
        match k {
            "mv" => s.voltage_mv = n()?,
            "ma" => s.current_ma = v.parse().ok()?,
            "soc" => s.soc_percent = v.parse().ok()?,
            "rem" => s.remaining_mah = n()?,
            "full" => s.full_charge_mah = n()?,
            "design" => s.design_mah = n()?,
            "cycles" => s.cycle_count = v.parse().ok()?,
            "chg" => s.charge_fet_on = parse_bool(v)?,
            "dsg" => s.discharge_fet_on = parse_bool(v)?,
            // The app only needs to know whether any fault is set.
            "fault" => s.faults.frontend_error = parse_bool(v)?,
            "cells" => s.cell_mv = parse_list(v)?,
            "temps" => {
                let t: Vec<i16, { bms_core::MAX_TEMPS }> = parse_list(v)?;
                s.temperatures = t.into_iter().map(DeciCelsius).collect();
            }
            _ => {}
        }
    }
    Some(s)
}

/// Splits a byte stream into lines. Overlong lines are dropped whole.
#[derive(Debug, Default)]
pub struct LineReader {
    buf: Vec<u8, MAX_LINE>,
    overflow: bool,
}

impl LineReader {
    pub const fn new() -> Self {
        Self {
            buf: Vec::new(),
            overflow: false,
        }
    }

    /// Feeds bytes; calls `f` with each complete line (without `\r\n`), or
    /// with `Err` for a line that was too long.
    pub fn push(&mut self, data: &[u8], mut f: impl FnMut(Result<&str, Error>)) {
        for &b in data {
            match b {
                b'\n' | b'\r' => {
                    if self.overflow {
                        f(Err(Error::TooLong));
                    } else if !self.buf.is_empty() {
                        match core::str::from_utf8(&self.buf) {
                            Ok(s) => f(Ok(s)),
                            Err(_) => f(Err(Error::BadArgument)),
                        }
                    }
                    self.buf.clear();
                    self.overflow = false;
                }
                _ if self.overflow => {}
                _ => {
                    if self.buf.push(b).is_err() {
                        self.overflow = true;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec as StdVec;

    const A: Addr = Addr {
        bytes: [0x56, 0x34, 0x12, 0x37, 0xC1, 0xA4],
        random: true,
    };

    fn roundtrip_cmd(c: Command) {
        let l = c.to_line();
        assert!(l.ends_with('\n'));
        assert_eq!(Command::parse(&l), Ok(c), "{l}");
    }

    fn roundtrip_reply(r: Reply) {
        let l = r.to_line();
        assert_eq!(Reply::parse(&l), Some(r), "{l}");
    }

    #[test]
    fn commands() {
        roundtrip_cmd(Command::Hello);
        roundtrip_cmd(Command::Status);
        roundtrip_cmd(Command::Scan { secs: 5 });
        roundtrip_cmd(Command::Forget);
        roundtrip_cmd(Command::Watch(true));
        roundtrip_cmd(Command::Bootloader);
        roundtrip_cmd(Command::Can(CanUpdate::default()));
        roundtrip_cmd(Command::Can(CanUpdate {
            enabled: Some(false),
            node_id: Some(42),
            kbps: Some(250),
            rate_hz: Some(20),
        }));
        roundtrip_cmd(Command::Can(CanUpdate {
            node_id: Some(3),
            ..Default::default()
        }));
        assert_eq!(Command::parse("CAN kbps=300"), Err(Error::BadArgument));
        assert_eq!(Command::parse("CAN id=255"), Err(Error::BadArgument));
        assert_eq!(Command::parse("CAN hz=0"), Err(Error::BadArgument));
        assert_eq!(Command::parse("CAN on=x"), Err(Error::BadArgument));
        roundtrip_cmd(Command::Pair {
            kind: BmsKind::Jbd,
            addr: A,
            pin: Some(Pin::try_from("12 3=%x").unwrap()),
        });
        roundtrip_cmd(Command::Pair {
            kind: BmsKind::Jk,
            addr: A,
            pin: None,
        });
        assert_eq!(
            Command::parse("PAIR kind=jbd addr=A4:C1:37:12:34:56 rnd=1 pin=123456"),
            Ok(Command::Pair {
                kind: BmsKind::Jbd,
                addr: A,
                pin: Some(Pin::try_from("123456").unwrap())
            })
        );
        assert_eq!(
            Command::parse("SCAN"),
            Ok(Command::Scan {
                secs: Command::DEFAULT_SCAN_SECS
            })
        );
        assert_eq!(Command::parse("SCAN secs=99"), Err(Error::BadArgument));
        assert_eq!(Command::parse("PAIR kind=jbd"), Err(Error::BadArgument));
        for k in [BmsKind::Jbd, BmsKind::Jk, BmsKind::Daly, BmsKind::Ant] {
            assert_eq!(parse_kind(kind_str(k)), Some(k));
        }
        assert_eq!(Command::parse("FLY"), Err(Error::UnknownCommand));
        assert_eq!(Command::parse("  STATUS\r"), Ok(Command::Status));
    }

    #[test]
    fn wifi() {
        roundtrip_cmd(Command::Wifi(WifiUpdate::default()));
        roundtrip_cmd(Command::Wifi(WifiUpdate {
            name: Some("Garage pack=1%".try_into().unwrap()),
            pass: Some("my secret pass".try_into().unwrap()),
        }));
        // Empty values: default name, open network.
        assert_eq!(
            Command::parse("WIFI name= pass="),
            Ok(Command::Wifi(WifiUpdate {
                name: Some(WifiName::new()),
                pass: Some(WifiPass::new()),
            }))
        );
        assert_eq!(Command::parse("WIFI pass=short"), Err(Error::BadArgument));
        assert_eq!(
            Command::parse(&std::format!("WIFI name={}", "n".repeat(33))),
            Err(Error::BadArgument)
        );
        assert_eq!(Command::parse("WIFI name=a%0Ab"), Err(Error::BadArgument));
        roundtrip_reply(Reply::Wifi(WifiStatus {
            name: "BabelBMS 1A2B".try_into().unwrap(),
            secured: true,
            custom: false,
            on: true,
        }));
    }

    #[test]
    fn replies() {
        roundtrip_reply(Reply::Hello {
            version: Name::try_from("v0.3.0").unwrap(),
            link: Name::try_from("ble").unwrap(),
        });
        roundtrip_reply(Reply::Status(Status {
            state: LinkState::Connected,
            paired: Some((BmsKind::Jbd, A)),
            pin: true,
        }));
        roundtrip_reply(Reply::Status(Status {
            state: LinkState::Idle,
            paired: None,
            pin: false,
        }));
        roundtrip_reply(Reply::Device {
            kind: BmsKind::Jk,
            addr: A,
            rssi: -71,
            name: Name::try_from("JK B2A 24S").unwrap(),
        });
        roundtrip_reply(Reply::ScanDone { count: 3 });
        roundtrip_reply(Reply::Paired {
            kind: BmsKind::Jbd,
            addr: A,
            pin: false,
        });
        roundtrip_reply(Reply::PairFailed(PairError::WrongPin));
        roundtrip_reply(Reply::Ok);
        roundtrip_reply(Reply::error("unknown command"));
        roundtrip_reply(Reply::Can(CanStatus {
            settings: CanSettings::default(),
            bus: CanBus::NoAck,
            id_conflict: true,
            vescs: 2,
        }));
    }

    #[test]
    fn data() {
        let mut s = BatteryState {
            voltage_mv: 13_284,
            current_ma: -2_150,
            remaining_mah: 80_000,
            full_charge_mah: 100_000,
            design_mah: 100_000,
            soc_percent: 80,
            cycle_count: 12,
            charge_fet_on: true,
            discharge_fet_on: true,
            ..Default::default()
        };
        s.cell_mv = (0..32).map(|i| 3300 + i).collect();
        s.temperatures = [215, -45, 300].map(DeciCelsius).into_iter().collect();
        let l = Reply::Data(s.clone()).to_line();
        assert!(l.len() < MAX_LINE, "{}", l.len());
        assert!(l.ends_with('\n'));
        assert_eq!(Reply::parse(&l), Some(Reply::Data(s)));
    }

    #[test]
    fn line_reader() {
        let mut r = LineReader::new();
        let mut got: StdVec<std::string::String> = StdVec::new();
        let mut feed = |r: &mut LineReader, d: &[u8]| {
            r.push(d, |l| {
                got.push(match l {
                    Ok(s) => s.into(),
                    Err(e) => e.as_str().into(),
                })
            })
        };
        feed(&mut r, b"HE");
        feed(&mut r, b"LLO\r\nSTATUS\n\n");
        feed(&mut r, &[b'x'; MAX_LINE + 5]);
        feed(&mut r, b"\nOK\n");
        assert_eq!(got, ["HELLO", "STATUS", "line too long", "OK"]);
    }

    #[test]
    fn addr_format() {
        let mut s: String<20> = String::new();
        write!(s, "{}", DisplayAddr(A)).unwrap();
        assert_eq!(s, "A4:C1:37:12:34:56");
        assert_eq!(parse_addr("A4:C1:37:12:34", false), None);
        assert_eq!(parse_addr("A4:C1:37:12:34:56:78", false), None);
    }
}
