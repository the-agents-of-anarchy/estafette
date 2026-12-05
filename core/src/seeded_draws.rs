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
    const FIRST_BYTE_OF_SEED_ZERO: u8 = 175;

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
        let bounds = [1, 2, 3, 255, 256, 1 << 32, u64::MAX - 1].map(bound_of);
        for case in 0..SEEDED_CASES {
            let mut bounded = Draws::seeded(case);
            let mut widest = Draws::seeded(case);
            for bound in bounds {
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
        let bounds = [1, 2, 3, 255, 256, 1 << 32].map(|bound| NonZeroUsize::new(bound).unwrap());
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
