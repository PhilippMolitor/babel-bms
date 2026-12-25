//! What a restore does: the commands that make a board's settings those of a
//! file, part by part, and what can't be taken over to this board.

use bms_ble::Pin;
use bms_console::{
    AlarmsUpdate, BthomeUpdate, CanUpdate, Command, DisplayUpdate, HidSettings, HidUpdate,
    HotspotUpdate, KeyChange, LinkState, LinkUpdate, MqttUpdate, NutUpdate, Pins, PinsUpdate,
    RelayUpdate, WifiUpdate,
};
use bms_display::Layout;
use board_pins::{Board, Feature, Function};

use super::{Answers, Bms, Settings, Wifi};

/// What can be restored by itself: about a page of the app each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    Bms,
    Alarms,
    Can,
    HomeAssistant,
    Mqtt,
    Nut,
    Display,
    Pins,
    Computer,
    Wifi,
}

impl Part {
    /// In the order they are restored: pins and the USB battery restart the
    /// board, and WiFi may cut the link this page is on.
    pub(super) const ALL: [Self; 10] = [
        Self::Bms,
        Self::Alarms,
        Self::Can,
        Self::HomeAssistant,
        Self::Mqtt,
        Self::Nut,
        Self::Display,
        Self::Pins,
        Self::Computer,
        Self::Wifi,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Bms => "BMS",
            Self::Alarms => "Alarms",
            Self::Can => "CAN bus",
            Self::HomeAssistant => "Home Assistant",
            Self::Mqtt => "MQTT",
            Self::Nut => "Network UPS",
            Self::Display => "Display",
            Self::Pins => "Pins and light",
            Self::Computer => "Computer",
            Self::Wifi => "WiFi",
        }
    }
}

type Done = Box<dyn Fn(&Answers) -> bool>;

/// One thing to have the board do.
pub(super) enum Action {
    /// A command, and when it is through.
    Send {
        command: Box<Command>,
        done: Done,
        /// What it sets doesn't all show in the answer (a password), so one
        /// has to come.
        answer: bool,
    },
    /// `PAIR`: the board connects to the BMS first.
    Pair(Command),
    Layout(Box<Layout>),
    /// Both restart the board when something changes.
    Pins(Pins),
    Computer(HidSettings),
}

/// What restoring one part takes, and what is worth knowing before.
#[derive(Default)]
pub(super) struct Plan {
    pub(super) actions: Vec<Action>,
    pub(super) notes: Vec<String>,
}

impl Plan {
    fn send(&mut self, command: Command, done: impl Fn(&Answers) -> bool + 'static) {
        self.actions.push(Action::Send {
            command: Box::new(command),
            done: Box::new(done),
            answer: false,
        });
    }

    fn send_secret(&mut self, command: Command, done: impl Fn(&Answers) -> bool + 'static) {
        self.actions.push(Action::Send {
            command: Box::new(command),
            done: Box::new(done),
            answer: true,
        });
    }

    fn note(&mut self, text: impl Into<String>) {
        self.notes.push(text.into());
    }
}

/// The board to restore to.
#[derive(Clone, Copy)]
pub(super) struct Target {
    pub(super) board: &'static Board,
    /// It can be a USB battery.
    pub(super) hid: bool,
}

impl Settings {
    /// The parts the file has something for.
    pub(super) fn parts(&self) -> Vec<Part> {
        let has = |p: &Part| match p {
            Part::Bms => self.bms.is_some(),
            Part::Alarms => self.alarms.is_some(),
            Part::Can => self.can.is_some(),
            Part::HomeAssistant => self.home_assistant.is_some(),
            Part::Mqtt => self.mqtt.is_some(),
            Part::Nut => self.nut.is_some(),
            Part::Display => self.display.is_some(),
            Part::Pins => self.pins.is_some(),
            Part::Computer => self.computer.is_some(),
            Part::Wifi => {
                let some = |w: &Wifi| w.home.is_some() || w.hotspot.is_some();
                self.wifi.as_ref().is_some_and(some)
            }
        };
        Part::ALL.into_iter().filter(has).collect()
    }

    /// What it takes to restore `part` on a board that said `now`. `pins`
    /// says whether the pins are restored too.
    pub(super) fn plan(&self, part: Part, to: Target, now: &Answers, pins: bool) -> Plan {
        let mut p = Plan::default();
        match part {
            Part::Bms => {
                let file = self.pins.filter(|_| pins).map(|p| fit(&p, to.board).0);
                let wires = file.or(now.pins.map(|p| p.pins));
                let uart = wires.is_some_and(|p| p.uart().is_some());
                if let Some(b) = &self.bms {
                    bms(&mut p, b, now, uart);
                }
            }
            Part::Alarms => {
                if let Some(s) = self.alarms.clone() {
                    let update = AlarmsUpdate {
                        enabled: Some(s.enabled),
                        rules: Some(s.rules.clone()),
                        action: None,
                    };
                    p.send(Command::Alarms(update), move |a| {
                        a.alarms.as_ref().is_some_and(|a| a.settings == s)
                    });
                }
            }
            Part::Can => {
                if let Some(s) = self.can {
                    let update = CanUpdate {
                        enabled: Some(s.enabled),
                        protocol: Some(s.protocol),
                        node_id: Some(s.node_id),
                        kbps: Some(s.kbps),
                        rate_hz: Some(s.rate_hz),
                        battery: Some(s.battery),
                        charge_dv: Some(s.limits.charge_dv),
                        discharge_dv: Some(s.limits.discharge_dv),
                        charge_da: Some(s.limits.charge_da),
                        discharge_da: Some(s.limits.discharge_da),
                    };
                    p.send(Command::Can(update), move |a| {
                        a.can.is_some_and(|c| c.settings == s)
                    });
                }
            }
            Part::HomeAssistant => {
                if let Some(s) = self.home_assistant {
                    let update = BthomeUpdate {
                        on: Some(s.on),
                        encrypt: Some(s.encrypt),
                        key: s.key.map(KeyChange::Set),
                    };
                    p.send(Command::Bthome(update), move |a| {
                        a.bthome.as_ref().is_some_and(|b| {
                            (b.on, b.encrypt) == (s.on, s.encrypt)
                                && (s.key.is_none() || b.key == s.key)
                        })
                    });
                }
            }
            Part::Mqtt => self.mqtt(&mut p),
            Part::Nut => {
                if let Some(s) = self.nut.clone() {
                    let update = NutUpdate {
                        levels: levels(s.levels),
                        user: Some(s.login.user.clone()),
                        pass: Some(s.login.pass.clone()),
                    };
                    p.send_secret(Command::Nut(update), move |a| {
                        let same = |n: &bms_console::NutStatus| {
                            n.levels == s.levels && n.user == s.login.user
                        };
                        a.nut.as_ref().is_some_and(same)
                    });
                }
            }
            Part::Display => self.display(&mut p, to.board),
            Part::Pins => {
                if let Some(pins) = &self.pins {
                    let (pins, notes) = fit(pins, to.board);
                    p.notes = notes;
                    p.actions.push(Action::Pins(pins));
                }
            }
            Part::Computer => match self.computer {
                Some(_) if !to.hid => p.note("This board can't be a USB battery."),
                Some(s) => p.actions.push(Action::Computer(s)),
                None => {}
            },
            Part::Wifi => {
                if let Some(w) = &self.wifi {
                    wifi(&mut p, w);
                }
            }
        }
        p
    }

    fn mqtt(&self, p: &mut Plan) {
        let Some(s) = self.mqtt.clone() else {
            return;
        };
        // Two lines: with the longest texts one would be too long. Off in
        // between, so nothing goes to the old broker under new names.
        let first = MqttUpdate {
            on: Some(false),
            port: Some(s.port),
            prefix: Some(s.prefix.clone()),
            every_secs: Some(s.every_secs),
            retain: Some(s.retain),
            discovery: Some(s.discovery),
            ..MqttUpdate::default()
        };
        let want = s.clone();
        p.send(Command::Mqtt(first), move |a| {
            a.mqtt.as_ref().is_some_and(|m| {
                !m.on
                    && (m.port, m.every_secs) == (want.port, want.every_secs)
                    && (m.retain, m.discovery) == (want.retain, want.discovery)
                    && m.prefix == want.prefix
            })
        });
        let login = MqttUpdate {
            on: Some(s.enabled),
            host: Some(s.host.clone()),
            user: Some(s.user.clone()),
            pass: Some(s.pass.clone()),
            ..MqttUpdate::default()
        };
        p.send_secret(Command::Mqtt(login), move |a| {
            a.mqtt
                .as_ref()
                .is_some_and(|m| m.on == s.enabled && m.host == s.host && m.user == s.user)
        });
    }

    fn display(&self, p: &mut Plan, board: &Board) {
        let Some((saved, layout)) = self.display.clone() else {
            return;
        };
        let own = board.built_in(Feature::Display).and_then(|b| b.panel());
        if own.is_some_and(|own| own.panel != saved.panel) {
            return p.note(
                "This board has its own display, and the file is for another one. It stays as it is.",
            );
        }
        let s = board.panel(saved);
        let shown = s.panel.zip(s.size());
        let want = s.clone();
        p.send(Command::Display(DisplayUpdate::all(&s)), move |a| {
            a.display.as_ref() == Some(&want)
        });
        if let (Some(l), Some((panel, (w, h)))) = (layout, shown) {
            if crate::screen::fits(&l, w, h, panel.color) {
                p.actions.push(Action::Layout(Box::new(l)));
            } else {
                p.note("The layout is left out: it doesn't fit this display.");
            }
        }
    }
}

pub(super) fn levels(s: HidSettings) -> HidUpdate {
    HidUpdate {
        enabled: Some(s.enabled),
        on_battery: Some(s.on_battery),
        warning_percent: Some(s.warning_percent),
        shutdown_percent: Some(s.shutdown_percent),
    }
}

/// `uart`: the board will have pins for a wired BMS.
fn bms(p: &mut Plan, b: &Bms, now: &Answers, uart: bool) {
    let link = |p: &mut Plan, wired: bool| {
        let update = LinkUpdate {
            wired: Some(wired),
            protocol: Some(b.link.protocol),
        };
        let protocol = b.link.protocol;
        p.send(Command::Link(update), move |a| {
            a.link
                .is_some_and(|l| (l.wired, l.protocol) == (wired, protocol))
        });
    };
    // Before the pairing, which fails when the BMS isn't near.
    if let Some(r) = b.phone_app.clone() {
        let update = RelayUpdate {
            enabled: Some(r.enabled),
            name: Some(r.name.clone()),
            pin: Some(r.pin.clone()),
        };
        p.send_secret(Command::Relay(update), move |a| {
            let same = |s: &bms_console::RelayStatus| {
                s.enabled == r.enabled && s.custom != r.name.is_empty()
            };
            a.relay.as_ref().is_some_and(same)
        });
    }
    let wired = b.link.wired && uart;
    if b.link.wired && !uart {
        p.note("The UART has no pins here, so the board reads the BMS over Bluetooth.");
    }
    link(p, wired);
    let Some(want) = &b.paired else {
        return;
    };
    if wired {
        // The board pairs only while it is on Bluetooth.
        return p.note("The Bluetooth BMS it also knew isn't paired again while it is on UART.");
    }
    let status = now.status.as_ref();
    let paired = status.is_some_and(|s| {
        s.paired == Some((want.kind, want.addr))
            && s.state != LinkState::Locked
            && (s.pin || want.pin.is_none())
    });
    if !paired {
        p.note("The BMS has to be on and near the board, to pair with it again.");
        p.actions.push(Action::Pair(Command::Pair {
            kind: want.kind,
            addr: want.addr,
            pin: want.pin.clone().filter(|p: &Pin| !p.is_empty()),
        }));
    }
}

fn wifi(p: &mut Plan, w: &Wifi) {
    if let Some(h) = w.hotspot.clone() {
        let update = HotspotUpdate {
            name: Some(h.name.clone()),
            pass: Some(h.pass.clone()),
        };
        p.send_secret(Command::Hotspot(update), move |a| {
            let same = |s: &bms_console::HotspotStatus| {
                s.custom != h.name.is_empty() && s.secured != h.pass.is_empty()
            };
            a.hotspot.as_ref().is_some_and(same)
        });
    }
    if let Some(h) = w.home.clone() {
        let update = WifiUpdate {
            on: Some(h.on),
            ssid: Some(h.ssid.clone()),
            pass: Some(h.pass.clone()),
            web: Some(h.web),
            page_pass: Some(h.page_pass.clone()),
        };
        p.send_secret(Command::Wifi(update), move |a| {
            let same = |s: &bms_console::WifiStatus| {
                (s.on, s.web) == (h.on, h.web)
                    && s.ssid == h.ssid
                    && s.page_locked != h.page_pass.is_empty()
            };
            a.wifi.as_ref().is_some_and(same)
        });
    }
}

/// Every feature that can have pins.
const WIRED: [Feature; 9] = [
    Feature::Can,
    Feature::Uart,
    Feature::Display,
    Feature::Switch(Function::Charge),
    Feature::Switch(Function::Discharge),
    Feature::Switch(Function::Balancer),
    Feature::Buzzer,
    Feature::AlarmOut,
    Feature::Log,
];

pub(super) fn feature_name(f: Feature) -> &'static str {
    match f {
        Feature::Can => "CAN bus",
        Feature::Uart => "UART",
        Feature::Display => "Display",
        Feature::Log => "Debug log",
        Feature::Light => "Status light",
        Feature::Switch(Function::Charge) => "Charging switch",
        Feature::Switch(Function::Discharge) => "Discharging switch",
        Feature::Switch(Function::Balancer) => "Balancing switch",
        Feature::Buzzer => "Buzzer",
        Feature::AlarmOut => "Alarm output",
    }
}

/// The features that have pins in `pins`, and the light.
pub(super) fn features(pins: &Pins) -> Vec<&'static str> {
    let wired = WIRED.into_iter().filter(|f| pins.get(*f).is_some());
    let light = pins.light.then_some(Feature::Light);
    wired.chain(light).map(feature_name).collect()
}

/// `pins` as far as `board` has them, and what is left off and why. A part
/// built into the board has its own.
fn fit(pins: &Pins, board: &Board) -> (Pins, Vec<String>) {
    let light = |on| move |p| PinsUpdate::light(on).apply(p);
    let mut fitting = light(false)(Pins::default());
    let mut notes = Vec::new();
    let mut take = |f: Feature, add: &dyn Fn(Pins) -> Pins| {
        let next = add(fitting);
        match next.check(board) {
            Ok(()) => fitting = next,
            Err(e) => notes.push(format!("{} stays off: {e} on this board.", feature_name(f))),
        }
    };
    for f in WIRED {
        let part = board.built_in(f).map(|b| b.wires());
        if let Some(w) = pins.get(f).map(|w| part.unwrap_or(w)) {
            take(f, &|p| p.with(w));
        }
    }
    if pins.light {
        take(Feature::Light, &light(true));
    }
    (fitting, notes)
}
