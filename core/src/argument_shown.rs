//! What a refusal shows of an argument that may hold a secret put there by a slip.

/// What a refusal shows in place of an argument which may hold a secret.
pub const ARGUMENT_NOT_SHOWN: &str = "<an argument which may hold a secret, not shown>";
/// How many hexadecimal digits in a row make an argument one that may hold a part of a secret, as a line cut or wrapped on its way leaves one.
const SECRET_PART_HEXADECIMAL_DIGITS: usize = 12;

/// Whether the text holds enough hexadecimal digits in a row to be a part of a key or a network secret.
#[must_use]
pub fn may_hold_a_secret(text: &str) -> bool {
    text.split(|character: char| !character.is_ascii_hexdigit())
        .any(|digits| digits.len() >= SECRET_PART_HEXADECIMAL_DIGITS)
}

/// What a refusal shows of the argument: its text, or that it is not shown where it may hold a secret.
#[must_use]
pub fn shown_in_a_refusal(argument: &str) -> &str {
    if may_hold_a_secret(argument) {
        ARGUMENT_NOT_SHOWN
    } else {
        argument
    }
}
