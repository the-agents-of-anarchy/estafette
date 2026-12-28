use std::ffi::OsString;
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// The file beside the telling `ps` that holds the soft and the hard core limit it inherited, in bytes.
pub const CORE_LIMIT_TOLD_FILE: &str = "core-limit";
/// A `ps` that writes the core limits it inherited into the file `CORE_LIMIT_TOLD_FILE` beside itself.
const PS_THAT_TELLS_ITS_CORE_LIMIT: &str = "#!/bin/sh\nexec python3 -I -c 'import resource; print(*resource.getrlimit(resource.RLIMIT_CORE))' >\"${0%/*}/core-limit\"\n";
const EXECUTABLE_MODE: u32 = 0o755;
/// The name by which the programs ask for the process table.
const PS_PROGRAM: &str = "ps";

/// Writes the telling `ps` into the directory and gives the search path that finds it before any other.
pub fn search_path_to_a_telling_ps(directory: &Path) -> io::Result<OsString> {
    let ps = directory.join(PS_PROGRAM);
    fs::write(&ps, PS_THAT_TELLS_ITS_CORE_LIMIT)?;
    fs::set_permissions(&ps, Permissions::from_mode(EXECUTABLE_MODE))?;
    let usual = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(
        std::iter::once(directory.to_path_buf()).chain(std::env::split_paths(&usual)),
    )
    .map_err(io::Error::other)
}
