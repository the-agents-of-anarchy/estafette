#[path = "../../../core/src/seeded_splitmix.rs"]
mod seeded_splitmix;

/// Draws the next number below the bound from a generator state seeded by the test's loop index, refusing a bound of zero.
pub fn next_below(state: &mut u64, bound: usize) -> usize {
    let bound_wide = u64::try_from(bound);
    assert!(bound_wide.is_ok(), "a usize bound fits in a u64");
    let drawn = seeded_splitmix::below(state, bound_wide.unwrap_or_default());
    let drawn_narrow = usize::try_from(drawn);
    assert!(
        drawn_narrow.is_ok(),
        "a draw below a usize bound fits in a usize"
    );
    drawn_narrow.unwrap_or_default()
}
