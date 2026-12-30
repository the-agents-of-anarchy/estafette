use std::ffi::OsString;
use std::fmt;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

mod debug_flag;
mod directory;
mod environment;
mod files;
mod line;
mod operating_system;
mod run;
mod writer;

pub use debug_flag::{BoundsInHelpUnits, DEBUG_FLAG_SUMMARY, Tracing};
pub use directory::{
    BaseDirectoryUnresolvable, ROLLED_OVER_TRACE_SUFFIX, TraceDirectory, TraceFileKind, TraceFiles,
    data_base_directory, events_trace_file_name, non_empty_variable, raw_trace_file_name,
    rolled_over_trace_file, trace_file_of, xdg_base_directory,
};
pub use environment::{
    CARDS_DIRECTORY_VARIABLE, CLAUDE_CONFIG_DIRECTORY_VARIABLE, CONFIG_HOME_VARIABLE,
    DATA_HOME_VARIABLE, EXEMPT_HOSTS_VARIABLES, HOME_VARIABLE, HOST_SETUP_VARIABLE,
    INSIDE_CLAUDE_CODE_VARIABLE, INVITATION_PREFIX, INVITATION_VARIABLE, KEY_VARIABLE,
    MEMBER_KEY_PREFIX, MESSAGING_SOCKET_VARIABLE, MESSAGING_TOKEN_VARIABLE, MisplacedSecretLine,
    OWNER_KEY_VARIABLE, OWNER_LINE_PREFIX, RUNTIME_DIRECTORY_VARIABLE, SESSION_MARK_VARIABLE,
    SETUP_LINE_PREFIX, TEMPORARY_DIRECTORY_VARIABLE, VARIABLES, Variable, WEB_PROXY_VARIABLES,
    WITHHELD_FROM_STARTED_PROGRAMS, holds_a_secret_line, network_named_by_the_variable,
    process_variable, require_no_misplaced_secret_line, require_path_without_a_secret_line,
};
pub use files::{PRODUCT_NAME, Program, run_name_pattern};
pub use run::{BridgeRun, EstafetteRun};
pub use writer::{DROPPED_LINE_NAME, FileTrace};

/// The version of the trace line format, raised when an event name or a field key is renamed or removed or a field changes meaning.
pub const FORMAT_VERSION: u64 = 3;
/// The key of the id of a message or a file on every event of its send, receipt and acknowledgement, in the events file of the binary and of the bridge.
pub const MESSAGE_FIELD: &str = "message";
/// The key of an inbox frame's number on its socket, in the events file of the binary and of the bridge.
pub const FRAME_FIELD: &str = "frame";
/// The key of a program's version on its `process.started` event, in the events file of the binary and of the bridge.
pub const VERSION_FIELD: &str = "version";
/// The unit the size bounds of a trace are set and stated in.
const BYTES_PER_MEBIBYTE: u64 = 1_048_576;
/// The size at which a trace file rolls over into its `.1` file.
pub const TRACE_FILE_ROLLOVER_BYTES: u64 = 16 * BYTES_PER_MEBIBYTE;
/// The files one run keeps of one trace file: the file and the one `.1` file it rolls over into.
const FILES_A_RUN_KEEPS_PER_TRACE_FILE: u64 = 2;
/// The most one run keeps of one trace file, the file and its `.1` file together.
pub const TRACE_RUN_FILE_MAX_BYTES: u64 =
    FILES_A_RUN_KEEPS_PER_TRACE_FILE * TRACE_FILE_ROLLOVER_BYTES;
/// The most the trace directory holds once the oldest runs are removed at a start.
pub const TRACE_DIRECTORY_MAX_BYTES: u64 = 128 * BYTES_PER_MEBIBYTE;
/// How recently a run's events file was written for the run to be kept whatever the directory holds: ten minutes.
pub const TRACE_FRESHNESS: Duration = Duration::from_secs(600);
/// The most lines a trace file's queue holds before an event is counted lost.
pub const TRACE_QUEUE_LINES: usize = 4096;
/// The longest the stopping sequence waits for each trace file's queue to empty before the process exits.
pub const TRACE_DRAIN_LIMIT: Duration = Duration::from_millis(1000);
/// The bytes of a run id drawn from the secure random source, written as sixteen hex characters.
pub const RUN_ID_BYTES: usize = 8;
/// The hex characters of a run id: two for each byte.
const RUN_ID_HEX_WIDTH: usize = RUN_ID_BYTES * 2;

/// A clock reading whole milliseconds.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// The bounds a trace runs under: `TraceBounds::SPEC` in production, smaller ones in tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraceBounds {
    /// The size at which a trace file rolls over into its `.1` file.
    pub rollover_bytes: u64,
    /// The most the trace directory holds once the oldest runs are removed at a start.
    pub directory_bytes: u64,
    /// How recently a run's events file was written for the run to be kept.
    pub freshness: Duration,
    /// The most lines a trace file's queue holds.
    pub queue_lines: usize,
    /// The longest the stopping sequence waits for each queue to empty.
    pub drain: Duration,
}

impl TraceBounds {
    /// The bounds of `spec/observability.md` decisions 12 and 13.
    pub const SPEC: Self = Self {
        rollover_bytes: TRACE_FILE_ROLLOVER_BYTES,
        directory_bytes: TRACE_DIRECTORY_MAX_BYTES,
        freshness: TRACE_FRESHNESS,
        queue_lines: TRACE_QUEUE_LINES,
        drain: TRACE_DRAIN_LIMIT,
    };
}

/// The two clocks every trace line reads, handed in by the composition root.
#[derive(Clone)]
pub struct TraceClocks {
    /// Milliseconds on a clock that never goes back, from the process start.
    pub monotonic_ms: Clock,
    /// Milliseconds since the Unix epoch by this machine's clock.
    pub wall_ms: Clock,
}

/// How far ahead of its lines a trace file is sized, in whole steps, so each line is written into zeros the file already holds and never extends it.
pub const TRACE_FILE_SIZED_AHEAD_BYTES: u64 = 65_536;

/// A trace file its writer sizes ahead of the lines it writes, the bytes past them reading as zeros, and cuts back to its lines at a clean stop.
pub trait TraceFile: Write + Send {
    /// Sets the file's length, the part past what was written reading as zeros.
    ///
    /// # Errors
    ///
    /// Fails when the file's length cannot be set.
    fn set_length(&mut self, length: u64) -> io::Result<()>;
}

/// Creates a trace file new, readable and writable by its owner alone, and returns it for its writer to size and write from its start.
pub type CreateTraceFile = Arc<dyn Fn(&Path) -> io::Result<Box<dyn TraceFile>> + Send + Sync>;
/// Renames a file onto another path, replacing any file there.
pub type RenameFile = Arc<dyn Fn(&Path, &Path) -> io::Result<()> + Send + Sync>;
/// Every file in a directory with its size and when it was last written, leaving out an entry removed while the directory is listed.
pub type ListFiles = Arc<dyn Fn(&Path) -> io::Result<Vec<StoredFile>> + Send + Sync>;
/// Removes a file.
pub type RemoveFile = Arc<dyn Fn(&Path) -> io::Result<()> + Send + Sync>;
/// Runs the work on a new thread of the name given.
pub type SpawnThread = Arc<dyn Fn(&str, Box<dyn FnOnce() + Send>) -> io::Result<()> + Send + Sync>;

/// One file in the trace directory: its name, its bytes, and when it was last written, in milliseconds since the Unix epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFile {
    /// The file's name in its directory.
    pub name: OsString,
    /// The file's size in bytes.
    pub bytes: u64,
    /// When the file was last written, in milliseconds since the Unix epoch.
    pub written_ms: u64,
}

/// Every side effect a trace performs but creating its directories, which each run's `begin` takes beside it; built at the composition root and handed in.
pub struct TraceEffects {
    /// The two clocks every line reads.
    pub clocks: TraceClocks,
    /// Creates each trace file, at the start and at each rollover.
    pub create_file: CreateTraceFile,
    /// Renames a trace file to its `.1` file at a rollover.
    pub rename_file: RenameFile,
    /// Lists the trace directory at the start, to remove the oldest runs.
    pub list_files: ListFiles,
    /// Removes a file of an old run at the start.
    pub remove_file: RemoveFile,
    /// Starts the writer thread of each trace file.
    pub spawn_thread: SpawnThread,
}

/// The id of one process start, drawn from the secure random source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunId([u8; RUN_ID_BYTES]);

impl RunId {
    /// The run id of these random bytes.
    #[must_use]
    pub const fn from_random_bytes(bytes: [u8; RUN_ID_BYTES]) -> Self {
        Self(bytes)
    }

    /// The run id as sixteen lowercase hex characters.
    fn hex(self) -> String {
        format!(
            "{:0width$x}",
            u64::from_be_bytes(self.0),
            width = RUN_ID_HEX_WIDTH
        )
    }
}

/// How a trace's stop left one of its files.
#[must_use]
#[derive(Debug)]
pub enum TraceStop {
    /// The writer took every queued line within the drain bound and the file ends at its last line, each line lost or whose write failed counted in a `dropped` line the file holds, but for a line dropped on a thread whose stamp panicked, which is neither written nor counted.
    Drained,
    /// The writer of the file named did not report within the drain bound that it took every queued line.
    NotDrained { file: TraceFileKind },
    /// The writer of the file named took every queued line, but the file was sized past its last line and could not be cut back to it, so zero bytes follow that line, `unreported` being the count of lines lost or unwritten that no `dropped` line of the file counts, none when every one was counted and always none for a flush, which counts nothing.
    NotCut {
        file: TraceFileKind,
        source: io::Error,
        unreported: Option<NonZeroU64>,
    },
    /// The writer of the file named took every queued line and cut the file back, but the last `dropped` line, carrying the count of lines lost or unwritten, could not be written, so the file does not say that count.
    NotReported {
        file: TraceFileKind,
        unreported: NonZeroU64,
    },
}

impl TraceStop {
    /// The same answer again, a cut failure kept as its kind and its text.
    fn repeated(&self) -> Self {
        match self {
            Self::Drained => Self::Drained,
            Self::NotDrained { file } => Self::NotDrained { file: *file },
            Self::NotCut {
                file,
                source,
                unreported,
            } => Self::NotCut {
                file: *file,
                source: io::Error::new(source.kind(), source.to_string()),
                unreported: *unreported,
            },
            Self::NotReported { file, unreported } => Self::NotReported {
                file: *file,
                unreported: *unreported,
            },
        }
    }
}

/// A trace that could not start, refusing the command before any other side effect.
#[derive(Debug)]
pub struct TraceRefused {
    action: TraceAction,
    path: PathBuf,
    source: io::Error,
}

/// What the trace could not do to the path it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceAction {
    CreateDirectory,
    ListDirectory,
    RemoveOldFile,
    CreateFile,
    StartWriter,
}

impl TraceRefused {
    /// The refusal of `action` on `path` for `source`.
    fn new(action: TraceAction, path: &Path, source: io::Error) -> Self {
        Self {
            action,
            path: path.to_path_buf(),
            source,
        }
    }

    /// What the trace could not do.
    #[must_use]
    pub const fn action(&self) -> TraceAction {
        self.action
    }

    /// The path the trace could not do it to.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the trace was refused a directory that stands and is not private to the user, where every other cause is the disk's.
    #[must_use]
    pub fn names_an_unsafe_directory(&self) -> bool {
        estafette_private_entry::is_unsafe_directory(&self.source)
    }

    /// What the trace could not do, to which path and why, without what a person may do about it.
    #[must_use]
    pub fn cause(&self) -> String {
        format!(
            "cannot {} {}: {}",
            self.action,
            self.path.display(),
            self.source
        )
    }
}

impl fmt::Display for TraceAction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::CreateDirectory => "create the trace directory",
            Self::ListDirectory => "list the trace directory",
            Self::RemoveOldFile => "remove the old trace file",
            Self::CreateFile => "create the trace file",
            Self::StartWriter => "start the writer of the trace file",
        })
    }
}

impl fmt::Display for TraceRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.cause())?;
        if estafette_private_entry::is_directory_open_beyond_its_owner(&self.source) {
            return Ok(());
        }
        formatter.write_str("; run with --no-debug to write no trace")
    }
}

impl std::error::Error for TraceRefused {}
