//! The backup as a TOML file: one table per page of the app, with names and
//! units a person can read and edit. A table that is missing leaves that part
//! of the board alone; a key that is missing has its usual value.
//!
//! Reading checks the whole file before anything is sent to a board, and says
//! everything that is wrong with it at once.

use bms_alarms::{Active, Buzzer, Limit, Metric as Watched, Rule, Side, Sound, Trigger};
use bms_ble::relay::{valid_name as valid_app_name, valid_pin};
use bms_console::{
    AlarmRules, AlarmSettings, BthomeKey, CanProtocol, CanSettings, DisplayAddr, HidSettings,
    HomeSettings, HotspotSettings, LinkSettings, MqttSettings, NutSettings, OnBattery, Pins,
    PinsUpdate, RelaySettings, UartProtocol, kind_str, parse_addr, parse_kind,
};
use bms_display::panel::{PANELS, Panel, PanelSettings};
use bms_display::{Align, Block, Ink, Kind, Layout, Metric, Rgb, Stop, Theme};
use board_pins::{Contact, Feature, Function, MAX_ROLES, Pull, Wires, Wiring};
use onboard_web::login::valid_pass as valid_page_pass;
use onboard_web::wifi::{valid_name, valid_pass};
use serde::{Deserialize, Serialize, Serializer};

use super::{Bms, HomeAssistant, Paired, Settings, Wifi};

/// More than the largest backup, and little enough to read at once.
pub(super) const MAX_FILE: usize = 64 * 1024;

/// A number that is written without a fraction where it has none.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(transparent)]
struct Num(f64);

impl Num {
    /// `steps` of a setting that has `per` of them in one of the file's units.
    fn of(steps: impl Into<f64>, per: f64) -> Self {
        Self(steps.into() / per)
    }
}

impl Serialize for Num {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.0.fract() == 0.0 {
            // Settings are far smaller than what an i64 holds.
            s.serialize_i64(self.0 as i64)
        } else {
            s.serialize_f64(self.0)
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct File {
    board: String,
    #[serde(default)]
    firmware: String,
    bms: Option<BmsTable>,
    alarms: Option<AlarmsTable>,
    computer: Option<ComputerTable>,
    can: Option<CanTable>,
    display: Option<DisplayTable>,
    home_assistant: Option<HomeAssistantTable>,
    mqtt: Option<MqttTable>,
    network_ups: Option<UpsTable>,
    wifi: Option<WifiTable>,
    pins: Option<PinsTable>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct BmsTable {
    connection: String,
    uart_protocol: Option<String>,
    bluetooth: Option<PairedTable>,
    phone_app: Option<PhoneAppTable>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct PairedTable {
    kind: String,
    address: String,
    #[serde(default)]
    random_address: bool,
    pin: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct PhoneAppTable {
    on: bool,
    name: Option<String>,
    pin: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct AlarmsTable {
    on: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rules: Vec<RuleTable>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct RuleTable {
    watch: String,
    above: Option<Num>,
    below: Option<Num>,
    ends_at: Option<Num>,
    after_seconds: Option<u16>,
    sound: Option<String>,
    output: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct ComputerTable {
    on: bool,
    power_cut: String,
    warning_percent: u8,
    shutdown_percent: u8,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct CanTable {
    on: bool,
    device: String,
    bitrate_kbps: Option<u16>,
    node_id: Option<u8>,
    updates_per_second: Option<u8>,
    battery_number: Option<u8>,
    inverter_limits: Option<LimitsTable>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct LimitsTable {
    charge_volts: Num,
    discharge_volts: Num,
    charge_amps: Num,
    discharge_amps: Num,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct DisplayTable {
    panel: String,
    rotation: Option<u16>,
    brightness_percent: Option<u8>,
    invert: Option<bool>,
    swap_red_blue: Option<bool>,
    mirror: Option<bool>,
    offset: Option<[u8; 2]>,
    spi_mhz: Option<u8>,
    i2c_address: Option<u8>,
    backlight_on_when_low: Option<bool>,
    layout: Option<LayoutTable>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct LayoutTable {
    #[serde(default)]
    light: bool,
    background: Option<String>,
    accent: Option<String>,
    #[serde(default)]
    fahrenheit: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    blocks: Vec<BlockTable>,
}

/// What a new block has anyway is left out.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct BlockTable {
    kind: String,
    metric: Option<String>,
    text: Option<String>,
    x: u8,
    y: u8,
    width: u8,
    height: u8,
    style: Option<String>,
    align: Option<String>,
    size: Option<u8>,
    decimals: Option<u8>,
    label: Option<bool>,
    unit: Option<bool>,
    value: Option<bool>,
    absolute: Option<bool>,
    card: Option<bool>,
    scale: Option<bool>,
    bold: Option<bool>,
    smooth_seconds: Option<Num>,
    update_seconds: Option<Num>,
    range: Option<[Num; 2]>,
    history_seconds: Option<u32>,
    color: Option<String>,
    color_steps: Option<Vec<(Num, String)>>,
    blend: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct HomeAssistantTable {
    on: bool,
    encrypt: bool,
    key: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct MqttTable {
    on: bool,
    host: Option<String>,
    port: Option<u16>,
    user: Option<String>,
    password: Option<String>,
    topic_prefix: Option<String>,
    every_seconds: Option<u16>,
    retain: Option<bool>,
    announce_to_home_assistant: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct UpsTable {
    on: bool,
    power_cut: String,
    warning_percent: u8,
    shutdown_percent: u8,
    user: Option<String>,
    password: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct WifiTable {
    home: Option<HomeTable>,
    hotspot: Option<HotspotTable>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct HomeTable {
    on: bool,
    network: Option<String>,
    password: Option<String>,
    setup_page: Option<bool>,
    setup_page_password: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct HotspotTable {
    name: Option<String>,
    password: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct PinsTable {
    status_light: bool,
    can: Option<SerialPins>,
    uart: Option<SerialPins>,
    display: Option<DisplayPinsTable>,
    debug_log: Option<LogPins>,
    charging_switch: Option<ContactPin>,
    discharging_switch: Option<ContactPin>,
    balancing_switch: Option<ContactPin>,
    buzzer: Option<BuzzerPin>,
    alarm_output: Option<OutputPin>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct SerialPins {
    tx: u8,
    rx: u8,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct LogPins {
    tx: u8,
}

/// `spi` has clock, data, dc and perhaps cs, reset and backlight; `i2c` has
/// sda, scl and perhaps reset.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct DisplayPinsTable {
    bus: String,
    clock: Option<u8>,
    data: Option<u8>,
    dc: Option<u8>,
    cs: Option<u8>,
    sda: Option<u8>,
    scl: Option<u8>,
    reset: Option<u8>,
    backlight: Option<u8>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct ContactPin {
    pin: u8,
    kind: String,
    closes_to: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct BuzzerPin {
    pin: u8,
    sounds_on: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct OutputPin {
    pin: u8,
    on_when: String,
}

/// What an alarm can watch: its name in the file, which says the unit, and
/// how many of the setting's own steps make one of it.
const WATCHED: [(Watched, &str, f64); 7] = [
    (Watched::Soc, "charge-percent", 1.0),
    (Watched::Cell, "cell-volts", 1000.0),
    (Watched::Delta, "cell-difference-millivolts", 1.0),
    (Watched::Voltage, "pack-volts", 1000.0),
    (Watched::Charge, "charging-amps", 1000.0),
    (Watched::Discharge, "discharging-amps", 1000.0),
    (Watched::Temperature, "temperature-celsius", 10.0),
];
const FAULT: &str = "bms-protection";
const NO_DATA: &str = "no-data";
const SOUNDS: [(Sound, &str); 3] = [
    (Sound::None, "none"),
    (Sound::Once, "once"),
    (Sound::Repeat, "repeat"),
];
const KINDS: [&str; 4] = ["jbd", "jk", "daly", "ant"];

/// Said above a table, where its keys don't explain themselves.
const NOTES: [(&str, &str); 8] = [
    (
        "[alarms]",
        "Each rule: what to watch, the limit it starts at (above or below), where it ends again,\n\
         # and how long the limit has to be passed first. output switches the alarm output on.",
    ),
    (
        "[computer]",
        "power-cut: when the computer is told that it runs on the battery: always, low or never.",
    ),
    (
        "[can]",
        "device: vesc, inverter or dronecan. An autopilot (dronecan) gives node-id 0 an ID.",
    ),
    (
        "[display.layout]",
        "Places and sizes of blocks are in steps of 4 pixels. What a block leaves out is as usual.",
    ),
    (
        "[network-ups]",
        "power-cut: when devices are told that the mains failed: always, low or never.",
    ),
    (
        "[wifi.home]",
        "setup-page: whether this board's setup page opens from the home network.",
    ),
    (
        "[wifi.hotspot]",
        "Without a name it has the board's own, without a password it is open.",
    ),
    (
        "[pins]",
        "GPIO numbers. A feature that isn't listed has no pins and is off.",
    ),
];

/// `v`, unless it is what is meant without it.
fn unless<T: PartialEq>(v: T, usual: &T) -> Option<T> {
    (v != *usual).then_some(v)
}

fn text(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

/// The steps a block's metric counts in, per unit in the file: thousandths,
/// and seconds for a time.
fn steps(m: Metric) -> f64 {
    if m == Metric::TimeLeft { 1.0 } else { 1000.0 }
}

/// Writes the file. `date` is today's.
pub(super) fn write(s: &Settings, date: &str) -> Result<String, String> {
    let toml = toml::to_string(&File::from(s)).map_err(|e| e.to_string())?;
    let label = crate::firmware::board_label(&s.board);
    let mut out = format!(
        "# BabelBMS settings, saved on {date}. Board: {label}.\n\
         # Restore them on the Backup page of the setup app.\n\
         # This file has your passwords, PINs and keys in plain text: keep it private.\n\n"
    );
    for line in toml.lines() {
        if let Some((_, note)) = NOTES.iter().find(|(table, _)| *table == line) {
            out.push_str("# ");
            out.push_str(note);
            out.push('\n');
        }
        // I²C addresses are known by their hexadecimal digits.
        match line.strip_prefix("i2c-address = ").map(str::parse::<u8>) {
            Some(Ok(address)) => out.push_str(&format!("i2c-address = 0x{address:02X}")),
            _ => out.push_str(line),
        }
        out.push('\n');
    }
    Ok(out)
}

impl From<&Settings> for File {
    fn from(s: &Settings) -> Self {
        Self {
            board: s.board.clone(),
            firmware: s.firmware.clone(),
            bms: s.bms.as_ref().map(Into::into),
            alarms: s.alarms.as_ref().map(Into::into),
            computer: s.computer.map(|h| ComputerTable {
                on: h.enabled,
                power_cut: h.on_battery.as_str().into(),
                warning_percent: h.warning_percent,
                shutdown_percent: h.shutdown_percent,
            }),
            can: s.can.as_ref().map(Into::into),
            display: s
                .display
                .as_ref()
                .map(|(p, l)| display_table(p, l.as_ref())),
            home_assistant: s.home_assistant.map(|h| HomeAssistantTable {
                on: h.on,
                encrypt: h.encrypt,
                key: h.key.map(|k| k.to_string()),
            }),
            mqtt: s.mqtt.as_ref().map(|m| MqttTable {
                on: m.enabled,
                host: text(&m.host),
                port: Some(m.port),
                user: text(&m.user),
                password: text(&m.pass),
                topic_prefix: text(&m.prefix),
                every_seconds: Some(m.every_secs),
                retain: Some(m.retain),
                announce_to_home_assistant: Some(m.discovery),
            }),
            network_ups: s.nut.as_ref().map(|n| UpsTable {
                on: n.levels.enabled,
                power_cut: n.levels.on_battery.as_str().into(),
                warning_percent: n.levels.warning_percent,
                shutdown_percent: n.levels.shutdown_percent,
                user: text(&n.login.user),
                password: text(&n.login.pass),
            }),
            wifi: s.wifi.as_ref().map(|w| WifiTable {
                home: w.home.as_ref().map(|h| HomeTable {
                    on: h.on,
                    network: text(&h.ssid),
                    password: text(&h.pass),
                    setup_page: Some(h.web),
                    setup_page_password: text(&h.page_pass),
                }),
                hotspot: w.hotspot.as_ref().map(|h| HotspotTable {
                    name: text(&h.name),
                    password: text(&h.pass),
                }),
            }),
            pins: s.pins.as_ref().map(Into::into),
        }
    }
}

impl From<&Bms> for BmsTable {
    fn from(b: &Bms) -> Self {
        Self {
            connection: if b.link.wired { "uart" } else { "bluetooth" }.into(),
            uart_protocol: Some(b.link.protocol.as_str().into()),
            bluetooth: b.paired.as_ref().map(|p| PairedTable {
                kind: kind_str(p.kind).into(),
                address: DisplayAddr(p.addr).to_string(),
                random_address: p.addr.random,
                pin: p.pin.as_deref().and_then(text),
            }),
            phone_app: b.phone_app.as_ref().map(|r| PhoneAppTable {
                on: r.enabled,
                name: text(&r.name),
                pin: text(&r.pin),
            }),
        }
    }
}

impl From<&AlarmSettings> for AlarmsTable {
    fn from(s: &AlarmSettings) -> Self {
        let rule = |r: &Rule| {
            let (watch, above, below, ends_at) = match r.trigger {
                Trigger::Fault => (FAULT, None, None, None),
                Trigger::NoData => (NO_DATA, None, None, None),
                Trigger::Limit(l) => {
                    let known = WATCHED.iter().find(|(m, ..)| *m == l.metric);
                    let (name, per) = known.map_or(("", 1.0), |(_, name, per)| (*name, *per));
                    let at = Some(Num::of(l.at, per));
                    let (above, below) = match l.side {
                        Side::Above => (at, None),
                        Side::Below => (None, at),
                    };
                    (name, above, below, Some(Num::of(l.clear, per)))
                }
            };
            RuleTable {
                watch: watch.into(),
                above,
                below,
                ends_at,
                after_seconds: Some(r.secs),
                sound: name_of(&SOUNDS, &r.sound),
                output: Some(r.out),
            }
        };
        Self {
            on: s.enabled,
            rules: s.rules.0.iter().map(rule).collect(),
        }
    }
}

fn name_of<T: PartialEq>(names: &[(T, &str)], v: &T) -> Option<String> {
    names
        .iter()
        .find(|(n, _)| n == v)
        .map(|(_, name)| (*name).into())
}

impl From<&CanSettings> for CanTable {
    fn from(c: &CanSettings) -> Self {
        let l = &c.limits;
        let tenths = |v: u16| Num::of(v, 10.0);
        Self {
            on: c.enabled,
            device: c.protocol.as_str().into(),
            bitrate_kbps: Some(c.kbps),
            node_id: Some(c.node_id),
            updates_per_second: Some(c.rate_hz),
            battery_number: Some(c.battery),
            inverter_limits: unless(*l, &Default::default()).map(|l| LimitsTable {
                charge_volts: tenths(l.charge_dv),
                discharge_volts: tenths(l.discharge_dv),
                charge_amps: tenths(l.charge_da),
                discharge_amps: tenths(l.discharge_da),
            }),
        }
    }
}

const NO_PANEL: &str = "none";

fn display_table(p: &PanelSettings, layout: Option<&Layout>) -> DisplayTable {
    let usual = p.panel.map(PanelSettings::for_panel).unwrap_or_default();
    DisplayTable {
        panel: p.panel.map_or(NO_PANEL, |p| p.id).into(),
        rotation: Some(u16::from(p.rotation) * 90),
        brightness_percent: Some(p.brightness),
        invert: p.invert,
        swap_red_blue: p.bgr,
        mirror: unless(p.mirror, &usual.mirror),
        offset: p.offset.map(|(x, y)| [x, y]),
        spi_mhz: unless(p.mhz, &usual.mhz),
        i2c_address: unless(p.address, &usual.address),
        backlight_on_when_low: unless(p.backlight_low, &usual.backlight_low),
        layout: layout.map(|l| LayoutTable {
            light: l.theme.light,
            background: l.theme.background.map(|c| c.to_string()),
            accent: Some(l.theme.accent.to_string()),
            fahrenheit: l.theme.fahrenheit,
            blocks: l.blocks.iter().map(Into::into).collect(),
        }),
    }
}

impl From<&Block> for BlockTable {
    fn from(b: &Block) -> Self {
        let usual = Block::default();
        let per = steps(b.metric);
        let tenths = |v: u8| Num::of(v, 10.0);
        let has_metric = b.kind.has_metric() || b.metric != usual.metric;
        let styles = b.kind.styles();
        Self {
            kind: b.kind.as_str().into(),
            metric: has_metric.then(|| b.metric.as_str().into()),
            text: text(&b.text),
            x: b.x,
            y: b.y,
            width: b.w,
            height: b.h,
            style: unless(b.style, &usual.style)
                .and_then(|s| styles.get(usize::from(s)))
                .map(|s| (*s).into()),
            align: unless(b.align, &usual.align).map(|a| a.as_str().into()),
            size: unless(b.size, &usual.size),
            decimals: b.decimals,
            label: unless(b.label, &usual.label),
            unit: unless(b.unit, &usual.unit),
            value: unless(b.value, &usual.value),
            absolute: unless(b.absolute, &usual.absolute),
            card: unless(b.card, &usual.card),
            scale: unless(b.scale, &usual.scale),
            bold: unless(b.bold, &usual.bold),
            smooth_seconds: unless(b.smooth, &usual.smooth).map(tenths),
            update_seconds: unless(b.every, &usual.every).map(tenths),
            range: b.range.map(|(lo, hi)| [Num::of(lo, per), Num::of(hi, per)]),
            history_seconds: unless(b.window, &usual.window),
            color: unless(b.ink, &usual.ink).map(|i| i.to_string()),
            color_steps: (!b.stops.is_empty()).then(|| {
                b.stops
                    .iter()
                    .map(|s| (Num::of(s.from, per), s.ink.to_string()))
                    .collect()
            }),
            blend: unless(b.blend, &usual.blend),
        }
    }
}

impl From<&Pins> for PinsTable {
    fn from(p: &Pins) -> Self {
        let serial = |(tx, rx)| SerialPins { tx, rx };
        let contact = |f| {
            p.switches()
                .find(|(of, ..)| *of == f)
                .map(|(_, c, pin)| ContactPin {
                    pin,
                    kind: match c.kind {
                        board_pins::Kind::Latching => "switch",
                        board_pins::Kind::Momentary => "button",
                    }
                    .into(),
                    closes_to: match c.pull {
                        Pull::Up => "gnd",
                        Pull::Down => "3v3",
                    }
                    .into(),
                })
        };
        Self {
            status_light: p.light,
            can: p.can().map(serial),
            uart: p.uart().map(serial),
            display: p.get(Feature::Display).map(|w| {
                let [a, b, c, d, e, f] = w.slots();
                if w.wiring() == Wiring::I2c {
                    DisplayPinsTable {
                        bus: "i2c".into(),
                        sda: a,
                        scl: b,
                        reset: c,
                        ..Default::default()
                    }
                } else {
                    DisplayPinsTable {
                        bus: "spi".into(),
                        clock: a,
                        data: b,
                        dc: c,
                        cs: d,
                        reset: e,
                        backlight: f,
                        ..Default::default()
                    }
                }
            }),
            debug_log: p.log().map(|tx| LogPins { tx }),
            charging_switch: contact(Function::Charge),
            discharging_switch: contact(Function::Discharge),
            balancing_switch: contact(Function::Balancer),
            buzzer: p.buzzer().map(|(b, pin)| BuzzerPin {
                pin,
                sounds_on: b.as_str().into(),
            }),
            alarm_output: p.alarm_out().map(|(a, pin)| OutputPin {
                pin,
                on_when: a.as_str().into(),
            }),
        }
    }
}

/// Reads a file: the settings, or everything that is wrong with it.
pub(super) fn read(source: &str) -> Result<Settings, Vec<String>> {
    let file: File = toml::from_str(source).map_err(|e| vec![syntax(source, &e)])?;
    let mut c = Check::default();
    let s = c.settings(&file);
    if !c.problems.is_empty() {
        return Err(c.problems);
    }
    if s.parts().is_empty() {
        return Err(vec!["There are no settings in it.".into()]);
    }
    Ok(s)
}

/// An error of the TOML itself, or of a key's name or type.
fn syntax(source: &str, e: &toml::de::Error) -> String {
    let message = e.message().lines().collect::<Vec<_>>().join(", ");
    match e.span().and_then(|s| source.get(..s.start)) {
        Some(before) => format!("Line {}: {message}", before.matches('\n').count() + 1),
        None => message,
    }
}

/// Collects what is wrong, by key.
#[derive(Default)]
struct Check {
    problems: Vec<String>,
}

impl Check {
    fn problem(&mut self, key: &str, what: &str) {
        self.problems.push(format!("{key}: {what}"));
    }

    /// `v` if it is there; else says that `key` is `what`.
    fn need<T>(&mut self, key: &str, v: Option<T>, what: &str) -> Option<T> {
        if v.is_none() {
            self.problem(key, what);
        }
        v
    }

    fn word<'a, T>(
        &mut self,
        key: &str,
        word: &str,
        v: Option<T>,
        known: impl IntoIterator<Item = &'a str>,
    ) -> Option<T> {
        if v.is_none() {
            let known: Vec<_> = known.into_iter().collect();
            let what = format!("“{word}” isn't one of: {}", known.join(", "));
            self.problem(key, &what);
        }
        v
    }

    /// A text that may be left out, `ok` as far as the board is concerned.
    fn text<const N: usize>(
        &mut self,
        key: &str,
        v: &Option<String>,
        ok: impl Fn(&str) -> bool,
        what: &str,
    ) -> heapless::String<N> {
        let v = v.as_deref().unwrap_or_default();
        let fits = heapless::String::try_from(v).ok().filter(|_| ok(v));
        self.need(key, fits, what).unwrap_or_default()
    }

    /// A number in the file as `per` times as many whole steps.
    fn steps<T: TryFrom<i64>>(&mut self, key: &str, v: Num, per: f64) -> Option<T> {
        let steps = (v.0 * per).round();
        // Far inside what an i64 and an f64 both hold exactly.
        let whole = (steps.abs() < 1e12).then_some(steps as i64);
        let v = whole.and_then(|v| T::try_from(v).ok());
        self.need(key, v, "this number is out of range")
    }

    fn settings(&mut self, f: &File) -> Settings {
        for (key, v) in [("board", &f.board), ("firmware", &f.firmware)] {
            // They also go into the header of the next file.
            if v.chars().any(char::is_control) {
                self.problem(key, "a name in one line");
            }
        }
        Settings {
            board: f.board.clone(),
            firmware: f.firmware.clone(),
            bms: f.bms.as_ref().and_then(|t| self.bms(t)),
            alarms: f.alarms.as_ref().map(|t| self.alarms(t)),
            computer: f.computer.as_ref().and_then(|t| {
                let (warn, shut) = (t.warning_percent, t.shutdown_percent);
                self.levels("computer", t.on, &t.power_cut, warn, shut)
            }),
            can: f.can.as_ref().and_then(|t| self.can(t)),
            display: f.display.as_ref().and_then(|t| self.display(t)),
            home_assistant: f.home_assistant.as_ref().map(|t| {
                let key = t.key.as_deref().and_then(|k| {
                    let what = "a key has 32 hexadecimal digits";
                    self.need("home-assistant.key", BthomeKey::parse(k), what)
                });
                HomeAssistant {
                    on: t.on,
                    encrypt: t.encrypt,
                    key,
                }
            }),
            mqtt: f.mqtt.as_ref().map(|t| self.mqtt(t)),
            nut: f.network_ups.as_ref().and_then(|t| self.ups(t)),
            wifi: f.wifi.as_ref().map(|t| Wifi {
                home: t.home.as_ref().map(|t| self.home(t)),
                hotspot: t.hotspot.as_ref().map(|t| HotspotSettings {
                    name: self.text("wifi.hotspot.name", &t.name, valid_name, WIFI_NAME),
                    pass: self.text("wifi.hotspot.password", &t.password, valid_pass, WIFI_PASS),
                }),
            }),
            pins: f.pins.as_ref().map(|t| self.pins(t)),
        }
    }

    fn bms(&mut self, t: &BmsTable) -> Option<Bms> {
        let wired = match t.connection.as_str() {
            "bluetooth" => Some(false),
            "uart" => Some(true),
            _ => None,
        };
        let known = ["bluetooth", "uart"];
        let wired = self.word("bms.connection", &t.connection, wired, known);
        let protocol = match &t.uart_protocol {
            None => Some(UartProtocol::default()),
            Some(p) => {
                let known = UartProtocol::ALL.map(UartProtocol::as_str);
                self.word("bms.uart-protocol", p, UartProtocol::parse(p), known)
            }
        };
        let paired = t.bluetooth.as_ref().and_then(|t| {
            let kind = self.word("bms.bluetooth.kind", &t.kind, parse_kind(&t.kind), KINDS);
            let addr = parse_addr(&t.address, t.random_address);
            let what = "an address looks like A4:C1:37:12:34:56";
            let addr = self.need("bms.bluetooth.address", addr, what);
            let what = "a PIN has at most 16 characters";
            let pin = self.text("bms.bluetooth.pin", &t.pin, |_| true, what);
            Some(Paired {
                kind: kind?,
                addr: addr?,
                pin: (!pin.is_empty()).then_some(pin),
            })
        });
        let phone_app = t.phone_app.as_ref().map(|t| RelaySettings {
            enabled: t.on,
            name: self.text(
                "bms.phone-app.name",
                &t.name,
                valid_app_name,
                "a name has at most 20 letters without accents",
            ),
            pin: self.text(
                "bms.phone-app.pin",
                &t.pin,
                valid_pin,
                "a PIN has 6 characters",
            ),
        });
        Some(Bms {
            link: LinkSettings {
                wired: wired?,
                protocol: protocol?,
            },
            paired,
            phone_app,
        })
    }

    fn alarms(&mut self, t: &AlarmsTable) -> AlarmSettings {
        let mut rules = AlarmRules::default();
        for (i, t) in t.rules.iter().enumerate() {
            let key = format!("alarms.rules, number {}", i + 1);
            if let Some(rule) = self.rule(&key, t)
                && rules.0.push(rule).is_err()
            {
                self.problem("alarms.rules", "a board has room for 8 alarms");
                break;
            }
        }
        AlarmSettings {
            enabled: t.on,
            rules,
        }
    }

    fn rule(&mut self, key: &str, t: &RuleTable) -> Option<Rule> {
        let trigger = match t.watch.as_str() {
            FAULT => Trigger::Fault,
            NO_DATA => Trigger::NoData,
            watch => {
                let known = WATCHED.iter().find(|(_, name, _)| *name == watch);
                let names = WATCHED.iter().map(|(_, name, _)| *name);
                let names = names.chain([FAULT, NO_DATA]);
                let (metric, _, per) = self.word(key, watch, known, names)?;
                let (side, at) = match (t.above, t.below) {
                    (Some(at), None) => (Side::Above, at),
                    (None, Some(at)) => (Side::Below, at),
                    _ => {
                        self.problem(key, "it needs either above or below");
                        return None;
                    }
                };
                let mut limit = Limit::new(*metric, side, self.steps(key, at, *per)?);
                if let Some(v) = t.ends_at {
                    limit.clear = self.steps(key, v, *per)?;
                }
                Trigger::Limit(limit)
            }
        };
        let mut rule = Rule::new(trigger);
        rule.secs = t.after_seconds.unwrap_or(rule.secs);
        rule.out = t.output.unwrap_or(false);
        if let Some(s) = &t.sound {
            let known = SOUNDS.iter().find(|(_, name)| name == s).map(|(v, _)| *v);
            rule.sound = self.word(key, s, known, SOUNDS.map(|(_, name)| name))?;
        }
        let what = "its limit is out of range, it ends on the wrong side of the limit, \
                    or after-seconds is over 600";
        self.need(key, rule.is_valid().then_some(rule), what)
    }

    fn levels(
        &mut self,
        table: &str,
        enabled: bool,
        power_cut: &str,
        warning_percent: u8,
        shutdown_percent: u8,
    ) -> Option<HidSettings> {
        let known = OnBattery::ALL.map(OnBattery::as_str);
        let key = format!("{table}.power-cut");
        let when = self.word(&key, power_cut, OnBattery::parse(power_cut), known)?;
        let s = HidSettings {
            enabled,
            on_battery: when,
            warning_percent,
            shutdown_percent,
        };
        let what = format!(
            "shutdown-percent has to be at least 1 and below warning-percent, \
             which goes up to {}",
            HidSettings::MAX_WARNING
        );
        self.need(table, s.is_valid().then_some(s), &what)
    }

    fn can(&mut self, t: &CanTable) -> Option<CanSettings> {
        let known = CanProtocol::ALL.map(CanProtocol::as_str);
        let protocol = CanProtocol::parse(&t.device);
        let protocol = self.word("can.device", &t.device, protocol, known)?;
        let mut limits = CanSettings::DEFAULT.limits;
        if let Some(l) = &t.inverter_limits {
            let key = "can.inverter-limits";
            limits.charge_dv = self.steps(key, l.charge_volts, 10.0)?;
            limits.discharge_dv = self.steps(key, l.discharge_volts, 10.0)?;
            limits.charge_da = self.steps(key, l.charge_amps, 10.0)?;
            limits.discharge_da = self.steps(key, l.discharge_amps, 10.0)?;
        }
        let s = CanSettings {
            enabled: t.on,
            protocol,
            node_id: t.node_id.unwrap_or(protocol.default_node_id()),
            kbps: t.bitrate_kbps.unwrap_or(protocol.default_kbps()),
            rate_hz: t.updates_per_second.unwrap_or(protocol.rates_hz().0),
            battery: t.battery_number.unwrap_or(0),
            limits,
        };
        let what = "the bitrate is 125, 250, 500 or 1000, the node ID and the rate have to \
                    suit the device, and an inverter needs all four limits";
        self.need("can", s.is_valid().then_some(s), what)
    }

    fn display(&mut self, t: &DisplayTable) -> Option<(PanelSettings, Option<Layout>)> {
        let mut s = if t.panel == NO_PANEL {
            PanelSettings::default()
        } else {
            let known = PANELS.iter().map(|p| p.id).chain([NO_PANEL]);
            let panel = self.word("display.panel", &t.panel, Panel::find(&t.panel), known)?;
            PanelSettings::for_panel(panel)
        };
        if let Some(degrees) = t.rotation {
            let turns = degrees.is_multiple_of(90).then_some(degrees / 90);
            let turns = turns.and_then(|t| u8::try_from(t).ok()).filter(|t| *t < 4);
            let what = "it can be 0, 90, 180 or 270";
            s.rotation = self.need("display.rotation", turns, what)?;
        }
        s.brightness = t.brightness_percent.unwrap_or(s.brightness);
        s.invert = t.invert;
        s.bgr = t.swap_red_blue;
        s.mirror = t.mirror.unwrap_or(s.mirror);
        s.offset = t.offset.map(|[x, y]| (x, y));
        s.mhz = t.spi_mhz.unwrap_or(s.mhz);
        s.address = t.i2c_address.unwrap_or(s.address);
        s.backlight_low = t.backlight_on_when_low.unwrap_or(s.backlight_low);
        let what = "the brightness goes to 100, spi-mhz to 80, i2c-address from 8 to 119";
        let s = self.need("display", s.is_valid().then_some(s), what)?;
        let layout = match (&t.layout, s.panel.zip(s.size())) {
            (Some(t), Some((p, (w, h)))) => {
                let l = self.layout(t)?;
                let what = "the blocks don't fit the display";
                let fits = crate::screen::fits(&l, w, h, p.color);
                Some(self.need("display.layout", fits.then_some(l), what)?)
            }
            _ => None,
        };
        Some((s, layout))
    }

    fn layout(&mut self, t: &LayoutTable) -> Option<Layout> {
        let mut color = |key: &str, v: &Option<String>| {
            let what = "a color looks like ff8800";
            v.as_deref()
                .and_then(|v| self.need(key, Rgb::parse(v), what))
        };
        let theme = Theme {
            light: t.light,
            background: color("display.layout.background", &t.background),
            accent: color("display.layout.accent", &t.accent).unwrap_or(Theme::ACCENT),
            fahrenheit: t.fahrenheit,
        };
        let mut l = Layout {
            theme,
            ..Layout::default()
        };
        for (i, t) in t.blocks.iter().enumerate() {
            let key = format!("display.layout.blocks, number {}", i + 1);
            let block = self.block(&key, t)?;
            let room = l.blocks.push(block).ok();
            self.need(&key, room, "a layout has room for 20 blocks")?;
        }
        Some(l)
    }

    fn block(&mut self, key: &str, t: &BlockTable) -> Option<Block> {
        let known = Kind::ALL.map(Kind::as_str);
        let kind = self.word(key, &t.kind, Kind::parse(&t.kind), known)?;
        let usual = Block::default();
        let metric = match &t.metric {
            Some(m) => {
                let known = Metric::ALL.map(Metric::as_str);
                self.word(key, m, Metric::parse(m), known)?
            }
            None => usual.metric,
        };
        let style = match &t.style {
            Some(s) => {
                let at = kind.styles().iter().position(|k| k == s);
                self.word(key, s, at, kind.styles().iter().copied())? as u8
            }
            None => usual.style,
        };
        let align = match &t.align {
            Some(a) => {
                let known = Align::ALL.map(Align::as_str);
                self.word(key, a, Align::parse(a), known)?
            }
            None => usual.align,
        };
        let per = steps(metric);
        let range = match t.range {
            Some([lo, hi]) => Some((self.steps(key, lo, per)?, self.steps(key, hi, per)?)),
            None => None,
        };
        let color = "a color is text, dim, accent, good, warn, bad or like ff8800";
        let ink = match &t.color {
            Some(c) => self.need(key, Ink::parse(c), color)?,
            None => usual.ink,
        };
        let mut stops = usual.stops.clone();
        for (from, ink) in t.color_steps.iter().flatten() {
            let stop = Stop {
                from: self.steps(key, *from, per)?,
                ink: self.need(key, Ink::parse(ink), color)?,
            };
            let room = stops.push(stop).ok();
            self.need(key, room, "a block has room for 4 color-steps")?;
        }
        let mut tenths = |v: Option<Num>, usual| match v {
            Some(v) => self.steps(key, v, 10.0),
            None => Some(usual),
        };
        let smooth = tenths(t.smooth_seconds, usual.smooth)?;
        let every = tenths(t.update_seconds, usual.every)?;
        Some(Block {
            kind,
            metric,
            x: t.x,
            y: t.y,
            w: t.width,
            h: t.height,
            style,
            align,
            size: t.size.unwrap_or(usual.size),
            decimals: t.decimals,
            label: t.label.unwrap_or(usual.label),
            unit: t.unit.unwrap_or(usual.unit),
            value: t.value.unwrap_or(usual.value),
            absolute: t.absolute.unwrap_or(usual.absolute),
            card: t.card.unwrap_or(usual.card),
            scale: t.scale.unwrap_or(usual.scale),
            bold: t.bold.unwrap_or(usual.bold),
            smooth,
            every,
            range,
            window: t.history_seconds.unwrap_or(usual.window),
            ink,
            stops,
            blend: t.blend.unwrap_or(usual.blend),
            text: self.text(
                key,
                &t.text,
                bms_display::valid_text,
                "a text has at most 16 letters",
            ),
        })
    }

    fn mqtt(&mut self, t: &MqttTable) -> MqttSettings {
        use mqtt_out::settings::{valid_host, valid_login, valid_prefix};
        let login = "at most 64 characters";
        let s = MqttSettings {
            enabled: t.on,
            host: self.text(
                "mqtt.host",
                &t.host,
                valid_host,
                "a name or an address, without a port",
            ),
            port: t.port.unwrap_or(MqttSettings::DEFAULT_PORT),
            user: self.text("mqtt.user", &t.user, valid_login, login),
            pass: self.text("mqtt.password", &t.password, valid_login, login),
            prefix: self.text(
                "mqtt.topic-prefix",
                &t.topic_prefix,
                valid_prefix,
                "letters, digits, dots, - and _, with / between levels",
            ),
            every_secs: t.every_seconds.unwrap_or(MqttSettings::DEFAULT_EVERY_SECS),
            retain: t.retain.unwrap_or(MqttSettings::DEFAULT.retain),
            discovery: t
                .announce_to_home_assistant
                .unwrap_or(MqttSettings::DEFAULT.discovery),
        };
        if !s.is_valid() {
            let what = "it needs a host to be on, a port above 0, and every-seconds from 1 to 3600";
            self.problem("mqtt", what);
        }
        s
    }

    fn ups(&mut self, t: &UpsTable) -> Option<NutSettings> {
        use nut_server::settings::valid_login;
        let (warn, shut) = (t.warning_percent, t.shutdown_percent);
        let levels = self.levels("network-ups", t.on, &t.power_cut, warn, shut);
        let what = "at most 32 letters, digits and signs, without spaces and quotes";
        let login = bms_console::NutLogin {
            user: self.text("network-ups.user", &t.user, valid_login, what),
            pass: self.text("network-ups.password", &t.password, valid_login, what),
        };
        let s = NutSettings {
            levels: levels?,
            login,
        };
        let what = "a user name needs a password, and a password a user name";
        self.need("network-ups", s.is_valid().then_some(s), what)
    }

    fn home(&mut self, t: &HomeTable) -> HomeSettings {
        let page = "a password has at most 32 characters";
        let usual = HomeSettings::default();
        let s = HomeSettings {
            on: t.on,
            web: t.setup_page.unwrap_or(usual.web),
            page_pass: self.text(
                "wifi.home.setup-page-password",
                &t.setup_page_password,
                valid_page_pass,
                page,
            ),
            ssid: self.text("wifi.home.network", &t.network, valid_name, WIFI_NAME),
            pass: self.text("wifi.home.password", &t.password, valid_pass, WIFI_PASS),
        };
        if s.on && s.ssid.is_empty() {
            self.problem("wifi.home", "it needs a network to be on");
        }
        s
    }

    fn pins(&mut self, t: &PinsTable) -> Pins {
        let mut pins = PinsUpdate::light(t.status_light).apply(Pins::default());
        let mut give = |wiring, used: &[Option<u8>]| {
            let mut slots = [None; MAX_ROLES];
            for (slot, pin) in slots.iter_mut().zip(used) {
                *slot = *pin;
            }
            let wires = Wires::new(wiring, slots);
            if let Some(w) = wires {
                pins = pins.with(w);
            }
            wires.is_some()
        };
        if let Some(p) = &t.can {
            give(Wiring::Can, &[Some(p.tx), Some(p.rx)]);
        }
        if let Some(p) = &t.uart {
            give(Wiring::Uart, &[Some(p.tx), Some(p.rx)]);
        }
        if let Some(p) = &t.debug_log {
            give(Wiring::Log, &[Some(p.tx)]);
        }
        if let Some(p) = &t.display {
            let spi = [p.clock, p.data, p.dc, p.cs];
            let ok = match p.bus.as_str() {
                "spi" if p.sda.or(p.scl).is_none() => {
                    let [clock, data, dc, cs] = spi;
                    give(Wiring::Spi, &[clock, data, dc, cs, p.reset, p.backlight])
                }
                "i2c"
                    if spi
                        .iter()
                        .flatten()
                        .next()
                        .or(p.backlight.as_ref())
                        .is_none() =>
                {
                    give(Wiring::I2c, &[p.sda, p.scl, p.reset])
                }
                _ => false,
            };
            if !ok {
                let what = "bus = \"spi\" needs clock, data and dc, and can have cs, reset and \
                            backlight; bus = \"i2c\" needs sda and scl, and can have reset";
                self.problem("pins.display", what);
            }
        }
        for (key, f, p) in [
            ("pins.charging-switch", Function::Charge, &t.charging_switch),
            (
                "pins.discharging-switch",
                Function::Discharge,
                &t.discharging_switch,
            ),
            (
                "pins.balancing-switch",
                Function::Balancer,
                &t.balancing_switch,
            ),
        ] {
            let Some(p) = p else { continue };
            let kind = match p.kind.as_str() {
                "switch" => Some(board_pins::Kind::Latching),
                "button" => Some(board_pins::Kind::Momentary),
                _ => None,
            };
            let pull = match p.closes_to.as_str() {
                "gnd" => Some(Pull::Up),
                "3v3" => Some(Pull::Down),
                _ => None,
            };
            let what = "kind is switch or button, closes-to is gnd or 3v3";
            if let Some((kind, pull)) = self.need(key, kind.zip(pull), what) {
                give(Wiring::Contact(f, Contact::new(kind, pull)), &[Some(p.pin)]);
            }
        }
        if let Some(p) = &t.buzzer {
            let kind = Buzzer::parse(&p.sounds_on);
            let known = Buzzer::ALL.map(Buzzer::as_str);
            if let Some(b) = self.word("pins.buzzer.sounds-on", &p.sounds_on, kind, known) {
                give(Wiring::Buzzer(b), &[Some(p.pin)]);
            }
        }
        if let Some(p) = &t.alarm_output {
            let on = Active::parse(&p.on_when);
            let known = Active::ALL.map(Active::as_str);
            if let Some(a) = self.word("pins.alarm-output.on-when", &p.on_when, on, known) {
                give(Wiring::AlarmOut(a), &[Some(p.pin)]);
            }
        }
        pins
    }
}

const WIFI_NAME: &str = "a name has at most 32 characters";
const WIFI_PASS: &str = "a password has 8 to 63 letters without accents, digits and signs";
