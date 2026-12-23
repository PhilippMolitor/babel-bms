//! Advertisements come from any device in radio range, and the records come
//! from flash: none of them may panic.

use bms_ble::relay::{self, RelaySettings};
use bms_ble::{Addr, AdvSummary, BmsKind, Candidates, Pairing};

#[test]
fn garbage_never_panics() {
    let addr = Addr {
        bytes: [1, 2, 3, 4, 5, 6],
        random: false,
    };
    // Flags, the JK service, JK's manufacturer ID and a name.
    let advertisement = [
        2, 0x01, 0x06, 3, 0x03, 0xE0, 0xFF, 5, 0xFF, 0x65, 0x0B, 0x88, 0xA0, 6, 0x09, b'J', b'K',
        b'-', b'B', b'2',
    ];
    let pairing = Pairing {
        kind: BmsKind::Jbd,
        addr,
        pin: "123456".try_into().ok(),
    }
    .to_bytes();
    let settings = RelaySettings {
        enabled: true,
        name: "Pack".try_into().unwrap_or_default(),
        pin: "123456".try_into().unwrap_or_default(),
    }
    .to_bytes();
    let kinds = [BmsKind::Jbd, BmsKind::Jk, BmsKind::Daly, BmsKind::Ant];

    checked_bytes::garbage::feed(&[&advertisement, &pairing, &settings], |input| {
        let mut summary = AdvSummary::default();
        summary.merge(input);
        // A scan response on top of what the advertisement left.
        summary.merge(input);
        let _ = summary.classify();
        let mut seen = Candidates::<4>::new();
        seen.observe(addr, -60, input);
        let _ = seen.ranked();

        let _ = Pairing::from_bytes(input);
        let _ = RelaySettings::from_bytes(input);
        for kind in kinds {
            let _ = relay::to_app(kind, true, input);
            // A name of any length, as text typed into the setup app.
            let name = String::from_utf8_lossy(input);
            let _ = relay::advertisement(kind, &name);
            let _ = relay::valid_name(&name);
            let _ = relay::valid_pin(&name);
        }
    });
}
