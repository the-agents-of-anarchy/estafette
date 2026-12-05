//! The text forms a network secret's bytes leak as, which the tests of each rendering of a secret refuse.

use data_encoding::HEXLOWER;

/// The number of seeded secrets each test of a rendering draws.
pub const SECRET_DEBUG_CASES: u64 = 40;

/// The secret's bytes as lowercase hexadecimal, as uppercase hexadecimal and as a list of byte values.
pub fn text_forms_of(secret_bytes: &[u8]) -> [String; 3] {
    let secret_hex = HEXLOWER.encode(secret_bytes);
    [
        secret_hex.to_uppercase(),
        format!("{secret_bytes:?}"),
        secret_hex,
    ]
}
