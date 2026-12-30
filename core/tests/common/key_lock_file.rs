use std::path::{Path, PathBuf};

use crate::runtime_directory::runtime_directory_beneath;

/// The file whose lock the one session of the public key holds on its machine, from the base of the runtime directory (spec/a-key-is-handed-in.md point 1a).
pub fn key_lock_file(public_key: &str) -> PathBuf {
    runtime_directory_beneath(Path::new("")).join(format!("{public_key}.lock"))
}
