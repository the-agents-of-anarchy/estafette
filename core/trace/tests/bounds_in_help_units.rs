use estafette_trace::BoundsInHelpUnits;

#[test]
fn observability_decision_13_the_help_states_the_spec_bounds_in_mebibytes_gibibytes_and_minutes() {
    assert_eq!(
        BoundsInHelpUnits::SPEC,
        BoundsInHelpUnits {
            rollover_mib: 64,
            run_file_mib: 128,
            directory_gib: 1,
            freshness_minutes: 10,
        }
    );
}
