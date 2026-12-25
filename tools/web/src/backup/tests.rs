//! The backup against the demo's board, which answers as the firmware does.

use bms_console::{HidUpdate, LayoutAction, LayoutUpdate, Reply};
use board_pins::{BOARDS, Feature};

use super::file::{read, write};
use super::restore::{Action, Part, Target};
use super::*;
use crate::demo::board::DemoBoard;

const DATE: &str = "2026-12-25";

/// Everything set, in ways that differ from the defaults.
const FULL: &str = include_str!("example.toml");

/// The demo's board, and what a page would know from its answers.
struct Bench {
    board: DemoBoard,
    now: u64,
    known: Answers,
    version: String,
    last: Option<Reply>,
}

impl Bench {
    fn new() -> Self {
        let mut b = Self {
            board: DemoBoard::new("v1.2.3"),
            now: 0,
            known: Answers::default(),
            version: String::new(),
            last: None,
        };
        b.wait(2_000);
        b.ask();
        b
    }

    /// What the page asks for when a board connects.
    fn ask(&mut self) {
        for line in [
            "HELLO", "STATUS", "LINK", "RELAY", "ALARMS", "HID", "CAN", "DISP", "BTHOME", "MQTT",
            "NUT", "WIFI", "HOTSPOT", "PINS",
        ] {
            self.line(line);
        }
        self.known.secrets.clear();
        self.line("SECRETS");
        self.known.layout = None;
        if self.known.display.as_ref().unwrap().panel.is_some() {
            self.line("LAYOUT");
            let Some(Reply::Layout(l)) = self.last.clone() else {
                panic!("{:?}", self.last);
            };
            let mut layout = Layout {
                theme: l.theme,
                ..Layout::default()
            };
            for n in 0..l.count {
                self.line(&format!("BLOCK n={n}"));
                let Some(Reply::Block(_, b)) = self.last.clone() else {
                    panic!("{:?}", self.last);
                };
                layout.blocks.push(b).unwrap();
            }
            self.known.layout = Some(layout);
        }
    }

    fn line(&mut self, line: &str) {
        self.board.receive(line);
        self.hear();
        assert!(
            !matches!(self.last, Some(Reply::Err(_))),
            "{line}: {:?}",
            self.last
        );
    }

    fn wait(&mut self, ms: u64) {
        self.now += ms;
        self.hear();
    }

    fn hear(&mut self) {
        for r in self.board.poll(self.now) {
            let r = Reply::parse(&r.to_line()).unwrap();
            let k = &mut self.known;
            match r.clone() {
                Reply::Hello { version, .. } => self.version = version.to_string(),
                Reply::Status(s) => k.status = Some(s),
                Reply::Link(s) => k.link = Some(s),
                Reply::Relay(s) => k.relay = Some(s),
                Reply::Alarms(s) => k.alarms = Some(s),
                Reply::Hid(s) => k.hid = Some(s.settings),
                Reply::Can(s) => k.can = Some(s),
                Reply::Display(s) => k.display = Some(s.settings),
                Reply::Bthome(s) => k.bthome = Some(s),
                Reply::Mqtt(s) => k.mqtt = Some(s),
                Reply::Nut(s) => k.nut = Some(s),
                Reply::Wifi(s) => k.wifi = Some(s),
                Reply::Hotspot(s) => k.hotspot = Some(s),
                Reply::Pins(s) => k.pins = Some(s),
                Reply::Secret(s) => k.secrets.push(s),
                _ => {}
            }
            self.last = Some(r);
        }
    }

    fn settings(&self) -> Settings {
        self.known
            .settings(TARGET.board.name, &self.version, true)
            .unwrap()
    }

    /// Restores the file as the page does, and reads the board again.
    fn restore(&mut self, s: &Settings) {
        for part in s.parts() {
            for action in s.plan(part, TARGET, &self.known, true).actions {
                match action {
                    Action::Send { command, done, .. } => {
                        self.line(command.to_line().trim_end());
                        assert!(done(&self.known), "{command:?} isn't through");
                    }
                    Action::Pair(command) => {
                        self.line(command.to_line().trim_end());
                        self.wait(3_000);
                    }
                    Action::Layout(l) => {
                        for (n, b) in (0..).zip(&l.blocks) {
                            let set = Command::SetBlock(n, b.clone());
                            self.line(set.to_line().trim_end());
                        }
                        let update = LayoutUpdate {
                            count: Some(l.blocks.len() as u8),
                            action: Some(LayoutAction::Save),
                            ..LayoutUpdate::theme(&l.theme)
                        };
                        self.line(Command::Layout(update).to_line().trim_end());
                    }
                    Action::Pins(p) => {
                        self.line(Command::Pins(PinsUpdate::all(p)).to_line().trim_end());
                        self.wait(2_000);
                    }
                    Action::Computer(s) => {
                        let update: HidUpdate = restore::levels(s);
                        self.line(Command::Hid(update).to_line().trim_end());
                        self.wait(2_000);
                    }
                }
            }
        }
        self.wait(5_000);
        self.ask();
    }
}

const TARGET: Target = Target {
    board: &board_pins::ESP32S3_SUPERMINI,
    hid: true,
};

fn problems(text: &str) -> Vec<String> {
    read(text).expect_err(text)
}

#[test]
fn a_saved_file_has_everything_the_board_has() {
    let settings = Bench::new().settings();
    let text = write(&settings, DATE).unwrap();
    assert_eq!(read(&text), Ok(settings), "{text}");
}

#[test]
fn a_file_makes_another_board_the_same() {
    let file = read(FULL).unwrap();
    let mut b = Bench::new();
    assert_ne!(b.settings(), file);
    b.restore(&file);
    let mut got = b.settings();
    got.firmware.clone_from(&file.firmware);
    assert_eq!(got, file);
    // And back: what is saved of it is the file that was restored.
    assert_eq!(write(&got, DATE).unwrap(), FULL);
}

#[test]
fn every_part_can_stand_alone() {
    let whole: toml::Table = FULL.parse().unwrap();
    let all = read(FULL).unwrap();
    assert_eq!(all.parts(), Part::ALL);
    for key in whole
        .keys()
        .filter(|k| !["board", "firmware"].contains(&k.as_str()))
    {
        let mut one = whole.clone();
        one.retain(|k, _| k == "board" || k == key);
        let s = read(&one.to_string()).unwrap();
        assert_eq!(s.parts().len(), 1, "{key}");
        let mut b = Bench::new();
        b.restore(&s);
        let mut most = whole.clone();
        most.remove(key);
        let s = read(&most.to_string()).unwrap();
        assert_eq!(s.parts().len(), Part::ALL.len() - 1, "{key}");
    }
}

#[test]
fn a_wired_bms_needs_its_pins() {
    let mut file = read(FULL).unwrap();
    file.bms.as_mut().unwrap().link.wired = true;
    let known = Bench::new().known;
    let wired = |p: &restore::Plan| {
        p.actions.iter().any(|a| {
            matches!(a, Action::Send { command, .. }
                if matches!(**command, Command::Link(l) if l.wired == Some(true)))
        })
    };
    // The file brings pins for it, but they aren't restored.
    assert!(file.pins.unwrap().uart().is_some());
    let plan = file.plan(Part::Bms, TARGET, &known, false);
    assert!(!wired(&plan) && !plan.notes.is_empty());
    assert!(wired(&file.plan(Part::Bms, TARGET, &known, true)));
}

#[test]
fn takes_over_what_another_board_has_pins_for() {
    let file = read(FULL).unwrap();
    let known = Bench::new().known;
    for board in BOARDS {
        for hid in [true, false] {
            let to = Target { board, hid };
            for part in file.parts() {
                for action in file.plan(part, to, &known, true).actions {
                    match action {
                        Action::Pins(p) => assert_eq!(p.check(board), Ok(()), "{}", board.name),
                        Action::Send { command, .. } => {
                            let Command::Display(u) = *command else {
                                continue;
                            };
                            let s = u.apply(&PanelSettings::default()).unwrap();
                            assert!(board.allows_panel(&s), "{}", board.name);
                        }
                        Action::Computer(_) => assert!(hid),
                        Action::Pair(_) | Action::Layout(_) => {}
                    }
                }
            }
        }
    }
}

#[test]
fn says_which_feature_has_no_pins_on_this_board() {
    // GPIO19 and 20 are the USB port.
    let text = "board = 'other'\n[pins]\nstatus-light = false\ncan = { tx = 19, rx = 20 }\nbuzzer = { pin = 4, sounds-on = 'tone' }";
    let plan = read(text)
        .unwrap()
        .plan(Part::Pins, TARGET, &Answers::default(), true);
    assert_eq!(
        plan.notes,
        ["CAN bus stays off: GPIO19 can't be used on this board."]
    );
    let Some(Action::Pins(p)) = plan.actions.first() else {
        panic!("no pins");
    };
    assert!(p.get(Feature::Can).is_none() && p.buzzer().is_some());
}

#[test]
fn says_everything_that_is_wrong_at_once() {
    let text = r#"
board = "esp32s3-supermini"
[can]
on = true
device = "toaster"
[mqtt]
on = true
[computer]
on = true
power-cut = "low"
warning-percent = 5
shutdown-percent = 10
[wifi.hotspot]
password = "short"
[alarms]
on = true
[[alarms.rules]]
watch = "charge-percent"
"#;
    let found = problems(text);
    let starts = |s: &str| found.iter().any(|p| p.starts_with(s));
    assert_eq!(found.len(), 5, "{found:#?}");
    assert!(starts("can.device: “toaster” isn't one of: vesc, "));
    assert!(starts("alarms.rules, number 1: "));
    assert!(starts("mqtt: ") && starts("computer: ") && starts("wifi.hotspot.password: "));
}

#[test]
fn names_the_line_of_a_mistake() {
    let line = |text: &str| problems(text).concat();
    assert!(line("board = 'x'\n[can]\non = maybe").starts_with("Line 3: "));
    assert!(line("board = 'x'\n[can]\non = 1\ndevice = 'vesc'").starts_with("Line 3: "));
    let typo = line("board = 'x'\n[can]\non = true\ngadget = 'vesc'");
    assert!(
        typo.starts_with("Line 4: ") && typo.contains("gadget"),
        "{typo}"
    );
    assert_eq!(problems("board = 'x'"), ["There are no settings in it."]);
}

#[test]
fn survives_nonsense() {
    for text in [
        "",
        "\0",
        "[",
        "=",
        "board = 1",
        "[[[[[[[[",
        "{}",
        "a.b.c.d = {",
    ] {
        assert!(read(text).is_err(), "{text}");
    }
    // Every number and every word of a good file as something else.
    for (i, l) in FULL.lines().enumerate() {
        let Some((key, _)) = l.split_once(" = ") else {
            continue;
        };
        for v in [
            "-1",
            "1e300",
            "nan",
            "inf",
            "9223372036854775807",
            "''",
            "[]",
            "'\\u0000'",
            "\"é%= \\n\"",
        ] {
            let mut lines: Vec<_> = FULL.lines().map(String::from).collect();
            lines[i] = format!("{key} = {v}");
            let Ok(s) = read(&lines.join("\n")) else {
                continue;
            };
            // What is taken can be sent and saved again.
            for part in s.parts() {
                s.plan(part, TARGET, &Answers::default(), true);
            }
            let again = write(&s, DATE).unwrap();
            assert_eq!(read(&again), Ok(s), "{key} = {v}");
        }
    }
}

#[test]
fn nothing_is_saved_before_the_board_told_everything() {
    let known = Bench::new().known;
    assert!(known.settings("b", "v", true).is_some());
    for forget in [
        |a: &mut Answers| a.layout = None,
        |a: &mut Answers| a.pins = None,
        |a: &mut Answers| a.wifi = None,
    ] {
        let mut less = known.clone();
        forget(&mut less);
        assert_eq!(less.settings("b", "v", true), None);
    }
}
