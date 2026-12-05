//! The one `SplitMix64` step behind every seeded draw of the tests.

const SPLITMIX_GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;
const SPLITMIX_FIRST_MULTIPLIER: u64 = 0xBF58_476D_1CE4_E5B9;
const SPLITMIX_SECOND_MULTIPLIER: u64 = 0x94D0_49BB_1331_11EB;
const SPLITMIX_FIRST_SHIFT: u32 = 30;
const SPLITMIX_SECOND_SHIFT: u32 = 27;
const SPLITMIX_THIRD_SHIFT: u32 = 31;

/// Advances the state one step and draws the number it gives, below the bound, refusing a bound of zero.
pub fn below(state: &mut u64, bound: u64) -> u64 {
    assert!(bound > 0, "a draw needs a bound above zero");
    *state = state.wrapping_add(SPLITMIX_GAMMA);
    let mut mixed = *state;
    mixed = (mixed ^ (mixed >> SPLITMIX_FIRST_SHIFT)).wrapping_mul(SPLITMIX_FIRST_MULTIPLIER);
    mixed = (mixed ^ (mixed >> SPLITMIX_SECOND_SHIFT)).wrapping_mul(SPLITMIX_SECOND_MULTIPLIER);
    (mixed ^ (mixed >> SPLITMIX_THIRD_SHIFT))
        .checked_rem(bound)
        .unwrap_or_default()
}
