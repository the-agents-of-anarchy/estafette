use std::io::{self, Write};

use crate::crypto::KEY_LEN;
use crate::keys::generate_secret_key;
use crate::session_keys::HandedKey;

/// What the help says of the make-key command.
pub const ABOUT: &str = "Print a new key for ESTAFETTE_KEY; whoever has it is that member";

/// The long help of the make-key command.
#[must_use]
pub fn long_about() -> String {
    format!(
        "{ABOUT}.\nThe key is one line on standard output, {}; no file is read or written.",
        HandedKey::text_in_words()
    )
}

/// Prints a new key, made of the seed that is filled in, as one line to `result`.
///
/// # Errors
///
/// Fails when the result cannot be written.
pub fn print_new_key(
    fill_seed: impl FnOnce(&mut [u8; KEY_LEN]),
    result: &mut impl Write,
) -> io::Result<()> {
    let line = format!("{}\n", HandedKey::of(generate_secret_key(fill_seed)).text());
    result.write_all(line.as_bytes())
}
