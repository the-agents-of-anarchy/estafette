use clap::Args;

use crate::dirs::{
    ROLLED_OVER_TRACE_SUFFIX, TraceDirectory, events_trace_file_name, raw_trace_file_name,
};
use crate::trace::run_name_pattern;
use estafette_trace::{BoundsInHelpUnits, DEBUG_FLAG_SUMMARY};

pub use estafette_trace::Tracing;

/// The `--debug` and `--no-debug` pair of every command that starts an endpoint: the last one given wins, and `--debug` is the default.
#[derive(Debug, Clone, Copy, Default, Args)]
pub struct DebugArgs {
    #[arg(long, overrides_with = "no_debug", help = DEBUG_FLAG_SUMMARY, long_help = debug_long_help())]
    debug: bool,
    /// Write no debug trace for this run: create no trace file and start no trace writer
    #[arg(long = "no-debug", overrides_with = "debug")]
    no_debug: bool,
}

impl DebugArgs {
    /// Whether the command writes the debug trace: it does unless `--no-debug` came last.
    #[must_use]
    pub const fn tracing(&self) -> Tracing {
        if self.no_debug {
            Tracing::NoDebug
        } else {
            Tracing::Debug
        }
    }
}

/// The long help of `--debug`: what the trace writes, where, which file is safe to post, and its four bounds.
fn debug_long_help() -> String {
    let run = run_name_pattern();
    let bounds = BoundsInHelpUnits::SPEC;
    format!(
        "{DEBUG_FLAG_SUMMARY}.\n\nWrites two files per run, readable by you alone, in {directory}: {events}, the run's typed events, which is the file safe to post; and {raw}, iroh's own lines with real addresses and full ids, which is not safe to post. The first line on standard error names both files.\n\nBounds: each file rolls over once at {rollover_mib} MiB into a {ROLLED_OVER_TRACE_SUFFIX} file that replaces any earlier one, so a run keeps at most {run_file_mib} MiB per file; at each start the oldest runs are removed, both files together, until the directory holds at most {directory_gib} GiB, keeping every run whose events file was written in the last {freshness_minutes} minutes.",
        directory = TraceDirectory::described(),
        events = events_trace_file_name(&run),
        raw = raw_trace_file_name(&run),
        rollover_mib = bounds.rollover_mib,
        run_file_mib = bounds.run_file_mib,
        directory_gib = bounds.directory_gib,
        freshness_minutes = bounds.freshness_minutes
    )
}
