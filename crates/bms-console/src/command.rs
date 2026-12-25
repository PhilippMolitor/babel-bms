//! Commands, app to board.

use core::fmt::Write;

use bms_ble::{Addr, BmsKind, Pin};
use bms_core::FetUpdate;
use bms_display::Block;
use onboard_web::login::valid_pass as valid_page_pass;

use crate::alarms::AlarmsUpdate;
use crate::codec::{
    DisplayAddr, arg, decode, encode_into, kind_str, line, parse_addr, parse_bool, parse_kind, word,
};
use crate::display::{DisplayUpdate, LayoutUpdate, parse_block, write_block};
use crate::{
    BthomeKey, CanLimits, CanProtocol, CanSettings, Error, HidSettings, HomeSettings, Line,
    LinkSettings, MqttUpdate, NutUpdate, OnBattery, PagePass, PinsUpdate, RelayName, RelayPin,
    RelaySettings, UartProtocol, WifiName, WifiPass,
};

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
    /// Send firmware log lines (`LOG ..`), starting with the ones kept.
    Log(bool),
    /// `LOST` alone reads which settings were lost; `true` (`clear=1`)
    /// stops listing them.
    Lost(bool),
    Bootloader,
    /// `CAN` alone reads the CAN settings; with arguments it changes them.
    Can(CanUpdate),
    /// `HOTSPOT` alone reads the hotspot settings; with arguments it changes them.
    Hotspot(HotspotUpdate),
    /// `WIFI` alone reads the home network's settings and state; with
    /// arguments it changes them.
    Wifi(WifiUpdate),
    /// List the WiFi networks in range.
    WifiScan,
    /// `BTHOME` alone reads the Home Assistant broadcast's settings and
    /// state; with arguments it changes them.
    Bthome(BthomeUpdate),
    /// `LINK` alone reads the BMS link settings; with arguments it changes them.
    Link(LinkUpdate),
    /// `HID` alone reads the computer-side settings; with arguments it changes them.
    Hid(HidUpdate),
    /// `NUT` alone reads the network UPS's settings and state; with
    /// arguments it changes them.
    Nut(NutUpdate),
    /// `MQTT` alone reads the MQTT settings and state; with arguments it
    /// changes them.
    Mqtt(MqttUpdate),
    /// Switch the BMS's charge and/or discharge FET, or its balancer
    /// (`FET chg=1 dsg=0 bal=1`).
    Fet(FetUpdate),
    /// `RELAY` alone reads the Bluetooth passthrough settings; with
    /// arguments it changes them.
    Relay(RelayUpdate),
    /// `DISP` alone reads the display's settings; with arguments it changes
    /// them.
    Display(DisplayUpdate),
    /// `LAYOUT` alone reads the screen's theme and block count; with
    /// arguments it changes, saves or resets the layout.
    Layout(LayoutUpdate),
    /// Read one block of the layout.
    ReadBlock(u8),
    /// Set one block of the layout, or add it at the end.
    SetBlock(u8, Block),
    /// `PINS` alone reads which pins the features use; with arguments it
    /// changes them. A feature without pins is off.
    Pins(PinsUpdate),
    /// `ALARMS` alone reads the alarms; with arguments it changes, silences
    /// or tests them.
    Alarms(AlarmsUpdate),
    /// Send every saved password and PIN (`SECRET ..`), for a backup.
    Secrets,
}

/// Changes to the Bluetooth passthrough settings; `None` keeps a setting
/// as it is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct RelayUpdate {
    pub enabled: Option<bool>,
    /// Empty: back to the default name.
    pub name: Option<RelayName>,
    /// Empty: back to the BMS's own PIN.
    pub pin: Option<RelayPin>,
}

impl RelayUpdate {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `settings` with these changes.
    pub fn apply(&self, settings: &RelaySettings) -> RelaySettings {
        RelaySettings {
            enabled: self.enabled.unwrap_or(settings.enabled),
            name: self.name.clone().unwrap_or_else(|| settings.name.clone()),
            pin: self.pin.clone().unwrap_or_else(|| settings.pin.clone()),
        }
    }
}

/// Changes to what computers are told about the pack, over USB (`HID`) or
/// the network (`NUT`); `None` keeps a setting as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct HidUpdate {
    pub enabled: Option<bool>,
    pub on_battery: Option<OnBattery>,
    pub warning_percent: Option<u8>,
    pub shutdown_percent: Option<u8>,
}

impl HidUpdate {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `settings` with these changes, if the result is valid.
    pub fn apply(&self, settings: HidSettings) -> Option<HidSettings> {
        let s = HidSettings {
            enabled: self.enabled.unwrap_or(settings.enabled),
            on_battery: self.on_battery.unwrap_or(settings.on_battery),
            warning_percent: self.warning_percent.unwrap_or(settings.warning_percent),
            shutdown_percent: self.shutdown_percent.unwrap_or(settings.shutdown_percent),
        };
        s.is_valid().then_some(s)
    }
}

/// Changes to the BMS link settings; `None` keeps a setting as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LinkUpdate {
    /// `via=uart` (wired) or `via=ble`.
    pub wired: Option<bool>,
    pub protocol: Option<UartProtocol>,
}

impl LinkUpdate {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `settings` with these changes.
    pub fn apply(&self, settings: LinkSettings) -> LinkSettings {
        LinkSettings {
            wired: self.wired.unwrap_or(settings.wired),
            protocol: self.protocol.unwrap_or(settings.protocol),
        }
    }
}

/// `via=` value of a link.
pub(crate) fn via_str(wired: bool) -> &'static str {
    if wired { "uart" } else { "ble" }
}

pub(crate) fn parse_via(s: &str) -> Option<bool> {
    match s {
        "uart" => Some(true),
        "ble" => Some(false),
        _ => None,
    }
}

/// Changes to the hotspot settings; `None` keeps a setting as it is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct HotspotUpdate {
    /// Empty: back to the default name.
    pub name: Option<WifiName>,
    /// Empty: an open network.
    pub pass: Option<WifiPass>,
}

impl HotspotUpdate {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Changes to the home network's settings; `None` keeps a setting as it is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct WifiUpdate {
    pub on: Option<bool>,
    /// Empty: forget the network and its password.
    pub ssid: Option<WifiName>,
    /// Empty: an open network.
    pub pass: Option<WifiPass>,
    /// Serve the setup page on this network.
    pub web: Option<bool>,
    /// The setup page asks for it there. Empty: none.
    pub page_pass: Option<PagePass>,
}

impl WifiUpdate {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `settings` with these changes; `None` when it is switched on without
    /// a network.
    pub fn apply(&self, settings: &HomeSettings) -> Option<HomeSettings> {
        let web = self.web.unwrap_or(settings.web);
        let page_pass = self.page_pass.as_ref().unwrap_or(&settings.page_pass);
        let ssid = self.ssid.as_ref().unwrap_or(&settings.ssid);
        if self.ssid.is_some() && ssid.is_empty() {
            return (self.on != Some(true)).then(|| HomeSettings {
                web,
                page_pass: page_pass.clone(),
                ..HomeSettings::default()
            });
        }
        let pass = match &self.pass {
            Some(p) => p.clone(),
            None if *ssid == settings.ssid => settings.pass.clone(),
            // Another network must not be sent this one's password.
            None => WifiPass::new(),
        };
        let on = self.on.unwrap_or(settings.on);
        (!on || !ssid.is_empty()).then(|| HomeSettings {
            on,
            web,
            page_pass: page_pass.clone(),
            ssid: ssid.clone(),
            pass,
        })
    }
}

/// Changes to the Home Assistant broadcast; `None` keeps a setting as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BthomeUpdate {
    pub on: Option<bool>,
    pub encrypt: Option<bool>,
    pub key: Option<KeyChange>,
}

/// Another key for the Home Assistant broadcast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum KeyChange {
    /// The board makes a new one.
    New,
    /// This one, such as from a backup.
    Set(BthomeKey),
}

impl BthomeUpdate {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Changes to the CAN settings; `None` keeps a setting as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanUpdate {
    pub enabled: Option<bool>,
    /// Also sets the protocol's usual bitrate, node ID and rate, unless
    /// `kbps`, `node_id` and `rate_hz` say others.
    pub protocol: Option<CanProtocol>,
    pub node_id: Option<u8>,
    pub kbps: Option<u16>,
    pub rate_hz: Option<u8>,
    pub battery: Option<u8>,
    /// Tenths of a volt or an amp, as in [`CanLimits`].
    pub charge_dv: Option<u16>,
    pub discharge_dv: Option<u16>,
    pub charge_da: Option<u16>,
    pub discharge_da: Option<u16>,
}

impl CanUpdate {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `settings` with these changes, if the result is valid.
    pub fn apply(&self, settings: CanSettings) -> Option<CanSettings> {
        let (kbps, node_id, rate_hz) = match self.protocol {
            Some(p) if p != settings.protocol => {
                (p.default_kbps(), p.default_node_id(), p.rates_hz().0)
            }
            _ => (settings.kbps, settings.node_id, settings.rate_hz),
        };
        let limits = settings.limits;
        let s = CanSettings {
            enabled: self.enabled.unwrap_or(settings.enabled),
            protocol: self.protocol.unwrap_or(settings.protocol),
            node_id: self.node_id.unwrap_or(node_id),
            kbps: self.kbps.unwrap_or(kbps),
            rate_hz: self.rate_hz.unwrap_or(rate_hz),
            battery: self.battery.unwrap_or(settings.battery),
            limits: CanLimits {
                charge_dv: self.charge_dv.unwrap_or(limits.charge_dv),
                discharge_dv: self.discharge_dv.unwrap_or(limits.discharge_dv),
                charge_da: self.charge_da.unwrap_or(limits.charge_da),
                discharge_da: self.discharge_da.unwrap_or(limits.discharge_da),
            },
        };
        s.is_valid().then_some(s)
    }
}

/// The WiFi network name under `key`, if the line has one.
fn wifi_name(l: &str, key: &str) -> Result<Option<WifiName>, Error> {
    arg(l, key)
        .map(|v| {
            decode(v)
                .filter(|n: &WifiName| onboard_web::wifi::valid_name(n))
                .ok_or(Error::BadArgument)
        })
        .transpose()
}

/// The WiFi password (`pass=`), if the line has one.
fn wifi_pass(l: &str) -> Result<Option<WifiPass>, Error> {
    arg(l, "pass")
        .map(|v| {
            decode(v)
                .filter(|p: &WifiPass| onboard_web::wifi::valid_pass(p))
                .ok_or(Error::BadArgument)
        })
        .transpose()
}

/// `on=`, `when=`, `warn=` and `shut=` of an `HID` or `NUT` line.
pub(crate) fn parse_levels(l: &str) -> Result<HidUpdate, Error> {
    let percent = |key| {
        arg(l, key)
            .map(|v| v.parse().map_err(|_| Error::BadArgument))
            .transpose()
    };
    Ok(HidUpdate {
        enabled: arg(l, "on")
            .map(|v| parse_bool(v).ok_or(Error::BadArgument))
            .transpose()?,
        on_battery: arg(l, "when")
            .map(|v| OnBattery::parse(v).ok_or(Error::BadArgument))
            .transpose()?,
        warning_percent: percent("warn")?,
        shutdown_percent: percent("shut")?,
    })
}

pub(crate) fn write_levels<W: Write>(w: &mut W, u: &HidUpdate) -> core::fmt::Result {
    if let Some(v) = u.enabled {
        write!(w, " on={}", v as u8)?;
    }
    if let Some(v) = u.on_battery {
        write!(w, " when={}", v.as_str())?;
    }
    if let Some(v) = u.warning_percent {
        write!(w, " warn={v}")?;
    }
    if let Some(v) = u.shutdown_percent {
        write!(w, " shut={v}")?;
    }
    Ok(())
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
            "LOG" => Self::Log(
                arg(l, "on")
                    .and_then(parse_bool)
                    .ok_or(Error::BadArgument)?,
            ),
            "LOST" => Self::Lost(match arg(l, "clear") {
                None => false,
                Some(v) => parse_bool(v).ok_or(Error::BadArgument)?,
            }),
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
                    protocol: arg(l, "proto")
                        .map(|v| CanProtocol::parse(v).ok_or(Error::BadArgument))
                        .transpose()?,
                    node_id: num(l, "id")?,
                    kbps: num(l, "kbps")?,
                    rate_hz: num(l, "hz")?,
                    battery: num(l, "batt")?,
                    charge_dv: num(l, "chgdv")?,
                    discharge_dv: num(l, "disdv")?,
                    charge_da: num(l, "chgda")?,
                    discharge_da: num(l, "disda")?,
                };
                // Each number by itself. Whether they are enough to switch
                // it on depends on what the board has saved.
                let off = CanUpdate {
                    enabled: Some(false),
                    ..u
                };
                if off.apply(CanSettings::default()).is_none() {
                    return Err(Error::BadArgument);
                }
                Self::Can(u)
            }
            "HOTSPOT" => Self::Hotspot(HotspotUpdate {
                name: wifi_name(l, "name")?,
                pass: wifi_pass(l)?,
            }),
            "WIFI" => {
                let flag = |k| match arg(l, k) {
                    None => Ok(None),
                    Some(v) => parse_bool(v).map(Some).ok_or(Error::BadArgument),
                };
                Self::Wifi(WifiUpdate {
                    on: flag("on")?,
                    ssid: wifi_name(l, "ssid")?,
                    pass: wifi_pass(l)?,
                    web: flag("web")?,
                    page_pass: match arg(l, "webpass") {
                        None => None,
                        Some(v) => Some(
                            decode(v)
                                .filter(|p: &PagePass| valid_page_pass(p))
                                .ok_or(Error::BadArgument)?,
                        ),
                    },
                })
            }
            "WIFISCAN" => Self::WifiScan,
            "BTHOME" => {
                let flag = |k| match arg(l, k) {
                    None => Ok(None),
                    Some(v) => parse_bool(v).map(Some).ok_or(Error::BadArgument),
                };
                Self::Bthome(BthomeUpdate {
                    on: flag("on")?,
                    encrypt: flag("encrypt")?,
                    key: match arg(l, "key") {
                        None => None,
                        Some("new") => Some(KeyChange::New),
                        Some(k) => {
                            let key = BthomeKey::parse(k).ok_or(Error::BadArgument)?;
                            Some(KeyChange::Set(key))
                        }
                    },
                })
            }
            "HID" => Self::Hid(parse_levels(l)?),
            "NUT" => Self::Nut(NutUpdate::parse(l)?),
            "MQTT" => Self::Mqtt(MqttUpdate::parse(l)?),
            "FET" => {
                let fet = |k| {
                    arg(l, k)
                        .map(|v| parse_bool(v).ok_or(Error::BadArgument))
                        .transpose()
                };
                let u = FetUpdate {
                    charge: fet("chg")?,
                    discharge: fet("dsg")?,
                    balancer: fet("bal")?,
                };
                if u.is_empty() {
                    return Err(Error::BadArgument);
                }
                Self::Fet(u)
            }
            "RELAY" => {
                let name = match arg(l, "name") {
                    None => None,
                    Some(v) => Some(
                        decode::<{ bms_ble::relay::MAX_NAME }>(v)
                            .filter(|n| bms_ble::relay::valid_name(n))
                            .ok_or(Error::BadArgument)?,
                    ),
                };
                let pin = match arg(l, "pin") {
                    None => None,
                    Some(v) => Some(
                        decode::<{ bms_ble::relay::PIN_LEN }>(v)
                            .filter(|p| bms_ble::relay::valid_pin(p))
                            .ok_or(Error::BadArgument)?,
                    ),
                };
                Self::Relay(RelayUpdate {
                    enabled: arg(l, "on")
                        .map(|v| parse_bool(v).ok_or(Error::BadArgument))
                        .transpose()?,
                    name,
                    pin,
                })
            }
            "LINK" => Self::Link(LinkUpdate {
                wired: arg(l, "via")
                    .map(|v| parse_via(v).ok_or(Error::BadArgument))
                    .transpose()?,
                protocol: arg(l, "proto")
                    .map(|v| UartProtocol::parse(v).ok_or(Error::BadArgument))
                    .transpose()?,
            }),
            "DISP" => Self::Display(DisplayUpdate::parse(l).ok_or(Error::BadArgument)?),
            "LAYOUT" => Self::Layout(LayoutUpdate::parse(l).ok_or(Error::BadArgument)?),
            "BLOCK" => {
                let n = arg(l, "n")
                    .and_then(|n| n.parse().ok())
                    .ok_or(Error::BadArgument)?;
                if arg(l, "kind").is_none() {
                    Self::ReadBlock(n)
                } else {
                    Self::SetBlock(n, parse_block(l).ok_or(Error::BadArgument)?)
                }
            }
            "PINS" => Self::Pins(PinsUpdate::parse(|k| arg(l, k)).ok_or(Error::BadArgument)?),
            "ALARMS" => Self::Alarms(AlarmsUpdate::parse(l).ok_or(Error::BadArgument)?),
            "SECRETS" => Self::Secrets,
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
            Self::Log(on) => write!(w, "LOG on={}", *on as u8),
            Self::Lost(false) => w.write_str("LOST"),
            Self::Lost(true) => w.write_str("LOST clear=1"),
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
                if let Some(v) = u.protocol {
                    write!(w, " proto={}", v.as_str())?;
                }
                for (key, value) in [
                    ("hz", u.rate_hz.map(u16::from)),
                    ("batt", u.battery.map(u16::from)),
                    ("chgdv", u.charge_dv),
                    ("disdv", u.discharge_dv),
                    ("chgda", u.charge_da),
                    ("disda", u.discharge_da),
                ] {
                    if let Some(v) = value {
                        write!(w, " {key}={v}")?;
                    }
                }
                Ok(())
            }
            Self::Hotspot(u) => {
                w.write_str("HOTSPOT")?;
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
            Self::Wifi(u) => {
                w.write_str("WIFI")?;
                if let Some(v) = u.on {
                    write!(w, " on={}", v as u8)?;
                }
                if let Some(n) = &u.ssid {
                    w.write_str(" ssid=")?;
                    encode_into(w, n)?;
                }
                if let Some(p) = &u.pass {
                    w.write_str(" pass=")?;
                    encode_into(w, p)?;
                }
                if let Some(v) = u.web {
                    write!(w, " web={}", v as u8)?;
                }
                if let Some(p) = &u.page_pass {
                    w.write_str(" webpass=")?;
                    encode_into(w, p)?;
                }
                Ok(())
            }
            Self::WifiScan => w.write_str("WIFISCAN"),
            Self::Bthome(u) => {
                w.write_str("BTHOME")?;
                if let Some(v) = u.on {
                    write!(w, " on={}", v as u8)?;
                }
                if let Some(v) = u.encrypt {
                    write!(w, " encrypt={}", v as u8)?;
                }
                match &u.key {
                    None => Ok(()),
                    Some(KeyChange::New) => w.write_str(" key=new"),
                    Some(KeyChange::Set(k)) => write!(w, " key={k}"),
                }
            }
            Self::Hid(u) => {
                w.write_str("HID")?;
                write_levels(w, u)
            }
            Self::Nut(u) => u.write(w),
            Self::Mqtt(u) => u.write(w),
            Self::Fet(u) => {
                w.write_str("FET")?;
                if let Some(v) = u.charge {
                    write!(w, " chg={}", v as u8)?;
                }
                if let Some(v) = u.discharge {
                    write!(w, " dsg={}", v as u8)?;
                }
                if let Some(v) = u.balancer {
                    write!(w, " bal={}", v as u8)?;
                }
                Ok(())
            }
            Self::Relay(u) => {
                w.write_str("RELAY")?;
                if let Some(v) = u.enabled {
                    write!(w, " on={}", v as u8)?;
                }
                if let Some(n) = &u.name {
                    w.write_str(" name=")?;
                    encode_into(w, n)?;
                }
                if let Some(p) = &u.pin {
                    w.write_str(" pin=")?;
                    encode_into(w, p)?;
                }
                Ok(())
            }
            Self::Display(u) => {
                w.write_str("DISP")?;
                u.write(w)
            }
            Self::Layout(u) => {
                w.write_str("LAYOUT")?;
                u.write(w)
            }
            Self::ReadBlock(n) => write!(w, "BLOCK n={n}"),
            Self::SetBlock(n, b) => write_block(w, *n, b),
            Self::Pins(u) => {
                w.write_str("PINS")?;
                u.write(w)
            }
            Self::Alarms(u) => {
                w.write_str("ALARMS")?;
                u.write(w)
            }
            Self::Secrets => w.write_str("SECRETS"),
            Self::Link(u) => {
                w.write_str("LINK")?;
                if let Some(v) = u.wired {
                    write!(w, " via={}", via_str(v))?;
                }
                if let Some(p) = u.protocol {
                    write!(w, " proto={}", p.as_str())?;
                }
                Ok(())
            }
        })
    }
}
