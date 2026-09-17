//! Integration entry point for the shared scenario fixtures (CP0). Domain
//! checkpoints add real assertions here as they make each scenario
//! expressible; for now this only proves the fixtures build.

mod common;

#[test]
fn fixtures_construct() {
    let _ = common::scenario_a_ordered_csv_shards();
    let _ = common::scenario_c_missing_target();
    let _ = common::scenario_d_equal_totals_invalid_alignment();
    let _ = common::scenario_e_equal_shapes();
    let _ = common::scenario_h_normalized_duplicate();
}
