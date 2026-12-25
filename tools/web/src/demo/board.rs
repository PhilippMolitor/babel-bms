//! A board that exists only in the page. It takes the setup protocol's
//! lines (`crates/bms-console`) and answers them as the firmware does, so
//! the page can't tell the difference: `firmware/esp32/src/console.rs` and
//! the tasks behind it are what it copies.

use bms_alarms::{Active, Alarms, Buzzer, Rules, Settings as AlarmSettings};
use bms_ble::{Addr, BmsKind, Pin};
use bms_console::log::{Level, LogLine, LogRing, MsgWriter};
use bms_console::{
    AlarmAction, AlarmsStatus, AlarmsUpdate, BthomeKey, BthomeSettings, BthomeState, BthomeStatus,
    BthomeUpdate, CanBus, CanSettings, CanStatus, Command, DisplayAddr, DisplayState,
    DisplayStatus, DisplayUpdate, Groups, HidSettings, HidStatus, HomeSettings, HotspotSettings,
    HotspotStatus, KeyChange, LayoutAction, LayoutStatus, LayoutUpdate, LinkSettings, LinkState,
    MqttSettings, MqttState, MqttStatus, Name, Network, NutSettings, NutStatus, PairError,
    PinSource, Pins, PinsStatus, PinsUpdate, RelaySettings, RelayStatus, Reply, Secret, SecretOf,
    Status, UartProtocol, WifiState, WifiStatus, WifiUpdate, kind_str,
};
use bms_core::BatteryState;
use bms_display::panel::{Panel, PanelSettings};
use bms_display::{Block, Engine, Layout, defaults};
use board_pins::{Board, DisplayPins, Feature, Wires, Wiring};

use super::pack::{BIKE, NEARBY, Pack, STORAGE, Spec, VAN};

/// The Home Assistant keys it makes in turn; a real board makes a new one
/// each time.
const KEYS: [[u8; 16]; 2] = [
    *b"\x23\x1d\x39\xc1\xd7\xcc\x1a\xb1\xae\xe2\x24\xcd\x09\x6d\xb9\x32",
    *b"\x7a\x04\xe6\x5b\x91\x38\xcf\x2d\x60\xb7\x1e\xa9\x43\xf8\x0c\xd5",
];

const BOARD: &Board = &board_pins::ESP32S3_SUPERMINI;
/// Names the stand-in and the hotspot (`BabelBMS-1A2B`).
const MAC: [u8; 6] = [0x24, 0x58, 0x7C, 0xD0, 0x1A, 0x2B];

/// The node ID of what is on the demo's CAN bus: a VESC, or the inverter or
/// autopilot once that is chosen.
const OTHER_ID: u8 = 1;
/// The node ID its autopilot gives the board: the first one ArduPilot does.
const GIVEN_ID: u8 = 125;

/// How long things take on a real board, more or less.
const CONNECT_MS: u64 = 1_200;
const PAIR_MS: u64 = 2_500;
const RESTART_MS: u64 = 1_500;
const WIFI_SCAN_MS: u64 = 2_500;
const WIFI_JOIN_MS: u64 = 3_000;
const WIFI_RETRY_SECS: u16 = 30;
const DATA_MS: u64 = 1_000;

/// The alarms it comes with: what an e-bike's owner might set.
const RULES: &str = "soc<20,repeat;cell>4250,0s,repeat,out;temp>550,out;fault,once";

/// The WiFi networks around the demo's board: name, signal, password.
const NETWORKS: [(&str, i8, bool); 4] = [
    ("Home", -52, true),
    ("FRITZ!Box 7590 KL", -66, true),
    ("Workshop", -74, true),
    ("Freifunk", -85, false),
];
/// Its address on any of them.
const IP: [u8; 4] = [192, 168, 178, 47];

/// What the Bluetooth radio is busy with.
#[derive(Debug, Clone)]
enum Job {
    Connect,
    Scan,
    Pair {
        kind: BmsKind,
        addr: Addr,
        pin: Option<Pin>,
    },
}

struct Paired {
    spec: &'static Spec,
    pin: Option<Pin>,
}

/// The display: its settings, and the layout with the copy in flash.
struct Screen {
    settings: PanelSettings,
    engine: Option<Engine>,
    saved: Option<Layout>,
}

impl Screen {
    fn new(panel: Option<&'static Panel>) -> Self {
        let mut s = Self {
            settings: panel.map(PanelSettings::for_panel).unwrap_or_default(),
            engine: None,
            saved: None,
        };
        s.fit();
        s
    }

    /// The panel's usual layout.
    fn usual(&self) -> Option<((u16, u16), bool, Layout)> {
        let (p, size) = self.settings.panel.zip(self.settings.size())?;
        Some((
            size,
            p.color,
            defaults::layout(size.0, size.1, p.color, p.round),
        ))
    }

    /// Makes the layout match the panel's size, as after a start.
    fn fit(&mut self) {
        let Some((size, color, usual)) = self.usual() else {
            self.engine = None;
            return;
        };
        if self.engine.as_ref().is_none_or(|e| e.size() != size) {
            self.engine = Some(Engine::new(size.0, size.1, color, usual.clone()));
            self.saved = Some(usual);
        }
    }

    fn restart(&mut self) {
        if let Some((e, l)) = self.engine.as_mut().zip(self.saved.clone()) {
            e.load(l);
        }
    }

    fn layout(&mut self, u: &LayoutUpdate) -> Reply {
        let load = match u.action {
            Some(LayoutAction::Revert) => self.saved.clone(),
            Some(LayoutAction::Default) => self.usual().map(|(.., l)| l),
            _ => None,
        };
        let Some(e) = &mut self.engine else {
            return Reply::error("no display chosen");
        };
        if let Some(l) = load {
            e.load(l);
        }
        let theme = u.apply(&e.layout().theme);
        e.set_theme(theme);
        if let Some(n) = u.count {
            e.truncate(n.into());
        }
        if u.action == Some(LayoutAction::Save) {
            self.saved = Some(e.layout().clone());
        }
        Reply::Layout(LayoutStatus {
            theme,
            count: e.layout().blocks.len() as u8,
            saved: self.saved.as_ref() == Some(e.layout()),
        })
    }

    fn block(&self, n: u8) -> Reply {
        let blocks = self.engine.as_ref().map(|e| &e.layout().blocks);
        match blocks.and_then(|b| b.get(usize::from(n))) {
            Some(b) => Reply::Block(n, b.clone()),
            None => Reply::error("no such block"),
        }
    }

    fn set_block(&mut self, n: u8, block: Block) -> Reply {
        let Some(e) = &mut self.engine else {
            return Reply::error("no display chosen");
        };
        if !e.set_block(n.into(), block) {
            return Reply::error("this block doesn't fit");
        }
        self.block(n)
    }
}

pub(crate) struct DemoBoard {
    version: Name,
    now: u64,
    /// When it last started; its log counts from here.
    started: u64,
    /// It restarts until then, and hears nothing.
    down_until: Option<u64>,
    out: Vec<Reply>,
    watch: bool,
    next_data: u64,
    log: LogRing<40>,
    /// The page's place in the log, once it asked for it.
    log_at: Option<u32>,

    status: Status,
    job: Option<(u64, Job)>,
    paired: Option<Paired>,
    pack: Pack,

    pins: Pins,
    link: LinkSettings,
    hid: HidStatus,
    can: CanSettings,
    relay: RelaySettings,
    hotspot: HotspotSettings,
    wifi: HomeSettings,
    wifi_state: WifiState,
    /// When the network answers, or the next attempt starts.
    wifi_at: Option<u64>,
    wifi_scan: Option<u64>,
    bthome: BthomeSettings,
    mqtt: MqttSettings,
    nut: NutSettings,
    screen: Screen,
    alarms: Alarms,
    /// The `ALARMS` line sent last, to send the next when it differs.
    alarms_said: Option<AlarmsStatus>,
}

impl DemoBoard {
    /// A board in use: paired, with every output switched on.
    pub(crate) fn new(version: &str) -> Self {
        let mut pins = Pins::default();
        let alarm = [Wiring::Buzzer(Buzzer::Tone), Wiring::AlarmOut(Active::Low)];
        for w in [Wiring::Can, Wiring::Spi].into_iter().chain(alarm) {
            if let Some(wires) = Wires::new(w, w.suggest(BOARD, &pins)) {
                pins = pins.with(wires);
            }
        }
        let mut bthome = BthomeSettings::default();
        bthome.on = true;
        let [key, _] = KEYS;
        bthome.set_key(BthomeKey(key));
        let mut b = Self {
            version: Name::try_from(version).unwrap_or_default(),
            now: 0,
            started: 0,
            down_until: None,
            out: Vec::new(),
            watch: false,
            next_data: 0,
            log: LogRing::new(),
            log_at: None,
            status: Status {
                state: LinkState::Idle,
                paired: None,
                pin: false,
                fets: false,
            },
            job: None,
            paired: Some(Paired {
                spec: &BIKE,
                pin: None,
            }),
            pack: Pack::new(&BIKE),
            pins,
            link: LinkSettings::default(),
            hid: HidStatus {
                settings: HidSettings {
                    enabled: true,
                    ..HidSettings::default()
                },
                active: true,
            },
            can: CanSettings {
                enabled: true,
                ..CanSettings::default()
            },
            relay: RelaySettings {
                enabled: true,
                ..RelaySettings::default()
            },
            hotspot: HotspotSettings::default(),
            wifi: HomeSettings::default(),
            wifi_state: WifiState::Off,
            wifi_at: None,
            wifi_scan: None,
            bthome,
            mqtt: MqttSettings::default(),
            nut: NutSettings::default(),
            screen: Screen::new(Panel::find("st7789-284x76")),
            alarms: Alarms::new(AlarmSettings {
                enabled: true,
                rules: Rules::parse(RULES).unwrap_or_default(),
            }),
            alarms_said: None,
        };
        b.start();
        b
    }

    /// What it does at power-on.
    fn start(&mut self) {
        self.started = self.now;
        self.log = LogRing::new();
        self.log_at = None;
        self.watch = false;
        self.screen.restart();
        self.alarms = Alarms::new(self.alarms.settings().clone());
        self.alarms_said = None;
        self.hid.active = self.hid.settings.enabled;
        self.info(format_args!("BabelBMS starting"));
        self.info(format_args!(
            "HID battery {}",
            if self.hid.active { "on" } else { "off" }
        ));
        self.log_can();
        self.show_pairing();
        self.join();
        self.relink();
        // Nobody listens yet.
        self.out.clear();
    }

    /// Restarts for a setting it reads only at the start.
    fn restart(&mut self) {
        self.down_until = Some(self.now + RESTART_MS);
    }

    /// Moves its clock on to `now`, in ms, and gives the lines it sends.
    pub(crate) fn poll(&mut self, now: u64) -> Vec<Reply> {
        let passed = now.saturating_sub(self.now);
        self.now += passed;
        self.pack.run(passed);
        if let Some(until) = self.down_until {
            if self.now < until {
                return std::mem::take(&mut self.out);
            }
            self.down_until = None;
            self.start();
        }
        if let Some((_, job)) = self.job.take_if(|(at, _)| *at <= self.now) {
            self.finish(job);
        }
        self.run_wifi();
        if self.watch && self.now >= self.next_data {
            self.next_data = self.now + DATA_MS;
            if let Some(s) = self.reading() {
                self.out.push(Reply::Data(s));
            }
        }
        self.run_alarms();
        while let Some(read) = self.log_at.and_then(|at| self.log.read(at)) {
            self.log_at = Some(read.cursor);
            self.out.push(Reply::Log(read.line));
        }
        std::mem::take(&mut self.out)
    }

    /// Takes a line from the page; [`Self::poll`] has the answer.
    pub(crate) fn receive(&mut self, line: &str) {
        if self.down_until.is_some() {
            return;
        }
        match Command::parse(line) {
            Ok(c) => self.handle(c),
            Err(e) => self.out.push(Reply::error(e.as_str())),
        }
    }

    fn handle(&mut self, c: Command) {
        let reply = match c {
            Command::Hello => Reply::Hello {
                version: self.version.clone(),
                board: Name::try_from(BOARD.name).unwrap_or_default(),
                hid: true,
            },
            Command::Status => Reply::Status(self.status.clone()),
            Command::Watch(on) => {
                self.watch = on;
                self.next_data = self.now;
                Reply::Ok
            }
            Command::Log(on) => {
                self.log_at = on.then(|| self.log.oldest());
                Reply::Ok
            }
            Command::Bootloader => Reply::error("the demo has no chip"),
            Command::Scan { secs } => {
                if !self.link.wired {
                    self.set_state(LinkState::Scanning);
                }
                self.job = Some((self.now + u64::from(secs) * 1_000, Job::Scan));
                return;
            }
            Command::Pair { .. } if self.link.wired => {
                Reply::error("the BMS link is set to wired UART")
            }
            Command::Pair { kind, addr, pin } => {
                self.set_state(LinkState::Pairing);
                self.info(format_args!(
                    "app: pair with {} {}",
                    kind_str(kind),
                    DisplayAddr(addr)
                ));
                self.job = Some((self.now + PAIR_MS, Job::Pair { kind, addr, pin }));
                return;
            }
            // Nothing here gets lost.
            Command::Lost(_) => Reply::Lost(Groups::NONE),
            Command::Forget => {
                self.paired = None;
                self.show_pairing();
                self.relink();
                Reply::Ok
            }
            Command::Fet(u) => match self.reading() {
                None => Reply::error("no BMS connected that can switch its FETs"),
                Some(s) if u.balancer.is_some() && s.balancer_enabled.is_none() => {
                    Reply::error("the BMS can't switch its balancer")
                }
                Some(_) => {
                    self.pack.switch(&u);
                    self.next_data = self.now;
                    Reply::Ok
                }
            },
            Command::Can(u) => match u.apply(self.can) {
                Some(s) => {
                    if s != self.can {
                        self.can = s;
                        self.log_can();
                    }
                    self.can_status()
                }
                None => Reply::error("bad CAN settings"),
            },
            Command::Hid(u) => match u.apply(self.hid.settings) {
                Some(s) => {
                    self.hid.settings = s;
                    if s.enabled != self.hid.active {
                        self.restart();
                    }
                    Reply::Hid(self.hid)
                }
                None => Reply::error("the shutdown level must be below the warning level"),
            },
            Command::Relay(u) => {
                self.relay = u.apply(&self.relay);
                self.relay_status()
            }
            Command::Hotspot(u) => {
                self.hotspot.name = u.name.unwrap_or(self.hotspot.name.clone());
                self.hotspot.pass = u.pass.unwrap_or(self.hotspot.pass.clone());
                Reply::Hotspot(HotspotStatus {
                    name: self.hotspot.name_or_default(MAC),
                    secured: self.hotspot.secured(),
                    custom: !self.hotspot.name.is_empty(),
                    on: false,
                })
            }
            Command::Bthome(u) => self.set_bthome(u),
            Command::Wifi(u) => self.set_wifi(&u),
            Command::WifiScan => {
                self.wifi_scan = Some(self.now + WIFI_SCAN_MS);
                return;
            }
            Command::Mqtt(u) => match u.apply(&self.mqtt) {
                Some(s) => {
                    self.mqtt = s;
                    Reply::Mqtt(self.mqtt_status())
                }
                None => Reply::error("no MQTT broker entered"),
            },
            Command::Nut(u) => match u.apply(&self.nut) {
                Ok(s) => {
                    self.nut = s;
                    Reply::Nut(self.nut_status())
                }
                Err(why) => Reply::error(why),
            },
            Command::Link(u) => {
                self.set_link(u.apply(self.link));
                Reply::Link(self.link)
            }
            Command::Pins(u) => self.set_pins(&u),
            Command::Secrets => self.tell_secrets(),
            Command::Display(u) => self.set_display(&u),
            Command::Alarms(u) => self.set_alarms(&u),
            Command::Layout(u) => self.screen.layout(&u),
            Command::ReadBlock(n) => self.screen.block(n),
            Command::SetBlock(n, b) => self.screen.set_block(n, b),
        };
        self.out.push(reply);
    }

    fn info(&mut self, msg: std::fmt::Arguments<'_>) {
        self.log.push(LogLine {
            ms: u32::try_from(self.now - self.started).unwrap_or(u32::MAX),
            level: Level::Info,
            msg: MsgWriter::format(msg),
        });
    }

    // --- the BMS ---

    /// The pack the chosen link reaches, if there is one.
    fn reachable(&self) -> Option<&'static Spec> {
        if !self.link.wired {
            return self.paired.as_ref().map(|p| p.spec);
        }
        self.pins.uart()?;
        Some(match self.link.protocol {
            UartProtocol::Jbd => &VAN,
            UartProtocol::DalyA5 => &STORAGE,
        })
    }

    fn reading(&self) -> Option<BatteryState> {
        (self.status.state == LinkState::Connected).then(|| self.pack.state())
    }

    fn set_status(&mut self, f: impl FnOnce(&mut Status)) {
        let before = self.status.clone();
        f(&mut self.status);
        if self.status != before {
            self.out.push(Reply::Status(self.status.clone()));
        }
    }

    fn set_state(&mut self, state: LinkState) {
        let was = self.status.state;
        self.set_status(|s| {
            s.state = state;
            s.fets = state == LinkState::Connected;
        });
        // The phone app's stand-in and the broadcast come and go with the BMS.
        if (was == LinkState::Connected) != (state == LinkState::Connected) {
            let relay = self.relay_status();
            let bthome = self.bthome_status();
            self.out.extend([relay, bthome]);
        }
    }

    fn show_pairing(&mut self) {
        let now = self.paired.as_ref();
        let paired = now.map(|p| (p.spec.kind, p.spec.addr));
        let pin = now.is_some_and(|p| p.pin.is_some());
        self.set_status(|s| (s.paired, s.pin) = (paired, pin));
    }

    /// Goes for the BMS again, if there is one to go for.
    fn relink(&mut self) {
        if self.reachable().is_some() {
            self.set_state(LinkState::Connecting);
            self.job = Some((self.now + CONNECT_MS, Job::Connect));
        } else {
            self.set_state(LinkState::Idle);
            self.job = None;
        }
    }

    fn finish(&mut self, job: Job) {
        match job {
            Job::Connect => {
                let Some(spec) = self.reachable() else {
                    return self.set_state(LinkState::Idle);
                };
                if self.pack.spec != spec {
                    self.pack = Pack::new(spec);
                }
                self.info(format_args!("connected to {}", spec.name));
                self.set_state(LinkState::Connected);
                self.next_data = self.now;
            }
            Job::Scan => {
                for s in NEARBY {
                    self.out.push(Reply::Device {
                        kind: s.kind,
                        addr: s.addr,
                        rssi: s.rssi,
                        name: Name::try_from(s.name).unwrap_or_default(),
                    });
                }
                self.out.push(Reply::ScanDone {
                    count: NEARBY.len() as u8,
                });
                // On the wire the BMS never went away.
                if !self.link.wired {
                    self.relink();
                }
            }
            Job::Pair { kind, addr, pin } => {
                let found = NEARBY
                    .into_iter()
                    .find(|s| (s.kind, s.addr) == (kind, addr));
                if let Some(spec) = found {
                    // Without a PIN the board finds the module's factory PIN.
                    let pin = kind
                        .uses_pin()
                        .then(|| pin.or_else(|| Pin::try_from("123456").ok()))
                        .flatten();
                    self.out.push(Reply::Paired {
                        kind,
                        addr,
                        pin: pin.is_some(),
                    });
                    self.paired = Some(Paired { spec, pin });
                    self.show_pairing();
                } else {
                    self.out.push(Reply::PairFailed(PairError::Connect));
                }
                self.relink();
            }
        }
    }

    fn set_link(&mut self, next: LinkSettings) {
        if next != self.link {
            self.link = next;
            self.info(format_args!(
                "BMS link changed: {}",
                if next.wired {
                    "wired UART"
                } else {
                    "Bluetooth"
                }
            ));
            self.relink();
        }
    }

    // --- pins and outputs ---

    fn set_pins(&mut self, u: &PinsUpdate) -> Reply {
        let next = u.apply(self.pins);
        if let Err(e) = next.check(BOARD) {
            return Reply::error(&MsgWriter::format(format_args!("{e}")));
        }
        let before = std::mem::replace(&mut self.pins, next);
        let lost = |f| before.get(f).is_some() && next.get(f).is_none();
        if lost(Feature::Can) {
            self.can.enabled = false;
        }
        if lost(Feature::Uart) {
            self.set_link(LinkSettings {
                wired: false,
                ..self.link
            });
        }
        let restart = next.needs_restart(&before);
        if restart {
            self.info(format_args!("pins changed, restarting"));
            self.restart();
        }
        Reply::Pins(PinsStatus {
            pins: next,
            restart,
        })
    }

    fn alarms_status(&self) -> AlarmsStatus {
        AlarmsStatus {
            settings: self.alarms.settings().clone(),
            active: self.alarms.active(),
            ringing: self.alarms.ringing(),
        }
    }

    fn set_alarms(&mut self, u: &AlarmsUpdate) -> Reply {
        let next = u.apply(self.alarms.settings());
        if next != *self.alarms.settings() {
            self.alarms.set(next);
        }
        match u.action {
            Some(AlarmAction::Silence) => self.alarms.silence(),
            Some(AlarmAction::Test(output)) => self.alarms.test(self.now, output),
            None => {}
        }
        self.alarms.update(self.now, self.reading().as_ref());
        let status = self.alarms_status();
        self.alarms_said = Some(status.clone());
        Reply::Alarms(status)
    }

    /// Checks the rules, and says so when an alarm starts or ends.
    fn run_alarms(&mut self) {
        let before = self.alarms.active();
        self.alarms.update(self.now, self.reading().as_ref());
        let status = self.alarms_status();
        let started = status.active & !before;
        for i in (0..bms_alarms::MAX_RULES).filter(|i| started >> i & 1 == 1) {
            self.info(format_args!("alarm {} started", i + 1));
        }
        if self.alarms_said.as_ref().is_some_and(|s| *s != status) {
            self.alarms_said = Some(status.clone());
            self.out.push(Reply::Alarms(status));
        }
    }

    fn set_display(&mut self, u: &DisplayUpdate) -> Reply {
        let Some(next) = u.apply(&self.screen.settings) else {
            return Reply::error("bad display settings");
        };
        if !BOARD.allows_panel(&next) {
            return Reply::error("the display is built in");
        }
        self.screen.settings = next;
        self.screen.fit();
        let state = match (self.screen.settings.panel, self.pins.display()) {
            (None, _) => DisplayState::Off,
            // LCDs have only SPI.
            (Some(p), Some(DisplayPins::I2c { .. })) if p.color => DisplayState::NoPins,
            (Some(_), None) => DisplayState::NoPins,
            (Some(_), Some(_)) => DisplayState::Running,
        };
        Reply::Display(DisplayStatus {
            settings: self.screen.settings.clone(),
            state,
        })
    }

    fn can_status(&self) -> Reply {
        let heard = self.can.kbps == self.can.protocol.default_kbps();
        let running = self.can.enabled && self.pins.can().is_some();
        let bus = match self.status.state {
            _ if !running => CanBus::Off,
            LinkState::Connected if heard => CanBus::Ok,
            LinkState::Connected => CanBus::NoAck,
            _ => CanBus::Waiting,
        };
        Reply::Can(CanStatus {
            settings: self.can,
            bus,
            given_id: (running && heard && self.can.has_auto_node_id()).then_some(GIVEN_ID),
            id_conflict: running
                && heard
                && self.can.protocol.node_ids().is_some()
                && self.can.node_id == OTHER_ID,
            heard: u8::from(running && heard),
        })
    }

    fn log_can(&mut self) {
        let CanSettings {
            enabled,
            protocol,
            kbps,
            ..
        } = self.can;
        self.info(format_args!(
            "CAN: {} for {} at {kbps} kbit/s",
            if enabled { "on" } else { "off" },
            protocol.as_str()
        ));
    }

    // --- WiFi and Home Assistant ---

    fn set_wifi(&mut self, u: &WifiUpdate) -> Reply {
        let Some(next) = u.apply(&self.wifi) else {
            return Reply::error("choose a network first");
        };
        let rejoins = self.wifi.rejoins(&next);
        self.wifi = next;
        if rejoins || (u.pass.is_some() && self.wifi_state != WifiState::Joined) {
            self.join();
            self.tell_mqtt();
        }
        self.wifi_status()
    }

    fn join(&mut self) {
        self.wifi_state = if self.wifi.on {
            WifiState::Joining
        } else {
            WifiState::Off
        };
        self.wifi_at = self.wifi.on.then_some(self.now + WIFI_JOIN_MS);
    }

    /// The network this board would find under the saved name.
    fn network(&self) -> Option<&'static (&'static str, i8, bool)> {
        NETWORKS.iter().find(|n| n.0 == self.wifi.ssid)
    }

    fn run_wifi(&mut self) {
        if self.wifi_scan.take_if(|at| *at <= self.now).is_some() {
            for (name, rssi, secured) in NETWORKS {
                self.out.push(Reply::Network(Network {
                    ssid: name.try_into().unwrap_or_default(),
                    rssi,
                    secured,
                }));
            }
            self.out.push(Reply::WifiScanDone {
                count: NETWORKS.len() as u8,
            });
        }
        if self.wifi_at.take_if(|at| *at <= self.now).is_none() {
            return;
        }
        if self.wifi_state != WifiState::Joining {
            self.join();
        } else if self.network().is_some() {
            self.wifi_state = WifiState::Joined;
        } else {
            self.wifi_state = WifiState::NotFound;
            self.wifi_at = Some(self.now + u64::from(WIFI_RETRY_SECS) * 1_000);
        }
        let status = self.wifi_status();
        self.out.push(status);
        self.tell_mqtt();
    }

    /// The broker is on the home network: it comes and goes with it.
    fn tell_mqtt(&mut self) {
        if self.mqtt.enabled {
            self.out.push(Reply::Mqtt(self.mqtt_status()));
        }
    }

    fn mqtt_status(&self) -> MqttStatus {
        let state = match (self.mqtt.enabled, self.wifi_state) {
            (false, _) => MqttState::Off,
            (true, WifiState::Joined) => MqttState::Connected,
            (true, _) => MqttState::NoWifi,
        };
        MqttStatus::new(&self.mqtt, state)
    }

    fn nut_status(&self) -> NutStatus {
        let reachable = self.nut.levels.enabled && self.wifi_state == WifiState::Joined;
        NutStatus {
            levels: self.nut.levels,
            user: self.nut.login.user.clone(),
            secured: self.nut.login.is_needed(),
            reachable,
            clients: u8::from(reachable),
        }
    }

    fn wifi_status(&self) -> Reply {
        let joined = self.wifi_state == WifiState::Joined;
        let left = |at: u64| u16::try_from(at.saturating_sub(self.now).div_ceil(1_000)).ok();
        Reply::Wifi(WifiStatus {
            on: self.wifi.on,
            ssid: self.wifi.ssid.clone(),
            secured: self.wifi.secured(),
            state: self.wifi_state,
            ip: joined.then_some(IP),
            rssi: self.network().filter(|_| joined).map(|n| n.1),
            retry_secs: self
                .wifi_at
                .filter(|_| self.wifi_state == WifiState::NotFound)
                .and_then(left),
            host: "babelbms-1a2b".try_into().unwrap_or_default(),
            web: self.wifi.web,
            page_locked: !self.wifi.page_pass.is_empty(),
        })
    }

    fn set_bthome(&mut self, u: BthomeUpdate) -> Reply {
        let s = &mut self.bthome;
        s.on = u.on.unwrap_or(s.on);
        s.encrypt = u.encrypt.unwrap_or(s.encrypt);
        match u.key {
            Some(KeyChange::New) => {
                let [first, second] = KEYS.map(BthomeKey);
                s.set_key(if s.key == Some(first) { second } else { first });
            }
            Some(KeyChange::Set(key)) => s.restore_key(key),
            None => {}
        }
        self.bthome_status()
    }

    fn tell_secrets(&mut self) -> Reply {
        let bms = self.paired.as_ref().and_then(|p| p.pin.as_deref());
        let all = [
            (SecretOf::Bms, bms.unwrap_or_default()),
            (SecretOf::App, &self.relay.pin),
            (SecretOf::Hotspot, &self.hotspot.pass),
            (SecretOf::Wifi, &self.wifi.pass),
            (SecretOf::Page, &self.wifi.page_pass),
            (SecretOf::Mqtt, &self.mqtt.pass),
            (SecretOf::Nut, &self.nut.login.pass),
        ];
        let saved = all.into_iter().filter_map(|(of, s)| Secret::new(of, s));
        let before = self.out.len();
        self.out.extend(saved.map(Reply::Secret));
        Reply::SecretsDone {
            count: (self.out.len() - before) as u8,
        }
    }

    fn bthome_status(&self) -> Reply {
        Reply::Bthome(BthomeStatus {
            on: self.bthome.on,
            encrypt: self.bthome.encrypt,
            key: self.bthome.key,
            name: Name::try_from("BabelBMS 1A2B").unwrap_or_default(),
            state: match self.bthome.on {
                false => BthomeState::Off,
                true if self.reading().is_some() => BthomeState::Sending,
                true => BthomeState::Waiting,
            },
        })
    }

    fn relay_status(&self) -> Reply {
        // The stand-in needs a BMS an app can talk to: any over Bluetooth,
        // only a JBD on the wire.
        let bms = self
            .reachable()
            .filter(|_| self.status.state == LinkState::Connected)
            .filter(|s| !self.link.wired || s.kind == BmsKind::Jbd);
        // A wired BMS has no PIN of its own.
        let pin = self.paired.as_ref().filter(|_| !self.link.wired);
        let pin = pin.and_then(|p| p.pin.as_deref());
        Reply::Relay(RelayStatus {
            enabled: self.relay.enabled,
            name: self.relay.name_or_default(MAC),
            custom: !self.relay.name.is_empty(),
            pin: bms.map_or(PinSource::None, |s| self.relay.pin_for(s.kind, pin).1),
            advertising: self.relay.enabled && bms.is_some(),
            app: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use bms_console::{CanProtocol, CanUpdate, HidUpdate, LinkUpdate};
    use bms_core::FetUpdate;

    use super::*;

    /// The board and a page that talks to it, both over text lines.
    struct Bench {
        board: DemoBoard,
        now: u64,
    }

    impl Bench {
        fn new() -> Self {
            let mut b = Self {
                board: DemoBoard::new("v1.2.3"),
                now: 0,
            };
            b.wait(2_000);
            b
        }

        fn wait(&mut self, ms: u64) -> Vec<Reply> {
            let end = self.now + ms;
            let mut got = Vec::new();
            while self.now < end {
                self.now += 100;
                for r in self.board.poll(self.now) {
                    let l = r.to_line();
                    assert_eq!(Reply::parse(&l), Some(r), "{l}");
                    got.extend(Reply::parse(&l));
                }
            }
            got
        }

        fn send(&mut self, c: Command) -> Reply {
            self.board.receive(&c.to_line());
            let mut got = self.board.poll(self.now);
            got.pop().expect("no answer")
        }

        fn state(&mut self) -> LinkState {
            match self.send(Command::Status) {
                Reply::Status(s) => s.state,
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn starts_with_every_output_running() {
        let mut b = Bench::new();
        assert_eq!(b.state(), LinkState::Connected);
        assert!(matches!(
            b.send(Command::Can(CanUpdate::default())),
            Reply::Can(CanStatus {
                bus: CanBus::Ok,
                heard: 1,
                id_conflict: false,
                ..
            })
        ));
        assert!(matches!(
            b.send(Command::Hid(HidUpdate::default())),
            Reply::Hid(HidStatus { active: true, .. })
        ));
        assert!(matches!(
            b.send(Command::Display(DisplayUpdate::default())),
            Reply::Display(DisplayStatus {
                state: DisplayState::Running,
                ..
            })
        ));
        assert!(b.board.pins.check(BOARD).is_ok());
    }

    #[test]
    fn sends_a_reading_a_second_once_asked() {
        let mut b = Bench::new();
        let data = |got: Vec<Reply>| got.iter().filter(|r| matches!(r, Reply::Data(_))).count();
        assert_eq!(data(b.wait(5_000)), 0);
        b.send(Command::Watch(true));
        assert_eq!(data(b.wait(5_000)), 5);
    }

    #[test]
    fn scans_and_pairs_with_what_it_found() {
        let mut b = Bench::new();
        b.board.receive("SCAN secs=8");
        let found = b.wait(8_000);
        assert!(found.contains(&Reply::ScanDone { count: 4 }));
        let spec = &VAN;
        b.board.receive(
            &Command::Pair {
                kind: spec.kind,
                addr: spec.addr,
                pin: None,
            }
            .to_line(),
        );
        let got = b.wait(5_000);
        assert!(got.iter().any(|r| matches!(r, Reply::Paired { .. })));
        assert_eq!(b.board.reading().map(|s| s.cell_mv.len()), Some(4));

        // One nobody saw.
        b.board.receive("PAIR kind=jk addr=00:00:00:00:00:01 rnd=0");
        assert!(
            b.wait(3_000)
                .contains(&Reply::PairFailed(PairError::Connect))
        );

        b.send(Command::Forget);
        assert_eq!(b.state(), LinkState::Idle);
        assert!(matches!(
            b.send(Command::Fet(FetUpdate {
                charge: Some(false),
                ..FetUpdate::default()
            })),
            Reply::Err(_)
        ));
    }

    #[test]
    fn restarts_for_new_pins_and_reads_the_wired_bms() {
        let mut b = Bench::new();
        let slots = Wiring::Uart.suggest(BOARD, &b.board.pins);
        let wires = Wires::new(Wiring::Uart, slots).unwrap();
        let r = b.send(Command::Pins(PinsUpdate::assign(wires)));
        assert!(matches!(r, Reply::Pins(p) if p.restart));
        b.board.receive("HELLO");
        assert!(b.wait(1_000).is_empty(), "answers while it restarts");
        b.wait(1_000);
        assert!(matches!(b.send(Command::Hello), Reply::Hello { .. }));
        b.send(Command::Link(LinkUpdate {
            wired: Some(true),
            protocol: Some(UartProtocol::DalyA5),
        }));
        b.wait(2_000);
        assert_eq!(b.board.reading().map(|s| s.cell_mv.len()), Some(16));
        // Taking the pins away goes back to Bluetooth, without a restart.
        let r = b.send(Command::Pins(PinsUpdate::off(Feature::Uart)));
        assert!(matches!(r, Reply::Pins(p) if !p.restart));
        assert!(!b.board.link.wired);
    }

    #[test]
    fn says_what_is_wrong_on_the_can_bus() {
        let mut b = Bench::new();
        let mut set = |node_id, kbps| match b.send(Command::Can(CanUpdate {
            node_id: Some(node_id),
            kbps: Some(kbps),
            ..CanUpdate::default()
        })) {
            Reply::Can(c) => (c.bus, c.id_conflict),
            other => panic!("{other:?}"),
        };
        assert_eq!(set(10, 250), (CanBus::NoAck, false));
        assert_eq!(set(OTHER_ID, 500), (CanBus::Ok, true));
    }

    #[test]
    fn a_drone_gives_the_board_its_node_id() {
        let mut b = Bench::new();
        let mut given = |line: &str| match b.send(Command::parse(line).unwrap()) {
            Reply::Can(c) => c.given_id,
            other => panic!("{other:?}"),
        };
        assert_eq!(given("CAN proto=dronecan"), Some(GIVEN_ID));
        assert_eq!(given("CAN id=50"), None);
        assert_eq!(given("CAN id=0 kbps=500"), None);
    }

    #[test]
    fn an_inverter_needs_its_limits() {
        let mut b = Bench::new();
        let mut send = |u| b.send(Command::Can(u));
        let inverter = CanUpdate {
            protocol: Some(CanProtocol::Inverter),
            ..CanUpdate::default()
        };
        assert!(matches!(send(inverter), Reply::Err(_)));
        let with_limits = CanUpdate {
            charge_dv: Some(560),
            discharge_dv: Some(480),
            charge_da: Some(300),
            discharge_da: Some(600),
            // Taken, but an inverter's bus has no node IDs.
            node_id: Some(OTHER_ID),
            ..inverter
        };
        assert!(matches!(
            send(with_limits),
            Reply::Can(CanStatus {
                bus: CanBus::Ok,
                id_conflict: false,
                heard: 1,
                ..
            })
        ));
    }

    #[test]
    fn joins_a_network_it_can_find() {
        let mut b = Bench::new();
        b.board.receive("WIFISCAN");
        let found = b.wait(3_000);
        assert!(found.contains(&Reply::WifiScanDone { count: 4 }));
        assert!(matches!(
            b.send(Command::parse("WIFI on=1").unwrap()),
            Reply::Err(_)
        ));
        let last = |got: Vec<Reply>| match got.last() {
            Some(Reply::Wifi(w)) => w.clone(),
            other => panic!("{other:?}"),
        };
        b.board.receive("WIFI on=1 ssid=Home pass=12345678");
        let w = last(b.wait(4_000));
        assert_eq!(
            (w.state, w.ip, w.rssi),
            (WifiState::Joined, Some(IP), Some(-52))
        );
        b.board.receive("WIFI ssid=Attic");
        let w = last(b.wait(4_000));
        assert_eq!((w.state, w.retry_secs), (WifiState::NotFound, Some(30)));
    }

    #[test]
    fn mqtt_and_the_network_ups_need_the_home_wifi() {
        let mut b = Bench::new();
        assert!(matches!(
            b.send(Command::parse("MQTT on=1").unwrap()),
            Reply::Err(_)
        ));
        let mut ask = |line: &str| b.send(Command::parse(line).unwrap());
        assert!(
            matches!(ask("MQTT on=1 host=broker"), Reply::Mqtt(s) if s.state == MqttState::NoWifi)
        );
        assert!(matches!(ask("NUT on=1"), Reply::Nut(s) if !s.reachable && s.clients == 0));
        b.board.receive("WIFI on=1 ssid=Home pass=12345678");
        let got = b.wait(4_000);
        assert!(
            got.iter()
                .any(|r| matches!(r, Reply::Mqtt(s) if s.state == MqttState::Connected))
        );
        let nut = b.send(Command::parse("NUT").unwrap());
        assert!(matches!(nut, Reply::Nut(s) if s.reachable && s.clients == 1));
    }

    #[test]
    fn tells_home_assistant_only_what_the_bms_says() {
        let mut b = Bench::new();
        let mut ask = |line: &str| match b.send(Command::parse(line).unwrap()) {
            Reply::Bthome(s) => s,
            other => panic!("{other:?}"),
        };
        let first = ask("BTHOME");
        assert_eq!(first.state, BthomeState::Sending);
        assert_ne!(ask("BTHOME key=new").key, first.key);
        assert_eq!(ask("BTHOME on=0").state, BthomeState::Off);
        ask("BTHOME on=1");
        b.board.receive("FORGET");
        let got = b.wait(200);
        assert!(got.iter().any(|r| matches!(
            r,
            Reply::Bthome(s) if s.state == BthomeState::Waiting
        )));
    }

    #[test]
    fn keeps_a_layout_only_once_saved() {
        let mut b = Bench::new();
        let count = |r| match r {
            Reply::Layout(l) => (l.count, l.saved),
            other => panic!("{other:?}"),
        };
        let cut = LayoutUpdate {
            count: Some(1),
            ..LayoutUpdate::default()
        };
        let (all, saved) = count(b.send(Command::Layout(LayoutUpdate::default())));
        assert!(all > 1 && saved);
        assert_eq!(count(b.send(Command::Layout(cut))), (1, false));
        let revert = Command::Layout(LayoutUpdate::action(LayoutAction::Revert));
        assert_eq!(count(b.send(revert.clone())), (all, true));
        b.send(Command::Layout(cut));
        let save = Command::Layout(LayoutUpdate::action(LayoutAction::Save));
        assert_eq!(count(b.send(save)), (1, true));
        assert_eq!(count(b.send(revert)), (1, true));
    }

    #[test]
    fn answers_every_word_and_survives_nonsense() {
        let mut b = Bench::new();
        for line in [
            "",
            "FLY",
            "CAN id=999",
            "BLOCK n=250",
            "BLOCK n=9 kind=bar w=200",
            "BOOTLOADER",
            "PINS can=19,20",
            "DISP panel=none",
            "LAYOUT",
            "HID warn=1 shut=90",
        ] {
            b.board.receive(line);
            assert!(!b.board.poll(b.now).is_empty(), "{line}");
        }
    }
}
