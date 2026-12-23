//! Frames come from whatever is on the CAN bus and the telemetry from whatever the BMS said: none of it may panic.

use can_bus::Frame;
use vesc_can::{Counters, Telemetry};

#[test]
fn any_state_makes_its_frames() {
    let telemetry = Telemetry { node_id: 10 };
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
    let ping = [0x00, 0x00, 0x11, 0x0A, 0x2A];
    let telemetry = Telemetry { node_id: 10 };
    checked_bytes::garbage::feed(&[&ping], |input| {
        // The first four bytes as the frame's ID, the rest as its data.
        let (id, data) = input.split_first_chunk().unwrap_or((&[0; 4], input));
        for frame in [
            Frame::extended(u32::from_be_bytes(*id), data),
            Frame::standard(u16::from_be_bytes([id[0], id[1]]), data),
        ] {
            let _ = telemetry.reply(&frame);
            let _ = vesc_can::controller(&frame);
        }
    });
}
