/// The characters outside Unicode's class of control characters that break a line or turn its direction, as inclusive ranges.
const BREAK_OR_TURN_A_LINE: [(char, char); 5] = [
    ('\u{61c}', '\u{61c}'),
    ('\u{200e}', '\u{200f}'),
    ('\u{2028}', '\u{2029}'),
    ('\u{202a}', '\u{202e}'),
    ('\u{2066}', '\u{2069}'),
];

/// Whether the character, no control character, breaks the line it stands in or turns its direction, so that a reader sees another text than was written.
#[must_use]
pub fn breaks_or_turns_a_line(character: char) -> bool {
    BREAK_OR_TURN_A_LINE
        .iter()
        .any(|(first, last)| (*first..=*last).contains(&character))
}
