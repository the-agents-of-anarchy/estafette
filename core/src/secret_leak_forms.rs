//! The text forms a network secret's bytes leak as, which the tests of each rendering of a secret refuse.

use data_encoding::HEXLOWER;

/// The number of seeded secrets each test of a rendering draws.
pub const SECRET_DEBUG_CASES: u64 = 40;

/// The secret's bytes as uppercase hexadecimal, as a list of byte values and as lowercase hexadecimal, then each hexadecimal text as the list of its own bytes, lowercase first.
pub fn text_forms_of(secret_bytes: &[u8]) -> [String; 5] {
    let lowercase = HEXLOWER.encode(secret_bytes);
    let uppercase = lowercase.to_uppercase();
    let lowercase_as_bytes = format!("{:?}", lowercase.as_bytes());
    let uppercase_as_bytes = format!("{:?}", uppercase.as_bytes());
    [
        uppercase,
        format!("{secret_bytes:?}"),
        lowercase,
        lowercase_as_bytes,
        uppercase_as_bytes,
    ]
}
