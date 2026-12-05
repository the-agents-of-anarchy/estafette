//! A seeded draw of numbers for property tests: the same seed gives the same sequence on every run.

#[path = "seeded_splitmix.rs"]
mod seeded_splitmix;

const BYTE_VALUES: u64 = 256;

/// A `SplitMix64` sequence, seeded by a test's case index.
pub struct Draws(u64);

impl Draws {
    /// The sequence that starts from `seed`.
    pub const fn seeded(seed: u64) -> Self {
        Self(seed)
    }

    /// The next number of the sequence, below `bound`.
    pub fn below(&mut self, bound: u64) -> u64 {
        seeded_splitmix::below(&mut self.0, bound)
    }

    /// The next byte of the sequence, over all 256 byte values.
    pub fn byte(&mut self) -> u8 {
        u8::try_from(self.below(BYTE_VALUES)).unwrap()
    }
}
