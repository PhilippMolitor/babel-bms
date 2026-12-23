//! The reports are built from whatever the BMS said, and the settings come
//! from flash: neither may panic, whatever the numbers.

use hid_power::{OnBattery, Reporter, Settings};

#[test]
fn any_state_makes_its_reports() {
    let mut reporter = Reporter::new();
    for state in bms_core::garbage::states() {
        for on_battery in [OnBattery::Always, OnBattery::Never, OnBattery::WhenLow] {
            let settings = Settings {
                on_battery,
                ..Settings::default()
            };
            let mut buf = [0u8; 16];
            for id in 0..=4 {
                let _ = reporter.encode(id, Some(&state), &settings, &mut buf);
            }
        }
    }
}

#[test]
fn garbage_settings_never_panic() {
    let saved = Settings::default().to_bytes();
    let mut reporter = Reporter::new();
    checked_bytes::garbage::feed(&[&saved], |input| {
        let settings = Settings::from_bytes(input);
        assert!(settings.is_none_or(|s| s.is_valid()));
        let _ = OnBattery::parse(&String::from_utf8_lossy(input));
        // A report into a buffer of any size, for any report ID.
        let mut buf = input.to_vec();
        for id in 0..=255 {
            let _ = reporter.encode(id, None, &settings.unwrap_or_default(), &mut buf);
        }
    });
}
