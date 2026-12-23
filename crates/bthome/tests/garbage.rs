//! The packets carry whatever the BMS said, and the settings come from
//! flash: none of it may panic.

use bthome::{Broadcast, Key, Settings};

#[test]
fn any_state_makes_a_packet() {
    let key = Key([7; 16]);
    let mut plain = Broadcast::new([1; 6], None);
    let mut sealed = Broadcast::new([1; 6], Some(&key));
    sealed.grant(1);
    for state in bms_core::garbage::states() {
        for b in [&mut plain, &mut sealed] {
            // New values each time, and with a sealed broadcast both packets.
            b.pause();
            for _ in 0..6 {
                let p = b.turn(&state).expect("a packet for every state");
                // Flags, then one block that fills the rest.
                assert_eq!(p.get(..3), Some(&[2, 1, 6][..]));
                assert_eq!(usize::from(p[3]), p.len() - 4);
            }
        }
    }
}

#[test]
fn garbage_never_panics() {
    let saved = Settings::default().to_bytes();
    checked_bytes::garbage::feed(&[&saved, b"231d39c1d7cc1ab1aee224cd096db932"], |input| {
        if let Some(mut s) = Settings::from_bytes(input) {
            let _ = s.claim();
        }
        let _ = Key::parse(&String::from_utf8_lossy(input));
    });
}
