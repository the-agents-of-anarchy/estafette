const LCG_MULTIPLIER: u64 = 6_364_136_223_846_793_005;
const LCG_INCREMENT: u64 = 1_442_695_040_888_963_407;
const RANDOM_HIGH_BITS_SHIFT: u32 = 33;

/// Draws the next number below the bound from a generator state seeded by the test's loop index, refusing a bound of zero.
pub fn next_below(state: &mut u64, bound: usize) -> usize {
    assert!(bound > 0, "a draw needs a bound above zero");
    *state = state
        .wrapping_mul(LCG_MULTIPLIER)
        .wrapping_add(LCG_INCREMENT);
    let high_bits = usize::try_from(*state >> RANDOM_HIGH_BITS_SHIFT);
    assert!(high_bits.is_ok(), "the high bits of a draw fit in a usize");
    high_bits
        .unwrap_or_default()
        .checked_rem(bound)
        .unwrap_or_default()
}
