//! The screen shows whatever the BMS said, with a layout and panel settings
//! read from flash: none of it may panic, whatever the bytes and numbers.

use bms_core::BatteryState;
use bms_display::panel::{Panel, PanelSettings};
use bms_display::{
    Align, Band, Engine, Ink, Kind, Layout, Metric, Mono, Rect, Rgb, defaults, parse_background,
    valid_text,
};
use onboard_web::crc32::Crc32;

const W: u16 = 128;
const H: u16 = 64;

fn draw(engine: &Engine, color: bool) {
    if color {
        let mut buf = [0u8; W as usize * H as usize * 2];
        let all = Rect::new(0, 0, i32::from(W), i32::from(H));
        if let Some(mut band) = Band::new(all, &mut buf) {
            engine.draw(&mut band);
        }
    } else {
        engine.draw(&mut Mono::new(W, H, 0));
    }
}

#[test]
fn any_state_draws() {
    for color in [true, false] {
        let mut engine = Engine::new(W, H, color, defaults::layout(W, H, color, false));
        for (n, state) in bms_core::garbage::states().enumerate() {
            for metric in Metric::ALL {
                let _ = metric.read(&state);
            }
            // Drawing is the slow part: every eighth state.
            if n % 8 == 0 {
                engine.tick(n as u64 * 1000, Some(&state));
                draw(&engine, color);
            }
        }
    }
}

/// `record` with a checksum that holds, whatever its other bytes say.
fn sealed(record: &[u8]) -> Vec<u8> {
    let mut b = record.to_vec();
    if let Some((body, crc)) = b.split_last_chunk_mut() {
        *crc = Crc32::of(body).to_le_bytes();
    }
    b
}

#[test]
fn garbage_never_panics() {
    let layout = defaults::layout(W, H, true, false).to_bytes((W, H));
    let panel = PanelSettings::default().to_bytes();
    // The head and the first blocks of the layout: damage there is what
    // gets read, and the record is too long to checksum for every bit.
    let start = layout.get(..256).unwrap_or_default();
    let mut accepted = 0;
    checked_bytes::garbage::feed(&[start, &panel], |input| {
        let _ = Layout::from_bytes(input, (W, H));
        let _ = PanelSettings::from_bytes(input);
        // Then with a checksum that holds: as panel settings, and written
        // over the start of the layout.
        let settings = input.get(..PanelSettings::LEN).map(sealed);
        let settings = settings.and_then(|b| PanelSettings::from_bytes(&b));
        assert!(settings.is_none_or(|s| s.is_valid()));
        let mut record = layout;
        for (to, &from) in record.iter_mut().zip(input) {
            *to = from;
        }
        if let Some(layout) = Layout::from_bytes(&sealed(&record), (W, H)) {
            // A layout that was accepted has to draw. Drawing is the slow
            // part: one in twenty of them.
            accepted += 1;
            if accepted % 20 == 0 {
                let mut engine = Engine::new(W, H, true, layout);
                engine.tick(0, Some(&BatteryState::default()));
                draw(&engine, true);
            }
        }
        // As text typed into the setup app.
        let text = String::from_utf8_lossy(input);
        let _ = (
            Kind::parse(&text),
            Metric::parse(&text),
            Align::parse(&text),
        );
        let _ = (
            Rgb::parse(&text),
            Ink::parse(&text),
            parse_background(&text),
        );
        let _ = (valid_text(&text), Panel::find(&text));
    });
    assert!(
        accepted > 500,
        "only {accepted} layouts got past the checks"
    );
}
