//! What Home Assistant needs to show the pack without any setup there: one
//! message for the whole device, with an entry per value.
//!
//! Source: <https://www.home-assistant.io/integrations/mqtt/>, "Device
//! discovery payload" (Home Assistant 2024.11 and later), with the short key
//! names from its `abbreviations.py`.

use core::fmt::{self, Display, Write};

use heapless::String;

use crate::Topics;

/// Longest piece of the message.
pub const MAX_PIECE: usize = 384;
pub type Piece = String<MAX_PIECE>;

/// The board, as Home Assistant names it.
#[derive(Debug, Clone, Copy)]
pub struct Device<'a> {
    /// `babelbms-1a2b`: tells this board from others for good.
    pub host: &'a str,
    /// Such as `esp32s3-supermini`.
    pub board: &'a str,
    pub version: &'a str,
}

/// One value. `key` is its name in a [`crate::Reading`].
struct Entity {
    key: &'static str,
    name: &'static str,
    kind: Kind,
}

enum Kind {
    Sensor {
        class: Option<&'static str>,
        unit: &'static str,
        /// Digits behind the point.
        digits: u8,
    },
    /// Only goes up.
    Count,
    Binary {
        class: Option<&'static str>,
    },
}

const fn sensor(
    key: &'static str,
    name: &'static str,
    class: &'static str,
    unit: &'static str,
    digits: u8,
) -> Entity {
    let kind = Kind::Sensor {
        class: Some(class),
        unit,
        digits,
    };
    Entity { key, name, kind }
}

/// Home Assistant has no class for amp hours.
const fn amp_hours(key: &'static str, name: &'static str) -> Entity {
    let kind = Kind::Sensor {
        class: None,
        unit: "Ah",
        digits: 1,
    };
    Entity { key, name, kind }
}

const fn binary(key: &'static str, name: &'static str, class: Option<&'static str>) -> Entity {
    let kind = Kind::Binary { class };
    Entity { key, name, kind }
}

const ENTITIES: &[Entity] = &[
    sensor("soc", "Charge", "battery", "%", 0),
    sensor("voltage", "Voltage", "voltage", "V", 2),
    sensor("current", "Current", "current", "A", 2),
    sensor("power", "Power", "power", "W", 0),
    sensor("power_average", "Average power", "power", "W", 0),
    sensor("temperature", "Temperature", "temperature", "°C", 1),
    amp_hours("remaining", "Remaining capacity"),
    amp_hours("capacity", "Full capacity"),
    sensor("time_to_empty", "Time to empty", "duration", "s", 0),
    sensor("time_to_full", "Time to full", "duration", "s", 0),
    sensor("cell_min", "Lowest cell", "voltage", "V", 3),
    sensor("cell_max", "Highest cell", "voltage", "V", 3),
    sensor("cell_delta", "Cell difference", "voltage", "V", 3),
    Entity {
        key: "cycles",
        name: "Cycles",
        kind: Kind::Count,
    },
    binary("charging", "Charging", Some("battery_charging")),
    binary("charge_on", "Charging allowed", None),
    binary("discharge_on", "Discharging allowed", None),
    binary("balancing", "Balancing", None),
    binary("problem", "Protection", Some("problem")),
];

/// The message in pieces, to be sent one after the other: whole, it takes
/// more memory than the board has to spare.
pub fn pieces<'a>(d: Device<'a>, t: &'a Topics) -> impl Iterator<Item = Piece> + 'a {
    let first = piece(|w| {
        let short = d.host.strip_prefix("babelbms-").unwrap_or(d.host);
        write!(
            w,
            r#"{{"dev":{{"ids":"{}","name":"BabelBMS {}","mf":"BabelBMS","mdl":"{}","sw":"{}"}}"#,
            Json(d.host),
            Json(short),
            Json(d.board),
            Json(d.version)
        )?;
        write!(
            w,
            r#","o":{{"name":"BabelBMS","sw":"{}"}}"#,
            Json(d.version)
        )?;
        write!(
            w,
            r#","stat_t":"{}","avty_t":"{}","cmps":{{"#,
            t.state, t.available
        )
    });
    let entries = ENTITIES.iter().enumerate().map(move |(i, e)| {
        piece(|w| {
            if i > 0 {
                w.write_char(',')?;
            }
            e.write(w, d.host)
        })
    });
    core::iter::once(first)
        .chain(entries)
        .chain(core::iter::once(piece(|w| w.write_str("}}"))))
}

/// The length of the whole message.
pub fn len(d: Device<'_>, t: &Topics) -> usize {
    pieces(d, t).map(|p| p.len()).sum()
}

/// Every piece fits: a test holds [`MAX_PIECE`] to that.
fn piece(f: impl FnOnce(&mut Piece) -> fmt::Result) -> Piece {
    let mut p = Piece::new();
    let _ = f(&mut p);
    p
}

impl Entity {
    fn write(&self, w: &mut Piece, host: &str) -> fmt::Result {
        let Self { key, name, kind } = self;
        let platform = match kind {
            Kind::Binary { .. } => "binary_sensor",
            _ => "sensor",
        };
        write!(
            w,
            r#""{key}":{{"p":"{platform}","name":"{name}","uniq_id":"{}-{key}","val_tpl":"{{{{value_json.{key}}}}}""#,
            Json(host)
        )?;
        let class = match kind {
            Kind::Sensor {
                class,
                unit,
                digits,
            } => {
                write!(
                    w,
                    r#","unit_of_meas":"{unit}","stat_cla":"measurement","sug_dsp_prc":{digits}"#
                )?;
                *class
            }
            Kind::Count => {
                w.write_str(r#","stat_cla":"total_increasing""#)?;
                None
            }
            Kind::Binary { class } => *class,
        };
        if let Some(c) = class {
            write!(w, r#","dev_cla":"{c}""#)?;
        }
        w.write_char('}')
    }
}

/// Text inside a JSON string, without the characters that would need
/// escaping. None of the names this is for has one.
struct Json<'a>(&'a str);

impl Display for Json<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .chars()
            .filter(|c| !matches!(c, '"' | '\\') && !c.is_control())
            .try_for_each(|c| f.write_char(c))
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use bms_core::BatteryState;

    use super::*;
    use crate::Reading;

    const DEVICE: Device<'_> = Device {
        host: "babelbms-1a2b",
        board: "esp32s3-supermini",
        version: "v0.0.19",
    };

    fn message(d: Device<'_>) -> std::string::String {
        let t = Topics::new(d.host, "");
        let all: std::string::String = pieces(d, &t).map(|p| p.to_string()).collect();
        assert_eq!(all.len(), len(d, &t));
        all
    }

    use std::string::ToString;

    #[test]
    fn names_the_device_and_its_topics() {
        let m = message(DEVICE);
        assert!(m.starts_with(concat!(
            r#"{"dev":{"ids":"babelbms-1a2b","name":"BabelBMS 1a2b","mf":"BabelBMS","#,
            r#""mdl":"esp32s3-supermini","sw":"v0.0.19"},"o":{"name":"BabelBMS","sw":"v0.0.19"},"#,
            r#""stat_t":"babelbms-1a2b/state","avty_t":"babelbms-1a2b/available","cmps":{"#,
            r#""soc":{"p":"sensor","name":"Charge","uniq_id":"babelbms-1a2b-soc","#,
            r#""val_tpl":"{{value_json.soc}}","unit_of_meas":"%","stat_cla":"measurement","#,
            r#""sug_dsp_prc":0,"dev_cla":"battery"},"#
        )));
        assert!(m.ends_with(concat!(
            r#""problem":{"p":"binary_sensor","name":"Protection","uniq_id":"babelbms-1a2b-problem","#,
            r#""val_tpl":"{{value_json.problem}}","dev_cla":"problem"}}}"#
        )));
    }

    #[test]
    fn every_entry_is_in_the_reading() {
        let json = Reading {
            state: &BatteryState::default(),
            average_mw: None,
        }
        .to_json();
        for e in ENTITIES {
            let key = std::format!("\"{}\":", e.key);
            assert!(json.contains(&key), "{key} missing in {json}");
        }
    }

    #[test]
    fn every_piece_fits_the_longest_names() {
        let long = "x".repeat(32);
        let d = Device {
            host: &long[..16],
            board: &long,
            version: &long,
        };
        let t = Topics::new(d.host, &"p".repeat(crate::settings::MAX_PREFIX));
        assert!(pieces(d, &t).all(|p| p.len() < MAX_PIECE));
        assert!(message(d).ends_with("}}}"));
    }

    #[test]
    fn a_strange_version_cannot_break_the_message() {
        let d = Device {
            version: "v\"1\\\n",
            ..DEVICE
        };
        assert!(message(d).contains(r#""sw":"v1""#));
    }
}
