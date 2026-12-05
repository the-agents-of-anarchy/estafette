use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const RUNTIME_BASE_DIRECTORY: &str = "runtime";
const RUNTIME_DIRECTORY_PREFIX: &str = "estafette-";

/// The runtime directory of the binary under a scratch root the current user owns (spec 3.3).
pub fn runtime_directory_of(root: &Path) -> io::Result<PathBuf> {
    let user_id = std::fs::metadata(root)?.uid();
    Ok(root
        .join(RUNTIME_BASE_DIRECTORY)
        .join(format!("{RUNTIME_DIRECTORY_PREFIX}{user_id}")))
}
