#[path = "../../src/secret_leak_forms.rs"]
mod secret_leak_forms;

use estafette::keys::HEX_CHARS_PER_KEY;
pub use secret_leak_forms::{SECRET_DEBUG_CASES, text_forms_of};

/// The characters in a row that nothing may hold of a secret's text, for each time the text is as long as the secret's digits, since a list of the digits' own bytes says as much in three times the length.
const LEAKED_PART_LENGTH: usize = 12;

/// The text without its white space, so that a list of byte values reads the same as debug text, over many lines and as JSON.
fn without_spaces(text: &str) -> String {
    text.split_whitespace().collect()
}

/// Whether the text holds a part of the secret in any of its text forms, however they are spaced.
pub fn holds_a_part_of_the_secret(secret: &[u8; 32], text: &str) -> bool {
    let text = without_spaces(text);
    text_forms_of(secret).iter().any(|form| {
        let form = without_spaces(form);
        let times_the_digits = form.len() / HEX_CHARS_PER_KEY;
        form.as_bytes()
            .windows(times_the_digits.saturating_mul(LEAKED_PART_LENGTH))
            .any(|part| text.contains(std::str::from_utf8(part).unwrap()))
    })
}

/// Requires that none of the texts holds a part of the secret in any of its text forms.
pub fn assert_no_text_holds_the_secret(secret: &[u8; 32], texts: &[String], context: &str) {
    for text in texts {
        assert!(
            !holds_a_part_of_the_secret(secret, text),
            "{context}: a part of the secret was told"
        );
    }
}
