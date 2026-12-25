//! What the page knows about the board, and how replies update it.

use bms_ble::BmsKind;
use bms_console::{
    AlarmsStatus, AlarmsUpdate, BthomeStatus, BthomeUpdate, CanStatus, CanUpdate, Command,
    DisplayUpdate, Groups, HidStatus, HidUpdate, HotspotStatus, HotspotUpdate, LinkSettings,
    LinkState, LinkUpdate, LogLine, MqttStatus, MqttUpdate, Network, NutStatus, NutUpdate,
    PinsStatus, PinsUpdate, RelayStatus, RelayUpdate, Reply, Secret, Status, WifiStatus,
    WifiUpdate,
};
use bms_core::BatteryState;
use board_pins::{BuiltIn, Feature};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;

use crate::board::{BOARD, js_err, make_link, send};
use crate::screen::Screen;
use crate::settings::Page;
use crate::setup::{Row, TICKS_PER_SEC, tick};
use crate::usb;
use crate::view::pair_error;

/// Said when "Connect board" picks a board in its download mode.
const DOWNLOAD_MODE: &str = "That board is in its download mode, waiting for firmware. \
     Install BabelBMS under Firmware: click Install and pick it there.";

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Conn {
    Disconnected,
    Connecting,
    Connected {
        version: String,
        /// The board the firmware runs on, such as `esp32s3-supermini`.
        board: String,
    },
    /// The port opened but nothing on it answers `HELLO`.
    Silent,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Device {
    pub(crate) kind: BmsKind,
    pub(crate) addr: bms_ble::Addr,
    pub(crate) rssi: i8,
    pub(crate) name: String,
}

/// How the pairing asked for last went.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PairUi {
    None,
    Busy,
    Done,
    Failed(&'static str),
}

/// What the connected board is and can do, from its `HELLO`. Kept while it
/// restarts for a setting, so the page stays as it is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Caps {
    /// Such as `esp32s3-supermini`.
    pub(crate) board: String,
    /// It can be a USB battery.
    pub(crate) hid: bool,
}

/// Everything the page shows; all `Copy` handles.
#[derive(Clone, Copy)]
pub(crate) struct Ui {
    pub(crate) conn: RwSignal<Conn>,
    pub(crate) caps: RwSignal<Option<Caps>>,
    /// Which feature uses which pins.
    pub(crate) pins: RwSignal<Option<PinsStatus>>,
    /// The page the address names, if any, and the row opened on the BMS page.
    pub(crate) page: RwSignal<Option<Page>>,
    pub(crate) open: RwSignal<Option<Row>>,
    /// Counts the `RELAY`, `HOTSPOT`, `WIFI`, `MQTT` and `NUT` replies: a changed PIN or
    /// password doesn't show in them.
    pub(crate) answers: RwSignal<u32>,
    pub(crate) status: RwSignal<Option<Status>>,
    pub(crate) devices: RwSignal<Vec<Device>>,
    pub(crate) scanning: RwSignal<bool>,
    pub(crate) pair: RwSignal<PairUi>,
    pub(crate) data: RwSignal<Option<BatteryState>>,
    /// When the last reading came in from a connected BMS.
    pub(crate) read_at: RwSignal<Option<f64>>,
    /// The time, once a second: nothing arrives to say that readings stopped.
    pub(crate) clock: RwSignal<f64>,
    pub(crate) can: RwSignal<Option<CanStatus>>,
    pub(crate) mqtt: RwSignal<Option<MqttStatus>>,
    /// The network UPS.
    pub(crate) nut: RwSignal<Option<NutStatus>>,
    pub(crate) hotspot: RwSignal<Option<HotspotStatus>>,
    /// The home network, when that was said, and the networks in range.
    pub(crate) wifi: RwSignal<Option<WifiStatus>>,
    pub(crate) wifi_at: RwSignal<f64>,
    pub(crate) networks: RwSignal<Vec<Network>>,
    pub(crate) wifi_scan: RwSignal<bool>,
    /// The broadcast for Home Assistant.
    pub(crate) bthome: RwSignal<Option<BthomeStatus>>,
    /// Bluetooth or wired UART.
    pub(crate) link: RwSignal<Option<LinkSettings>>,
    /// The battery the computer sees; stays `None` on a board without one.
    pub(crate) hid: RwSignal<Option<HidStatus>>,
    /// The Bluetooth passthrough.
    pub(crate) relay: RwSignal<Option<RelayStatus>>,
    /// The alarms: their rules, and which are on now.
    pub(crate) alarms: RwSignal<Option<AlarmsStatus>>,
    /// The board's display and its layout.
    pub(crate) screen: Screen,
    /// The passwords and PINs asked for with `SECRETS`, and how many the
    /// board sent once it is through.
    pub(crate) secrets: RwSignal<Vec<Secret>>,
    pub(crate) secrets_count: RwSignal<Option<u8>>,
    /// The settings the board lost.
    pub(crate) lost: RwSignal<Groups>,
    pub(crate) error: RwSignal<String>,
    /// Protocol lines and installer output, for the log page's messages
    /// (without `LOG` lines).
    pub(crate) log: RwSignal<Vec<String>>,
    /// The firmware's log (`LOG` lines).
    pub(crate) logs: RwSignal<Vec<LogLine>>,
    /// The board restarts after a setting it reads only at start (pins, the
    /// USB battery); the page reconnects by itself.
    pub(crate) restarting: RwSignal<bool>,
    /// The board serves this page, over its hotspot or the home network.
    pub(crate) onboard: RwSignal<bool>,
}

/// The time in milliseconds.
pub(crate) fn now() -> f64 {
    js_sys::Date::now()
}

/// The board sends a reading a second; after this long without one the last
/// is old.
pub(crate) const FRESH_MS: f64 = 5_000.0;

/// Whether the last reading says what the pack does now. The board repeats
/// it for a while after the BMS is gone, so the link counts too.
fn is_live(link: Option<LinkState>, age_ms: Option<f64>) -> bool {
    link == Some(LinkState::Connected) && age_ms.is_some_and(|a| a < FRESH_MS)
}

impl Ui {
    /// The part on the board that `f` uses, if the board comes with one.
    pub(crate) fn built_in(self, f: Feature) -> Option<&'static BuiltIn> {
        let board = self.caps.with(|c| board_pins::board(&c.as_ref()?.board))?;
        board.built_in(f)
    }

    /// Keeps one line for the log page's messages; older ones scroll away.
    pub(crate) fn message(&self, line: String) {
        self.log.update(|l| {
            l.push(line);
            let n = l.len();
            if n > crate::logs::MAX_MESSAGES {
                l.drain(..n - crate::logs::MAX_MESSAGES);
            }
        });
    }

    pub(crate) fn on_line(&self, line: String) {
        let reply = Reply::parse(&line);
        if let Some(Reply::Log(l)) = reply {
            return self.logs.update(|v| {
                v.push(l);
                let n = v.len();
                if n > crate::logs::MAX_LINES {
                    v.drain(..n - crate::logs::MAX_LINES);
                }
            });
        }
        // Passwords stay out of the messages, which people copy into bug reports.
        if let Some(Reply::Secret(s)) = reply {
            return self.secrets.update(|v| v.push(s));
        }
        self.message(line.clone());
        let Some(reply) = reply else {
            return;
        };
        match reply {
            Reply::Hello {
                version,
                board,
                hid,
            } => {
                // Boards without the USB battery (ESP32-C3) answer `HID`
                // with an error; don't ask them.
                if hid {
                    send(Command::Hid(HidUpdate::default()));
                }
                send(Command::Relay(RelayUpdate::default()));
                self.screen.reconnected();
                send(Command::Display(DisplayUpdate::default()));
                send(Command::Pins(PinsUpdate::default()));
                // The board sends the lines it kept first: start afresh.
                self.logs.set(Vec::new());
                send(Command::Log(true));
                self.caps.set(Some(Caps {
                    board: board.to_string(),
                    hid,
                }));
                self.conn.set(Conn::Connected {
                    version: version.to_string(),
                    board: board.to_string(),
                })
            }
            Reply::Log(_) | Reply::Secret(_) => {}
            Reply::SecretsDone { count } => self.secrets_count.set(Some(count)),
            Reply::Status(s) => self.status.set(Some(s)),
            Reply::Device {
                kind,
                addr,
                rssi,
                name,
            } => self.devices.update(|d| {
                d.push(Device {
                    kind,
                    addr,
                    rssi,
                    name: name.to_string(),
                })
            }),
            Reply::ScanDone { .. } => self.scanning.set(false),
            Reply::Paired { .. } => self.pair.set(PairUi::Done),
            Reply::PairFailed(e) => self.pair.set(PairUi::Failed(pair_error(e))),
            Reply::Data(s) => {
                self.data.set(Some(s));
                if self
                    .status
                    .with_untracked(|s| s.as_ref().is_some_and(|s| s.state == LinkState::Connected))
                {
                    let at = now();
                    self.clock.set(at);
                    self.read_at.set(Some(at));
                }
            }
            Reply::Can(c) => self.can.set(Some(c)),
            Reply::Mqtt(s) => {
                self.mqtt.set(Some(s));
                self.answers.update(|n| *n = n.wrapping_add(1));
            }
            Reply::Nut(s) => {
                self.nut.set(Some(s));
                self.answers.update(|n| *n = n.wrapping_add(1));
            }
            Reply::Hotspot(w) => {
                self.hotspot.set(Some(w));
                self.answers.update(|n| *n = n.wrapping_add(1));
            }
            Reply::Wifi(w) => {
                let at = now();
                self.clock.set(at);
                self.wifi_at.set(at);
                self.wifi.set(Some(w));
                self.answers.update(|n| *n = n.wrapping_add(1));
            }
            Reply::Network(n) => self.networks.update(|l| l.push(n)),
            Reply::WifiScanDone { .. } => self.wifi_scan.set(false),
            Reply::Bthome(b) => self.bthome.set(Some(b)),
            Reply::Link(l) => self.link.set(Some(l)),
            Reply::Hid(h) => self.hid.set(Some(h)),
            Reply::Relay(r) => {
                self.relay.set(Some(r));
                self.answers.update(|n| *n = n.wrapping_add(1));
            }
            Reply::Pins(p) => self.pins.set(Some(p)),
            Reply::Display(d) => self.screen.on_display(d),
            Reply::Layout(l) => self.screen.on_layout(&l),
            Reply::Block(n, b) => self.screen.on_block(n, b),
            Reply::Alarms(a) => self.alarms.set(Some(a)),
            Reply::Lost(g) => self.lost.set(g),
            Reply::Ok => {}
            Reply::Err(m) => {
                self.scanning.set(false);
                self.wifi_scan.set(false);
                self.screen.on_error();
                if self.pair.get_untracked() == PairUi::Busy {
                    self.pair.set(PairUi::None);
                }
                self.error.set(format!("The board says: {m}"));
            }
        }
    }

    /// What the board's link to the BMS is doing.
    fn link(&self) -> Option<LinkState> {
        self.status.with(|s| s.as_ref().map(|s| s.state))
    }

    /// How old the last reading is.
    pub(crate) fn age_ms(&self) -> Option<f64> {
        let now = self.clock.get();
        self.read_at.get().map(|t| (now - t).max(0.0))
    }

    /// Whether the figures on the page are the pack's current ones.
    pub(crate) fn is_live(&self) -> bool {
        is_live(self.link(), self.age_ms())
    }

    /// Drops the last reading: it is another pack's, or about to be.
    pub(crate) fn clear_data(&self) {
        self.data.set(None);
        self.read_at.set(None);
    }

    /// The board went away: so does what the page knew about it.
    fn forget_board(&self) {
        self.caps.set(None);
        self.status.set(None);
        self.clear_data();
        self.can.set(None);
        self.hotspot.set(None);
        self.wifi.set(None);
        self.wifi_scan.set(false);
        self.bthome.set(None);
        self.mqtt.set(None);
        self.nut.set(None);
        self.link.set(None);
        self.hid.set(None);
        self.relay.set(None);
        self.alarms.set(None);
        self.pins.set(None);
        self.lost.set(Groups::NONE);
        self.screen.clear();
        self.open.set(None);
        self.scanning.set(false);
        self.pair.set(PairUi::None);
    }

    /// Asks a board that just appeared who it is and how it is set up.
    fn greet(&self) {
        send(Command::Hello);
        send(Command::Status);
        send(Command::Lost(false));
        send(Command::Watch(true));
        send(Command::Can(CanUpdate::default()));
        send(Command::Hotspot(HotspotUpdate::default()));
        send(Command::Wifi(WifiUpdate::default()));
        send(Command::Bthome(BthomeUpdate::default()));
        send(Command::Mqtt(MqttUpdate::default()));
        send(Command::Nut(NutUpdate::default()));
        send(Command::Link(LinkUpdate::default()));
        send(Command::Alarms(AlarmsUpdate::default()));
    }

    /// Sends a change and waits until `done`, or for the board's complaint.
    pub(crate) async fn change(
        self,
        cmd: Command,
        done: impl Fn(&Ui) -> bool,
    ) -> Result<(), String> {
        self.error.set(String::new());
        send(cmd);
        // 5 s: the board writes to flash, and may be busy with the BMS.
        self.wait(5, done).await
    }

    /// Waits until `done`, or for the board's complaint, for up to `secs`.
    pub(crate) async fn wait(self, secs: u32, done: impl Fn(&Ui) -> bool) -> Result<(), String> {
        for _ in 0..secs * TICKS_PER_SEC {
            if done(&self) {
                return Ok(());
            }
            let e = self.error.get_untracked();
            if !e.is_empty() {
                // Shown where the change was made instead.
                self.error.set(String::new());
                return Err(e);
            }
            tick().await;
        }
        Err("The board didn't answer. Check the connection and try again.".into())
    }

    /// Changes the board's pins, and waits for its restart if it needs one.
    pub(crate) async fn change_pins(self, update: PinsUpdate) -> Result<(), String> {
        let now = self
            .pins
            .get_untracked()
            .ok_or("The board didn't say which pins it uses.")?;
        let want = update.apply(now.pins);
        if want == now.pins {
            return Ok(());
        }
        let has = move |ui: &Ui| ui.pins.get_untracked().is_some_and(|p| p.pins == want);
        self.change(Command::Pins(update), has).await?;
        if self.pins.get_untracked().is_some_and(|p| p.restart) {
            self.after_restart().await?;
        }
        Ok(())
    }

    /// Waits for the board while it restarts, and connects again.
    pub(crate) async fn after_restart(self) -> Result<(), String> {
        self.restarting.set(true);
        self.clear_data();
        // Until it says HELLO again.
        self.conn.set(Conn::Connecting);
        TimeoutFuture::new(2500).await;
        for _ in 0..20 {
            match self.conn.get_untracked() {
                Conn::Connected { .. } => break,
                // The port never closed: the ESP32-C3 can come back on it.
                Conn::Connecting => {
                    self.greet();
                    TimeoutFuture::new(1500).await;
                    if self.conn.get_untracked() == Conn::Connecting {
                        self.conn.set(Conn::Silent);
                    }
                }
                Conn::Disconnected | Conn::Silent => {
                    let _ = self.connect(true).await;
                    if !matches!(self.conn.get_untracked(), Conn::Connected { .. }) {
                        TimeoutFuture::new(1000).await;
                    }
                }
            }
        }
        self.restarting.set(false);
        self.error.set(String::new());
        if matches!(self.conn.get_untracked(), Conn::Connected { .. }) {
            return Ok(());
        }
        self.forget_board();
        // The panel that asked is gone with the board, so say it on the page.
        const GONE: &str =
            "The board didn't come back after restarting. Unplug it, plug it in again and connect.";
        self.error.set(GONE.into());
        Err(GONE.into())
    }

    pub(crate) async fn connect(self, reuse: bool) -> Result<(), String> {
        self.error.set(String::new());
        self.conn.set(Conn::Connecting);
        let ui = self;
        #[cfg(feature = "site")]
        if crate::board::is_demo() {
            crate::demo::start(ui);
            return self.meet().await;
        }
        let on_line = Closure::<dyn FnMut(String)>::new(move |l| ui.on_line(l));
        let on_close = Closure::<dyn FnMut()>::new(move || {
            BOARD.with(|b| b.borrow_mut().take());
            ui.conn.set(Conn::Disconnected);
            // Restarting, it is back in a moment, with the same settings.
            if !ui.restarting.get_untracked() {
                ui.forget_board();
                if ui.onboard.get_untracked() {
                    ui.come_back();
                }
            }
        });
        let board = make_link(
            self.onboard.get_untracked(),
            &on_line,
            &on_close,
            &usb::filters_json(&usb::APP),
            &usb::filters_json(&usb::DOWNLOAD),
            &usb::filters_json(&usb::SHARED),
        );
        // The board lives as long as the page; so do its callbacks.
        on_line.forget();
        on_close.forget();
        let opened = board.open(reuse).await;
        match opened {
            Ok(v) if v.as_bool() == Some(false) => {
                self.conn.set(Conn::Disconnected);
                return Err("no board".into());
            }
            Ok(v) if v.as_string().as_deref() == Some("download") => {
                self.conn.set(Conn::Disconnected);
                return Err(DOWNLOAD_MODE.into());
            }
            Ok(_) => {}
            Err(e) => {
                self.conn.set(Conn::Disconnected);
                return Err(js_err(e));
            }
        }
        BOARD.with(|b| *b.borrow_mut() = Some(board));
        self.meet().await
    }

    /// Over WiFi the link can break for a moment: a board that joins the home
    /// network moves its hotspot to that network's channel.
    fn come_back(self) {
        spawn_local(async move {
            for _ in 0..20 {
                TimeoutFuture::new(3000).await;
                if self.conn.get_untracked() != Conn::Disconnected
                    || self.connect(true).await.is_ok()
                {
                    return;
                }
            }
        });
    }

    /// Greets the board on a link that just opened, and gives it time to answer.
    async fn meet(self) -> Result<(), String> {
        self.greet();
        TimeoutFuture::new(1500).await;
        if self.conn.get_untracked() == Conn::Connecting {
            self.conn.set(Conn::Silent);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readings_are_live_only_from_a_connected_bms() {
        assert!(is_live(Some(LinkState::Connected), Some(900.0)));
        // The board still repeats the last reading.
        assert!(!is_live(Some(LinkState::Connecting), Some(900.0)));
        assert!(!is_live(None, Some(900.0)));
        // Readings stopped.
        assert!(!is_live(Some(LinkState::Connected), Some(FRESH_MS)));
        assert!(!is_live(Some(LinkState::Connected), None));
    }
}
