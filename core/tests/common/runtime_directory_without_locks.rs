use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use estafette_private_entry::process_user_id;

/// The mode of a runtime directory that a session takes.
const RUNTIME_DIRECTORY_MODE: u32 = 0o700;

/// Makes the runtime directory beneath the base take sockets and no lock at a start, and gives the file whose lock a start tries.
pub fn runtime_directory_without_locks_in(base: &Path) -> PathBuf {
    let directory = base.join(format!("estafette-{}", process_user_id().unwrap()));
    let trial = directory.join("trial.lock");
    fs::create_dir_all(&trial).unwrap();
    fs::set_permissions(directory, Permissions::from_mode(RUNTIME_DIRECTORY_MODE)).unwrap();
    trial
}

/// What is told where a directory stands in the place of the lock's file.
pub fn told_of_no_lock_at(lock_file: &Path) -> String {
    format!(
        "cannot lock {}: Is a directory (os error 21); give the runtime directory another place through XDG_RUNTIME_DIR",
        lock_file.display()
    )
}
