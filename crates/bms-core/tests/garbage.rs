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
