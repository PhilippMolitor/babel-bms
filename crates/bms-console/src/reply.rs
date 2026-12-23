//! Replies, board to app.

use core::fmt::{self, Write};

use bms_ble::{Addr, BmsKind};
use bms_core::{BatteryState, DeciCelsius};
use bms_display::Block;
use heapless::Vec;

use crate::codec::{
    DisplayAddr, arg, args, decode, encode_into, kind_str, line, parse_addr, parse_bool,
    parse_kind, word,
};
use crate::command::{parse_via, via_str};
use crate::display::{DisplayStatus, LayoutStatus, parse_block, write_block};
use crate::log::{Level, LogLine};
use crate::{
    CanSettings, HidSettings, Line, LinkSettings, Name, OnBattery, PinSource, Pins, PinsUpdate,
    RelayName, UartProtocol, WifiName,
};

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

/// The Bluetooth passthrough's settings and state, as in a `RELAY` line.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct RelayStatus {
    pub enabled: bool,
    /// The name it advertises (the default one unless `custom`).
    pub name: RelayName,
    /// The name was set in the app.
    pub custom: bool,
    /// Where the PIN a phone app must give comes from.
    pub pin: PinSource,
    /// It advertises right now (on, and the BMS is connected over Bluetooth).
    pub advertising: bool,
    /// A phone app is connected.
    pub app: bool,
}

/// The computer-side settings, as in a `HID` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct HidStatus {
    /// As saved; `enabled` takes effect at the next start.
    pub settings: HidSettings,
    /// The computer is shown a battery right now (since start-up).
    pub active: bool,
}

/// Which feature uses which pins, as in a `PINS` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct PinsStatus {
    /// As saved.
    pub pins: Pins,
    /// The board restarts now to use them.
    pub restart: bool,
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

/// What the board's link to the BMS is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum LinkState {
    /// Not paired, and nothing asked for.
    Idle,
    /// Looking for a BMS to pair with automatically: only firmware from
    /// before pairing became a choice in the app does that.
    Discovering,
    /// Scanning for the app (`SCAN`).
    Scanning,
    /// Trying a BMS for the app (`PAIR`).
    Pairing,
    Connecting,
    Connected,
    /// The paired BMS is password protected and no PIN worked.
    Locked,
}

impl LinkState {
    const ALL: [Self; 7] = [
        Self::Idle,
        Self::Discovering,
        Self::Scanning,
        Self::Pairing,
        Self::Connecting,
        Self::Connected,
        Self::Locked,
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
    /// The BMS in reach can switch its FETs on request (`FET`). Firmware
    /// older than this field can't.
    pub fets: bool,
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
        /// The board the firmware was built for (`esp32s3-supermini`);
        /// empty from firmware older than this field.
        board: Name,
        /// The board sends its log with `LOG on=1` (older firmware doesn't).
        logs: bool,
        /// The board shows the computer a USB battery and answers `HID`.
        /// Boards without USB device support (ESP32-C3) don't; firmware
        /// older than this field always did.
        hid: bool,
        /// The board answers `RELAY` (the Bluetooth passthrough); older
        /// firmware doesn't.
        relay: bool,
        /// The board can drive a display (`DISP`, `LAYOUT`, `BLOCK`); older
        /// firmware can't.
        display: bool,
        /// The board answers `PINS`: features are switched on by giving them
        /// pins. Older firmware has fixed pins.
        pins: bool,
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
    Link(LinkSettings),
    Hid(HidStatus),
    Relay(RelayStatus),
    Display(DisplayStatus),
    Layout(LayoutStatus),
    /// Block `n` of the layout.
    Block(u8, Block),
    Pins(PinsStatus),
    /// A firmware log line (after `LOG on=1`).
    Log(LogLine),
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
            Self::Hello {
                version,
                link,
                board,
                logs,
                hid,
                relay,
                display,
                pins,
            } => {
                w.write_str("HELLO version=")?;
                encode_into(w, version)?;
                w.write_str(" link=")?;
                encode_into(w, link)?;
                w.write_str(" board=")?;
                encode_into(w, board)?;
                write!(
                    w,
                    " logs={} hid={} relay={} pins={} display={}",
                    *logs as u8, *hid as u8, *relay as u8, *pins as u8, *display as u8
                )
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
                }?;
                write!(w, " fets={}", s.fets as u8)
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
            Self::Link(s) => write!(
                w,
                "LINK via={} proto={}",
                via_str(s.wired),
                s.protocol.as_str()
            ),
            Self::Hid(h) => write!(
                w,
                "HID on={} when={} warn={} shut={} active={}",
                h.settings.enabled as u8,
                h.settings.on_battery.as_str(),
                h.settings.warning_percent,
                h.settings.shutdown_percent,
                h.active as u8
            ),
            Self::Relay(r) => {
                write!(w, "RELAY on={} name=", r.enabled as u8)?;
                encode_into(w, &r.name)?;
                write!(
                    w,
                    " custom={} pin={} adv={} app={}",
                    r.custom as u8,
                    r.pin.as_str(),
                    r.advertising as u8,
                    r.app as u8
                )
            }
            Self::Display(d) => {
                w.write_str("DISP")?;
                d.write(w)
            }
            Self::Layout(s) => {
                w.write_str("LAYOUT")?;
                s.write(w)
            }
            Self::Block(n, b) => write_block(w, *n, b),
            Self::Pins(p) => {
                w.write_str("PINS ")?;
                p.pins.write(w)?;
                write!(w, " restart={}", p.restart as u8)
            }
            Self::Log(l) => {
                write!(w, "LOG t={} lvl={} msg=", l.ms, l.level.as_str())?;
                encode_into(w, &l.msg)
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
                // Older firmware sends no board; it was SuperMini only.
                board: arg(l, "board").and_then(decode).unwrap_or_default(),
                logs: arg(l, "logs").and_then(parse_bool).unwrap_or(false),
                // Older firmware ran only on boards with the USB battery.
                hid: arg(l, "hid").and_then(parse_bool).unwrap_or(true),
                relay: arg(l, "relay").and_then(parse_bool).unwrap_or(false),
                display: arg(l, "display").and_then(parse_bool).unwrap_or(false),
                pins: arg(l, "pins").and_then(parse_bool).unwrap_or(false),
            },
            "STATUS" => Self::Status(Status {
                state: LinkState::parse(arg(l, "state")?)?,
                paired: kind_addr(l),
                pin: arg(l, "pin").and_then(parse_bool).unwrap_or(false),
                fets: arg(l, "fets").and_then(parse_bool).unwrap_or(false),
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
            "RELAY" => Self::Relay(RelayStatus {
                enabled: parse_bool(arg(l, "on")?)?,
                name: decode(arg(l, "name")?)?,
                custom: parse_bool(arg(l, "custom")?)?,
                pin: PinSource::parse(arg(l, "pin")?)?,
                advertising: parse_bool(arg(l, "adv")?)?,
                app: parse_bool(arg(l, "app")?)?,
            }),
            "DISP" => Self::Display(DisplayStatus::parse(l)?),
            "LAYOUT" => Self::Layout(LayoutStatus::parse(l)?),
            "BLOCK" => Self::Block(arg(l, "n")?.parse().ok()?, parse_block(l)?),
            "PINS" => Self::Pins(PinsStatus {
                pins: PinsUpdate::parse(|k| arg(l, k))?.apply(Pins::default()),
                restart: parse_bool(arg(l, "restart")?)?,
            }),
            "LINK" => Self::Link(LinkSettings {
                wired: parse_via(arg(l, "via")?)?,
                protocol: UartProtocol::parse(arg(l, "proto")?)?,
            }),
            "HID" => Self::Hid(HidStatus {
                settings: HidSettings {
                    enabled: parse_bool(arg(l, "on")?)?,
                    on_battery: OnBattery::parse(arg(l, "when")?)?,
                    warning_percent: arg(l, "warn")?.parse().ok()?,
                    shutdown_percent: arg(l, "shut")?.parse().ok()?,
                },
                active: parse_bool(arg(l, "active")?)?,
            }),
            "LOG" => Self::Log(LogLine {
                ms: arg(l, "t")?.parse().ok()?,
                level: Level::parse(arg(l, "lvl")?)?,
                msg: decode(arg(l, "msg").unwrap_or(""))?,
            }),
            "OK" => Self::Ok,
            "ERR" => Self::Err(decode(arg(l, "msg").unwrap_or(""))?),
            _ => return None,
        })
    }
}

pub(crate) fn write_list<W: Write, T: fmt::Display>(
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

pub(crate) fn write_data<W: Write>(w: &mut W, s: &BatteryState) -> fmt::Result {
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
    write_list(w, "temps", s.temperatures.iter().map(|t| t.0))?;
    // Only from a BMS that reports its balancer switch.
    if let Some(on) = s.balancer_enabled {
        write!(w, " bal={}", on as u8)?;
    }
    Ok(())
}

pub(crate) fn parse_list<T: core::str::FromStr, const N: usize>(v: &str) -> Option<Vec<T, N>> {
    let mut out = Vec::new();
    for p in v.split(',').filter(|p| !p.is_empty()) {
        out.push(p.parse().ok()?).ok()?;
    }
    Some(out)
}

pub(crate) fn parse_data(l: &str) -> Option<BatteryState> {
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
            "bal" => s.balancer_enabled = Some(parse_bool(v)?),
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
