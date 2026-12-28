use nix::sys::resource::{Resource, rlim_t, setrlimit};

/// The core limit of one byte: Linux and macOS write no core file under it, and Linux takes it as the order to start no collector behind a pipe.
const CORE_LIMIT_WITHOUT_A_DUMP: rlim_t = 1;

/// Limits this process and those it starts so that its crash writes no core file and feeds no piped collector, leaving a limit the system will not set as it was.
pub fn forbid_core_dumps() {
    setrlimit(
        Resource::RLIMIT_CORE,
        CORE_LIMIT_WITHOUT_A_DUMP,
        CORE_LIMIT_WITHOUT_A_DUMP,
    )
    .unwrap_or_default();
}
