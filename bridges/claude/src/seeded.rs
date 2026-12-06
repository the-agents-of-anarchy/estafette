#[path = "../../../core/src/seeded_splitmix.rs"]
mod seeded_splitmix;

use std::num::NonZeroU64;

/// Draws the next number below the bound from a generator state seeded by the test's loop index, refusing a bound of zero.
pub fn next_below(state: &mut u64, bound: usize) -> usize {
    let bound_above_zero = u64::try_from(bound).ok().and_then(NonZeroU64::new);
    assert!(
        bound_above_zero.is_some(),
        "a draw needs a bound above zero that fits in a u64"
    );
    let drawn = seeded_splitmix::below(state, bound_above_zero.unwrap_or(NonZeroU64::MIN));
    usize::try_from(drawn).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::next_below;

    #[test]
    #[should_panic(expected = "a draw needs a bound above zero")]
    fn a_draw_with_a_bound_of_zero_is_refused() {
        next_below(&mut 0, 0);
    }
}
