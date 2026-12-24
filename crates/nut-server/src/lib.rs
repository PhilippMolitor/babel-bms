//! The pack as a network UPS: a server for the protocol of Network UPS Tools
//! (NUT), which NAS systems, Linux servers and Home Assistant read.
//!
//! Source: NUT's own `docs/net-protocol.txt` (RFC 9271 describes the same
//! protocol) and `docs/nut-names.txt`, checked against `server/netget.c` and
//! `server/netlist.c`. A client sends lines of text to TCP port 3493 and gets
//! lines back.
//!
//! The board only tells: nothing can be switched or set here. Any user name
//! and password do for the login a client insists on, unless the settings
//! have one ([`Login`]). Then the board tells nothing about the battery
//! without it, unlike `upsd`, which lets anyone read. A client can't
//! announce a shutdown (`FSD`) to the others either: `PRIMARY` is refused,
//! and each computer runs as a secondary, which shuts itself down when the
//! status says `OB LB`.
//!
//! When the pack counts as a power cut (`OB`) and as empty (`LB`) comes from
//! the same settings as for the USB battery ([`Levels`]). Without fresh BMS
//! data every question about the battery gets NUT's own answer for that,
//! `ERR DATA-STALE`.
#![no_std]

use core::fmt::{self, Write};

use bms_core::BatteryState;
use heapless::String;
use hid_power::Reporter;
pub use hid_power::Settings as Levels;

pub mod settings;
pub use settings::{Login, Settings};

/// NUT's port.
pub const PORT: u16 = 3493;
/// The name of the UPS. Synology asks for this one.
pub const NAME: &str = "ups";
/// The name QNAP asks for. Both are the same pack.
pub const QNAP_NAME: &str = "qnapups";

/// Longest line a client may send, without its line end. What `upsmon` and
/// the NAS systems send is far shorter, passwords included.
pub const MAX_LINE: usize = 160;
/// Longest answer: `LIST VAR` with every variable.
pub const MAX_ANSWER: usize = 1280;
/// `upsd` drops a client that says nothing for this long.
pub const IDLE_SECS: u64 = 60;

/// The pack at the moment of a question.
#[derive(Debug, Clone, Copy)]
pub struct Ups<'a> {
    pub battery: &'a BatteryState,
    /// Tell clients that the mains failed ([`Power::on_battery`]).
    pub on_battery: bool,
    pub levels: &'a Levels,
    /// Tells this board from others: its name on the network.
    pub serial: &'a str,
}

/// Keeps what decides about "on battery" between readings.
#[derive(Debug, Clone, Copy, Default)]
pub struct Power(Reporter);

impl Power {
    pub const fn new() -> Self {
        Self(Reporter::new())
    }

    pub fn on_battery(&mut self, s: &BatteryState, levels: &Levels) -> bool {
        self.0.on_battery(s, levels)
    }
}

/// A variable, by its name in `nut-names.txt`.
type Value = fn(&Ups<'_>, &mut dyn Write) -> Known;

/// `None`: the BMS doesn't say, so the variable isn't there.
type Known = Option<fmt::Result>;

/// In the order `LIST VAR` gives them.
const VARIABLES: &[(&str, &str, Value)] = &[
    ("battery.capacity", "Battery capacity (Ah)", |u, w| {
        let mah = u.battery.full_charge_mah;
        (mah > 0).then(|| fixed(w, i64::from(mah), 1000, 1))
    }),
    ("battery.charge", "Battery charge (percent)", |u, w| {
        Some(write!(w, "{}", charge(u)))
    }),
    (
        "battery.charge.low",
        "Remaining battery level when UPS switches to LB (percent)",
        |u, w| Some(write!(w, "{}", u.levels.shutdown_percent)),
    ),
    (
        "battery.charge.warning",
        "Battery level when UPS switches to \"Warning\" state (percent)",
        |u, w| Some(write!(w, "{}", u.levels.warning_percent)),
    ),
    (
        "battery.charger.status",
        "Status of the battery charger",
        |u, w| {
            Some(w.write_str(if u.battery.is_charging() {
                "charging"
            } else if u.battery.is_discharging() {
                "discharging"
            } else {
                "resting"
            }))
        },
    ),
    ("battery.current", "Battery current (A)", |u, w| {
        Some(fixed(w, i64::from(u.battery.current_ma), 1000, 2))
    }),
    ("battery.runtime", "Battery runtime (seconds)", |u, w| {
        u.battery.time_to_empty_s().map(|s| write!(w, "{s}"))
    }),
    (
        "battery.temperature",
        "Battery temperature (degrees C)",
        |u, w| {
            let t = u.battery.max_temperature()?;
            Some(fixed(w, i64::from(t.0), 10, 1))
        },
    ),
    ("battery.voltage", "Battery voltage (V)", |u, w| {
        Some(fixed(w, i64::from(u.battery.voltage_mv), 1000, 2))
    }),
    ("device.mfr", "Device manufacturer", mfr),
    ("device.model", "Device model", model),
    ("device.serial", "Device serial number", serial),
    ("device.type", "Device type", |_, w| {
        Some(w.write_str("ups"))
    }),
    ("ups.mfr", "UPS manufacturer", mfr),
    ("ups.model", "UPS model", model),
    ("ups.serial", "UPS serial number", serial),
    ("ups.status", "UPS status", |u, w| Some(status(u, w))),
];

fn mfr(_: &Ups<'_>, w: &mut dyn Write) -> Known {
    Some(w.write_str("BabelBMS"))
}

fn model(_: &Ups<'_>, w: &mut dyn Write) -> Known {
    Some(w.write_str("Battery pack"))
}

fn serial(u: &Ups<'_>, w: &mut dyn Write) -> Known {
    Some(w.write_str(u.serial))
}

fn charge(u: &Ups<'_>) -> u8 {
    u.battery.soc_percent.min(100)
}

/// `OL` (mains) or `OB` (battery), then `LB` once the computers have to shut
/// down, then which way the current flows.
fn status(u: &Ups<'_>, w: &mut dyn Write) -> fmt::Result {
    w.write_str(if u.on_battery { "OB" } else { "OL" })?;
    if u.on_battery && charge(u) <= u.levels.shutdown_percent {
        w.write_str(" LB")?;
    }
    if u.battery.is_charging() {
        w.write_str(" CHRG")?;
    } else if u.battery.is_discharging() {
        w.write_str(" DISCHRG")?;
    }
    Ok(())
}

/// `value / scale` with that many decimals, cut, not rounded.
fn fixed(w: &mut dyn Write, value: i64, scale: u32, decimals: u32) -> fmt::Result {
    let ten = 10u64.pow(decimals);
    let shown = value.unsigned_abs() * ten / u64::from(scale.max(1));
    let sign = if value < 0 && shown > 0 { "-" } else { "" };
    let (whole, rest) = (shown / ten, shown % ten);
    write!(w, "{sign}{whole}.{rest:0width$}", width = decimals as usize)
}

/// What is wrong with a question, in NUT's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    AccessDenied,
    UnknownUps,
    NoSuchVariable,
    BadArgument,
    UnknownCommand,
    DataStale,
    AlreadyLoggedIn,
    AlreadySetUser,
    AlreadySetPassword,
    UserMissing,
    PasswordMissing,
    NoTls,
    NoCommand,
    ReadOnly,
}

impl Refusal {
    const fn as_str(self) -> &'static str {
        match self {
            Self::AccessDenied => "ACCESS-DENIED",
            Self::UnknownUps => "UNKNOWN-UPS",
            Self::NoSuchVariable => "VAR-NOT-SUPPORTED",
            Self::BadArgument => "INVALID-ARGUMENT",
            Self::UnknownCommand => "UNKNOWN-COMMAND",
            Self::DataStale => "DATA-STALE",
            Self::AlreadyLoggedIn => "ALREADY-LOGGED-IN",
            Self::AlreadySetUser => "ALREADY-SET-USERNAME",
            Self::AlreadySetPassword => "ALREADY-SET-PASSWORD",
            Self::UserMissing => "USERNAME-REQUIRED",
            Self::PasswordMissing => "PASSWORD-REQUIRED",
            Self::NoTls => "FEATURE-NOT-CONFIGURED",
            Self::NoCommand => "CMD-NOT-SUPPORTED",
            Self::ReadOnly => "READONLY",
        }
    }
}

/// The answer to a line, whole, with its line ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub text: String<MAX_ANSWER>,
    /// The client said goodbye: close the connection.
    pub close: bool,
}

impl Answer {
    pub const EMPTY: Self = Self {
        text: String::new(),
        close: false,
    };
}

/// One client's connection.
#[derive(Debug, Clone, Copy, Default)]
pub struct Session {
    /// Whether the user name was the right one, once given.
    user: Option<bool>,
    password: Option<bool>,
    login: bool,
}

impl Session {
    pub const fn new() -> Self {
        Self {
            user: None,
            password: None,
            login: false,
        }
    }

    /// A computer that wants to be told when to shut down.
    pub const fn is_logged_in(&self) -> bool {
        self.login
    }

    /// Answers one line. `ups` is `None` without fresh BMS data; `logins` is
    /// the number of clients logged in, this one included.
    pub fn answer(
        &mut self,
        line: &[u8],
        ups: Option<&Ups<'_>>,
        login: &Login,
        logins: usize,
    ) -> Answer {
        let mut a = Answer::EMPTY;
        let line = core::str::from_utf8(line).unwrap_or("");
        let said = Words::of(line).ok_or(Refusal::BadArgument);
        let done = said.and_then(|words| self.command(&words, ups, login, logins, &mut a));
        if let Err(refusal) = done {
            a.text.clear();
            say(&mut a.text, format_args!("ERR {}", refusal.as_str()));
        }
        a
    }

    fn command(
        &mut self,
        words: &Words<'_>,
        ups: Option<&Ups<'_>>,
        login: &Login,
        logins: usize,
        a: &mut Answer,
    ) -> Result<(), Refusal> {
        let out = &mut a.text;
        match words.command() {
            "GET" | "LIST" if !self.knows(login) => {
                return Err(Refusal::AccessDenied);
            }
            "GET" => return get(words, ups, logins, out),
            "LIST" => return list(words, ups, out),
            "VER" => say(out, format_args!("BabelBMS network UPS")),
            "NETVER" | "PROTVER" => say(out, format_args!("1.3")),
            "HELP" => say(
                out,
                format_args!("Commands: HELP VER PROTVER GET LIST USERNAME PASSWORD LOGIN LOGOUT"),
            ),
            "USERNAME" => {
                let user = words.at(1).ok_or(Refusal::BadArgument)?;
                if self.user.is_some() {
                    return Err(Refusal::AlreadySetUser);
                }
                self.user = Some(user == login.user);
                say(out, format_args!("OK"));
            }
            "PASSWORD" => {
                let password = words.at(1).ok_or(Refusal::BadArgument)?;
                if self.password.is_some() {
                    return Err(Refusal::AlreadySetPassword);
                }
                self.password = Some(password == login.pass);
                say(out, format_args!("OK"));
            }
            "LOGIN" => {
                self.authenticated(login)?;
                words.ups(1)?;
                if core::mem::replace(&mut self.login, true) {
                    return Err(Refusal::AlreadyLoggedIn);
                }
                say(out, format_args!("OK"));
            }
            "LOGOUT" => {
                a.close = true;
                say(out, format_args!("OK Goodbye"));
            }
            "PRIMARY" | "MASTER" | "FSD" => {
                self.authenticated(login)?;
                words.ups(1)?;
                return Err(Refusal::AccessDenied);
            }
            "SET" => {
                self.authenticated(login)?;
                return Err(Refusal::ReadOnly);
            }
            "INSTCMD" => {
                self.authenticated(login)?;
                return Err(Refusal::NoCommand);
            }
            "STARTTLS" => return Err(Refusal::NoTls),
            _ => return Err(Refusal::UnknownCommand),
        }
        Ok(())
    }

    /// Whether the client gave the right user name and password.
    fn knows(&self, login: &Login) -> bool {
        !login.is_needed() || (self.user, self.password) == (Some(true), Some(true))
    }

    /// As in `upsd`, a wrong login is refused only once it is used.
    fn authenticated(&self, login: &Login) -> Result<(), Refusal> {
        if self.user.is_none() {
            return Err(Refusal::UserMissing);
        }
        if self.password.is_none() {
            return Err(Refusal::PasswordMissing);
        }
        if !self.knows(login) {
            return Err(Refusal::AccessDenied);
        }
        Ok(())
    }
}

type Text = String<MAX_ANSWER>;

/// Adds a line to the answer. The longest one fits: a test holds
/// [`MAX_ANSWER`] to that.
fn say(out: &mut Text, line: fmt::Arguments<'_>) {
    let _ = writeln!(out, "{line}");
}

fn get(
    words: &Words<'_>,
    ups: Option<&Ups<'_>>,
    logins: usize,
    out: &mut Text,
) -> Result<(), Refusal> {
    let what = words.at(1).ok_or(Refusal::BadArgument)?;
    let name = words.ups(2)?;
    match what {
        "NUMLOGINS" => say(out, format_args!("NUMLOGINS {name} {logins}")),
        "UPSDESC" => say(out, format_args!("UPSDESC {name} \"{DESCRIPTION}\"")),
        "VAR" => {
            let (var, _, value) = words.variable(3)?;
            let ups = ups.ok_or(Refusal::DataStale)?;
            if !write_variable(out, name, ups, var, *value) {
                return Err(Refusal::NoSuchVariable);
            }
        }
        "DESC" => {
            let (var, desc, _) = words.variable(3)?;
            let _ = write!(out, "DESC {name} {var} \"");
            let _ = write!(Quoted(out), "{desc}");
            say(out, format_args!("\""));
        }
        "CMDDESC" => return Err(Refusal::NoCommand),
        _ => return Err(Refusal::BadArgument),
    }
    Ok(())
}

fn list(words: &Words<'_>, ups: Option<&Ups<'_>>, out: &mut Text) -> Result<(), Refusal> {
    let what = words.at(1).ok_or(Refusal::BadArgument)?;
    if what == "UPS" {
        say(
            out,
            format_args!("BEGIN LIST UPS\nUPS {NAME} \"{DESCRIPTION}\"\nEND LIST UPS"),
        );
        return Ok(());
    }
    let name = words.ups(2)?;
    match what {
        "VAR" => {
            let ups = ups.ok_or(Refusal::DataStale)?;
            say(out, format_args!("BEGIN LIST VAR {name}"));
            for (var, _, value) in VARIABLES {
                write_variable(out, name, ups, var, *value);
            }
            say(out, format_args!("END LIST VAR {name}"));
        }
        // Nothing can be set or run.
        "RW" | "CMD" => {
            say(
                out,
                format_args!("BEGIN LIST {what} {name}\nEND LIST {what} {name}"),
            );
        }
        "ENUM" | "RANGE" => {
            let (var, ..) = words.variable(3)?;
            say(
                out,
                format_args!("BEGIN LIST {what} {name} {var}\nEND LIST {what} {name} {var}"),
            );
        }
        _ => return Err(Refusal::BadArgument),
    }
    Ok(())
}

const DESCRIPTION: &str = "BabelBMS battery pack";

/// `VAR ups battery.charge "87"`, or nothing when the BMS doesn't say.
fn write_variable(out: &mut Text, name: &str, ups: &Ups<'_>, var: &str, value: Value) -> bool {
    let start = out.len();
    let _ = write!(out, "VAR {name} {var} \"");
    let said = value(ups, &mut Quoted(out)).is_some_and(|w| w.is_ok());
    if said {
        say(out, format_args!("\""));
    } else {
        out.truncate(start);
    }
    said
}

/// Escapes what would end a quoted value early.
struct Quoted<'a>(&'a mut Text);

impl Write for Quoted<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            if matches!(c, '"' | '\\') {
                self.0.write_char('\\')?;
            }
            self.0.write_char(c)?;
        }
        Ok(())
    }
}

/// The words of a line. Quotes around one are left out; nothing the board
/// looks at has an escaped character in it.
struct Words<'a>([Option<&'a str>; 4]);

impl<'a> Words<'a> {
    /// `None` for a line whose quotes don't close.
    fn of(line: &'a str) -> Option<Self> {
        let mut words = [None; 4];
        let mut rest = line;
        for word in &mut words {
            rest = rest.trim_start();
            if rest.is_empty() {
                break;
            }
            let (this, after) = match rest.strip_prefix('"') {
                Some(quoted) => split_quoted(quoted)?,
                None => rest
                    .split_once(|c: char| c.is_ascii_whitespace())
                    .unwrap_or((rest, "")),
            };
            *word = Some(this);
            rest = after;
        }
        Some(Self(words))
    }

    fn at(&self, i: usize) -> Option<&'a str> {
        self.0.get(i).copied().flatten()
    }

    fn command(&self) -> &'a str {
        self.at(0).unwrap_or("")
    }

    /// The name of the UPS, as the client said it: the answers repeat it.
    fn ups(&self, i: usize) -> Result<&'a str, Refusal> {
        let name = self.at(i).ok_or(Refusal::BadArgument)?;
        if name == NAME || name == QNAP_NAME {
            Ok(name)
        } else {
            Err(Refusal::UnknownUps)
        }
    }

    fn variable(&self, i: usize) -> Result<&'static (&'static str, &'static str, Value), Refusal> {
        let name = self.at(i).ok_or(Refusal::BadArgument)?;
        VARIABLES
            .iter()
            .find(|(v, ..)| *v == name)
            .ok_or(Refusal::NoSuchVariable)
    }
}

/// Splits after the closing quote; `s` starts behind the opening one.
fn split_quoted(s: &str) -> Option<(&str, &str)> {
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return Some((s.get(..i)?, s.get(i + 1..)?)),
            _ => {}
        }
    }
    None
}

/// Puts a client's bytes together to lines.
#[derive(Debug, Clone, Default)]
pub struct LineBuffer {
    line: heapless::Vec<u8, MAX_LINE>,
    /// The line is too long: the rest of it is left out.
    cut: bool,
}

impl LineBuffer {
    pub const fn new() -> Self {
        Self {
            line: heapless::Vec::new(),
            cut: false,
        }
    }

    /// Takes one byte; true when it ends a line, which [`Self::take`] gives.
    pub fn push(&mut self, byte: u8) -> bool {
        match byte {
            b'\n' => return true,
            b'\r' => {}
            _ => self.cut |= self.line.push(byte).is_err(),
        }
        false
    }

    /// The finished line. One that was too long is empty, which no command is.
    pub fn take(&mut self) -> heapless::Vec<u8, MAX_LINE> {
        let line = core::mem::take(&mut self.line);
        if core::mem::take(&mut self.cut) {
            return heapless::Vec::new();
        }
        line
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::string::{String as StdString, ToString};
    use std::vec::Vec;

    use bms_core::DeciCelsius;
    use hid_power::OnBattery;

    use super::*;

    const LEVELS: Levels = Levels {
        enabled: true,
        on_battery: OnBattery::WhenLow,
        warning_percent: 20,
        shutdown_percent: 5,
    };

    fn pack() -> BatteryState {
        let mut s = BatteryState {
            voltage_mv: 52_345,
            current_ma: -10_250,
            remaining_mah: 50_000,
            full_charge_mah: 100_000,
            design_mah: 100_000,
            soc_percent: 50,
            ..Default::default()
        };
        s.temperatures.push(DeciCelsius(215)).unwrap();
        s
    }

    fn ups(battery: &BatteryState, on_battery: bool) -> Ups<'_> {
        Ups {
            battery,
            on_battery,
            levels: &LEVELS,
            serial: "babelbms-1a2b",
        }
    }

    /// What a new client is told.
    fn ask(line: &str) -> StdString {
        ask_about(line, &pack(), false)
    }

    fn ask_about(line: &str, s: &BatteryState, on_battery: bool) -> StdString {
        let u = ups(s, on_battery);
        let a = Session::new().answer(line.as_bytes(), Some(&u), &Login::ANY, 1);
        assert!(!a.close);
        a.text.to_string()
    }

    fn log_in(s: &mut Session) {
        for line in ["USERNAME monuser", "PASSWORD \"se cr\\\"et\"", "LOGIN ups"] {
            assert_eq!(
                s.answer(line.as_bytes(), None, &Login::ANY, 0).text,
                "OK\n",
                "{line}"
            );
        }
    }

    #[test]
    fn answers_as_upsd_does() {
        assert_eq!(
            ask("GET VAR ups battery.charge"),
            "VAR ups battery.charge \"50\"\n"
        );
        assert_eq!(
            ask("GET VAR ups ups.status"),
            "VAR ups ups.status \"OL DISCHRG\"\n"
        );
        assert_eq!(
            ask("LIST UPS"),
            "BEGIN LIST UPS\nUPS ups \"BabelBMS battery pack\"\nEND LIST UPS\n"
        );
        assert_eq!(ask("GET NUMLOGINS ups"), "NUMLOGINS ups 1\n");
        assert_eq!(
            ask("LIST CMD ups"),
            "BEGIN LIST CMD ups\nEND LIST CMD ups\n"
        );
        assert_eq!(ask("PROTVER"), "1.3\n");
        assert_eq!(
            ask("GET DESC ups battery.charge.warning"),
            "DESC ups battery.charge.warning \"Battery level when UPS switches to \\\"Warning\\\" state (percent)\"\n"
        );
    }

    #[test]
    fn lists_what_the_bms_says() {
        let all = ask("LIST VAR ups");
        let lines: Vec<_> = all.lines().collect();
        assert_eq!(lines.first(), Some(&"BEGIN LIST VAR ups"));
        assert_eq!(lines.last(), Some(&"END LIST VAR ups"));
        for line in [
            "VAR ups battery.capacity \"100.0\"",
            "VAR ups battery.current \"-10.25\"",
            "VAR ups battery.runtime \"17560\"",
            "VAR ups battery.temperature \"21.5\"",
            "VAR ups battery.voltage \"52.34\"",
            "VAR ups ups.serial \"babelbms-1a2b\"",
        ] {
            assert!(lines.contains(&line), "{line} missing in\n{all}");
        }
        // Nothing is made up: no probe, no capacity, no time left.
        let bare = BatteryState::default();
        let all = ask_about("LIST VAR ups", &bare, false);
        for var in ["battery.temperature", "battery.capacity", "battery.runtime"] {
            assert!(!all.contains(&std::format!("{var} ")), "{var} in\n{all}");
            assert_eq!(
                ask_about(&std::format!("GET VAR ups {var}"), &bare, false),
                "ERR VAR-NOT-SUPPORTED\n"
            );
        }
    }

    #[test]
    fn stale_data_is_refused() {
        for line in ["GET VAR ups ups.status", "LIST VAR ups"] {
            let a = Session::new().answer(line.as_bytes(), None, &Login::ANY, 0);
            assert_eq!(a.text, "ERR DATA-STALE\n", "{line}");
        }
    }

    #[test]
    fn asks_computers_to_shut_down_only_at_the_level() {
        let mut power = Power::new();
        let mut status = |soc: u8, current_ma: i32| {
            let s = BatteryState {
                soc_percent: soc,
                current_ma,
                ..pack()
            };
            let on_battery = power.on_battery(&s, &LEVELS);
            ask_about("GET VAR ups ups.status", &s, on_battery)
        };
        let is = |s: &str| std::format!("VAR ups ups.status \"{s}\"\n");
        assert_eq!(status(60, -5000), is("OL DISCHRG"));
        assert_eq!(status(20, -5000), is("OB DISCHRG"));
        assert_eq!(status(6, -5000), is("OB DISCHRG"));
        assert_eq!(status(5, -5000), is("OB LB DISCHRG"));
        // The charger is back.
        assert_eq!(status(5, 5000), is("OL CHRG"));
        assert_eq!(status(5, 0), is("OL"));
    }

    #[test]
    fn log_in_takes_any_name_and_password_but_needs_both() {
        let mut s = Session::new();
        assert_eq!(
            s.answer(b"LOGIN ups", None, &Login::ANY, 0).text,
            "ERR USERNAME-REQUIRED\n"
        );
        s.answer(b"USERNAME a", None, &Login::ANY, 0);
        assert_eq!(
            s.answer(b"LOGIN ups", None, &Login::ANY, 0).text,
            "ERR PASSWORD-REQUIRED\n"
        );
        let mut s = Session::new();
        log_in(&mut s);
        assert!(s.is_logged_in());
        assert_eq!(
            s.answer(b"LOGIN ups", None, &Login::ANY, 1).text,
            "ERR ALREADY-LOGGED-IN\n"
        );
        let a = s.answer(b"LOGOUT", None, &Login::ANY, 1);
        assert!(a.close);
        assert_eq!(a.text, "OK Goodbye\n");
    }

    #[test]
    fn a_login_from_the_settings_guards_the_readings_too() {
        let login = Login {
            user: "monuser".try_into().unwrap(),
            pass: "secret".try_into().unwrap(),
        };
        let battery = pack();
        let u = ups(&battery, false);
        let last = |lines: &[&str]| {
            let mut s = Session::new();
            let answers = lines.iter().map(|l| {
                let a = s.answer(l.as_bytes(), Some(&u), &login, 0);
                a.text.to_string()
            });
            answers.last().unwrap()
        };
        let denied = "ERR ACCESS-DENIED\n";
        assert_eq!(last(&["LIST UPS"]), denied);
        assert_eq!(last(&["GET VAR ups ups.status"]), denied);
        assert_eq!(last(&["LOGIN ups"]), "ERR USERNAME-REQUIRED\n");
        for wrong in [
            ["USERNAME monuser", "PASSWORD Secret"],
            ["USERNAME other", "PASSWORD secret"],
        ] {
            assert_eq!(last(&wrong), "OK\n");
            assert_eq!(last(&[wrong[0], wrong[1], "LOGIN ups"]), denied);
            assert_eq!(last(&[wrong[0], wrong[1], "LIST VAR ups"]), denied);
        }
        let right = ["USERNAME monuser", "PASSWORD secret"];
        assert_eq!(last(&[right[0], right[1], "LOGIN ups"]), "OK\n");
        assert!(last(&[right[0], right[1], "LIST UPS"]).contains("UPS ups"));
        // A connection has one try, as in `upsd`.
        assert_eq!(
            last(&["PASSWORD a", "PASSWORD secret"]),
            "ERR ALREADY-SET-PASSWORD\n"
        );
        // What says nothing about the battery stays open.
        assert!(!last(&["VER"]).starts_with("ERR"));
    }

    #[test]
    fn nobody_can_shut_the_others_down_or_change_anything() {
        let mut s = Session::new();
        log_in(&mut s);
        for (line, says) in [
            ("PRIMARY ups", "ERR ACCESS-DENIED\n"),
            ("MASTER ups", "ERR ACCESS-DENIED\n"),
            ("FSD ups", "ERR ACCESS-DENIED\n"),
            ("SET VAR ups battery.charge.low \"90\"", "ERR READONLY\n"),
            ("INSTCMD ups load.off", "ERR CMD-NOT-SUPPORTED\n"),
            ("STARTTLS", "ERR FEATURE-NOT-CONFIGURED\n"),
        ] {
            assert_eq!(
                s.answer(line.as_bytes(), None, &Login::ANY, 1).text,
                says,
                "{line}"
            );
        }
    }

    #[test]
    fn refuses_what_it_does_not_know() {
        for (line, says) in [
            ("", "ERR UNKNOWN-COMMAND\n"),
            ("FLY", "ERR UNKNOWN-COMMAND\n"),
            ("GET", "ERR INVALID-ARGUMENT\n"),
            ("GET VAR ups", "ERR INVALID-ARGUMENT\n"),
            ("GET VAR \"ups", "ERR INVALID-ARGUMENT\n"),
            ("GET VAR other ups.status", "ERR UNKNOWN-UPS\n"),
            ("GET VAR ups input.voltage", "ERR VAR-NOT-SUPPORTED\n"),
            ("LIST VAR other", "ERR UNKNOWN-UPS\n"),
            ("LIST CLIENT ups", "ERR INVALID-ARGUMENT\n"),
        ] {
            assert_eq!(ask(line), says, "{line}");
        }
    }

    #[test]
    fn answers_to_the_name_qnap_uses() {
        assert_eq!(
            ask("GET VAR qnapups battery.charge"),
            "VAR qnapups battery.charge \"50\"\n"
        );
    }

    #[test]
    fn numbers_keep_their_sign_and_decimals() {
        let f = |v, scale, decimals| {
            let mut s = Text::new();
            fixed(&mut s, v, scale, decimals).unwrap();
            s.to_string()
        };
        assert_eq!(f(-50, 1000, 2), "-0.05");
        assert_eq!(f(-5, 1000, 2), "0.00");
        assert_eq!(f(52_345, 1000, 2), "52.34");
        assert_eq!(f(-2731, 10, 1), "-273.1");
    }

    #[test]
    fn puts_lines_together() {
        let mut b = LineBuffer::new();
        let mut lines = Vec::new();
        let long = "x".repeat(MAX_LINE + 1);
        for byte in std::format!("VER\r\nLIST UPS\n{long}\nHELP\n").bytes() {
            if b.push(byte) {
                lines.push(StdString::from_utf8(b.take().to_vec()).unwrap());
            }
        }
        assert_eq!(lines, ["VER", "LIST UPS", "", "HELP"]);
    }

    #[test]
    fn the_longest_answer_fits_whatever_the_bms_says() {
        for s in bms_core::garbage::states() {
            for on_battery in [false, true] {
                let u = Ups {
                    serial: "babelbms-0123456",
                    ..ups(&s, on_battery)
                };
                let a = Session::new().answer(b"LIST VAR qnapups", Some(&u), &Login::ANY, 1);
                assert!(a.text.ends_with("\nEND LIST VAR qnapups\n"), "{}", a.text);
            }
        }
    }

    #[test]
    fn garbage_never_panics() {
        let lines: [&[u8]; 7] = [
            b"GET VAR ups battery.charge\n",
            b"LIST VAR ups\n",
            b"GET DESC ups \"ups.status\"\n",
            b"USERNAME \"a \\\" b\"\nPASSWORD x\nLOGIN ups\n",
            b"FSD ups\n",
            b"SET VAR ups ups.id \"x\"\n",
            b"LOGOUT\n",
        ];
        let s = pack();
        let u = ups(&s, true);
        checked_bytes::garbage::feed(&lines, |input| {
            let (mut session, mut buffer) = (Session::new(), LineBuffer::new());
            for &byte in input {
                if buffer.push(byte) {
                    let line = buffer.take();
                    assert!(
                        session
                            .answer(&line, Some(&u), &Login::ANY, 1)
                            .text
                            .ends_with('\n')
                    );
                }
            }
            session.answer(input, None, &Login::ANY, 0);
        });
    }
}
