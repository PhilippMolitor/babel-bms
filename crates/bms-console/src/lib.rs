//! The setup protocol spoken over the board's USB serial port.
//!
//! The setup web app (Web Serial) sends commands, the board answers with
//! replies and, while watching, a `DATA` line per reading. Both directions
//! are text lines ending in `\n`, so the port can also be used from any
//! serial terminal (any baud rate).
//!
//! A line is a word followed by `key=value` pairs. Values are
//! percent-encoded (`%20` for a space), so names and PINs may hold any byte.
//!
//! Commands (app to board):
//!
//! | Line | Does |
//! |---|---|
//! | `HELLO` | → `HELLO version=.. board=esp32s3-supermini hid=1` (`hid=0`: no USB battery, no `HID`) |
//! | `STATUS` | → `STATUS ..` (also sent on every change) |
//! | `SCAN secs=8` | scan for BMSes: one `DEV ..` per BMS, then `SCAN count=N` |
//! | `PAIR kind=jbd addr=A4:C1:37:12:34:56 rnd=0 pin=123456` | connect, unlock, read once; on success save → `PAIR ok=1 ..` or `PAIR ok=0 reason=..` |
//! | `FORGET` | drop the pairing; the board stays unpaired until the next `PAIR` |
//! | `WATCH on=1` | send `DATA ..` lines with every reading (`on=0` stops) |
//! | `LOG on=1` | send the firmware log: the lines kept, then each new one, as `LOG t=<ms since start> lvl=info\|warn\|error msg=..` (`on=0` stops) |
//! | `LOST` | → `LOST groups=can,alarms`: the settings that were saved once and can't be read any more, by the command that sets them (`pair`, `can`, `disp`, ..). Until they are set again the board uses the defaults, which are off. Also sent when the list changes |
//! | `LOST clear=1` | stop listing them → `LOST groups=` |
//! | `BOOTLOADER` | restart into the chip's download mode (for a firmware update) |
//! | `CAN` | → `CAN ..`: what the CAN bus is for, its settings and its state |
//! | `CAN on=1 proto=vesc id=10 kbps=500 hz=10` | change and save any of those settings → `CAN ..`. `proto`: what is connected, `vesc`, `inverter` or `dronecan`; changing it sets its usual bitrate, node ID and rate unless they are given |
//! | `CAN proto=dronecan id=0 batt=0 hz=1` | for an autopilot: `id=0` asks it for a node ID, which the answer has as `given=125` once there is one (`bus=no-id` until then); `batt`: which of the vehicle's batteries this is |
//! | `CAN proto=inverter chgdv=560 disdv=480 chgda=500 disda=1000` | an inverter's limits: charge and discharge voltage and current, in tenths. It can't be switched on without all four |
//! | `LINK` | → `LINK via=ble\|uart proto=jbd\|daly`: how the board reaches the BMS, and the protocol for UART |
//! | `LINK via=uart proto=daly` | change and save either; takes effect at once → `LINK ..` (also sent to every link) |
//! | `HID` | → `HID on=0\|1 when=always\|low\|never warn=20 shut=5 active=0\|1`: the battery the computer sees (`active`: shown since start-up; `on` applies at the next one) |
//! | `HID on=1 when=low warn=20 shut=5` | change and save any of those; `when` and the levels apply at once, `on` restarts the board → `HID ..` |
//! | `PINS` | → `PINS can=4,5 uart=off display=spi:12,11,9,10,8,- log=43 charge=off discharge=button-up:1 balancer=off buzzer=tone:2 alarm-out=low:3 light=1 restart=0`: the GPIOs each feature uses; `off`: none, and the feature is off. CAN and UART: TX,RX. Display: `spi:` clock,data,DC,CS,reset,backlight or `i2c:` SDA,SCL,reset, with `-` for an optional wire left out. `charge`, `discharge` and `balancer`: the switch or button for each, `switch-` (latching) or `button-` (momentary), then `up` (pull-up, closes to GND) or `down` (pull-down, closes to 3V3). `buzzer`: `high` or `low`, the level that sounds it, or `tone` for one that needs a tone from the board. `alarm-out`: the relay or other output for alarms, with the level that switches it on. `light`: the light on the board. The pins of each board are in `crates/board-pins` |
//! | `PINS can=4,5 log=off light=0` | change and save any of those → `PINS ..`, or `ERR` for a pin used twice or one the board can't spare. `restart=1`: the board restarts right after to use them. CAN also has to be switched on itself (`CAN on=1`); `can=off` switches it off (`CAN on=0`), `uart=off` the link to Bluetooth |
//! | `RELAY` | → `RELAY on=0\|1 name=.. custom=0\|1 pin=none\|bms\|own adv=0\|1 app=0\|1`: the stand-in that phone apps connect to over Bluetooth: its name, whether the name was set, where a JBD app's PIN comes from, whether it advertises now and whether an app is connected |
//! | `RELAY on=1 name=Pack pin=123456` | change and save any of those (empty `name` = default, empty `pin` = the BMS's own); applies at once → `RELAY ..` |
//! | `DISP` | → `DISP panel=none\|st7789-284x76 rot=1 bright=80 inv=auto\|0\|1 bgr=auto\|0\|1 mirror=0 offset=auto\|<x>,<y> mhz=0 addr=3c bl-low=0 state=off\|no-pins\|running\|failed`: the display (`crates/bms-display`, `panel.rs` lists the panels): quarter turns, brightness in percent, what differs from the usual module (`auto`, `mhz=0`: as usual; `offset`: the first visible column and row with the display unturned, it turns with `rot`), the I²C address, whether the backlight is on while its pin is low |
//! | `DISP panel=st7789-284x76 rot=1` | change and save any of those; a new panel starts with its usual settings → `DISP ..` |
//! | `LAYOUT` | → `LAYOUT light=0\|1 bg=auto\|<rrggbb> accent=<rrggbb> fahrenheit=0\|1 count=7 saved=0\|1`: the screen's theme and how many blocks it has |
//! | `LAYOUT accent=ff8800 count=5` | change any of those (`count` drops the blocks from that number on). Shows at once, lasts once saved → `LAYOUT ..` |
//! | `LAYOUT do=save` | save the layout (`do=revert`: back to the saved one, `do=default`: to the one the panel starts with) → `LAYOUT ..` |
//! | `BLOCK n=0` | → `BLOCK n=0 kind=value metric=soc x=0 y=0 w=20 h=8 ..`: one block of the layout (`src/display.rs` has every key) |
//! | `BLOCK n=0 kind=bar metric=power x=0 y=0 w=20 h=4` | set block `n`, or add it if `n` is the count. Shows at once, lasts once saved → `OK` |
//! | `ALARMS` | → `ALARMS on=0\|1 rules=cell>3600,3550,5s,repeat,out;soc<10,12,5s,once;no-data,60s,out active=0,2 ringing=0\|1`: the alarms, up to 8, with `;` between them (also sent when one starts or ends). Each: what to watch (`soc` %, `cell`, `delta`, `voltage` mV, `charge`, `discharge` mA, `temp` 0.1 °C) and its limit, or `fault` (the BMS protects itself) or `no-data` (no fresh reading); the value where it ends again; how long it has to hold first; `once` or `repeat` for the buzzer; `out` for the output. `active`: the alarms on now, counted from 0. `ringing`: one of them keeps the buzzer beeping |
//! | `ALARMS on=1 rules=cell>3600,repeat;soc<10,once` | change and save either; `rules` replaces the whole list, and what a rule leaves out is the usual → `ALARMS ..` |
//! | `ALARMS do=silence` | stop the beeping for the alarms active now (the output stays), `do=test-buzzer` or `do=test-out`: try that pin for a second → `ALARMS ..` |
//! | `HOTSPOT` | → `HOTSPOT name=.. secured=0\|1 custom=0\|1 on=0\|1`: the hotspot's name, whether it has a password, whether the name was set, whether it is on |
//! | `FET chg=1 dsg=0 bal=1` | switch the BMS's charge and/or discharge FET, or its balancer (`1` on, `0` off; any may be left out) → `OK` once the BMS was sent the write, or `ERR`. `DATA` shows the result; `STATUS ... fets=1` says the BMS in reach takes the FET switches, and `bal=` in `DATA` that it takes the balancer switch too |
//! | `HOTSPOT name=Garage%20pack pass=secret123` | change and save either (empty `name` = default, empty `pass` = open); used from the next hotspot start → `HOTSPOT ..` |
//! | `WIFI` | → `WIFI on=1 ssid=Home secured=1 state=joined ip=192.168.1.23 rssi=-61 host=babelbms-1a2b web=1 weblock=0`: the home network the board joins. `state`: `off`, `joining`, `joined`, `wrong-password`, `not-found` or `failed` (`reason=no-address`: the network gave no address); `ip` and `rssi` (dBm) once joined; `retry`: seconds until the next attempt, while the board waits for it; `host`: its name there, with `.local` behind it; `web`: the setup page is served there, `weblock`: it asks for a password. Also sent on every change of state |
//! | `WIFI on=1 ssid=Home pass=secret123` | change and save any of those and join at once → `WIFI ..`. Empty `pass`: an open network, also when a new `ssid` comes without one. Empty `ssid`: forget the network. `web=0`: no setup page on it. `webpass`: the password the page asks for there (up to 32 bytes, empty: none), kept when the network changes. `WIFI` lines never have either password |
//! | `WIFISCAN` | look for WiFi networks: one `NET ssid=.. rssi=-55 secured=1` each, the strongest first, then `WIFISCAN count=N`. Hidden networks and names that aren't text are left out |
//! | `BTHOME` | → `BTHOME on=1 encrypt=1 key=<32 hex digits> name=BabelBMS%201A2B state=sending`: the broadcast for Home Assistant (`crates/bthome`). `state`: `off`, `sending` or `waiting` (no fresh BMS data). `key` once there is one, `name` as Home Assistant shows it. Also sent on every change of state |
//! | `BTHOME on=1 encrypt=0 key=new` | change and save any of those, at once → `BTHOME ..`. `key=new`: the board makes a new key, as it does when first switched on; `key=<32 hex digits>`: that one, such as from a backup |
//! | `MQTT` | → `MQTT on=1 host=homeassistant.local port=1883 user=me secured=1 prefix= every=10 retain=0 ha=1 state=connected`: the broker readings are published to (`crates/mqtt-out`). `prefix`: what the topics start with (empty: `host` from `WIFI`); `every`: seconds between readings; `retain`: the broker keeps the last one; `ha`: Home Assistant is told what the values are. `state`: `off`, `no-wifi`, `connecting`, `connected`, `not-found` (its name), `no-answer` or `denied` (the login). Also sent on every change of state |
//! | `MQTT on=1 host=192.168.1.5 port=1883 user=me pass=secret123` | change and save any of those and connect at once → `MQTT ..`. Empty `user`: no login. Another `host` or `user` without a `pass` drops the saved one. `MQTT` lines never have the password |
//! | `MQTT prefix=home/garage every=60 retain=1 ha=0` | the same for the rest. `prefix`: letters, digits, `.`, `-` and `_`, with `/` between levels, empty for the board's name; `every`: 1 to 3600 |
//! | `NUT` | → `NUT on=1 when=low warn=20 shut=5 user=me secured=1 net=1 clients=2`: the pack as a network UPS (`crates/nut-server`), with the keys of `HID`. `user`: the user name clients need, empty if any login will do; `net`: the board is on the home network; `clients`: connections open now |
//! | `NUT on=1 when=low warn=20 shut=5 user=me pass=secret123` | change and save any of those; applies at once → `NUT ..`. Empty `user`: any login will do. Another `user` needs a `pass`. `NUT` lines never have the password |
//! | `SECRETS` | for a backup of the settings: every password and PIN saved, one `SECRET of=bms\|app\|hotspot\|wifi\|page\|mqtt\|nut value=..` each, then `SECRETS count=N`. Only to the link that asked. `bms`: the PIN of the paired BMS; `app`: the one of `RELAY`; `page`: `webpass` of `WIFI` |
//!
//! The same lines travel over the board's WiFi (its hotspot and the home
//! network), one per WebSocket text message.
//!
//! Errors come back as `ERR msg=..`.
#![no_std]

pub use bms_alarms::{Output as AlarmOutput, Rules as AlarmRules, Settings as AlarmSettings};
pub use bms_ble::relay::{Name as RelayName, PinSource, RelayPin, RelaySettings};
pub use bms_uart::{LinkSettings, Protocol as UartProtocol};
pub use board_pins::{Pins, PinsUpdate};
pub use bthome::{Key as BthomeKey, Settings as BthomeSettings};
pub use can_bus::{Limits as CanLimits, Protocol as CanProtocol, Settings as CanSettings};
use heapless::String;
pub use hid_power::{OnBattery, Settings as HidSettings};
pub use mqtt_out::Settings as MqttSettings;
pub use nut_server::{Login as NutLogin, Settings as NutSettings};
pub use onboard_web::home::{HomeSettings, HostName, Network};
pub use onboard_web::login::PagePass;
pub use onboard_web::wifi::{HotspotSettings, Name as WifiName, Pass as WifiPass};
pub use settings_store::{Group, Groups};

/// Longest line either side sends (a `DATA` line with 32 cells fits).
pub const MAX_LINE: usize = 512;
pub type Line = String<MAX_LINE>;
pub type Name = String<32>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    UnknownCommand,
    /// A required `key=value` is missing or malformed.
    BadArgument,
    TooLong,
}

impl Error {
    pub fn as_str(self) -> &'static str {
        match self {
            Error::UnknownCommand => "unknown command",
            Error::BadArgument => "bad or missing argument",
            Error::TooLong => "line too long",
        }
    }
}

mod alarms;
mod codec;
mod command;
mod display;
mod line_reader;
pub mod log;
mod network;
mod reply;
mod secrets;

pub use alarms::{AlarmAction, AlarmsStatus, AlarmsUpdate};
pub use codec::{DisplayAddr, decode, kind_str, parse_addr, parse_kind};
pub use command::{
    BthomeUpdate, CanUpdate, Command, HidUpdate, HotspotUpdate, KeyChange, LinkUpdate, RelayUpdate,
    WifiUpdate,
};
pub use display::{
    DisplayState, DisplayStatus, DisplayUpdate, LayoutAction, LayoutStatus, LayoutUpdate,
};
pub use line_reader::LineReader;
pub use log::{Level, LogLine, LogRing, MsgWriter};
pub use network::{MqttState, MqttStatus, MqttUpdate, NutStatus, NutUpdate};
pub use reply::{
    BthomeState, BthomeStatus, CanBus, CanStatus, HidStatus, HotspotStatus, LinkState, PairError,
    PinsStatus, RelayStatus, Reply, Status, WifiState, WifiStatus,
};
pub use secrets::{MAX_SECRET, Secret, SecretOf};

#[cfg(test)]
mod tests {
    extern crate std;

    use bms_ble::{Addr, BmsKind, Pin};
    use bms_core::{BatteryState, DeciCelsius, Flow};
    use core::fmt::Write as _;
    use std::vec::Vec as StdVec;

    use super::*;

    const A: Addr = Addr {
        bytes: [0x56, 0x34, 0x12, 0x37, 0xC1, 0xA4],
        random: true,
    };

    fn roundtrip_cmd(c: Command) {
        let l = c.to_line();
        assert!(l.ends_with('\n'));
        assert_eq!(Command::parse(&l), Ok(c), "{l}");
    }

    fn roundtrip_reply(r: Reply) {
        let l = r.to_line();
        assert_eq!(Reply::parse(&l), Some(r), "{l}");
    }

    #[test]
    fn commands() {
        roundtrip_cmd(Command::Hello);
        roundtrip_cmd(Command::Status);
        roundtrip_cmd(Command::Scan { secs: 5 });
        roundtrip_cmd(Command::Forget);
        roundtrip_cmd(Command::Watch(true));
        roundtrip_cmd(Command::Lost(false));
        roundtrip_cmd(Command::Lost(true));
        roundtrip_cmd(Command::Log(true));
        roundtrip_cmd(Command::Log(false));
        assert_eq!(Command::parse("LOG"), Err(Error::BadArgument));
        roundtrip_cmd(Command::Bootloader);
        roundtrip_cmd(Command::Can(CanUpdate::default()));
        roundtrip_cmd(Command::Can(CanUpdate {
            enabled: Some(false),
            node_id: Some(42),
            kbps: Some(250),
            rate_hz: Some(20),
            battery: Some(1),
            protocol: Some(CanProtocol::Inverter),
            charge_dv: Some(560),
            discharge_dv: Some(480),
            charge_da: Some(500),
            discharge_da: Some(1000),
        }));
        roundtrip_cmd(Command::Can(CanUpdate {
            node_id: Some(3),
            ..Default::default()
        }));
        assert_eq!(Command::parse("CAN kbps=300"), Err(Error::BadArgument));
        assert_eq!(Command::parse("CAN id=255"), Err(Error::BadArgument));
        assert_eq!(Command::parse("CAN hz=0"), Err(Error::BadArgument));
        assert_eq!(Command::parse("CAN on=x"), Err(Error::BadArgument));
        assert_eq!(
            Command::parse("CAN proto=dronecan id=126"),
            Err(Error::BadArgument)
        );
        assert_eq!(Command::parse("CAN proto=lin"), Err(Error::BadArgument));
        assert_eq!(Command::parse("CAN chgda=9999"), Err(Error::BadArgument));
        roundtrip_cmd(Command::Pair {
            kind: BmsKind::Jbd,
            addr: A,
            pin: Some(Pin::try_from("12 3=%x").unwrap()),
        });
        roundtrip_cmd(Command::Pair {
            kind: BmsKind::Jk,
            addr: A,
            pin: None,
        });
        assert_eq!(
            Command::parse("PAIR kind=jbd addr=A4:C1:37:12:34:56 rnd=1 pin=123456"),
            Ok(Command::Pair {
                kind: BmsKind::Jbd,
                addr: A,
                pin: Some(Pin::try_from("123456").unwrap())
            })
        );
        assert_eq!(
            Command::parse("SCAN"),
            Ok(Command::Scan {
                secs: Command::DEFAULT_SCAN_SECS
            })
        );
        assert_eq!(Command::parse("SCAN secs=99"), Err(Error::BadArgument));
        assert_eq!(Command::parse("PAIR kind=jbd"), Err(Error::BadArgument));
        for k in [BmsKind::Jbd, BmsKind::Jk, BmsKind::Daly, BmsKind::Ant] {
            assert_eq!(parse_kind(kind_str(k)), Some(k));
        }
        assert_eq!(Command::parse("FLY"), Err(Error::UnknownCommand));
        assert_eq!(Command::parse("  STATUS\r"), Ok(Command::Status));
    }

    #[test]
    fn fet() {
        use bms_core::FetUpdate;
        let u = |charge, discharge| {
            Command::Fet(FetUpdate {
                charge,
                discharge,
                balancer: None,
            })
        };
        let bal = |on| {
            Command::Fet(FetUpdate {
                balancer: Some(on),
                ..FetUpdate::default()
            })
        };
        roundtrip_cmd(u(Some(true), Some(false)));
        roundtrip_cmd(u(None, Some(true)));
        roundtrip_cmd(u(Some(false), None));
        roundtrip_cmd(bal(false));
        assert_eq!(Command::parse("FET dsg=0"), Ok(u(None, Some(false))));
        assert_eq!(Command::parse("FET bal=1"), Ok(bal(true)));
        assert_eq!(Command::parse("FET bal=x"), Err(Error::BadArgument));
        // Nothing to do, or a value that isn't 0 or 1.
        assert_eq!(Command::parse("FET"), Err(Error::BadArgument));
        assert_eq!(Command::parse("FET chg=2"), Err(Error::BadArgument));
        assert_eq!(Command::parse("FET dsg="), Err(Error::BadArgument));
    }

    #[test]
    fn link() {
        roundtrip_cmd(Command::Link(LinkUpdate::default()));
        roundtrip_cmd(Command::Link(LinkUpdate {
            wired: Some(true),
            protocol: Some(UartProtocol::DalyA5),
        }));
        roundtrip_cmd(Command::Link(LinkUpdate {
            wired: Some(false),
            protocol: None,
        }));
        assert_eq!(Command::parse("LINK via=can"), Err(Error::BadArgument));
        assert_eq!(Command::parse("LINK proto=jk"), Err(Error::BadArgument));
        let s = LinkUpdate {
            wired: Some(true),
            protocol: None,
        }
        .apply(LinkSettings::default());
        assert_eq!(
            s,
            LinkSettings {
                wired: true,
                protocol: UartProtocol::Jbd
            }
        );
        for wired in [false, true] {
            for protocol in UartProtocol::ALL {
                roundtrip_reply(Reply::Link(LinkSettings { wired, protocol }));
            }
        }
        assert_eq!(Reply::parse("LINK via=x proto=jbd"), None);
    }

    #[test]
    fn hid() {
        roundtrip_cmd(Command::Hid(HidUpdate::default()));
        roundtrip_cmd(Command::Hid(HidUpdate {
            enabled: Some(false),
            on_battery: Some(OnBattery::Never),
            warning_percent: Some(30),
            shutdown_percent: Some(10),
        }));
        roundtrip_cmd(Command::Hid(HidUpdate {
            on_battery: Some(OnBattery::Always),
            ..Default::default()
        }));
        assert_eq!(Command::parse("HID when=often"), Err(Error::BadArgument));
        assert_eq!(Command::parse("HID on=2"), Err(Error::BadArgument));
        assert_eq!(Command::parse("HID warn=x"), Err(Error::BadArgument));
        // Levels are checked against each other once applied.
        let low = HidUpdate {
            warning_percent: Some(4),
            ..Default::default()
        };
        assert_eq!(low.apply(HidSettings::default()), None);
        let both = HidUpdate {
            warning_percent: Some(4),
            shutdown_percent: Some(2),
            ..Default::default()
        };
        assert_eq!(
            both.apply(HidSettings::default())
                .map(|s| s.warning_percent),
            Some(4)
        );
        for on_battery in OnBattery::ALL {
            roundtrip_reply(Reply::Hid(HidStatus {
                settings: HidSettings {
                    enabled: false,
                    on_battery,
                    warning_percent: 25,
                    shutdown_percent: 7,
                },
                active: true,
            }));
        }
        assert_eq!(
            Reply::parse("HID on=1 when=x warn=20 shut=5 active=1"),
            None
        );
    }

    #[test]
    fn relay() {
        roundtrip_cmd(Command::Relay(RelayUpdate::default()));
        roundtrip_cmd(Command::Relay(RelayUpdate {
            enabled: Some(false),
            name: Some("JK-Pack 2".try_into().unwrap()),
            pin: Some("12%456".try_into().unwrap()),
        }));
        assert_eq!(
            Command::parse("RELAY name= pin="),
            Ok(Command::Relay(RelayUpdate {
                enabled: None,
                name: Some(RelayName::new()),
                pin: Some(RelayPin::new()),
            }))
        );
        assert_eq!(Command::parse("RELAY pin=12345"), Err(Error::BadArgument));
        assert_eq!(Command::parse("RELAY on=2"), Err(Error::BadArgument));
        assert_eq!(
            Command::parse(&std::format!("RELAY name={}", "n".repeat(21))),
            Err(Error::BadArgument)
        );
        let saved = RelaySettings::default();
        let changed = RelayUpdate {
            pin: Some("654321".try_into().unwrap()),
            ..Default::default()
        }
        .apply(&saved);
        assert_eq!(changed.pin, "654321");
        assert_eq!(changed.name, saved.name);
        assert_eq!(changed.enabled, saved.enabled);
        roundtrip_reply(Reply::Relay(RelayStatus {
            enabled: true,
            name: "BabelBMS 1A2B".try_into().unwrap(),
            custom: false,
            pin: PinSource::Bms,
            advertising: true,
            app: false,
        }));
    }

    #[test]
    fn pins() {
        use board_pins::{Active, BOARDS, Buzzer, Contact, Feature, Function, Wires, Wiring};
        roundtrip_cmd(Command::Pins(PinsUpdate::default()));
        roundtrip_cmd(Command::Pins(PinsUpdate::off(Feature::Can)));
        roundtrip_cmd(Command::Pins(PinsUpdate::light(true)));
        for board in BOARDS {
            for wiring in [
                Wiring::Can,
                Wiring::Uart,
                Wiring::Spi,
                Wiring::I2c,
                Wiring::Log,
                Wiring::Buzzer(Buzzer::Tone),
                Wiring::AlarmOut(Active::Low),
            ]
            .into_iter()
            .chain(Contact::all().map(|c| Wiring::Contact(Function::Discharge, c)))
            {
                let wires = Wires::new(wiring, wiring.suggest(board, &Pins::default())).unwrap();
                roundtrip_cmd(Command::Pins(PinsUpdate::assign(wires)));
                for restart in [false, true] {
                    roundtrip_reply(Reply::Pins(PinsStatus {
                        pins: Pins::default().with(wires),
                        restart,
                    }));
                }
            }
        }
        assert_eq!(Command::parse("PINS can=4"), Err(Error::BadArgument));
        assert_eq!(Command::parse("PINS light=x"), Err(Error::BadArgument));
        // What the documentation shows.
        assert!(matches!(
            Reply::parse(
                "PINS can=4,5 uart=off display=spi:12,11,9,10,8,- log=43 charge=off discharge=button-up:1 balancer=off buzzer=tone:2 alarm-out=low:3 light=1 restart=0"
            ),
            Some(Reply::Pins(_))
        ));
    }

    #[test]
    fn alarms() {
        let rules = |s| Some(AlarmRules::parse(s).unwrap());
        roundtrip_cmd(Command::Alarms(AlarmsUpdate::default()));
        roundtrip_cmd(Command::Alarms(AlarmsUpdate {
            enabled: Some(true),
            rules: rules("cell>3600,repeat;soc<10,once;no-data,out"),
            action: None,
        }));
        // No rules left is not "keep the rules".
        roundtrip_cmd(Command::Alarms(AlarmsUpdate {
            rules: rules(""),
            ..AlarmsUpdate::default()
        }));
        for action in [
            AlarmAction::Silence,
            AlarmAction::Test(AlarmOutput::Buzzer),
            AlarmAction::Test(AlarmOutput::Out),
        ] {
            roundtrip_cmd(Command::Alarms(AlarmsUpdate {
                action: Some(action),
                ..AlarmsUpdate::default()
            }));
        }
        for bad in ["on=2", "rules=soc", "rules=soc<10;", "do=ring"] {
            let line = std::format!("ALARMS {bad}");
            assert_eq!(Command::parse(&line), Err(Error::BadArgument), "{bad}");
        }
        roundtrip_reply(Reply::Alarms(AlarmsStatus::default()));
        // What the documentation shows.
        let documented = "ALARMS on=1 rules=cell>3600,3550,5s,repeat,out;soc<10,12,5s,once;no-data,60s,out active=0,2 ringing=1";
        let Some(Reply::Alarms(s)) = Reply::parse(documented) else {
            panic!("not read");
        };
        assert_eq!((s.active, s.settings.rules.0.len()), (0b101, 3));
        assert_eq!(Reply::Alarms(s).to_line().trim_end(), documented);
        assert_eq!(Reply::parse("ALARMS on=1 rules= active=8 ringing=0"), None);

        // The longest there can be.
        let longest = ["discharge>500000,500000,600s,repeat,out"; 8].join(";");
        let status = AlarmsStatus {
            settings: AlarmSettings {
                enabled: true,
                rules: AlarmRules::parse(&longest).unwrap(),
            },
            active: 0xFF,
            ringing: true,
        };
        assert!(Reply::Alarms(status.clone()).to_line().ends_with('\n'));
        roundtrip_reply(Reply::Alarms(status));
    }

    #[test]
    fn hotspot() {
        roundtrip_cmd(Command::Hotspot(HotspotUpdate::default()));
        roundtrip_cmd(Command::Hotspot(HotspotUpdate {
            name: Some("Garage pack=1%".try_into().unwrap()),
            pass: Some("my secret pass".try_into().unwrap()),
        }));
        // Empty values: default name, open network.
        assert_eq!(
            Command::parse("HOTSPOT name= pass="),
            Ok(Command::Hotspot(HotspotUpdate {
                name: Some(WifiName::new()),
                pass: Some(WifiPass::new()),
            }))
        );
        assert_eq!(
            Command::parse("HOTSPOT pass=short"),
            Err(Error::BadArgument)
        );
        assert_eq!(
            Command::parse(&std::format!("HOTSPOT name={}", "n".repeat(33))),
            Err(Error::BadArgument)
        );
        assert_eq!(
            Command::parse("HOTSPOT name=a%0Ab"),
            Err(Error::BadArgument)
        );
        roundtrip_reply(Reply::Hotspot(HotspotStatus {
            name: "BabelBMS 1A2B".try_into().unwrap(),
            secured: true,
            custom: false,
            on: true,
        }));
    }

    #[test]
    fn bthome() {
        roundtrip_cmd(Command::Bthome(BthomeUpdate::default()));
        roundtrip_cmd(Command::Bthome(BthomeUpdate {
            on: Some(true),
            encrypt: Some(false),
            key: Some(KeyChange::New),
        }));
        roundtrip_cmd(Command::Bthome(BthomeUpdate {
            key: BthomeKey::parse("231d39c1d7cc1ab1aee224cd096db932").map(KeyChange::Set),
            ..BthomeUpdate::default()
        }));
        for bad in ["BTHOME on=2", "BTHOME key=", "BTHOME key=231d39c1"] {
            assert_eq!(Command::parse(bad), Err(Error::BadArgument), "{bad}");
        }
        let status = BthomeStatus {
            on: true,
            encrypt: true,
            key: BthomeKey::parse("231d39c1d7cc1ab1aee224cd096db932"),
            name: "BabelBMS 1A2B".try_into().unwrap(),
            state: BthomeState::Sending,
        };
        assert_eq!(
            Reply::Bthome(status.clone()).to_line().trim_end(),
            "BTHOME on=1 encrypt=1 key=231d39c1d7cc1ab1aee224cd096db932 name=BabelBMS%201A2B state=sending"
        );
        for state in [BthomeState::Off, BthomeState::Sending, BthomeState::Waiting] {
            roundtrip_reply(Reply::Bthome(BthomeStatus {
                state,
                ..status.clone()
            }));
        }
        roundtrip_reply(Reply::Bthome(BthomeStatus {
            on: false,
            key: None,
            ..status
        }));
    }

    #[test]
    fn wifi() {
        roundtrip_cmd(Command::Wifi(WifiUpdate::default()));
        roundtrip_cmd(Command::Wifi(WifiUpdate {
            on: Some(true),
            ssid: Some("Küche =1%".try_into().unwrap()),
            pass: Some("my secret pass".try_into().unwrap()),
            web: Some(false),
            page_pass: Some("w%".try_into().unwrap()),
        }));
        roundtrip_cmd(Command::WifiScan);
        for bad in [
            "WIFI on=2",
            "WIFI web=x",
            "WIFI pass=short",
            "WIFI ssid=a%0Ab",
        ] {
            assert_eq!(Command::parse(bad), Err(Error::BadArgument), "{bad}");
        }
        let joined = WifiStatus {
            on: true,
            ssid: "My home".try_into().unwrap(),
            secured: true,
            state: WifiState::Joined,
            ip: Some([192, 168, 1, 23]),
            rssi: Some(-61),
            retry_secs: None,
            host: "babelbms-1a2b".try_into().unwrap(),
            web: true,
            page_locked: true,
        };
        assert_eq!(
            Reply::Wifi(joined.clone()).to_line().trim_end(),
            "WIFI on=1 ssid=My%20home secured=1 state=joined ip=192.168.1.23 rssi=-61 host=babelbms-1a2b web=1 weblock=1"
        );
        for state in [
            WifiState::Off,
            WifiState::Joining,
            WifiState::Joined,
            WifiState::WrongPassword,
            WifiState::NotFound,
            WifiState::NoAddress,
            WifiState::Failed,
        ] {
            roundtrip_reply(Reply::Wifi(WifiStatus {
                state,
                ..joined.clone()
            }));
            roundtrip_reply(Reply::Wifi(WifiStatus {
                state,
                ssid: WifiName::new(),
                ip: None,
                rssi: None,
                retry_secs: Some(300),
                ..joined.clone()
            }));
        }
        roundtrip_reply(Reply::Network(Network {
            ssid: "Café 5".try_into().unwrap(),
            rssi: -90,
            secured: false,
        }));
        roundtrip_reply(Reply::WifiScanDone { count: 20 });
        assert_eq!(Reply::parse("NET ssid= rssi=-900 secured=1"), None);
    }

    #[test]
    fn wifi_changes() {
        let u = |line: &str| match Command::parse(line) {
            Ok(Command::Wifi(u)) => u,
            other => panic!("{line}: {other:?}"),
        };
        let none = HomeSettings::default();
        // On needs a network.
        assert_eq!(u("WIFI on=1").apply(&none), None);
        assert_eq!(u("WIFI on=1 ssid=").apply(&none), None);
        let home = u("WIFI on=1 ssid=Home pass=12345678").apply(&none).unwrap();
        assert!(home.on && home.web && home.secured());
        // Off and on again keeps the network and its password.
        let off = u("WIFI on=0").apply(&home).unwrap();
        assert!(!off.on);
        assert_eq!(u("WIFI on=1").apply(&off), Some(home.clone()));
        assert_eq!(u("WIFI ssid=Home").apply(&home), Some(home.clone()));
        // Another network never gets this one's password.
        let other = u("WIFI ssid=Shed").apply(&home).unwrap();
        assert_eq!((other.ssid.as_str(), other.secured()), ("Shed", false));
        // Forgetting keeps nothing but the choices about the setup page.
        let quiet = u("WIFI web=0 webpass=a%20b").apply(&home).unwrap();
        assert!(quiet.on && !quiet.web && quiet.page_pass == "a b");
        assert_eq!(u("WIFI on=0").apply(&quiet).unwrap().page_pass, "a b");
        assert_eq!(u("WIFI webpass=").apply(&quiet).unwrap().page_pass, "");
        for bad in ["a%0Ab", "123456789012345678901234567890123"] {
            let line = std::format!("WIFI webpass={bad}");
            assert_eq!(Command::parse(&line), Err(Error::BadArgument), "{line}");
        }
        assert_eq!(
            u("WIFI ssid=").apply(&quiet),
            Some(HomeSettings {
                web: false,
                page_pass: "a b".try_into().unwrap(),
                ..HomeSettings::default()
            })
        );
    }

    #[test]
    fn a_reply_that_leaves_something_out_is_not_read() {
        // No guessing what a board meant: the line shows in the app's log.
        for line in [
            "HELLO version=v0.1.0",
            "HELLO version=v0.1.0 board=esp32s3-supermini",
            "STATUS state=connected kind=none",
            "STATUS state=connected kind=jbd addr=A4:C1:37:12:34:56 rnd=0 fets=0",
        ] {
            assert_eq!(Reply::parse(line), None, "{line}");
        }
    }

    #[test]
    fn replies() {
        roundtrip_reply(Reply::Hello {
            version: Name::try_from("v0.3.0").unwrap(),
            board: Name::try_from("esp32s3-devkitc").unwrap(),
            hid: true,
        });
        roundtrip_reply(Reply::Hello {
            version: Name::try_from("v0.4.0").unwrap(),
            board: Name::try_from("esp32c3-supermini").unwrap(),
            hid: false,
        });
        roundtrip_reply(Reply::Log(LogLine {
            ms: 123_456,
            level: Level::Warn,
            msg: log::Msg::try_from("BMS link ended: timeout (3/3) 100% =").unwrap(),
        }));
        roundtrip_reply(Reply::Status(Status {
            state: LinkState::Connected,
            paired: Some((BmsKind::Jbd, A)),
            pin: true,
            fets: true,
        }));
        roundtrip_reply(Reply::Status(Status {
            state: LinkState::Idle,
            paired: None,
            pin: false,
            fets: false,
        }));
        roundtrip_reply(Reply::Device {
            kind: BmsKind::Jk,
            addr: A,
            rssi: -71,
            name: Name::try_from("JK B2A 24S").unwrap(),
        });
        roundtrip_reply(Reply::ScanDone { count: 3 });
        roundtrip_reply(Reply::Paired {
            kind: BmsKind::Jbd,
            addr: A,
            pin: false,
        });
        roundtrip_reply(Reply::PairFailed(PairError::WrongPin));
        roundtrip_reply(Reply::PairFailed(PairError::NotSaved));
        roundtrip_reply(Reply::Lost(Groups::NONE));
        // The longest list still fits a line.
        let all = Group::ALL.into_iter().fold(Groups::NONE, Groups::with);
        roundtrip_reply(Reply::Lost(all));
        roundtrip_reply(Reply::Ok);
        roundtrip_reply(Reply::error("unknown command"));
        roundtrip_reply(Reply::Can(CanStatus {
            settings: CanSettings::default(),
            bus: CanBus::NoAck,
            given_id: None,
            id_conflict: true,
            heard: 2,
        }));
        roundtrip_reply(Reply::Can(CanStatus {
            settings: update_can("CAN proto=dronecan batt=2"),
            bus: CanBus::Ok,
            given_id: Some(125),
            id_conflict: false,
            heard: 1,
        }));
    }

    fn update_can(line: &str) -> CanSettings {
        let Ok(Command::Can(u)) = Command::parse(line) else {
            panic!("{line}");
        };
        u.apply(CanSettings::default()).unwrap()
    }

    #[test]
    fn an_inverter_starts_only_with_its_limits() {
        let update = |l| match Command::parse(l) {
            Ok(Command::Can(u)) => u,
            other => panic!("{l}: {other:?}"),
        };
        let start = update("CAN on=1 proto=inverter");
        let board = CanSettings {
            kbps: 250,
            ..CanSettings::default()
        };
        assert_eq!(start.apply(board), None);
        let limits = update("CAN on=0 chgdv=560 disdv=480 chgda=500 disda=1000");
        let ready = start.apply(limits.apply(board).unwrap()).unwrap();
        assert!(ready.enabled);
        // A new protocol brings its bitrate, the same one keeps the board's.
        assert_eq!(ready.kbps, 500);
        let slow = CanSettings { kbps: 250, ..ready };
        assert_eq!(start.apply(slow), Some(slow));
        // The autopilot gives the node ID unless one is set.
        let drone = update("CAN proto=dronecan").apply(slow).unwrap();
        assert_eq!((drone.kbps, drone.node_id, drone.rate_hz), (1000, 0, 1));
        assert!(drone.has_auto_node_id());
        let fixed = update("CAN proto=dronecan id=50 hz=5").apply(slow).unwrap();
        assert_eq!((fixed.node_id, fixed.rate_hz), (50, 5));
    }

    #[test]
    fn data() {
        let mut s = BatteryState {
            voltage_mv: 13_284,
            current_ma: -2_150,
            remaining_mah: 80_000,
            full_charge_mah: 100_000,
            design_mah: 100_000,
            soc_percent: 80,
            cycle_count: 12,
            charge_fet_on: true,
            discharge_fet_on: true,
            ..Default::default()
        };
        s.cell_mv = (0..32).map(|i| 3300 + i).collect();
        s.temperatures = [215, -45, 300].map(DeciCelsius).into_iter().collect();
        let l = Reply::Data(s.clone()).to_line();
        assert!(l.len() < MAX_LINE, "{}", l.len());
        assert!(l.ends_with('\n'));
        // No balancer switch reported, none on the line.
        assert!(!l.contains("bal="));
        assert_eq!(Reply::parse(&l), Some(Reply::Data(s.clone())));

        s.balancer_enabled = Some(false);
        let l = Reply::Data(s.clone()).to_line();
        assert!(l.len() < MAX_LINE, "{}", l.len());
        assert!(l.trim_end().ends_with(" bal=0"));
        assert_eq!(Reply::parse(&l), Some(Reply::Data(s.clone())));

        for (flow, name) in [
            (Flow::Idle, "idle"),
            (Flow::Charging, "in"),
            (Flow::Discharging, "out"),
        ] {
            s.flow = Some(flow);
            s.averages.current_ma = Some(i32::MIN);
            s.averages.voltage_mv = Some(u32::MAX);
            s.averages.power_10s_mw = Some(i64::MIN);
            let l = Reply::Data(s.clone()).to_line();
            assert!(l.len() < MAX_LINE, "{}", l.len());
            assert!(l.contains(&std::format!(" flow={name} ")), "{l}");
            assert_eq!(Reply::parse(&l), Some(Reply::Data(s.clone())));
        }
        assert_eq!(Reply::parse("DATA flow=up"), None);
    }

    #[test]
    fn secrets() {
        roundtrip_cmd(Command::Secrets);
        roundtrip_reply(Reply::SecretsDone { count: 7 });
        // The longest, every byte percent-encoded.
        let longest = "%".repeat(MAX_SECRET);
        for of in SecretOf::ALL {
            let secret = Secret::new(of, &longest).unwrap();
            assert_eq!(
                std::format!("{secret:?}"),
                std::format!("Secret({})", of.as_str())
            );
            let r = Reply::Secret(secret);
            assert!(r.to_line().ends_with('\n'), "cut");
            roundtrip_reply(r);
        }
        assert_eq!(Secret::new(SecretOf::Mqtt, ""), None);
        for bad in ["SECRET", "SECRET of=x value=1", "SECRET of=mqtt value=%"] {
            assert_eq!(Reply::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn longest_log_line_fits() {
        // Every byte percent-encoded, the largest numbers.
        let msg: log::Msg = core::iter::repeat_n('%', log::MAX_MSG).collect();
        let r = Reply::Log(LogLine {
            ms: u32::MAX,
            level: Level::Error,
            msg,
        });
        let l = r.to_line();
        assert!(l.ends_with('\n'), "cut: {}", l.len());
        assert_eq!(Reply::parse(&l), Some(r));
    }

    #[test]
    fn line_reader() {
        let mut r = LineReader::new();
        let mut got: StdVec<std::string::String> = StdVec::new();
        let mut feed = |r: &mut LineReader, d: &[u8]| {
            r.push(d, |l| {
                got.push(match l {
                    Ok(s) => s.into(),
                    Err(e) => e.as_str().into(),
                })
            })
        };
        feed(&mut r, b"HE");
        feed(&mut r, b"LLO\r\nSTATUS\n\n");
        feed(&mut r, &[b'x'; MAX_LINE + 5]);
        feed(&mut r, b"\nOK\n");
        assert_eq!(got, ["HELLO", "STATUS", "line too long", "OK"]);
    }

    #[test]
    fn addr_format() {
        let mut s: String<20> = String::new();
        write!(s, "{}", DisplayAddr(A)).unwrap();
        assert_eq!(s, "A4:C1:37:12:34:56");
        assert_eq!(parse_addr("A4:C1:37:12:34", false), None);
        assert_eq!(parse_addr("A4:C1:37:12:34:56:78", false), None);
    }
}
