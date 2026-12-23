//! `MQTT` and `NUT`: what the board tells others on the home network.

use core::fmt::{self, Write};

use crate::codec::{arg, decode, encode_into, parse_bool};
use crate::command::{parse_levels, write_levels};
use crate::{Error, HidSettings, HidUpdate, MqttSettings};
use mqtt_out::settings::{Host, Pass, User, valid_host, valid_login};

/// Changes to the MQTT settings; `None` keeps a setting as it is.
#[derive(Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct MqttUpdate {
    pub on: Option<bool>,
    /// Empty: none, which is only allowed while it is off.
    pub host: Option<Host>,
    pub port: Option<u16>,
    /// Empty: no login.
    pub user: Option<User>,
    pub pass: Option<Pass>,
}

/// Leaves the password out.
impl fmt::Debug for MqttUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MqttUpdate")
            .field("on", &self.on)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

impl MqttUpdate {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `settings` with these changes; `None` when it is switched on without
    /// a broker.
    pub fn apply(&self, settings: &MqttSettings) -> Option<MqttSettings> {
        let host = self.host.as_ref().unwrap_or(&settings.host);
        let user = self.user.as_ref().unwrap_or(&settings.user);
        let pass = match &self.pass {
            Some(p) => p.clone(),
            None if (host, user) == (&settings.host, &settings.user) => settings.pass.clone(),
            // Another broker must not be sent this one's password, and
            // another user has another one.
            None => Pass::new(),
        };
        let s = MqttSettings {
            enabled: self.on.unwrap_or(settings.enabled),
            host: host.clone(),
            port: self.port.unwrap_or(settings.port),
            user: user.clone(),
            pass,
        };
        s.is_valid().then_some(s)
    }

    pub(crate) fn parse(l: &str) -> Result<Self, Error> {
        fn text<const N: usize>(
            l: &str,
            key: &str,
            valid: fn(&str) -> bool,
        ) -> Result<Option<heapless::String<N>>, Error> {
            arg(l, key)
                .map(|v| decode(v).filter(|t| valid(t)).ok_or(Error::BadArgument))
                .transpose()
        }
        Ok(Self {
            on: arg(l, "on")
                .map(|v| parse_bool(v).ok_or(Error::BadArgument))
                .transpose()?,
            host: text(l, "host", valid_host)?,
            port: arg(l, "port")
                .map(|v| {
                    let port = v.parse().ok();
                    port.filter(|&p| p != 0).ok_or(Error::BadArgument)
                })
                .transpose()?,
            user: text(l, "user", valid_login)?,
            pass: text(l, "pass", valid_login)?,
        })
    }

    pub(crate) fn write<W: Write>(&self, w: &mut W) -> fmt::Result {
        w.write_str("MQTT")?;
        if let Some(v) = self.on {
            write!(w, " on={}", v as u8)?;
        }
        if let Some(v) = &self.host {
            write!(w, " host={v}")?;
        }
        if let Some(v) = self.port {
            write!(w, " port={v}")?;
        }
        if let Some(v) = &self.user {
            w.write_str(" user=")?;
            encode_into(w, v)?;
        }
        if let Some(v) = &self.pass {
            w.write_str(" pass=")?;
            encode_into(w, v)?;
        }
        Ok(())
    }
}

/// How far the board is with the MQTT broker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum MqttState {
    /// Switched off in the settings.
    Off,
    /// The board isn't on the home network.
    NoWifi,
    Connecting,
    /// Logged in: readings go out.
    Connected,
    /// The network doesn't know the broker's name.
    NotFound,
    /// Nothing answers at that address and port, or not as a broker does.
    NoAnswer,
    /// The broker refused the user name or password.
    Denied,
}

impl MqttState {
    pub const ALL: [Self; 7] = [
        Self::Off,
        Self::NoWifi,
        Self::Connecting,
        Self::Connected,
        Self::NotFound,
        Self::NoAnswer,
        Self::Denied,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::NoWifi => "no-wifi",
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::NotFound => "not-found",
            Self::NoAnswer => "no-answer",
            Self::Denied => "denied",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// The MQTT settings and state, as in an `MQTT` line. The password is never
/// sent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct MqttStatus {
    pub on: bool,
    /// Empty: no broker entered.
    pub host: Host,
    pub port: u16,
    pub user: User,
    /// It has a password.
    pub secured: bool,
    pub state: MqttState,
}

impl MqttStatus {
    pub fn new(s: &MqttSettings, state: MqttState) -> Self {
        Self {
            on: s.enabled,
            host: s.host.clone(),
            port: s.port,
            user: s.user.clone(),
            secured: s.secured(),
            state,
        }
    }

    pub(crate) fn parse(l: &str) -> Option<Self> {
        Some(Self {
            on: parse_bool(arg(l, "on")?)?,
            host: decode(arg(l, "host")?)?,
            port: arg(l, "port")?.parse().ok()?,
            user: decode(arg(l, "user")?)?,
            secured: parse_bool(arg(l, "secured")?)?,
            state: MqttState::parse(arg(l, "state")?)?,
        })
    }

    pub(crate) fn write<W: Write>(&self, w: &mut W) -> fmt::Result {
        write!(w, "MQTT on={} host=", self.on as u8)?;
        encode_into(w, &self.host)?;
        write!(w, " port={} user=", self.port)?;
        encode_into(w, &self.user)?;
        write!(
            w,
            " secured={} state={}",
            self.secured as u8,
            self.state.as_str()
        )
    }
}

/// The network UPS, as in a `NUT` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct NutStatus {
    pub settings: HidSettings,
    /// The board is on the home network, so others can ask it.
    pub reachable: bool,
    /// Connections open now.
    pub clients: u8,
}

impl NutStatus {
    pub(crate) fn parse(l: &str) -> Option<Self> {
        let settings = parse_levels(l).ok()?;
        Some(Self {
            settings: HidSettings {
                enabled: settings.enabled?,
                on_battery: settings.on_battery?,
                warning_percent: settings.warning_percent?,
                shutdown_percent: settings.shutdown_percent?,
            },
            reachable: parse_bool(arg(l, "net")?)?,
            clients: arg(l, "clients")?.parse().ok()?,
        })
    }

    pub(crate) fn write<W: Write>(&self, w: &mut W) -> fmt::Result {
        w.write_str("NUT")?;
        let s = self.settings;
        let all = HidUpdate {
            enabled: Some(s.enabled),
            on_battery: Some(s.on_battery),
            warning_percent: Some(s.warning_percent),
            shutdown_percent: Some(s.shutdown_percent),
        };
        write_levels(w, &all)?;
        write!(w, " net={} clients={}", self.reachable as u8, self.clients)
    }
}

#[cfg(test)]
mod tests {
    use mqtt_out::settings::{MAX_HOST, MAX_PASS, MAX_USER};

    use super::*;
    use crate::{Command, OnBattery, Reply};

    fn roundtrip(c: Command) {
        let l = c.to_line();
        assert!(l.ends_with('\n'), "{l}");
        assert_eq!(Command::parse(&l), Ok(c), "{l}");
    }

    fn update(line: &str) -> MqttUpdate {
        match Command::parse(line) {
            Ok(Command::Mqtt(u)) => u,
            other => panic!("{line}: {other:?}"),
        }
    }

    #[test]
    fn mqtt_lines() {
        roundtrip(Command::Mqtt(MqttUpdate::default()));
        // The longest line there is, with every character encoded.
        roundtrip(Command::Mqtt(MqttUpdate {
            on: Some(true),
            host: Some("h".repeat(MAX_HOST).as_str().try_into().unwrap()),
            port: Some(65535),
            user: Some("=".repeat(MAX_USER).as_str().try_into().unwrap()),
            pass: Some("%".repeat(MAX_PASS).as_str().try_into().unwrap()),
        }));
        for bad in [
            "MQTT on=2",
            "MQTT port=0",
            "MQTT port=70000",
            "MQTT host=mqtt://a",
            "MQTT user=a%0Ab",
        ] {
            assert_eq!(Command::parse(bad), Err(Error::BadArgument), "{bad}");
        }
        for state in MqttState::ALL {
            let r = Reply::Mqtt(MqttStatus {
                on: true,
                host: "homeassistant.local".try_into().unwrap(),
                port: 1883,
                user: "küche".try_into().unwrap(),
                secured: true,
                state,
            });
            assert_eq!(Reply::parse(&r.to_line()), Some(r));
        }
        assert_eq!(Reply::parse("MQTT on=1 host=a port=1 user="), None);
    }

    #[test]
    fn mqtt_changes() {
        let none = MqttSettings::default();
        assert_eq!(update("MQTT on=1").apply(&none), None);
        let full = update("MQTT on=1 host=broker user=me pass=secret");
        let s = full.apply(&none).unwrap();
        assert!(s.enabled && s.secured() && s.port == 1883);
        // Off and on again keeps the login.
        let off = update("MQTT on=0").apply(&s).unwrap();
        assert_eq!(update("MQTT on=1").apply(&off), Some(s.clone()));
        assert!(update("MQTT port=1884").apply(&s).unwrap().secured());
        // Another broker, or another user, never gets this password.
        assert!(!update("MQTT host=other").apply(&s).unwrap().secured());
        assert!(!update("MQTT user=you").apply(&s).unwrap().secured());
        assert_eq!(update("MQTT host=").apply(&s), None);
    }

    #[test]
    fn nut_lines() {
        roundtrip(Command::Nut(HidUpdate::default()));
        roundtrip(Command::Nut(HidUpdate {
            enabled: Some(true),
            on_battery: Some(OnBattery::Always),
            warning_percent: Some(30),
            shutdown_percent: Some(10),
        }));
        assert_eq!(Command::parse("NUT warn=x"), Err(Error::BadArgument));
        let r = Reply::Nut(NutStatus {
            settings: HidSettings::DEFAULT,
            reachable: true,
            clients: 2,
        });
        assert_eq!(
            r.to_line().trim_end(),
            "NUT on=0 when=low warn=20 shut=5 net=1 clients=2"
        );
        assert_eq!(Reply::parse(&r.to_line()), Some(r));
        assert_eq!(Reply::parse("NUT on=1 when=low net=1 clients=0"), None);
    }
}
