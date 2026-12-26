use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use estafette::dirs::{DirectoryFilesystem, OperatingSystemFilesystem, TraceDirectory};
use estafette::trace::{RUN_ID_BYTES, RunId, Trace, TraceBounds, TraceClocks, TraceEffects};
use estafette_trace::Variable;

#[path = "../common/fresh_directory.rs"]
mod fresh_directory;
#[path = "../common/this_process_directory.rs"]
mod this_process_directory;

/// The run id every trace of these tests starts with.
pub const RUN_BYTES: [u8; RUN_ID_BYTES] = [0xa1, 0xb2, 0xc3, 0xd4, 0xe5, 0xf6, 0x07, 0x18];
/// The monotonic reading the frozen clocks give every line.
pub const FROZEN_MONOTONIC_MS: u64 = 7;
/// The wall-clock reading the frozen clocks give every line.
pub const NOW_MS: u64 = 2_000_000_000_000;
const DATA_HOME_VARIABLE: &str = "XDG_DATA_HOME";
const DATA_HOME: &str = "data";

/// A fresh scratch root for the test and the trace directory under its data home.
pub fn scratch_trace_directory(test_name: &str) -> (PathBuf, TraceDirectory) {
    let root = this_process_directory::fresh_directory_of_this_process_in(
        &std::env::temp_dir(),
        &format!("estafette-raw-iroh-lines-{test_name}"),
    )
    .unwrap();
    let data_home = root.join(DATA_HOME);
    let directory = TraceDirectory::resolve(&move |variable: Variable| {
        (variable.name() == DATA_HOME_VARIABLE).then(|| OsString::from(&data_home))
    })
    .unwrap();
    (root, directory)
}

/// Clocks frozen at `FROZEN_MONOTONIC_MS` and `NOW_MS`.
pub fn frozen_clocks() -> TraceClocks {
    TraceClocks {
        monotonic_ms: Arc::new(|| FROZEN_MONOTONIC_MS),
        wall_ms: Arc::new(|| NOW_MS),
    }
}

/// A trace started on the given effects within the given bounds.
pub fn started(
    directory: &TraceDirectory,
    effects: &TraceEffects,
    bounds: TraceBounds,
) -> Arc<Trace> {
    let filesystem = OperatingSystemFilesystem::of_this_process().unwrap();
    Arc::new(
        Trace::start(
            directory,
            &|path| filesystem.create_private_directory(path),
            RunId::from_random_bytes(RUN_BYTES),
            effects,
            bounds,
        )
        .unwrap(),
    )
}
