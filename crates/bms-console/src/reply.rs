//! Replies, board to app.

use core::fmt::{self, Write};

use bms_ble::{Addr, BmsKind};
use bms_core::{BatteryState, DeciCelsius, Flow};
use bms_display::Block;
use core::net::Ipv4Addr;
use heapless::Vec;
use onboard_web::home::{HostName, Network};

use crate::alarms::AlarmsStatus;
use crate::codec::{
    DisplayAddr, arg, args, decode, encode_into, kind_str, line, parse_addr, parse_bool,
    parse_kind, word,
};
use crate::command::{parse_via, via_str};
use crate::display::{DisplayStatus, LayoutStatus, parse_block, write_block};
use crate::log::{Level, LogLine};
use crate::secrets::Secret;
use crate::{
    BthomeKey, CanLimits, CanProtocol, CanSettings, Groups, HidSettings, Line, LinkSettings,
    MqttStatus, Name, NutStatus, OnBattery, PinSource, Pins, PinsUpdate, RelayName, UartProtocol,
    WifiName,
};

/// The hotspot's settings and state, as in a `HOTSPOT` line.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct HotspotStatus {
    /// The name it uses (the default one unless `custom`).
    pub name: WifiName,
    /// It has a password (WPA2); else it is open.
    pub secured: bool,
    /// The name was set in the app.
    pub custom: bool,
    /// The hotspot is on right now.
    pub on: bool,
}

/// How far the board is with joining the home network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum WifiState {
    /// Switched off in the settings.
    Off,
    Joining,
    /// On the network, with an address.
    Joined,
    /// The network refused the password.
    WrongPassword,
    /// The network isn't in range.
    NotFound,
    /// On the network, but it gave the board no address.
    NoAddress,
    /// Anything else; the log has the reason.
    Failed,
}

impl WifiState {
    /// `state=`, and `reason=` where the state alone doesn't say enough.
    fn as_strs(self) -> (&'static str, Option<&'static str>) {
        match self {
            Self::Off => ("off", None),
            Self::Joining => ("joining", None),
            Self::Joined => ("joined", None),
            Self::WrongPassword => ("wrong-password", None),
            Self::NotFound => ("not-found", None),
            Self::NoAddress => ("failed", Some("no-address")),
            Self::Failed => ("failed", None),
        }
    }

    fn parse(state: &str, reason: Option<&str>) -> Option<Self> {
        [
            Self::Off,
            Self::Joining,
            Self::Joined,
            Self::WrongPassword,
            Self::NotFound,
            Self::NoAddress,
            Self::Failed,
        ]
        .into_iter()
        .find(|v| v.as_strs() == (state, reason))
    }
}

/// The home network's settings and state, as in a `WIFI` line. The password
/// is never sent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct WifiStatus {
    pub on: bool,
    /// Empty: no network chosen.
    pub ssid: WifiName,
    pub secured: bool,
    pub state: WifiState,
    /// The board's address, once joined.
    pub ip: Option<[u8; 4]>,
    /// Signal in dBm, once joined.
    pub rssi: Option<i8>,
    /// Seconds until the next attempt, while the board waits for it.
    pub retry_secs: Option<u16>,
    /// The board's name there, without `.local`.
    pub host: HostName,
    /// The setup page is served there.
    pub web: bool,
    /// It asks for a password there.
    pub page_locked: bool,
}

/// What the Home Assistant broadcast is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum BthomeState {
    /// Switched off in the settings.
    Off,
    Sending,
    /// On, but there is nothing to send: no fresh reading from the BMS.
    Waiting,
}

impl BthomeState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Sending => "sending",
            Self::Waiting => "waiting",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        [Self::Off, Self::Sending, Self::Waiting]
            .into_iter()
            .find(|v| v.as_str() == s)
    }
}

/// The Home Assistant broadcast's settings and state, as in a `BTHOME` line.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BthomeStatus {
    pub on: bool,
    pub encrypt: bool,
    /// What Home Assistant asks for; `None` until first switched on.
    pub key: Option<BthomeKey>,
    /// The board's name in Home Assistant.
    pub name: Name,
    pub state: BthomeState,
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
    /// Switched off in the settings.
    Off,
    /// On, but no BMS data to send yet.
    Waiting,
    /// Waiting for the autopilot to give the board a node ID.
    NoId,
    /// Telemetry goes out and is acknowledged.
    Ok,
    /// Frames aren't acknowledged: nothing else on the bus, wrong bitrate,
    /// or the transceiver isn't wired up.
    NoAck,
    /// Too many errors: the controller went bus-off and is recovering.
    BusOff,
}

impl CanBus {
    const ALL: [Self; 6] = [
        Self::Off,
        Self::Waiting,
        Self::NoId,
        Self::Ok,
        Self::NoAck,
        Self::BusOff,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Waiting => "waiting",
            Self::NoId => "no-id",
            Self::Ok => "ok",
            Self::NoAck => "no-ack",
            Self::BusOff => "bus-off",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// Settings and state of the CAN bus, as in a `CAN` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanStatus {
    pub settings: CanSettings,
    pub bus: CanBus,
    /// The node ID the autopilot gave the board, if it asked for one.
    pub given_id: Option<u8>,
    /// Another device on the bus sends with our node ID.
    pub id_conflict: bool,
    /// Devices of the chosen protocol heard on the bus.
    pub heard: u8,
}

/// What the board's link to the BMS is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum LinkState {
    /// Not paired, and nothing asked for.
    Idle,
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
    const ALL: [Self; 6] = [
        Self::Idle,
        Self::Scanning,
        Self::Pairing,
        Self::Connecting,
        Self::Connected,
        Self::Locked,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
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
    /// The BMS in reach can switch its FETs on request (`FET`).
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
    /// The BMS answered, but the pairing couldn't be saved.
    NotSaved,
}

impl PairError {
    const ALL: [Self; 6] = [
        Self::Connect,
        Self::NotABms,
        Self::NoData,
        Self::WrongPin,
        Self::Failed,
        Self::NotSaved,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::NotABms => "not-a-bms",
            Self::NoData => "no-data",
            Self::WrongPin => "wrong-pin",
            Self::Failed => "failed",
            Self::NotSaved => "not-saved",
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
        /// The board the firmware was built for (`esp32s3-supermini`).
        board: Name,
        /// The board shows the computer a USB battery and answers `HID`.
        /// Boards without USB device support (ESP32-C3) don't.
        hid: bool,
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
    Hotspot(HotspotStatus),
    Wifi(WifiStatus),
    /// A WiFi network in range (`WIFISCAN`).
    Network(Network),
    WifiScanDone {
        count: u8,
    },
    Bthome(BthomeStatus),
    Link(LinkSettings),
    Hid(HidStatus),
    Nut(NutStatus),
    Mqtt(MqttStatus),
    Relay(RelayStatus),
    Display(DisplayStatus),
    Layout(LayoutStatus),
    /// Block `n` of the layout.
    Block(u8, Block),
    Pins(PinsStatus),
    Alarms(AlarmsStatus),
    /// A password or PIN (`SECRETS`).
    Secret(Secret),
    SecretsDone {
        count: u8,
    },
    /// A firmware log line (after `LOG on=1`).
    Log(LogLine),
    /// The settings that were lost.
    Lost(Groups),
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
                board,
                hid,
            } => {
                w.write_str("HELLO version=")?;
                encode_into(w, version)?;
                w.write_str(" board=")?;
                encode_into(w, board)?;
                write!(w, " hid={}", *hid as u8)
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
            Self::Can(c) => {
                write!(
                    w,
                    "CAN on={} proto={} id={} kbps={} hz={} batt={} chgdv={} disdv={} chgda={} disda={} bus={} conflict={} heard={}",
                    c.settings.enabled as u8,
                    c.settings.protocol.as_str(),
                    c.settings.node_id,
                    c.settings.kbps,
                    c.settings.rate_hz,
                    c.settings.battery,
                    c.settings.limits.charge_dv,
                    c.settings.limits.discharge_dv,
                    c.settings.limits.charge_da,
                    c.settings.limits.discharge_da,
                    c.bus.as_str(),
                    c.id_conflict as u8,
                    c.heard
                )?;
                match c.given_id {
                    Some(id) => write!(w, " given={id}"),
                    None => Ok(()),
                }
            }
            Self::Wifi(s) => {
                write!(w, "WIFI on={} ssid=", s.on as u8)?;
                encode_into(w, &s.ssid)?;
                let (state, reason) = s.state.as_strs();
                write!(w, " secured={} state={state}", s.secured as u8)?;
                if let Some(r) = reason {
                    write!(w, " reason={r}")?;
                }
                if let Some(ip) = s.ip {
                    write!(w, " ip={}", Ipv4Addr::from(ip))?;
                }
                if let Some(v) = s.rssi {
                    write!(w, " rssi={v}")?;
                }
                if let Some(v) = s.retry_secs {
                    write!(w, " retry={v}")?;
                }
                w.write_str(" host=")?;
                encode_into(w, &s.host)?;
                write!(w, " web={} weblock={}", s.web as u8, s.page_locked as u8)
            }
            Self::Network(n) => {
                w.write_str("NET ssid=")?;
                encode_into(w, &n.ssid)?;
                write!(w, " rssi={} secured={}", n.rssi, n.secured as u8)
            }
            Self::WifiScanDone { count } => write!(w, "WIFISCAN count={count}"),
            Self::Bthome(s) => {
                write!(w, "BTHOME on={} encrypt={}", s.on as u8, s.encrypt as u8)?;
                if let Some(k) = &s.key {
                    write!(w, " key={k}")?;
                }
                w.write_str(" name=")?;
                encode_into(w, &s.name)?;
                write!(w, " state={}", s.state.as_str())
            }
            Self::Hotspot(s) => {
                w.write_str("HOTSPOT name=")?;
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
            Self::Nut(s) => s.write(w),
            Self::Mqtt(s) => s.write(w),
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
            Self::Alarms(s) => {
                w.write_str("ALARMS")?;
                s.write(w)
            }
            Self::Secret(s) => s.write(w),
            Self::SecretsDone { count } => write!(w, "SECRETS count={count}"),
            Self::Log(l) => {
                write!(w, "LOG t={} lvl={} msg=", l.ms, l.level.as_str())?;
                encode_into(w, &l.msg)
            }
            Self::Lost(g) => write!(w, "LOST groups={g}"),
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
                board: decode(arg(l, "board")?)?,
                hid: parse_bool(arg(l, "hid")?)?,
            },
            "STATUS" => {
                let paired = kind_addr(l);
                Self::Status(Status {
                    state: LinkState::parse(arg(l, "state")?)?,
                    paired,
                    // Sent with a pairing only.
                    pin: match paired {
                        Some(_) => parse_bool(arg(l, "pin")?)?,
                        None => false,
                    },
                    fets: parse_bool(arg(l, "fets")?)?,
                })
            }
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
                    protocol: CanProtocol::parse(arg(l, "proto")?)?,
                    node_id: arg(l, "id")?.parse().ok()?,
                    kbps: arg(l, "kbps")?.parse().ok()?,
                    rate_hz: arg(l, "hz")?.parse().ok()?,
                    battery: arg(l, "batt")?.parse().ok()?,
                    limits: CanLimits {
                        charge_dv: arg(l, "chgdv")?.parse().ok()?,
                        discharge_dv: arg(l, "disdv")?.parse().ok()?,
                        charge_da: arg(l, "chgda")?.parse().ok()?,
                        discharge_da: arg(l, "disda")?.parse().ok()?,
                    },
                },
                bus: CanBus::parse(arg(l, "bus")?)?,
                given_id: arg(l, "given").map(str::parse).transpose().ok()?,
                id_conflict: parse_bool(arg(l, "conflict")?)?,
                heard: arg(l, "heard")?.parse().ok()?,
            }),
            "WIFI" => Self::Wifi(WifiStatus {
                on: parse_bool(arg(l, "on")?)?,
                ssid: decode(arg(l, "ssid")?)?,
                secured: parse_bool(arg(l, "secured")?)?,
                state: WifiState::parse(arg(l, "state")?, arg(l, "reason"))?,
                ip: match arg(l, "ip") {
                    Some(ip) => Some(ip.parse::<Ipv4Addr>().ok()?.octets()),
                    None => None,
                },
                rssi: arg(l, "rssi").map(str::parse).transpose().ok()?,
                retry_secs: arg(l, "retry").map(str::parse).transpose().ok()?,
                host: decode(arg(l, "host")?)?,
                web: parse_bool(arg(l, "web")?)?,
                page_locked: parse_bool(arg(l, "weblock")?)?,
            }),
            "NET" => Self::Network(Network {
                ssid: decode(arg(l, "ssid")?)?,
                rssi: arg(l, "rssi")?.parse().ok()?,
                secured: parse_bool(arg(l, "secured")?)?,
            }),
            "WIFISCAN" => Self::WifiScanDone {
                count: arg(l, "count")?.parse().ok()?,
            },
            "BTHOME" => Self::Bthome(BthomeStatus {
                on: parse_bool(arg(l, "on")?)?,
                encrypt: parse_bool(arg(l, "encrypt")?)?,
                key: match arg(l, "key") {
                    Some(k) => Some(BthomeKey::parse(k)?),
                    None => None,
                },
                name: decode(arg(l, "name")?)?,
                state: BthomeState::parse(arg(l, "state")?)?,
            }),
            "HOTSPOT" => Self::Hotspot(HotspotStatus {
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
            "ALARMS" => Self::Alarms(AlarmsStatus::parse(l)?),
            "SECRET" => Self::Secret(Secret::parse(l)?),
            "SECRETS" => Self::SecretsDone {
                count: arg(l, "count")?.parse().ok()?,
            },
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
            "NUT" => Self::Nut(NutStatus::parse(l)?),
            "MQTT" => Self::Mqtt(MqttStatus::parse(l)?),
            "LOG" => Self::Log(LogLine {
                ms: arg(l, "t")?.parse().ok()?,
                level: Level::parse(arg(l, "lvl")?)?,
                msg: decode(arg(l, "msg").unwrap_or(""))?,
            }),
            "LOST" => Self::Lost(Groups::parse(arg(l, "groups")?)?),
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

const fn flow_name(flow: Flow) -> &'static str {
    match flow {
        Flow::Idle => "idle",
        Flow::Charging => "in",
        Flow::Discharging => "out",
    }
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
    if let Some(flow) = s.flow {
        write!(w, " flow={}", flow_name(flow))?;
    }
    if let Some(ma) = s.averages.current_ma {
        write!(w, " avgma={ma}")?;
    }
    if let Some(mv) = s.averages.voltage_mv {
        write!(w, " avgmv={mv}")?;
    }
    if let Some(mw) = s.averages.power_10s_mw {
        write!(w, " avgmw={mw}")?;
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
            "flow" => {
                let all = [Flow::Idle, Flow::Charging, Flow::Discharging];
                s.flow = Some(all.into_iter().find(|f| flow_name(*f) == v)?);
            }
            "avgma" => s.averages.current_ma = Some(v.parse().ok()?),
            "avgmv" => s.averages.voltage_mv = Some(n()?),
            "avgmw" => s.averages.power_10s_mw = Some(v.parse().ok()?),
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
