use crate::{
    TRACE_DIRECTORY_MAX_BYTES, TRACE_FILE_ROLLOVER_BYTES, TRACE_FRESHNESS, TRACE_RUN_FILE_MAX_BYTES,
};

const BYTES_PER_MEBIBYTE: u64 = 1_048_576;
const BYTES_PER_GIBIBYTE: u64 = 1_073_741_824;
const SECONDS_PER_MINUTE: u64 = 60;

/// The summary every program that writes a debug trace states first in the help of its debug flag.
pub const DEBUG_FLAG_SUMMARY: &str = "Write the debug trace of this run, the default until v1.0.0";

/// Whether a program writes the debug trace of its run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tracing {
    Debug,
    NoDebug,
}

/// The four bounds of the trace in the units the help of the debug flag states them in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundsInHelpUnits {
    pub rollover_mib: u64,
    pub run_file_mib: u64,
    pub directory_gib: u64,
    pub freshness_minutes: u64,
}

impl BoundsInHelpUnits {
    /// The bounds of `spec/observability.md` decisions 12 and 13.
    pub const SPEC: Self = Self {
        rollover_mib: TRACE_FILE_ROLLOVER_BYTES / BYTES_PER_MEBIBYTE,
        run_file_mib: TRACE_RUN_FILE_MAX_BYTES / BYTES_PER_MEBIBYTE,
        directory_gib: TRACE_DIRECTORY_MAX_BYTES / BYTES_PER_GIBIBYTE,
        freshness_minutes: TRACE_FRESHNESS.as_secs() / SECONDS_PER_MINUTE,
    };
}
