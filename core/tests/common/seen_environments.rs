use std::fs::{self, Permissions};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::Path;

use crate::runtime_directory::runtime_directory_beneath;

/// A process id past every one that macOS and Linux give out.
const ID_OF_NO_PROCESS: u32 = 4_194_305;
const EXECUTABLE_MODE: u32 = 0o700;
const PRIVATE_DIRECTORY_MODE: u32 = 0o700;

/// Leaves the inbox socket of a process that no longer runs in the user's directory of sockets beneath the runtime directory, so that the next session asks the process table of it.
pub fn leave_a_dead_socket_in(runtime_directory: &Path) {
    let sockets = runtime_directory_beneath(runtime_directory);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(PRIVATE_DIRECTORY_MODE)
        .create(&sockets)
        .unwrap();
    drop(UnixListener::bind(sockets.join(format!("{ID_OF_NO_PROCESS}.sock"))).unwrap());
}

/// Makes the directory with a `ps` alone that adds its environment to the file, and gives the search path that finds this one.
pub fn search_path_of_a_process_table_that_adds_its_environment_to(
    seen: &Path,
    programs: &Path,
) -> String {
    fs::create_dir(programs).unwrap();
    let process_status = programs.join("ps");
    fs::write(
        &process_status,
        format!("#!/bin/sh\n/usr/bin/env >> '{}'\nexit 1\n", seen.display()),
    )
    .unwrap();
    fs::set_permissions(&process_status, Permissions::from_mode(EXECUTABLE_MODE)).unwrap();
    programs.to_str().unwrap().to_owned()
}
