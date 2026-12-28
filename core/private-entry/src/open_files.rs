use nix::sys::resource::{Resource, getrlimit, rlim_t, setrlimit};

/// The open files a long session has enough with: `OPEN_MAX` of macOS, the most its manual of `setrlimit` tells a process to ask for where the hard limit reads unlimited.
pub const OPEN_FILES_ENOUGH_FOR_A_LONG_SESSION: rlim_t = 10240;

/// Raises the soft limit of open files of this process, which those it starts take over, to the hard one or to `OPEN_FILES_ENOUGH_FOR_A_LONG_SESSION`, whichever is less, leaving a limit that is higher already, or that the system will not tell or set, as it was.
pub fn raise_open_file_limit() {
    if let Ok((soft, hard)) = getrlimit(Resource::RLIMIT_NOFILE) {
        let enough = hard.min(OPEN_FILES_ENOUGH_FOR_A_LONG_SESSION);
        setrlimit(Resource::RLIMIT_NOFILE, soft.max(enough), hard).unwrap_or_default();
    }
}
