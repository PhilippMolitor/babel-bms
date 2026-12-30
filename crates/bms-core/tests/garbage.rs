//! What a state works out from its numbers must hold for any numbers.

#[test]
fn derived_values_survive_any_state() {
    for s in bms_core::garbage::states() {
        let _ = (s.is_charging(), s.is_discharging(), s.power_mw());
        let _ = (s.time_to_empty_s(), s.time_to_full_s(), s.soh());
        let _ = (s.min_temperature(), s.max_temperature());
        let _ = (s.min_cell_mv(), s.max_cell_mv(), s.cell_delta_mv());
    }
}

#[test]
fn averages_survive_any_readings() {
    let mut t = bms_core::Tracker::new();
    for (i, mut s) in bms_core::garbage::states().enumerate() {
        // Several readings in a step, then none for a while.
        let now = (i as u64 / 7) * 1_900 + i as u64;
        let before = t.total();
        t.push(now, &s);
        t.apply(&mut s);
        let _ = (s.time_to_empty_s(), s.time_to_full_s());
        let _ = t.total().average_since(&before);
    }
    t.push(u64::MAX, &Default::default());
}
