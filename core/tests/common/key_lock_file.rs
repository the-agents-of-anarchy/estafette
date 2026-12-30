use std::path::PathBuf;

use estafette_private_entry::process_user_id;

/// The file whose lock the one session of the public key holds on its machine, from the base of the runtime directory (spec/a-key-is-handed-in.md point 1a).
pub fn key_lock_file(public_key: &str) -> PathBuf {
    PathBuf::from(format!(
        "estafette-{}/{public_key}.lock",
        process_user_id().unwrap()
    ))
}
