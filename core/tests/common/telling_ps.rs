use std::ffi::OsString;
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

#[path = "printed_core_limit.rs"]
mod printed_core_limit;
use printed_core_limit::PRINTS_ITS_CORE_LIMIT;

/// The file beside the telling `ps` that holds the soft and the hard core limit it inherited, in bytes.
pub const CORE_LIMIT_TOLD_FILE: &str = "core-limit";
const EXECUTABLE_MODE: u32 = 0o755;
/// The name by which the programs ask for the process table.
const PS_PROGRAM: &str = "ps";

/// Writes a `ps` that writes the core limits it inherited into the file `CORE_LIMIT_TOLD_FILE` beside itself into the directory and gives the search path that finds it before any other.
pub fn search_path_to_a_telling_ps(directory: &Path) -> io::Result<OsString> {
    let ps = directory.join(PS_PROGRAM);
    fs::write(
        &ps,
        format!("#!/bin/sh\n{PRINTS_ITS_CORE_LIMIT} >\"${{0%/*}}/{CORE_LIMIT_TOLD_FILE}\"\n"),
    )?;
    fs::set_permissions(&ps, Permissions::from_mode(EXECUTABLE_MODE))?;
    let usual = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(
        std::iter::once(directory.to_path_buf()).chain(std::env::split_paths(&usual)),
    )
    .map_err(io::Error::other)
}
