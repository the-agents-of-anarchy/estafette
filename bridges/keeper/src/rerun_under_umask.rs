//! A test run again in a child process under another umask, in the directory that it is handed.

use std::path::{Path, PathBuf};
use std::process::Command;

const RERUN_DIRECTORY_VARIABLE: &str = "ESTAFETTE_TEST_RERUN_DIRECTORY";
const POSIX_SHELL: &str = "/bin/sh";
const RERUN_UNDER_UMASK_SCRIPT: &str = "umask \"$2\"; exec \"$0\" --exact \"$1\"";
const MODULE_PATH_SEPARATOR: &str = "::";
/// A umask that clears the owner's read bit, which a file created with an owner-only mode would lose.
pub const OWNER_READ_CLEARING_UMASK: u32 = 0o400;

/// The directory the parent run handed to this rerun of a test, none in the parent run itself.
pub fn directory_handed_by_parent() -> Option<PathBuf> {
    std::env::var_os(RERUN_DIRECTORY_VARIABLE).map(PathBuf::from)
}

/// Runs the test function again in a child process under the umask, handing it the directory to work in, and fails unless the child exits successfully.
pub fn rerun_under_umask<Test: Fn()>(_test: Test, umask: u32, directory: &Path) {
    let _apart_from_lock_releases = crate::child_spawns::kept_apart_from_child_spawns();
    let path_in_crate = std::any::type_name::<Test>();
    let test_path = path_in_crate
        .split_once(MODULE_PATH_SEPARATOR)
        .map_or(path_in_crate, |(_crate_name, path)| path);
    let child = Command::new(POSIX_SHELL)
        .args(["-c", RERUN_UNDER_UMASK_SCRIPT])
        .arg(std::env::current_exe().unwrap())
        .arg(test_path)
        .arg(format!("{umask:04o}"))
        .env(RERUN_DIRECTORY_VARIABLE, directory)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
}
