use std::path::{Path, PathBuf};

use estafette_private_entry::process_user_id;

/// The runtime directory of this user's programs beneath the base, which holds their sockets and their locks (spec 3.3).
pub fn runtime_directory_beneath(base: &Path) -> PathBuf {
    base.join(format!("estafette-{}", process_user_id().unwrap()))
}
