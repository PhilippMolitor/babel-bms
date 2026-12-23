//! Lines come from whatever is plugged into the USB port or joined the
//! hotspot, and `DATA` lines carry whatever the BMS said: none of it may
//! panic. The web app reads the board's lines with the same parser.

use bms_console::{Command, LineReader, Reply, decode, parse_addr, parse_kind};
use bms_core::BatteryState;

/// One line of each command, as the setup app sends it.
const COMMANDS: [&str; 24] = [
    "HELLO",
    "STATUS",
    "SCAN secs=5",
    "PAIR kind=jbd addr=A4:C1:37:12:34:56 rnd=1 pin=123456",
    "FORGET",
    "WATCH on=1",
    "LOG on=1",
    "FET chg=1 dsg=0 bal=1",
    "CAN on=1 proto=inverter id=10 kbps=500 hz=10 chgdv=560 disdv=480 chgda=500 disda=1000",
    "HOTSPOT name=My%20Pack pass=12345678",
    "WIFI on=1 ssid=My%20Home pass=12345678 web=1",
    "WIFISCAN",
    "BTHOME on=1 encrypt=1 key=new",
    "HID on=1 when=low warn=20 shut=5",
    "MQTT on=1 host=homeassistant.local port=1883 user=me pass=my%20secret",
    "NUT on=1 when=always warn=20 shut=5",
    "LINK via=uart proto=jbd",
    "RELAY on=1 name=JK-Pack%202 pin=123456",
    "PINS can=4,5 uart=off display=spi:12,11,9,10,8,- log=43 buzzer=tone:2 alarm-out=low:3 light=1 restart=0",
    // Also what the board answers.
    "ALARMS on=1 rules=cell>3600,3550,5s,repeat,out;fault,0s,once do=silence active=0 ringing=1",
    "DISP panel=none rot=1 bright=80 offset=1,2",
    "LAYOUT bg=102030 accent=FFAA00 fahrenheit=1",
    "BLOCK n=1 kind=bar metric=soc x=0 y=0 w=9 h=4 text=Pack%201",
    "BOOTLOADER",
];

#[test]
fn garbage_never_panics() {
    for line in COMMANDS {
        assert!(Command::parse(line).is_ok(), "not a command: {line}");
    }
    let data = Reply::Data(BatteryState::default()).to_line();
    let mut valid: Vec<&[u8]> = COMMANDS.iter().map(|l| l.as_bytes()).collect();
    valid.push(data.as_bytes());
    valid.push(b"WIFI on=1 ssid=Home secured=1 state=joined ip=192.168.1.23 rssi=-61 retry=40 host=babelbms-1a2b web=1");
    valid.push(b"BTHOME on=1 encrypt=1 key=231d39c1d7cc1ab1aee224cd096db932 name=BabelBMS%201A2B state=sending");
    valid.push(b"MQTT on=1 host=192.168.1.5 port=1883 user=me secured=1 state=connected");
    valid.push(b"NUT on=1 when=low warn=20 shut=5 net=1 clients=2");
    valid.push(b"NET ssid=My%20Home rssi=-55 secured=1");
    checked_bytes::garbage::feed(&valid, |input| {
        let read = |line: &str| {
            // What was understood is written back out, as the app and the
            // board do with each other's lines.
            if let Ok(command) = Command::parse(line) {
                let _ = command.to_line();
            }
            if let Some(reply) = Reply::parse(line) {
                let _ = reply.to_line();
            }
            let _ = (decode::<16>(line), parse_kind(line));
            let _ = (parse_addr(line, false), parse_addr(line, true));
        };
        // As bytes off the wire, a few at a time, and as text.
        let mut reader = LineReader::new();
        for chunk in input.chunks(7).chain([&b"\n"[..]]) {
            reader.push(chunk, |line| {
                if let Ok(line) = line {
                    read(line);
                }
            });
        }
        read(&String::from_utf8_lossy(input));
    });
}

#[test]
fn any_state_makes_a_line_the_app_can_read() {
    for state in bms_core::garbage::states() {
        let line = Reply::Data(state).to_line();
        assert!(
            matches!(Reply::parse(&line), Some(Reply::Data(_))),
            "{line}"
        );
    }
}
