#[path = "../../../core/src/seeded_splitmix.rs"]
mod seeded_splitmix;

use std::num::NonZeroU64;

/// Draws the next number below the bound from a generator state seeded by the test's loop index, refusing a bound of zero.
pub fn next_below(state: &mut u64, bound: usize) -> usize {
    let bound_wide = u64::try_from(bound);
    assert!(bound_wide.is_ok(), "a usize bound fits in a u64");
    let bound_above_zero = NonZeroU64::new(bound_wide.unwrap_or_default());
    assert!(
        bound_above_zero.is_some(),
        "a draw needs a bound above zero"
    );
    let drawn = seeded_splitmix::below(state, bound_above_zero.unwrap_or(NonZeroU64::MIN));
    let drawn_narrow = usize::try_from(drawn);
    assert!(
        drawn_narrow.is_ok(),
        "a draw below a usize bound fits in a usize"
    );
    drawn_narrow.unwrap_or_default()
}
