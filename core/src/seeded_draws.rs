//! A seeded draw of numbers for property tests: the same seed gives the same sequence on every run.

#[path = "seeded_splitmix.rs"]
mod seeded_splitmix;

use std::num::{NonZeroU64, NonZeroUsize};

const BYTE_VALUES: NonZeroU64 = NonZeroU64::new(256).unwrap();

/// A `SplitMix64` sequence, seeded by a test's case index.
pub struct Draws(u64);

impl Draws {
    /// The sequence that starts from `seed`.
    pub const fn seeded(seed: u64) -> Self {
        Self(seed)
    }

    /// The next number of the sequence, below `bound`.
    pub fn below(&mut self, bound: NonZeroU64) -> u64 {
        seeded_splitmix::below(&mut self.0, bound)
    }

    /// The next number of the sequence as a `usize`, below `bound`.
    pub fn usize_below(&mut self, bound: NonZeroUsize) -> usize {
        usize::try_from(self.below(NonZeroU64::try_from(bound).unwrap())).unwrap()
    }

    /// The next number of the sequence as a `usize`, from 0 through `last`.
    pub fn usize_through(&mut self, last: usize) -> usize {
        self.usize_below(NonZeroUsize::MIN.saturating_add(last))
    }

    /// One of the choices, drawn from the sequence; a call with no choice does not compile.
    pub fn pick<Choice: Copy, const COUNT: usize>(&mut self, choices: &[Choice; COUNT]) -> Choice {
        choices[self.usize_below(const { NonZeroUsize::new(COUNT).unwrap() })]
    }

    /// The next byte of the sequence, over all 256 byte values.
    pub fn byte(&mut self) -> u8 {
        u8::try_from(self.below(BYTE_VALUES)).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::Draws;
    use std::num::{NonZeroU64, NonZeroUsize};

    const SEEDED_CASES: u64 = 2000;
    const PUBLISHED_SEQUENCE_OF_SEED_ZERO: [u64; 4] = [
        0xE220_A839_7B1D_CDAF,
        0x6E78_9E6A_A1B9_65F4,
        0x06C4_5D18_8009_454F,
        0xF88B_B8A8_724C_81EC,
    ];
    const FIRST_BYTE_OF_SEED_ZERO: u8 = PUBLISHED_SEQUENCE_OF_SEED_ZERO[0].to_le_bytes()[0];
    const BOUNDS_FROM_ONE_TO_PAST_32_BITS: [u64; 6] = [1, 2, 3, 255, 256, 1 << 32];
    const BOUND_NEAR_THE_WIDEST: u64 = u64::MAX - 1;
    const LASTS_FROM_ZERO_TO_PAST_A_BYTE: [usize; 5] = [0, 1, 5, 255, 1000];

    fn bound_of(value: u64) -> NonZeroU64 {
        NonZeroU64::new(value).unwrap()
    }

    #[test]
    fn a_draw_below_the_widest_bound_is_the_published_splitmix64_sequence() {
        let mut draws = Draws::seeded(0);

        let sequence = PUBLISHED_SEQUENCE_OF_SEED_ZERO.map(|_| draws.below(NonZeroU64::MAX));

        assert_eq!(sequence, PUBLISHED_SEQUENCE_OF_SEED_ZERO);
    }

    #[test]
    fn a_draw_below_any_bound_is_the_widest_draw_taken_modulo_that_bound() {
        let bounds: Vec<NonZeroU64> = BOUNDS_FROM_ONE_TO_PAST_32_BITS
            .into_iter()
            .chain([BOUND_NEAR_THE_WIDEST])
            .map(bound_of)
            .collect();
        for case in 0..SEEDED_CASES {
            let mut bounded = Draws::seeded(case);
            let mut widest = Draws::seeded(case);
            for &bound in &bounds {
                let published = widest.below(NonZeroU64::MAX);
                assert_eq!(
                    bounded.below(bound),
                    published % bound.get(),
                    "case {case} bound {bound}"
                );
            }
        }
    }

    #[test]
    fn a_usize_draw_below_a_bound_is_the_draw_below_that_bound() {
        let bounds = BOUNDS_FROM_ONE_TO_PAST_32_BITS
            .map(bound_of)
            .map(|bound| NonZeroUsize::try_from(bound).unwrap());
        for case in 0..SEEDED_CASES {
            let mut usize_draws = Draws::seeded(case);
            let mut u64_draws = Draws::seeded(case);
            for bound in bounds {
                assert_eq!(
                    u64::try_from(usize_draws.usize_below(bound)).unwrap(),
                    u64_draws.below(bound_of(u64::try_from(bound.get()).unwrap())),
                    "case {case} bound {bound}"
                );
            }
        }
    }

    #[test]
    fn a_usize_draw_through_a_last_number_is_the_draw_below_the_number_after_it() {
        for case in 0..SEEDED_CASES {
            let mut through = Draws::seeded(case);
            let mut below = Draws::seeded(case);
            for last in LASTS_FROM_ZERO_TO_PAST_A_BYTE {
                assert_eq!(
                    through.usize_through(last),
                    below.usize_below(NonZeroUsize::new(last.checked_add(1).unwrap()).unwrap()),
                    "case {case} last {last}"
                );
            }
        }
    }

    #[test]
    fn a_pick_is_the_choice_at_the_usize_draw_below_the_count_of_choices() {
        const CHOICES: [char; 5] = ['a', 'Z', 'é', '語', '🦀'];
        const COUNT: NonZeroUsize = NonZeroUsize::new(CHOICES.len()).unwrap();
        for case in 0..SEEDED_CASES {
            let mut picking = Draws::seeded(case);
            let mut indexing = Draws::seeded(case);
            for _ in 0..CHOICES.len() {
                assert_eq!(
                    picking.pick(&CHOICES),
                    CHOICES[indexing.usize_below(COUNT)],
                    "case {case}"
                );
            }
        }
    }

    #[test]
    fn a_byte_is_the_draw_below_256_of_the_published_sequence() {
        assert_eq!(Draws::seeded(0).byte(), FIRST_BYTE_OF_SEED_ZERO);
    }
}
