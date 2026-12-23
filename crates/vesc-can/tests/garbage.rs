//! Frames come from whatever is on the CAN bus, the settings from flash and
//! the telemetry from whatever the BMS said: none of it may panic.

use vesc_can::{Counters, Frame, SeenNodes, Settings, Telemetry};

#[test]
fn any_state_makes_its_frames() {
    let telemetry = Telemetry::default();
    let mut counters = Counters::default();
    for (n, state) in bms_core::garbage::states().enumerate() {
        // From no time at all to the longest gap between two readings.
        let dt_ms = [0, 1, 1000, u32::MAX][n % 4];
        counters.update(&state, dt_ms);
        for frame in telemetry.frames(&state, &counters) {
            assert!(frame.data().len() <= 8);
        }
    }
}

#[test]
fn garbage_never_panics() {
    let saved = Settings::default().to_bytes();
    let ping = [0x00, 0x00, 0x11, 0x0A, 0x2A];
    let telemetry = Telemetry::default();
    let mut seen = SeenNodes::default();
    checked_bytes::garbage::feed(&[&saved, &ping], |input| {
        let settings = Settings::from_bytes(input);
        assert!(settings.is_none_or(|s| s.is_valid()));
        // The first four bytes as the frame's ID, the rest as its data.
        let (id, data) = input.split_first_chunk().unwrap_or((&[0; 4], input));
        let frame = Frame::new(u32::from_be_bytes(*id), data);
        assert!(frame.data().len() <= 8);
        let _ = telemetry.reply(&frame);
        seen.record(&frame);
        let _ = seen.contains(frame.node());
        let _ = seen.free_id(frame.node());
    });
}
