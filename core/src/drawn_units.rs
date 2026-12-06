//! The units a property test draws beside named inputs, over every byte or every character.

use crate::seeded_draws::Draws;
use std::num::{NonZeroU32, NonZeroU64, NonZeroUsize};

const LONGEST_DRAWN_UNITS: NonZeroU64 = NonZeroU64::new(24).unwrap();
const SIDES_TO_PAD: NonZeroU64 = NonZeroU64::new(2).unwrap();
const ASCII_WHITESPACE: &[u8] = b" \t\n\x0c\r";
const ASCII_WHITESPACE_UNITS: NonZeroUsize = NonZeroUsize::new(ASCII_WHITESPACE.len()).unwrap();
const FIRST_SURROGATE: u32 = 0xD800;
const SURROGATES: u32 = 0x800;
const SCALAR_VALUES: NonZeroU32 = NonZeroU32::new(0x11_0000 - SURROGATES).unwrap();
pub const CATCH_ALL_CASES: u64 = 2000;

/// One unit of an input a property test draws: a byte or a character.
pub trait DrawnUnit: Copy {
    /// Any unit, drawn from the sequence.
    fn drawn(draws: &mut Draws) -> Self;
    /// An ASCII whitespace unit, drawn from the sequence.
    fn drawn_whitespace(draws: &mut Draws) -> Self;
    /// The unit with an ASCII letter's case swapped, any other unit unchanged.
    fn case_swapped(self) -> Self;
}

impl DrawnUnit for u8 {
    fn drawn(draws: &mut Draws) -> Self {
        draws.byte()
    }

    fn drawn_whitespace(draws: &mut Draws) -> Self {
        ASCII_WHITESPACE[draws.usize_below(ASCII_WHITESPACE_UNITS)]
    }

    fn case_swapped(self) -> Self {
        if self.is_ascii_lowercase() {
            self.to_ascii_uppercase()
        } else {
            self.to_ascii_lowercase()
        }
    }
}

impl DrawnUnit for char {
    fn drawn(draws: &mut Draws) -> Self {
        let below_the_gap = u32::try_from(draws.below(NonZeroU64::from(SCALAR_VALUES))).unwrap();
        let scalar = if below_the_gap < FIRST_SURROGATE {
            below_the_gap
        } else {
            below_the_gap.saturating_add(SURROGATES)
        };
        Self::from_u32(scalar).unwrap()
    }

    fn drawn_whitespace(draws: &mut Draws) -> Self {
        Self::from(u8::drawn_whitespace(draws))
    }

    fn case_swapped(self) -> Self {
        u8::try_from(self).map_or(self, |byte| Self::from(byte.case_swapped()))
    }
}

/// One way to draw units beside the named units.
type WayBeside<Unit> = fn(Vec<Unit>, &mut Draws) -> Vec<Unit>;

/// Every way to draw beside the named units, so the count of ways is the count of arms.
fn ways_beside<Unit: DrawnUnit>() -> [WayBeside<Unit>; 7] {
    [
        lengthened_by_a_unit,
        shortened_by_a_unit,
        with_one_unit_changed,
        with_case_swapped,
        padded_with_whitespace,
        with_a_unit_before,
        any_units,
    ]
}

/// The named units with a drawn unit after them.
fn lengthened_by_a_unit<Unit: DrawnUnit>(mut named: Vec<Unit>, draws: &mut Draws) -> Vec<Unit> {
    named.push(Unit::drawn(draws));
    named
}

/// The named units without their last.
fn shortened_by_a_unit<Unit: DrawnUnit>(mut named: Vec<Unit>, _draws: &mut Draws) -> Vec<Unit> {
    named.truncate(named.len().saturating_sub(1));
    named
}

/// Units of at least one, so one of them can always be changed.
struct NonEmptyUnits<Unit> {
    first: Unit,
    rest: Vec<Unit>,
}

impl<Unit: DrawnUnit> NonEmptyUnits<Unit> {
    /// The units, or nothing where there is no unit.
    fn of(units: Vec<Unit>) -> Option<Self> {
        let mut units = units.into_iter();
        units.next().map(|first| Self {
            first,
            rest: units.collect(),
        })
    }

    /// The units with one of them replaced by a drawn unit.
    fn with_one_unit_changed(self, draws: &mut Draws) -> Vec<Unit> {
        let position = draws.usize_through(self.rest.len());
        let changed = Unit::drawn(draws);
        let mut units = self.rest;
        units.insert(0, self.first);
        units[position] = changed;
        units
    }
}

/// The named units with one of them replaced by a drawn unit, or a drawn unit alone where none is named.
fn with_one_unit_changed<Unit: DrawnUnit>(named: Vec<Unit>, draws: &mut Draws) -> Vec<Unit> {
    match NonEmptyUnits::of(named) {
        Some(units) => units.with_one_unit_changed(draws),
        None => lengthened_by_a_unit(Vec::new(), draws),
    }
}

/// The named units with every ASCII letter's case swapped.
fn with_case_swapped<Unit: DrawnUnit>(named: Vec<Unit>, _draws: &mut Draws) -> Vec<Unit> {
    named.into_iter().map(Unit::case_swapped).collect()
}

/// The named units with a drawn whitespace unit before or after them.
fn padded_with_whitespace<Unit: DrawnUnit>(mut named: Vec<Unit>, draws: &mut Draws) -> Vec<Unit> {
    let whitespace = Unit::drawn_whitespace(draws);
    if draws.below(SIDES_TO_PAD) == 0 {
        named.insert(0, whitespace);
    } else {
        named.push(whitespace);
    }
    named
}

/// The named units with a drawn unit before them.
fn with_a_unit_before<Unit: DrawnUnit>(mut named: Vec<Unit>, draws: &mut Draws) -> Vec<Unit> {
    named.insert(0, Unit::drawn(draws));
    named
}

/// Any drawn units, the named ones aside.
fn any_units<Unit: DrawnUnit>(_named: Vec<Unit>, draws: &mut Draws) -> Vec<Unit> {
    (0..draws.below(LONGEST_DRAWN_UNITS))
        .map(|_| Unit::drawn(draws))
        .collect()
}

/// The units drawn beside the named units by one of the ways beside, drawn alike often.
fn drawn_beside<Unit: DrawnUnit>(named: Vec<Unit>, draws: &mut Draws) -> Vec<Unit> {
    let ways = ways_beside::<Unit>();
    draws.pick(&ways)(named, draws)
}

/// Bytes drawn beside one of the named byte strings, over all 256 byte values.
pub fn bytes_beside<const COUNT: usize>(named: &[&[u8]; COUNT], draws: &mut Draws) -> Vec<u8> {
    let picked = draws.pick(named).to_vec();
    drawn_beside(picked, draws)
}

/// Text drawn beside one of the named strings, over every character.
pub fn text_beside<const COUNT: usize>(named: &[&str; COUNT], draws: &mut Draws) -> String {
    let picked = draws.pick(named).chars().collect();
    drawn_beside(picked, draws).into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const NAMED_UNITS: &[u8] = b"abcdef";
    const NAMED_POSITIONS: NonZeroUsize = NonZeroUsize::new(NAMED_UNITS.len()).unwrap();
    const NO_UNITS: &[u8] = b"";
    const DISTINCT_COUNTS_OF_ANY_UNITS: usize = 24;
    const TWO_SIDES: NonZeroU64 = NonZeroU64::new(2).unwrap();
    const FIRST_CHARACTER_OF_SEED_ZERO: char = '\u{c4daf}';

    fn the_one_position_changed(units: &[u8]) -> Option<usize> {
        let changed: Vec<usize> = NAMED_UNITS
            .iter()
            .zip(units)
            .enumerate()
            .filter(|(_, (named, drawn))| named != drawn)
            .map(|(position, _)| position)
            .collect();
        match (units.len() == NAMED_UNITS.len(), changed.as_slice()) {
            (true, [position]) => Some(*position),
            (true | false, _) => None,
        }
    }

    #[test]
    fn a_unit_changed_beside_a_named_input_lands_on_each_of_its_units() {
        let landed_on: BTreeSet<usize> = (0..CATCH_ALL_CASES)
            .filter_map(|case| {
                the_one_position_changed(&bytes_beside(&[NAMED_UNITS], &mut Draws::seeded(case)))
            })
            .collect();

        assert_eq!(landed_on, (0..NAMED_UNITS.len()).collect());
    }

    #[test]
    fn an_empty_named_input_is_drawn_beside_like_any_other() {
        for case in 0..CATCH_ALL_CASES {
            let beside = bytes_beside(&[NO_UNITS], &mut Draws::seeded(case));

            assert!(beside.len() < usize::try_from(LONGEST_DRAWN_UNITS.get()).unwrap());
        }
    }

    #[test]
    fn a_unit_changed_beside_a_named_input_draws_its_position_before_its_unit() {
        for case in 0..CATCH_ALL_CASES {
            let mut expected_draws = Draws::seeded(case);
            let position = expected_draws.usize_below(NAMED_POSITIONS);
            let unit = u8::drawn(&mut expected_draws);
            let mut expected = NAMED_UNITS.to_vec();
            expected[position] = unit;

            let changed = with_one_unit_changed(NAMED_UNITS.to_vec(), &mut Draws::seeded(case));

            assert_eq!(changed, expected, "case {case}");
        }
    }

    #[test]
    fn a_unit_changed_beside_no_named_unit_is_one_drawn_unit() {
        for case in 0..CATCH_ALL_CASES {
            let drawn = u8::drawn(&mut Draws::seeded(case));

            let changed = with_one_unit_changed::<u8>(Vec::new(), &mut Draws::seeded(case));

            assert_eq!(changed, [drawn], "case {case}");
        }
    }

    #[test]
    fn any_units_come_in_every_count_below_the_longest_and_in_no_other() {
        let counts: BTreeSet<usize> = (0..CATCH_ALL_CASES)
            .map(|case| any_units::<u8>(Vec::new(), &mut Draws::seeded(case)).len())
            .collect();

        assert_eq!(counts, (0..DISTINCT_COUNTS_OF_ANY_UNITS).collect());
    }

    #[test]
    fn whitespace_pads_before_the_named_units_where_a_draw_below_two_is_zero() {
        for case in 0..CATCH_ALL_CASES {
            let mut expected_draws = Draws::seeded(case);
            u8::drawn_whitespace(&mut expected_draws);
            let pads_before = expected_draws.below(TWO_SIDES) == 0;

            let padded = padded_with_whitespace(NAMED_UNITS.to_vec(), &mut Draws::seeded(case));

            assert_eq!(
                ASCII_WHITESPACE.contains(&padded[0]),
                pads_before,
                "case {case}"
            );
            assert_eq!(
                ASCII_WHITESPACE.contains(&padded[NAMED_UNITS.len()]),
                !pads_before,
                "case {case}"
            );
        }
    }

    #[test]
    fn a_character_drawn_from_seed_zero_skips_the_surrogate_gap() {
        assert_eq!(
            char::drawn(&mut Draws::seeded(0)),
            FIRST_CHARACTER_OF_SEED_ZERO
        );
    }
}
