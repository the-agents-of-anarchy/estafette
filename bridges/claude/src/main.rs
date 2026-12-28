use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use estafette_bridge_claude::discover::{
    BinarySocket, POLL_INTERVAL, Pid, ProcessEntry, ProcessTable, ProcessTableError,
    RuntimeDirectoryInputs, SystemProcessTable, follow_binary_sockets, runtime_directory,
};
use estafette_bridge_claude::doctor::{
    BRIDGE_EXECUTABLE_NAME, DoctorInputs, MessagingSocket, NO_DEBUG_FLAG, RUN_SUBCOMMAND,
    SettingsFile, dropped_frames_path, other_bridges_of, permission_class_path, run_doctor,
    tracing_common_to_hooked_bridges,
};
use estafette_bridge_claude::dropped_frames::DroppedFrames;
use estafette_bridge_claude::inbox_client::{
    InboxClientError, InboxConnection, InboxFrame, InboxNotReached, PathSocketConnector,
    UnixStreamConnector, connect_to_inbox_of, follow_inbox,
};
use estafette_bridge_claude::inject::SessionNotifier;
use estafette_bridge_claude::owned_entry::{
    RuntimeDirectoryProblem, check_runtime_directory, create_private_directory, read_state_file,
    refuse_unsafe_standing_directory, write_state_file,
};
use estafette_bridge_claude::peer_process::PeerProcess;
use estafette_bridge_claude::permission_class::PermissionClass;
use estafette_bridge_claude::session_files::{
    latest_permission_mode, session_id_of_registry_entry, transcript_file_name,
};

use estafette_private_entry::{
    EntryFacts, ProcessUserUnknown, forbid_core_dumps, is_unsafe_directory, process_user_id,
};
use estafette_trace::{
    BaseDirectoryUnresolvable, BoundsInHelpUnits, CLAUDE_CONFIG_DIRECTORY_VARIABLE,
    CONFIG_HOME_VARIABLE, DEBUG_FLAG_SUMMARY, HOME_VARIABLE, INSIDE_CLAUDE_CODE_VARIABLE,
    MESSAGING_SOCKET_VARIABLE, MESSAGING_TOKEN_VARIABLE, MisplacedSecretLine, PRODUCT_NAME,
    Program, ROLLED_OVER_TRACE_SUFFIX, RUN_ID_BYTES, RUNTIME_DIRECTORY_VARIABLE,
    TEMPORARY_DIRECTORY_VARIABLE, TraceBounds, TraceClocks, TraceDirectory, TraceEffects,
    TraceRefused, Tracing, Variable, events_trace_file_name, non_empty_variable, process_variable,
    require_no_misplaced_secret_line, run_name_pattern, xdg_base_directory,
};

use crate::debug_trace::{DebugTrace, TraceInputs, judge_trace_directories};
use crate::event::{BridgeEvent, FrameIds};

#[cfg(test)]
#[path = "../tests/common/alive_event.rs"]
mod alive_event;
mod debug_trace;
mod event;
#[cfg(test)]
#[path = "../../../core/tests/common/fresh_directory.rs"]
mod fresh_directory;
#[cfg(test)]
#[path = "../../../core/tests/common/remove_scratch.rs"]
mod remove_scratch;
#[cfg(test)]
#[path = "../../../core/src/scratch_removal.rs"]
mod scratch_removal;
#[cfg(test)]
mod seeded;
#[cfg(test)]
#[path = "../../../core/tests/common/this_process_directory.rs"]
mod this_process_directory;

const DOCTOR_SUBCOMMAND: &str = "doctor";
const RUN_FORM: &str = "run <session-pid> [--debug | --no-debug]";
const DEBUG_FLAG: &str = "--debug";
const HELP_FLAG: &str = "--help";
const VERSION_FLAG: &str = "--version";
const SECURE_RANDOM_DEVICE: &str = "/dev/urandom";
const EXIT_FAILURE: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_CHECK_FAILED: u8 = 3;
const CONFIG_HOME_UNDER_HOME: &str = ".config";
const SYSTEM_TEMPORARY_DIRECTORY: &str = "/tmp";
const CLAUDE_DIRECTORY: &str = ".claude";
const SESSIONS_DIRECTORY: &str = "sessions";
const PROJECTS_DIRECTORY: &str = "projects";
const REGISTRY_ENTRY_EXTENSION: &str = "json";
const CLASS_BEFORE_THE_LIVE_MODE_IS_READ: PermissionClass = PermissionClass::Prompting;
const TRANSCRIPT_TAIL_WINDOW_BYTES: u64 = 65_536;
const SETTINGS_FILE: &str = "settings.json";
const LOCAL_SETTINGS_FILE: &str = "settings.local.json";
#[cfg(target_os = "macos")]
const MANAGED_SETTINGS_DIRECTORY: &str = "/Library/Application Support/ClaudeCode";
#[cfg(not(target_os = "macos"))]
const MANAGED_SETTINGS_DIRECTORY: &str = "/etc/claude-code";
const MANAGED_SETTINGS_FILE: &str = "managed-settings.json";
const MANAGED_DROP_IN_DIRECTORY: &str = "managed-settings.d";
const SETTINGS_EXTENSION: &str = "json";
const HIDDEN_FILE_PREFIX: char = '.';
/// The pause after a failed reading of the process table while a bridge decides whether it stays.
const SHORT_PAUSE_WHILE_DECIDING: Duration = Duration::from_millis(250);
/// How often a serving bridge writes its alive line, on its own clock: `spec/observability.md` decision 13 has a live process write its events file at least this often.
const ALIVE_LINE_PERIOD: Duration = Duration::from_secs(60);
/// At most one alive line falls due inside one pause between polls, on a clock that never runs back, while that pause is shorter than the period.
const _: () = assert!(POLL_INTERVAL.as_nanos() < ALIVE_LINE_PERIOD.as_nanos());
/// A live bridge writes its events file more often than the trace counts it fresh.
const _: () = assert!(ALIVE_LINE_PERIOD.as_nanos() < estafette_trace::TRACE_FRESHNESS.as_nanos());

/// The command the command line selects.
#[derive(Debug, Eq, PartialEq)]
enum Command {
    Run { harness_pid: Pid, tracing: Tracing },
    RunHelp,
    Doctor,
    Version,
}

/// The one line naming every form the command line takes.
fn usage() -> String {
    format!(
        "usage: {BRIDGE_EXECUTABLE_NAME} {RUN_FORM} | {RUN_SUBCOMMAND} {HELP_FLAG} | {DOCTOR_SUBCOMMAND} | {VERSION_FLAG}"
    )
}

/// The clause a trace-start refusal ends with, naming the flag that runs without a trace.
fn trace_skip_hint() -> String {
    format!("run with {NO_DEBUG_FLAG} to write no trace")
}

/// The help of `run`: what it does, reads, writes and refuses, and what its debug trace writes, where, that it is safe to post, and its bounds.
fn run_help() -> String {
    let events = events_trace_file_name(&run_name_pattern(Program::Bridge));
    let bounds = BoundsInHelpUnits::SPEC;
    format!(
        "usage: {BRIDGE_EXECUTABLE_NAME} {RUN_FORM}\n\nServes the Claude Code session whose process is <session-pid> until that process exits, or, while the process table cannot be read, until the session's messaging socket is gone: follows the inbox socket of every estafette mcp process under it and writes one notice per frame into the session's messaging socket. Reads {MESSAGING_SOCKET_VARIABLE} and {MESSAGING_TOKEN_VARIABLE} from the environment and refuses to start without them. When another bridge serves the session, exits 0 after {one_poll} or {two_polls} seconds; of bridges that start together, the one with the lowest process id stays.\n\n{DEBUG_FLAG}     {DEBUG_FLAG_SUMMARY}. Writes one file per run, readable by you alone, in {directory}: {events}, the run's typed events, which is safe to post: it holds no message body, token or socket path. The first line on standard error names the file. Bounds: the file rolls over once at {rollover_mib} MiB into a {ROLLED_OVER_TRACE_SUFFIX} file that replaces any earlier one, so a run keeps at most {run_file_mib} MiB; at each start the oldest runs of the bridge and of estafette are removed, every file of a run together, until the directory holds at most {directory_gib} GiB, keeping every run whose events file was written in the last {freshness_minutes} minutes. Where the file cannot be written, the run serves without one and says so on standard error; a trace directory that others can read or write refuses the run.\n{NO_DEBUG_FLAG}  Write no debug trace for this run: create no trace file and start no trace writer.",
        one_poll = POLL_INTERVAL.as_secs(),
        two_polls = POLL_INTERVAL.saturating_mul(2).as_secs(),
        directory = TraceDirectory::described(),
        rollover_mib = bounds.rollover_mib,
        run_file_mib = bounds.run_file_mib,
        directory_gib = bounds.directory_gib,
        freshness_minutes = bounds.freshness_minutes,
    )
}

/// Reads the subcommand and its arguments from the command line, refusing any other form.
fn parse_command(arguments: &[String]) -> Option<Command> {
    match arguments {
        [subcommand, flag] if subcommand == RUN_SUBCOMMAND && flag == HELP_FLAG => {
            Some(Command::RunHelp)
        }
        [subcommand, harness_pid, tracing_flags @ ..] if subcommand == RUN_SUBCOMMAND => {
            Some(Command::Run {
                harness_pid: harness_pid.parse().ok()?,
                tracing: tracing_of_flags(tracing_flags)?,
            })
        }
        [subcommand] if subcommand == DOCTOR_SUBCOMMAND => Some(Command::Doctor),
        [flag] if flag == VERSION_FLAG => Some(Command::Version),
        _ => None,
    }
}

/// Reads the tracing `run` asks for from the words after the harness pid: none or one of the flag pair, `--debug` when none.
fn tracing_of_flags(flags: &[String]) -> Option<Tracing> {
    match flags {
        [] => Some(Tracing::Debug),
        [flag] if flag == DEBUG_FLAG => Some(Tracing::Debug),
        [flag] if flag == NO_DEBUG_FLAG => Some(Tracing::NoDebug),
        _ => None,
    }
}

/// The process environment, the own pid and the start time, captured once at the entry.
struct Environment {
    messaging_socket: Option<PathBuf>,
    messaging_token: Option<String>,
    inside_claude_code: bool,
    home: Option<PathBuf>,
    xdg_config_home: Option<PathBuf>,
    claude_config_dir: Option<PathBuf>,
    xdg_runtime_dir: Option<PathBuf>,
    temporary_dir: PathBuf,
    own_pid: Pid,
    started: Instant,
}

impl Environment {
    /// Names the directory Claude Code keeps its settings, session registry and transcripts in, from the variables that place it.
    fn claude_config_directory(&self) -> Option<PathBuf> {
        claude_config_directory(self.claude_config_dir.as_deref(), self.home.as_deref())
    }

    /// Names Claude Code's directory, or the variable without which a bridge cannot.
    fn required_claude_config_directory(&self) -> Result<PathBuf, CommandError> {
        self.claude_config_directory()
            .ok_or(CommandError::MissingVariable(HOME_VARIABLE))
    }

    /// Gives the messaging socket and the token a bridge serves the session with, or names the variable it lacks.
    fn session_access(&self) -> Result<(PathBuf, String), CommandError> {
        let socket = self
            .messaging_socket
            .clone()
            .ok_or(CommandError::MissingVariable(MESSAGING_SOCKET_VARIABLE))?;
        let token = self
            .messaging_token
            .clone()
            .ok_or(CommandError::MissingVariable(MESSAGING_TOKEN_VARIABLE))?;
        Ok((socket, token))
    }

    /// Names the runtime directory inputs from the variables that place it and the user the process runs as.
    fn runtime_inputs(&self, user_id: u32) -> RuntimeDirectoryInputs {
        runtime_inputs(
            self.xdg_runtime_dir.as_deref(),
            &self.temporary_dir,
            user_id,
        )
    }
}

/// Captures the process environment, the own pid and the start time once at the entry.
fn read_environment() -> Environment {
    Environment {
        messaging_socket: non_empty_variable(&process_variable, MESSAGING_SOCKET_VARIABLE),
        messaging_token: non_empty_variable(&process_variable, MESSAGING_TOKEN_VARIABLE)
            .and_then(|token| token.into_os_string().into_string().ok()),
        inside_claude_code: non_empty_variable(&process_variable, INSIDE_CLAUDE_CODE_VARIABLE)
            .is_some(),
        home: non_empty_variable(&process_variable, HOME_VARIABLE),
        xdg_config_home: non_empty_variable(&process_variable, CONFIG_HOME_VARIABLE),
        claude_config_dir: non_empty_variable(&process_variable, CLAUDE_CONFIG_DIRECTORY_VARIABLE),
        xdg_runtime_dir: non_empty_variable(&process_variable, RUNTIME_DIRECTORY_VARIABLE),
        temporary_dir: non_empty_variable(&process_variable, TEMPORARY_DIRECTORY_VARIABLE)
            .unwrap_or_else(|| PathBuf::from(SYSTEM_TEMPORARY_DIRECTORY)),
        own_pid: Pid(std::process::id()),
        started: Instant::now(),
    }
}

/// Why a command could not run to its end.
#[derive(Debug)]
enum CommandError {
    SecretLineMisplaced(MisplacedSecretLine),
    MissingVariable(Variable),
    ConfigBaseUnresolvable(BaseDirectoryUnresolvable),
    ConfigDirectoryCreationFailed { path: PathBuf, source: io::Error },
    ProcessUserUnknown(ProcessUserUnknown),
    WorkingDirectoryUnreadable(io::Error),
    ReportUnwritable(io::Error),
    HelpUnwritable(io::Error),
    VersionUnwritable(io::Error),
    ProcessTable(ProcessTableError),
    DataDirectoryUnresolvable(BaseDirectoryUnresolvable),
    RunIdUnreadable(io::Error),
    TraceRefused(TraceRefused),
    RuntimeDirectoryRefused(RuntimeDirectoryProblem),
}

impl fmt::Display for CommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SecretLineMisplaced(refused) => refused.fmt(formatter),
            Self::MissingVariable(name) => write!(formatter, "{name} is not set"),
            Self::ConfigBaseUnresolvable(source) => source.fmt(formatter),
            Self::ConfigDirectoryCreationFailed { path, source } => {
                write!(formatter, "cannot create {}: {source}", path.display())
            }
            Self::ProcessUserUnknown(source) => source.fmt(formatter),
            Self::WorkingDirectoryUnreadable(source) => {
                write!(formatter, "cannot read the working directory: {source}")
            }
            Self::ReportUnwritable(source) => {
                write!(formatter, "cannot write the report: {source}")
            }
            Self::HelpUnwritable(source) => {
                write!(formatter, "cannot write the help: {source}")
            }
            Self::VersionUnwritable(source) => {
                write!(formatter, "cannot write the version: {source}")
            }
            Self::ProcessTable(source) => source.fmt(formatter),
            Self::DataDirectoryUnresolvable(source) => write!(
                formatter,
                "cannot place the debug trace: {source}; {}",
                trace_skip_hint()
            ),
            Self::RunIdUnreadable(source) => write!(
                formatter,
                "cannot read the secure random source for the run id of the debug trace: {source}; {}",
                trace_skip_hint()
            ),
            Self::TraceRefused(source) => source.fmt(formatter),
            Self::RuntimeDirectoryRefused(source) => source.fmt(formatter),
        }
    }
}

impl std::error::Error for CommandError {}

/// The file system reads and writes the commands make, handed in from the entry.
trait Files {
    /// Reads a whole file as text.
    fn read_text(&self, path: &Path) -> io::Result<String>;
    /// Reads the last bytes of a file, at most the window, as text.
    fn read_tail_text(&self, path: &Path, window_bytes: u64) -> io::Result<String>;
    /// Lists the paths inside a directory.
    fn list_directory(&self, path: &Path) -> io::Result<Vec<PathBuf>>;
    /// Tells whether anything exists at the path.
    fn exists(&self, path: &Path) -> bool;
    /// Creates the directory with the private mode and its missing parents, refusing an existing directory that is not a private directory of the user.
    fn create_private_directory(&self, path: &Path) -> io::Result<()>;
    /// Refuses the directory where `create_private_directory` refuses it as unsafe, creating and changing nothing.
    fn refuse_unsafe_directory(&self, path: &Path) -> io::Result<()>;
    /// Gives the numeric id of the user this process runs as, learned once at the entry.
    fn user_id(&self) -> u32;
    /// Reads the facts of the entry at the path without following a symbolic link there.
    fn entry_facts(&self, path: &Path) -> io::Result<EntryFacts>;
    /// Reads a state file of the bridge as text, refusing anything but a regular file of the user.
    fn read_state_text(&self, path: &Path) -> io::Result<String>;
    /// Writes a state file by staging it beside the final name and renaming it over that name, refusing a final name that is a symbolic link or another user's file.
    fn write_text_atomically(&self, path: &Path, text: &str) -> io::Result<()>;
}

/// The operating system's files, read and written as the user this process runs as.
#[derive(Clone, Copy)]
struct OperatingSystemFiles {
    user_id: u32,
}

impl OperatingSystemFiles {
    /// The files as the user of this process uses them.
    fn of_this_process() -> Result<Self, CommandError> {
        process_user_id()
            .map(|user_id| Self { user_id })
            .map_err(CommandError::ProcessUserUnknown)
    }
}

impl Files for OperatingSystemFiles {
    fn read_text(&self, path: &Path) -> io::Result<String> {
        fs::read_to_string(path)
    }

    fn read_tail_text(&self, path: &Path, window_bytes: u64) -> io::Result<String> {
        let mut file = fs::File::open(path)?;
        let length = file.metadata()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(window_bytes)))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn list_directory(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect()
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn create_private_directory(&self, path: &Path) -> io::Result<()> {
        create_private_directory(self.user_id, path)
    }

    fn refuse_unsafe_directory(&self, path: &Path) -> io::Result<()> {
        refuse_unsafe_standing_directory(self.user_id, path)
    }

    fn user_id(&self) -> u32 {
        self.user_id
    }

    fn entry_facts(&self, path: &Path) -> io::Result<EntryFacts> {
        EntryFacts::at(path)
    }

    fn read_state_text(&self, path: &Path) -> io::Result<String> {
        read_state_file(self.user_id, path)
    }

    fn write_text_atomically(&self, path: &Path, text: &str) -> io::Result<()> {
        write_state_file(self.user_id, path, text)
    }
}

/// Names the config directory the way core resolves it, from the config base variable or else the home directory.
fn core_config_directory(
    xdg_config_home: Option<&Path>,
    home: Option<&Path>,
) -> Result<PathBuf, CommandError> {
    xdg_base_directory(
        &|variable| match variable {
            CONFIG_HOME_VARIABLE => xdg_config_home.map(|path| path.as_os_str().to_owned()),
            HOME_VARIABLE => home.map(|path| path.as_os_str().to_owned()),
            _ => None,
        },
        CONFIG_HOME_VARIABLE,
        CONFIG_HOME_UNDER_HOME,
    )
    .map(|base| base.join(PRODUCT_NAME))
    .map_err(CommandError::ConfigBaseUnresolvable)
}

/// Hands the config directory to `prepare_private_directory`, which creates it for a bridge as core does, so one started before core's first run finds it, and only judges it for the doctor.
fn prepare_config_directory(
    xdg_config_home: Option<&Path>,
    home: Option<&Path>,
    prepare_private_directory: impl FnOnce(&Path) -> io::Result<()>,
) -> Result<(), CommandError> {
    let config_directory = core_config_directory(xdg_config_home, home)?;
    prepare_private_directory(&config_directory).map_err(|source| {
        CommandError::ConfigDirectoryCreationFailed {
            path: config_directory,
            source,
        }
    })
}

/// Names the runtime directory inputs, taking the user id from the user the process runs as.
fn runtime_inputs(
    xdg_runtime_dir: Option<&Path>,
    temporary_dir: &Path,
    user_id: u32,
) -> RuntimeDirectoryInputs {
    RuntimeDirectoryInputs {
        xdg_runtime_dir: xdg_runtime_dir.map(Path::to_path_buf),
        temporary_dir: temporary_dir.to_path_buf(),
        user_id,
    }
}

/// Refuses the runtime directory when it exists and is not a directory of the user that grants nothing to group or other; a missing one holds no socket to connect to.
fn require_usable_runtime_directory(
    inputs: &RuntimeDirectoryInputs,
    entry_facts: impl FnOnce(&Path) -> io::Result<EntryFacts>,
) -> Result<(), CommandError> {
    check_runtime_directory(inputs.user_id, &runtime_directory(inputs), entry_facts)
        .map_err(CommandError::RuntimeDirectoryRefused)
}

/// Takes a mutex whether or not a panicking holder poisoned it, which the abort-on-panic release profile makes unreachable.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where every event goes, built at the composition root: the run record on standard error and, under `--debug`, the events file; it must not block.
type RunRecord = Arc<dyn Fn(BridgeEvent) + Send + Sync>;
/// Reads the time elapsed since the bridge started, on a clock that never runs back.
type Elapsed = Arc<dyn Fn() -> Duration + Send + Sync>;
/// One unit of work handed to the spawner.
type Task = Box<dyn FnOnce() + Send>;
/// Runs a task beside the caller.
type Spawner = Arc<dyn Fn(Task) + Send + Sync>;
/// Waits for the duration given.
type Pause = Arc<dyn Fn(Duration) + Send + Sync>;

/// Where the bridge read the session's permission class from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ClassSource {
    /// The latest permission-mode entry in the end of the transcript.
    TranscriptTail,
    /// The latest permission-mode entry in the whole transcript, read while no class had been read.
    WholeTranscript,
    /// The class read before, kept because the end of the transcript holds no permission-mode entry.
    KeptFromBefore,
}

/// Why the live permission class could not be read from the session's registry and transcript.
#[derive(Debug)]
enum LiveClassError {
    RegistryUnreadable { path: PathBuf, source: io::Error },
    NoSessionId(PathBuf),
    ProjectsUnreadable { path: PathBuf, source: io::Error },
    TranscriptMissing(String),
    TranscriptUnreadable { path: PathBuf, source: io::Error },
    NoModeEntry(PathBuf),
}

impl fmt::Display for LiveClassError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RegistryUnreadable { path, source }
            | Self::TranscriptUnreadable { path, source } => {
                write!(formatter, "cannot read {}: {source}", path.display())
            }
            Self::NoSessionId(path) => write!(formatter, "{} names no session", path.display()),
            Self::ProjectsUnreadable { path, source } => {
                write!(formatter, "cannot list {}: {source}", path.display())
            }
            Self::TranscriptMissing(file_name) => {
                write!(formatter, "no project directory holds {file_name}")
            }
            Self::NoModeEntry(path) => {
                write!(formatter, "{} has no permission-mode entry", path.display())
            }
        }
    }
}

/// What one serving bridge holds for its session: the notifier, the sockets followed, the files it reads and writes, and the run record.
struct BridgeSession<S: UnixStreamConnector, F: Files> {
    notifier: Mutex<SessionNotifier<S>>,
    followed_sockets: Mutex<BTreeSet<PathBuf>>,
    handled_seqs: Mutex<BTreeMap<PathBuf, u64>>,
    foreign_sockets_told_of: Mutex<BTreeSet<PathBuf>>,
    registry_file: PathBuf,
    projects_directory: PathBuf,
    transcript_file: Mutex<Option<PathBuf>>,
    permission_class_file: PathBuf,
    attested_class: Mutex<Option<PermissionClass>>,
    dropped_frames_file: PathBuf,
    files: F,
    elapsed: Elapsed,
    record: RunRecord,
    spawn: Spawner,
    wait: Pause,
}

impl<S: UnixStreamConnector, F: Files> BridgeSession<S, F> {
    /// Finds the transcript file of the served session through its registry entry.
    fn resolve_transcript_file(&self) -> Result<PathBuf, LiveClassError> {
        let registry_text = self
            .files
            .read_text(&self.registry_file)
            .map_err(|source| LiveClassError::RegistryUnreadable {
                path: self.registry_file.clone(),
                source,
            })?;
        let session_id = session_id_of_registry_entry(&registry_text)
            .ok_or_else(|| LiveClassError::NoSessionId(self.registry_file.clone()))?;
        let file_name = transcript_file_name(&session_id);
        self.files
            .list_directory(&self.projects_directory)
            .map_err(|source| LiveClassError::ProjectsUnreadable {
                path: self.projects_directory.clone(),
                source,
            })?
            .into_iter()
            .map(|project| project.join(&file_name))
            .find(|candidate| self.files.exists(candidate))
            .ok_or(LiveClassError::TranscriptMissing(file_name))
    }

    /// Reads the latest permission mode from the end of the transcript, keeping the class read before when that end holds none, and reads the whole file only while no class has been read, saying where the class came from.
    fn class_from_transcript(
        &self,
        transcript_file: &Path,
    ) -> Result<(PermissionClass, ClassSource), LiveClassError> {
        let unreadable = |source| LiveClassError::TranscriptUnreadable {
            path: transcript_file.to_owned(),
            source,
        };
        let tail = self
            .files
            .read_tail_text(transcript_file, TRANSCRIPT_TAIL_WINDOW_BYTES)
            .map_err(unreadable)?;
        if let Some(mode) = latest_permission_mode(&tail) {
            return Ok((
                PermissionClass::from_permission_mode(&mode),
                ClassSource::TranscriptTail,
            ));
        }
        let class_read_before = *lock(&self.attested_class);
        if let Some(class_read_before) = class_read_before {
            return Ok((class_read_before, ClassSource::KeptFromBefore));
        }
        latest_permission_mode(&self.files.read_text(transcript_file).map_err(unreadable)?)
            .map(|mode| {
                (
                    PermissionClass::from_permission_mode(&mode),
                    ClassSource::WholeTranscript,
                )
            })
            .ok_or_else(|| LiveClassError::NoModeEntry(transcript_file.to_owned()))
    }

    /// Reads the permission class of the served session and where it came from, resolving its transcript once and again only when the known one cannot be opened.
    fn live_permission_class(&self) -> Result<(PermissionClass, ClassSource), LiveClassError> {
        let known = lock(&self.transcript_file).clone();
        if let Some(transcript_file) = known {
            let class = self.class_from_transcript(&transcript_file);
            if !matches!(class, Err(LiveClassError::TranscriptUnreadable { .. })) {
                return class;
            }
        }
        let transcript_file = self.resolve_transcript_file()?;
        *lock(&self.transcript_file) = Some(transcript_file.clone());
        self.class_from_transcript(&transcript_file)
    }

    /// Reads, records and reports the live permission class without holding the notifier, reporting why it cannot be read.
    fn read_live_permission_class(&self) -> Option<PermissionClass> {
        match self.live_permission_class() {
            Ok((class, source)) => {
                (self.record)(BridgeEvent::PermissionClassRead { class, source });
                self.record_permission_class(class);
                Some(class)
            }
            Err(error) => {
                (self.record)(BridgeEvent::PermissionClassUnreadable(error));
                None
            }
        }
    }

    /// Reports and records the attested class where the doctor reads it when it differs from the one attested before.
    fn record_permission_class(&self, class: PermissionClass) {
        let mut attested = lock(&self.attested_class);
        if *attested == Some(class) {
            return;
        }
        *attested = Some(class);
        drop(attested);
        (self.record)(BridgeEvent::PermissionClassAttested(class));
        if let Err(error) = self
            .files
            .write_text_atomically(&self.permission_class_file, &class.to_string())
        {
            (self.record)(BridgeEvent::PermissionClassNotWritten(error));
        }
    }

    /// Injects one frame as a notice and records the dropped-frame count when it changed.
    fn deliver(&self, frame: &InboxFrame) {
        let live_class = self.read_live_permission_class();
        let mut notifier = lock(&self.notifier);
        if let Some(class) = live_class {
            notifier.attest(class);
        }
        let dropped_before = notifier.dropped_frames();
        let notice = notifier.notify(frame, (self.elapsed)());
        let dropped_after = notifier.dropped_frames();
        drop(notifier);
        (self.record)(BridgeEvent::of_notice(FrameIds::of(frame), notice));
        if dropped_after != dropped_before {
            self.record_dropped_frames(dropped_after);
        }
    }

    /// Gives the seq of the last frame handled from a socket, 0 when none was.
    fn last_handled_seq(&self, socket_path: &Path) -> u64 {
        lock(&self.handled_seqs)
            .get(socket_path)
            .copied()
            .unwrap_or_default()
    }

    /// Records a frame's arrival from a socket, delivers it, and remembers its seq as the point to follow that socket from again.
    fn deliver_from_socket(&self, socket: &BinarySocket, frame: &InboxFrame) {
        (self.record)(BridgeEvent::FrameReceived {
            binary_pid: socket.pid(),
            frame: FrameIds::of(frame),
        });
        self.deliver(frame);
        lock(&self.handled_seqs).insert(socket.path().to_owned(), frame.seq);
    }

    /// Forgets every socket whose process no longer runs, so a socket path that returns is followed from the start and told of anew.
    fn forget_sockets_except(&self, running_sockets: &[BinarySocket]) {
        let still_runs = |socket_path: &PathBuf| {
            running_sockets
                .iter()
                .any(|running| running.path() == socket_path)
        };
        lock(&self.handled_seqs).retain(|socket_path, _| still_runs(socket_path));
        lock(&self.foreign_sockets_told_of).retain(still_runs);
    }

    /// Records why the following of a socket ended, telling once for each found process that another one listens on its socket.
    fn record_lost_inbox(&self, socket: BinarySocket, error: InboxClientError) {
        let told_of_before = matches!(error, InboxClientError::ForeignListener(_))
            && !lock(&self.foreign_sockets_told_of).insert(socket.path().to_owned());
        if !told_of_before {
            (self.record)(BridgeEvent::InboxLost { socket, error });
        }
    }

    /// Writes the dropped-frame count where the doctor reads it, reporting a failed write.
    fn record_dropped_frames(&self, dropped: DroppedFrames) {
        if let Err(error) = self
            .files
            .write_text_atomically(&self.dropped_frames_file, &dropped.as_state_file_text())
        {
            (self.record)(BridgeEvent::DroppedFramesNotWritten(error));
        }
    }

    /// Waits out the pause before the next poll, writing the alive line when it falls due inside the pause, and gives the reading the next one falls due at.
    fn wait_between_polls(&self, pause: Duration, alive_line_due: Duration) -> Duration {
        let pause_ends = (self.elapsed)().saturating_add(pause);
        let mut next_alive_line_due = alive_line_due;
        if next_alive_line_due <= pause_ends {
            (self.wait)(next_alive_line_due.saturating_sub((self.elapsed)()));
            (self.record)(BridgeEvent::Alive);
            next_alive_line_due = alive_line_due_after((self.elapsed)());
        }
        (self.wait)(pause_ends.saturating_sub((self.elapsed)()));
        next_alive_line_due
    }
}

/// What a look at the process table gives when the table cannot be read and the session is gone.
struct SessionGone;

/// A process table that answers once it can be read or the session is gone, telling each cause of failure once and pausing between tries.
struct AwaitedProcessTable<'a, P, T, G, W> {
    processes: &'a P,
    told_causes: RefCell<BTreeSet<String>>,
    tell: T,
    session_is_gone: G,
    pause: W,
}

impl<P, T, G, W> AwaitedProcessTable<'_, P, T, G, W>
where
    P: ProcessTable,
    T: Fn(ProcessTableError),
    G: Fn() -> bool,
    W: Fn(Duration),
{
    /// Lists every process, pausing after each failed reading by its place in the row until the table can be read or, while it cannot, the session is gone.
    fn entries(
        &self,
        pause_after_failure: impl Fn(u32) -> Duration,
    ) -> Result<Vec<ProcessEntry>, SessionGone> {
        let mut failures_in_a_row: u32 = 0;
        loop {
            match self.processes.list() {
                Ok(entries) => return Ok(entries),
                Err(fault) => {
                    if self.told_causes.borrow_mut().insert(fault.to_string()) {
                        (self.tell)(fault);
                    }
                    if (self.session_is_gone)() {
                        return Err(SessionGone);
                    }
                    failures_in_a_row = failures_in_a_row.saturating_add(1);
                    (self.pause)(pause_after_failure(failures_in_a_row));
                }
            }
        }
    }
}

/// Gives the pause after a failed reading while a bridge decides whether it stays: short ones while together they fall short of a poll, then whole polls, so that no row of failures puts the looks of two bridges one poll apart.
const fn pause_while_deciding(failures_in_a_row: u32) -> Duration {
    if SHORT_PAUSE_WHILE_DECIDING
        .saturating_mul(failures_in_a_row)
        .as_nanos()
        < POLL_INTERVAL.as_nanos()
    {
        SHORT_PAUSE_WHILE_DECIDING
    } else {
        POLL_INTERVAL
    }
}

/// Gives the reading of the bridge's clock at which the alive line falls due: one period after the reading handed in.
const fn alive_line_due_after(reading: Duration) -> Duration {
    reading.saturating_add(ALIVE_LINE_PERIOD)
}

/// Tells whether looking at an entry showed that nothing has its name, where any other failure leaves that open.
fn is_missing(looked_at: io::Result<EntryFacts>) -> bool {
    looked_at.is_err_and(|failure| failure.kind() == io::ErrorKind::NotFound)
}

/// How serving a session ended.
#[derive(Debug, Eq, PartialEq)]
enum BridgeOutcome {
    SessionEnded,
    AlreadyServed { bridge_pid: Pid },
}

/// Names the other bridge that keeps the session, and gives none when this one is to serve: beside a lower pid that stands past one poll this one yields, beside higher pids alone past a second one, so that bridges started in one moment leave the lowest.
fn bridge_to_leave_the_session_to(
    own_pid: Pid,
    other_bridges: impl Fn() -> Result<BTreeSet<Pid>, SessionGone>,
    wait_one_poll: impl Fn(),
) -> Result<Option<Pid>, SessionGone> {
    let still_there_after_a_poll = |seen: &BTreeSet<Pid>| -> Result<BTreeSet<Pid>, SessionGone> {
        wait_one_poll();
        Ok(other_bridges()?.intersection(seen).copied().collect())
    };
    let seen = other_bridges()?;
    if seen.is_empty() {
        return Ok(None);
    }
    let still_there = still_there_after_a_poll(&seen)?;
    match still_there.first() {
        None => Ok(None),
        Some(lowest) if *lowest < own_pid => Ok(Some(*lowest)),
        Some(_) => Ok(still_there_after_a_poll(&still_there)?.first().copied()),
    }
}

/// Everything a serving bridge touches beyond its own state: sockets, files, clock, spawner and pauses.
struct BridgeEffects<S, C, F> {
    own_pid: Pid,
    runtime_inputs: RuntimeDirectoryInputs,
    session_socket: PathBuf,
    session_connector: S,
    session_token: String,
    claude_config_directory: PathBuf,
    connect_binary_socket: C,
    files: F,
    elapsed: Elapsed,
    record: RunRecord,
    spawn: Spawner,
    wait: Pause,
}

/// The effects of a serving bridge on the operating system's unix sockets.
type ProductionBridgeEffects<F> =
    BridgeEffects<PathSocketConnector, fn(PathBuf) -> PathSocketConnector, F>;

/// Builds the production sockets, clock, spawner and pauses the bridge runs on from the environment, beside the run record handed in.
fn bridge_effects<F: Files>(
    environment: &Environment,
    files: F,
    record: RunRecord,
) -> Result<ProductionBridgeEffects<F>, CommandError> {
    let (socket, session_token) = environment.session_access()?;
    let claude_config_directory = environment.required_claude_config_directory()?;
    match prepare_config_directory(
        environment.xdg_config_home.as_deref(),
        environment.home.as_deref(),
        |directory| files.create_private_directory(directory),
    ) {
        Err(CommandError::ConfigDirectoryCreationFailed { path, source })
            if !is_unsafe_directory(&source) =>
        {
            record(BridgeEvent::ConfigDirectoryNotMade { path, source });
        }
        made => made?,
    }
    let started = environment.started;
    Ok(BridgeEffects {
        own_pid: environment.own_pid,
        runtime_inputs: environment.runtime_inputs(files.user_id()),
        session_connector: PathSocketConnector::new(socket.clone()),
        session_socket: socket,
        session_token,
        claude_config_directory,
        connect_binary_socket: PathSocketConnector::new,
        files,
        elapsed: Arc::new(move || started.elapsed()),
        record,
        spawn: Arc::new(|task| {
            thread::spawn(task);
        }),
        wait: Arc::new(thread::sleep),
    })
}

/// A session beside the way it reaches the binary inbox sockets it follows.
struct ServingBridge<S: UnixStreamConnector, C, F: Files> {
    session: Arc<BridgeSession<S, F>>,
    runtime_inputs: RuntimeDirectoryInputs,
    connect_binary_socket: C,
}

impl<S, B, C, F> ServingBridge<S, C, F>
where
    S: UnixStreamConnector + Send + 'static,
    B: UnixStreamConnector<Stream: PeerProcess> + Send + 'static,
    C: Fn(PathBuf) -> B,
    F: Files + Send + Sync + 'static,
{
    /// Serves the harness process by following every binary socket under it until the harness exits, or until its messaging socket is gone while the process table cannot be read, unless another bridge keeps the session.
    fn serve(
        harness_pid: Pid,
        effects: BridgeEffects<S, C, F>,
        processes: &impl ProcessTable,
    ) -> Result<BridgeOutcome, CommandError> {
        let alive_line_due = Cell::new(alive_line_due_after((effects.elapsed)()));
        let own_pid = effects.own_pid;
        let session_socket = effects.session_socket.clone();
        let bridge = Self::assemble(harness_pid, effects);
        let pause_between_polls = |pause| {
            alive_line_due.set(
                bridge
                    .session
                    .wait_between_polls(pause, alive_line_due.get()),
            );
        };
        let processes = AwaitedProcessTable {
            processes,
            told_causes: RefCell::default(),
            tell: |fault| {
                (bridge.session.record)(BridgeEvent::CommandFailed(CommandError::ProcessTable(
                    fault,
                )));
            },
            session_is_gone: || is_missing(bridge.session.files.entry_facts(&session_socket)),
            pause: &pause_between_polls,
        };
        match bridge_to_leave_the_session_to(
            own_pid,
            || {
                processes
                    .entries(pause_while_deciding)
                    .map(|entries| other_bridges_of(harness_pid, own_pid, &entries))
            },
            || pause_between_polls(POLL_INTERVAL),
        ) {
            Err(SessionGone) => return Ok(BridgeOutcome::SessionEnded),
            Ok(Some(bridge_pid)) => return Ok(BridgeOutcome::AlreadyServed { bridge_pid }),
            Ok(None) => {}
        }
        require_usable_runtime_directory(&bridge.runtime_inputs, |directory| {
            bridge.session.files.entry_facts(directory)
        })?;
        if let Some(class) = bridge.session.read_live_permission_class() {
            lock(&bridge.session.notifier).attest(class);
        }
        bridge
            .session
            .record_dropped_frames(DroppedFrames::default());
        follow_binary_sockets(
            harness_pid,
            &bridge.runtime_inputs,
            &mut || processes.entries(|_| POLL_INTERVAL).unwrap_or_default(),
            &mut |pause| pause_between_polls(pause),
            &mut |sockets| bridge.follow_new_sockets(sockets),
        );
        Ok(BridgeOutcome::SessionEnded)
    }

    /// Builds the session of the harness process from the effects, with its registry, transcripts and state files named under the directories the effects carry.
    fn assemble(harness_pid: Pid, effects: BridgeEffects<S, C, F>) -> Self {
        let registry_file = effects
            .claude_config_directory
            .join(SESSIONS_DIRECTORY)
            .join(format!("{harness_pid}.{REGISTRY_ENTRY_EXTENSION}"));
        let projects_directory = effects.claude_config_directory.join(PROJECTS_DIRECTORY);
        let permission_class_file =
            permission_class_path(&effects.runtime_inputs.temporary_dir, harness_pid);
        let dropped_frames_file =
            dropped_frames_path(&effects.runtime_inputs.temporary_dir, harness_pid);
        let session = Arc::new(BridgeSession {
            notifier: Mutex::new(SessionNotifier::new(
                effects.session_connector,
                effects.session_token,
                CLASS_BEFORE_THE_LIVE_MODE_IS_READ,
            )),
            followed_sockets: Mutex::default(),
            handled_seqs: Mutex::default(),
            foreign_sockets_told_of: Mutex::default(),
            registry_file,
            projects_directory,
            transcript_file: Mutex::default(),
            permission_class_file,
            attested_class: Mutex::default(),
            dropped_frames_file,
            files: effects.files,
            elapsed: effects.elapsed,
            record: effects.record,
            spawn: effects.spawn,
            wait: effects.wait,
        });
        Self {
            session,
            runtime_inputs: effects.runtime_inputs,
            connect_binary_socket: effects.connect_binary_socket,
        }
    }

    /// Forgets the sockets that are gone, then starts a follower for each running binary socket not followed yet, stopping at the first start the runtime directory no longer allows.
    fn follow_new_sockets(&self, sockets: &[BinarySocket]) {
        let session = &self.session;
        session.forget_sockets_except(sockets);
        for socket in sockets {
            if lock(&session.followed_sockets).contains(socket.path()) {
                continue;
            }
            if let Err(refusal) =
                require_usable_runtime_directory(&self.runtime_inputs, |directory| {
                    session.files.entry_facts(directory)
                })
            {
                (session.record)(BridgeEvent::CommandFailed(refusal));
                break;
            }
            lock(&session.followed_sockets).insert(socket.path().to_owned());
            let connector = (self.connect_binary_socket)(socket.path().to_owned());
            self.follow_binary_socket(socket.clone(), connector);
        }
    }

    /// Starts a task that follows one binary inbox socket until its connection fails.
    fn follow_binary_socket(&self, socket: BinarySocket, mut connector: B) {
        let session = Arc::clone(&self.session);
        let spawn = Arc::clone(&session.spawn);
        spawn(Box::new(move || {
            let wait = Arc::clone(&session.wait);
            let since = session.last_handled_seq(socket.path());
            let binary_pid = socket.pid();
            let outcome = follow_inbox(
                binary_pid,
                &mut connector,
                since,
                &mut |pause| wait(pause),
                &mut |connection| {
                    (session.record)(match connection {
                        InboxConnection::Opened => BridgeEvent::InboxConnected { binary_pid },
                        InboxConnection::Closed => BridgeEvent::InboxClosed { binary_pid },
                    });
                },
                &mut |frame| {
                    session.deliver_from_socket(&socket, frame);
                },
            );
            let Err(error) = outcome;
            session.record_lost_inbox(socket.clone(), error);
            lock(&session.followed_sockets).remove(socket.path());
        }));
    }
}

/// Names the directory Claude Code keeps its settings, session registry and transcripts in.
fn claude_config_directory(
    claude_config_dir: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    claude_config_dir
        .map(Path::to_path_buf)
        .or_else(|| home.map(|home| home.join(CLAUDE_DIRECTORY)))
}

/// Lists the user, project and local settings files in the order Claude Code reads them.
fn settings_file_paths(user_config_dir: Option<PathBuf>, project_dir: &Path) -> Vec<PathBuf> {
    let project_claude_dir = project_dir.join(CLAUDE_DIRECTORY);
    user_config_dir
        .into_iter()
        .map(|directory| directory.join(SETTINGS_FILE))
        .chain([
            project_claude_dir.join(SETTINGS_FILE),
            project_claude_dir.join(LOCAL_SETTINGS_FILE),
        ])
        .collect()
}

/// The settings files read, and the paths of those that could not be read.
#[derive(Default)]
struct SettingsRead {
    files: Vec<SettingsFile>,
    unreadable: Vec<PathBuf>,
}

/// Tells whether a path names a non-hidden JSON file.
fn is_visible_settings_file(path: &Path) -> bool {
    path.extension().and_then(|extension| extension.to_str()) == Some(SETTINGS_EXTENSION)
        && !path
            .file_name()
            .and_then(|name| name.to_str())
            .is_none_or(|name| name.starts_with(HIDDEN_FILE_PREFIX))
}

/// Lists the managed settings file and then the visible JSON files of its drop-in directory in name order, noting an unreadable drop-in directory.
fn managed_settings_paths(
    list_directory: impl FnOnce(&Path) -> io::Result<Vec<PathBuf>>,
    directory: &Path,
    unreadable: &mut Vec<PathBuf>,
) -> Vec<PathBuf> {
    let drop_in_directory = directory.join(MANAGED_DROP_IN_DIRECTORY);
    let mut drop_ins = match list_directory(&drop_in_directory) {
        Ok(listing) => listing
            .into_iter()
            .filter(|path| is_visible_settings_file(path))
            .collect(),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(_) => {
            unreadable.push(drop_in_directory);
            Vec::new()
        }
    };
    drop_ins.sort();
    std::iter::once(directory.join(MANAGED_SETTINGS_FILE))
        .chain(drop_ins)
        .collect()
}

/// Reads every managed settings file, separating the unreadable ones.
fn read_managed_settings(
    read_text: impl Fn(&Path) -> io::Result<String>,
    list_directory: impl FnOnce(&Path) -> io::Result<Vec<PathBuf>>,
    directory: &Path,
) -> SettingsRead {
    let mut unreadable = Vec::new();
    let paths = managed_settings_paths(list_directory, directory, &mut unreadable);
    let mut managed = read_settings(read_text, paths);
    unreadable.append(&mut managed.unreadable);
    managed.unreadable = unreadable;
    managed
}

/// Reads each settings file that exists, separating the unreadable ones.
fn read_settings(
    read_text: impl Fn(&Path) -> io::Result<String>,
    paths: Vec<PathBuf>,
) -> SettingsRead {
    let mut settings = SettingsRead::default();
    for path in paths {
        match read_text(&path) {
            Ok(text) => settings.files.push(SettingsFile { path, text }),
            Err(source) if source.kind() == io::ErrorKind::NotFound => {}
            Err(_) => settings.unreadable.push(path),
        }
    }
    settings
}

/// Tells whether the session messaging socket is unset, missing or present.
fn messaging_socket_state(
    socket: Option<&Path>,
    exists: impl FnOnce(&Path) -> bool,
) -> MessagingSocket {
    match socket {
        None => MessagingSocket::Unset,
        Some(path) if exists(path) => MessagingSocket::Present(path.to_path_buf()),
        Some(path) => MessagingSocket::Missing(path.to_path_buf()),
    }
}

/// Makes the checks of its directories that a bridge makes before it serves, in its order and with its functions, creating and changing nothing.
fn judge_directories_of_a_bridge(
    tracing: Tracing,
    environment: &Environment,
    read_variable: &impl Fn(Variable) -> Option<OsString>,
    files: &impl Files,
) -> Result<(), CommandError> {
    judge_trace_directories(tracing, read_variable, &|directory| {
        files.refuse_unsafe_directory(directory)
    })?;
    environment.required_claude_config_directory()?;
    prepare_config_directory(
        environment.xdg_config_home.as_deref(),
        environment.home.as_deref(),
        |directory| files.refuse_unsafe_directory(directory),
    )?;
    require_usable_runtime_directory(&environment.runtime_inputs(files.user_id()), |directory| {
        files.entry_facts(directory)
    })
}

/// Gathers the doctor inputs, writes the report to the output and tells whether every check passed.
fn run_doctor_command(
    environment: &Environment,
    read_variable: &impl Fn(Variable) -> Option<OsString>,
    working_dir: &Path,
    files: &impl Files,
    processes: &impl ProcessTable,
    reach_inbox: &impl Fn(&BinarySocket) -> Result<(), InboxNotReached>,
    output: &mut impl Write,
) -> Result<bool, CommandError> {
    let own = read_settings(
        |path| files.read_text(path),
        settings_file_paths(environment.claude_config_directory(), working_dir),
    );
    let managed = read_managed_settings(
        |path| files.read_text(path),
        |directory| files.list_directory(directory),
        Path::new(MANAGED_SETTINGS_DIRECTORY),
    );
    let tracing = tracing_common_to_hooked_bridges(own.files.iter().chain(&managed.files));
    let inputs = DoctorInputs {
        own_pid: environment.own_pid,
        messaging_socket: messaging_socket_state(
            environment.messaging_socket.as_deref(),
            |socket| files.exists(socket),
        ),
        bridge_has_session_access: environment.session_access().is_ok(),
        inside_claude_code: environment.inside_claude_code,
        settings_files: own.files,
        managed_settings: managed.files,
        unreadable_settings: [own.unreadable, managed.unreadable].concat(),
        claude_config_directory: environment.claude_config_directory(),
        project_directory: working_dir.to_path_buf(),
        runtime_inputs: environment.runtime_inputs(files.user_id()),
        bridge_refusal: judge_directories_of_a_bridge(tracing, environment, read_variable, files)
            .err()
            .map(|refusal| refusal.to_string()),
    };
    let report = run_doctor(
        &inputs,
        processes,
        &|path: &Path| files.read_text(path),
        &|path: &Path| files.read_state_text(path).ok(),
        &|path: &Path| files.entry_facts(path),
        reach_inbox,
    );
    writeln!(output, "{report}").map_err(CommandError::ReportUnwritable)?;
    Ok(report.all_passed())
}

/// Maps a command outcome to its exit status, recording a failure's message alone.
fn exit_code_of(outcome: Result<bool, CommandError>, record: &RunRecord) -> ExitCode {
    match outcome {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(EXIT_CHECK_FAILED),
        Err(error) => {
            record(BridgeEvent::CommandFailed(error));
            ExitCode::from(EXIT_FAILURE)
        }
    }
}

/// The run record written to the error output and, when there is one, into the debug trace, a failed write to the error output dropped because nothing remains to report it to.
fn run_record_on<Errors: Write + Send + 'static>(
    errors: Arc<Mutex<Errors>>,
    trace: Option<Arc<DebugTrace>>,
) -> RunRecord {
    Arc::new(move |event| {
        if let Some(line) = event.run_record_line() {
            drop(writeln!(lock(&errors), "{line}"));
        }
        if let Some(trace) = &trace {
            trace.record(&event);
        }
    })
}

/// Serves the harness process under the tracing asked for, or without a trace where the disk cannot take one, recording every event on the error output and, under `--debug`, in the events file it names first, and gives the exit status.
fn run_command<S, B, C, F>(
    harness_pid: Pid,
    tracing: Tracing,
    trace_inputs: &TraceInputs<'_>,
    errors: Arc<Mutex<impl Write + Send + 'static>>,
    bridge_effects: impl FnOnce(RunRecord) -> Result<BridgeEffects<S, C, F>, CommandError>,
    processes: &impl ProcessTable,
) -> ExitCode
where
    S: UnixStreamConnector + Send + 'static,
    B: UnixStreamConnector<Stream: PeerProcess> + Send + 'static,
    C: Fn(PathBuf) -> B,
    F: Files + Send + Sync + 'static,
{
    let trace = match DebugTrace::start(tracing, trace_inputs) {
        Ok(trace) => trace.map(Arc::new),
        Err(CommandError::TraceRefused(refused)) if !refused.names_an_unsafe_directory() => {
            run_record_on(Arc::clone(&errors), None)(BridgeEvent::TraceNotStarted(refused));
            None
        }
        Err(error) => return exit_code_of(Err(error), &run_record_on(errors, None)),
    };
    if let Some(trace) = &trace {
        drop(writeln!(lock(&errors), "{}", trace.announcement()));
    }
    let record = run_record_on(Arc::clone(&errors), trace.clone());
    record(BridgeEvent::Started { harness_pid });
    let outcome = bridge_effects(Arc::clone(&record))
        .and_then(|effects| ServingBridge::serve(harness_pid, effects, processes))
        .map(|outcome| {
            if let BridgeOutcome::AlreadyServed { bridge_pid } = outcome {
                record(BridgeEvent::AlreadyServed {
                    bridge_pid,
                    harness_pid,
                });
            }
            true
        });
    let status = exit_code_of(outcome, &record);
    let standard_error = run_record_on(errors, None);
    for unfinished in trace.map(|trace| trace.finish()).unwrap_or_default() {
        standard_error(unfinished);
    }
    status
}

/// Draws a run id's bytes from the operating system's secure random source.
fn secure_random_run_id() -> io::Result<[u8; RUN_ID_BYTES]> {
    let mut run_id = [0; RUN_ID_BYTES];
    fs::File::open(SECURE_RANDOM_DEVICE)?.read_exact(&mut run_id)?;
    Ok(run_id)
}

/// The trace's clocks, both read on each line: milliseconds since `started`, and milliseconds since the Unix epoch, a reading before it taken as the epoch.
fn trace_clocks_since(started: Instant) -> TraceClocks {
    TraceClocks {
        monotonic_ms: Arc::new(move || {
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
        }),
        wall_ms: Arc::new(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| {
                    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
                })
        }),
    }
}

/// The files a command works on once no variable of the environment holds a line with a secret in it where another thing belongs.
fn files_of_a_checked_environment() -> Result<OperatingSystemFiles, CommandError> {
    require_no_misplaced_secret_line(process_variable)
        .map_err(CommandError::SecretLineMisplaced)?;
    OperatingSystemFiles::of_this_process()
}

/// Runs the subcommand named on the command line and exits with its status.
fn main() -> ExitCode {
    forbid_core_dumps();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let errors = Arc::new(Mutex::new(std::io::stderr()));
    let record = run_record_on(Arc::clone(&errors), None);
    let environment = read_environment();
    match parse_command(&arguments) {
        Some(Command::Run {
            harness_pid,
            tracing,
        }) => match files_of_a_checked_environment() {
            Err(error) => exit_code_of(Err(error), &record),
            Ok(files) => run_command(
                harness_pid,
                tracing,
                &TraceInputs {
                    environment: &process_variable,
                    draw_run_id: &secure_random_run_id,
                    create_private_directory: &|path| files.create_private_directory(path),
                    effects: TraceEffects::of_the_operating_system(trace_clocks_since(
                        environment.started,
                    )),
                    bounds: TraceBounds::SPEC,
                },
                errors,
                |record| bridge_effects(&environment, files, record),
                &SystemProcessTable,
            ),
        },
        Some(Command::RunHelp) => {
            let outcome = writeln!(std::io::stdout(), "{}", run_help())
                .map(|()| true)
                .map_err(CommandError::HelpUnwritable);
            exit_code_of(outcome, &record)
        }
        Some(Command::Version) => {
            let outcome = writeln!(
                std::io::stdout(),
                "{BRIDGE_EXECUTABLE_NAME} {}",
                env!("CARGO_PKG_VERSION")
            )
            .map(|()| true)
            .map_err(CommandError::VersionUnwritable);
            exit_code_of(outcome, &record)
        }
        Some(Command::Doctor) => {
            let outcome = files_of_a_checked_environment().and_then(|files| {
                let working_dir =
                    std::env::current_dir().map_err(CommandError::WorkingDirectoryUnreadable)?;
                run_doctor_command(
                    &environment,
                    &process_variable,
                    &working_dir,
                    &files,
                    &SystemProcessTable,
                    &|socket: &BinarySocket| {
                        let mut connector = PathSocketConnector::new(socket.path().to_owned());
                        connect_to_inbox_of(socket.pid(), &mut connector).map(drop)
                    },
                    &mut std::io::stdout(),
                )
            });
            exit_code_of(outcome, &record)
        }
        None => {
            record(BridgeEvent::UsageRefused);
            ExitCode::from(EXIT_USAGE)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alive_event::BRIDGE_ALIVE_EVENT;
    use crate::seeded::next_below;
    use estafette_bridge_claude::discover::{ExecutablePath, ProcessEntry};
    use estafette_private_entry::EntryKind;
    use estafette_trace_reader::{TraceLine, stopped_trace_lines_of};
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, BTreeSet, VecDeque};
    use std::ops::Range;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::net::UnixStream;
    use std::sync::Condvar;

    fn silent_record() -> RunRecord {
        Arc::new(|_event| {})
    }

    fn arguments(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn spec_3_12_the_hook_command_line_starts_the_bridge_for_its_parent_pid() {
        assert_eq!(
            parse_command(&arguments(&["run", "4242"])),
            Some(Command::Run {
                harness_pid: Pid(4242),
                tracing: Tracing::Debug,
            })
        );
    }

    #[test]
    fn observability_decision_1_run_takes_the_debug_flag_pair_after_the_pid_and_writes_the_trace_unless_told_not_to()
     {
        for (words, tracing) in [
            (&["run", "4242"][..], Tracing::Debug),
            (&["run", "4242", "--debug"], Tracing::Debug),
            (&["run", "4242", "--no-debug"], Tracing::NoDebug),
        ] {
            assert_eq!(
                parse_command(&arguments(words)),
                Some(Command::Run {
                    harness_pid: Pid(4242),
                    tracing,
                }),
                "{words:?}"
            );
        }
    }

    #[test]
    fn spec_3_12_the_word_doctor_selects_the_doctor_command() {
        assert_eq!(
            parse_command(&arguments(&["doctor"])),
            Some(Command::Doctor)
        );
    }

    #[test]
    fn observability_decision_3_the_help_of_run_states_what_the_trace_writes_where_that_it_is_safe_to_post_and_its_bounds()
     {
        assert_eq!(
            parse_command(&arguments(&["run", "--help"])),
            Some(Command::RunHelp)
        );
        let help = run_help();
        for stated in [
            "usage: estafette-bridge-claude run <session-pid> [--debug | --no-debug]",
            "--debug ",
            "--no-debug ",
            &estafette_trace::TraceDirectory::described(),
            "<start>-<run>-bridge.events.jsonl",
            "safe to post",
            "64 MiB",
            ".1 file",
            "128 MiB",
            "1 GiB",
            "10 minutes",
            "CLAUDE_CODE_MESSAGING_SOCKET",
            "CLAUDE_CODE_MESSAGING_TOKEN",
        ] {
            assert!(help.contains(stated), "{stated:?} missing from:\n{help}");
        }
    }

    #[test]
    fn claude_code_plugin_6_the_help_of_run_says_when_a_bridge_ends_beside_another_and_which_one_stays()
     {
        let help = run_help();

        assert!(
            help.contains(
                "When another bridge serves the session, exits 0 after 2 or 4 seconds; of bridges that start together, the one with the lowest process id stays."
            ),
            "{help}"
        );
        assert!(!help.contains("at once"), "{help}");
    }

    #[test]
    fn claude_code_plugin_8_the_help_of_run_says_what_ends_a_bridge_that_cannot_read_the_process_table()
     {
        let help = run_help();

        assert!(
            help.contains(
                "until that process exits, or, while the process table cannot be read, until the session's messaging socket is gone:"
            ),
            "{help}"
        );
    }

    #[test]
    fn spec_3_12_anything_else_is_refused_with_the_usage() {
        for refused in [
            &[][..],
            &["run"],
            &["run", "not-a-pid"],
            &["run", "-5"],
            &["run", "--no-debug", "4242"],
            &["run", "4242", "--debug", "--no-debug"],
            &["run", "4242", "--no-debug", "--no-debug"],
            &["run", "4242", "--verbose"],
            &["doctor", "--no-debug"],
            &["doctor", "--project-dir", "/work"],
            &["doctor", "extra"],
            &["serve"],
        ] {
            assert_eq!(parse_command(&arguments(refused)), None, "{refused:?}");
        }
    }

    struct FixedProcessTable(Vec<ProcessEntry>);

    impl ProcessTable for FixedProcessTable {
        fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
            Ok(self.0.clone())
        }
    }

    fn bare_environment() -> Environment {
        Environment {
            messaging_socket: None,
            messaging_token: None,
            inside_claude_code: false,
            home: None,
            xdg_config_home: None,
            claude_config_dir: None,
            xdg_runtime_dir: None,
            temporary_dir: PathBuf::from("/tmp"),
            own_pid: Pid(900),
            started: Instant::now(),
        }
    }

    fn bridge_process(pid: u32, harness_pid: &str) -> ProcessEntry {
        ProcessEntry {
            pid: Pid(pid),
            parent_pid: Pid(1),
            executable: ExecutablePath::from_path_unless_empty(
                "/opt/bin/estafette-bridge-claude".to_owned(),
            ),
            arguments: vec!["run".to_owned(), harness_pid.to_owned()],
        }
    }

    struct DownConnector;

    impl UnixStreamConnector for DownConnector {
        type Stream = UnixStream;

        fn connect(&mut self) -> io::Result<UnixStream> {
            Err(io::Error::other("down"))
        }
    }

    type SpawnedTasks = Arc<Mutex<Vec<Task>>>;
    type ErrorMessages = Arc<Mutex<Vec<String>>>;

    struct Wiring {
        effects: BridgeEffects<DownConnector, Box<dyn Fn(PathBuf) -> DownConnector>, StandInFiles>,
        factory_paths: Arc<Mutex<Vec<PathBuf>>>,
        spawned: SpawnedTasks,
        errors: ErrorMessages,
        writes: Arc<Mutex<Vec<(PathBuf, String)>>>,
    }

    const TEST_TEMPORARY_DIR: &str = "/var/tmp";
    const SESSION_SOCKET: &str = "/tmp/session.sock";
    const SESSION_SOCKET_MODE: u32 = 0o600;

    fn session_socket_facts() -> EntryFacts {
        EntryFacts {
            kind: EntryKind::Other,
            owner_user_id: USER_OF_WIRING,
            permission_bits: SESSION_SOCKET_MODE,
        }
    }

    fn wiring() -> Wiring {
        let factory_paths = Arc::new(Mutex::new(Vec::new()));
        let spawned: SpawnedTasks = Arc::default();
        let errors: ErrorMessages = Arc::default();
        let recorded_paths = Arc::clone(&factory_paths);
        let recorded_tasks = Arc::clone(&spawned);
        let recorded_errors = Arc::clone(&errors);
        let files = StandInFiles::default();
        lock(&files.entries).insert(PathBuf::from(SESSION_SOCKET), session_socket_facts());
        let writes = Arc::clone(&files.writes);
        Wiring {
            effects: BridgeEffects {
                own_pid: Pid(900),
                runtime_inputs: RuntimeDirectoryInputs {
                    xdg_runtime_dir: Some(PathBuf::from("/run/user/1000")),
                    temporary_dir: PathBuf::from(TEST_TEMPORARY_DIR),
                    user_id: 1000,
                },
                session_socket: PathBuf::from(SESSION_SOCKET),
                session_connector: DownConnector,
                session_token: "token".to_owned(),
                claude_config_directory: PathBuf::from(CLAUDE_CONFIG_DIRECTORY),
                connect_binary_socket: Box::new(move |socket_path| {
                    lock(&recorded_paths).push(socket_path);
                    DownConnector
                }),
                files,
                elapsed: Arc::new(|| Duration::ZERO),
                record: Arc::new(move |event| {
                    lock(&recorded_errors).extend(event.run_record_line());
                }),
                spawn: Arc::new(move |task| {
                    lock(&recorded_tasks).push(task);
                }),
                wait: Arc::new(|_| {}),
            },
            factory_paths,
            spawned,
            errors,
            writes,
        }
    }

    const DROPPED_FRAMES_FILE: &str = "/var/tmp/estafette-bridge-claude-100.dropped-frames";

    fn written_counts(writes: &Mutex<Vec<(PathBuf, String)>>) -> Vec<String> {
        lock(writes)
            .iter()
            .filter(|(path, _)| path == Path::new(DROPPED_FRAMES_FILE))
            .map(|(_, text)| text.clone())
            .collect()
    }

    #[test]
    fn spec_3_12_a_second_start_for_the_same_harness_leaves_the_running_bridge_alone() {
        let running = FixedProcessTable(vec![
            bridge_process(900, &HARNESS_PID.to_string()),
            bridge_process(701, "999"),
            bridge_process(700, &HARNESS_PID.to_string()),
        ]);
        let wiring = wiring();
        assert_eq!(
            ServingBridge::serve(HARNESS_PID, wiring.effects, &running).expect("guarded start"),
            BridgeOutcome::AlreadyServed {
                bridge_pid: Pid(700)
            }
        );
        assert_eq!(lock(&wiring.spawned).len(), 0);
    }

    #[test]
    fn spec_3_12_a_start_beside_a_bridge_of_another_harness_serves_its_own() {
        let running = FixedProcessTable(vec![
            bridge_process(900, &HARNESS_PID.to_string()),
            bridge_process(701, "999"),
        ]);
        let wiring = wiring();
        assert_eq!(
            ServingBridge::serve(HARNESS_PID, wiring.effects, &running).expect("start"),
            BridgeOutcome::SessionEnded
        );
    }

    #[test]
    fn observability_decision_1_a_bridge_started_with_either_debug_flag_still_guards_its_harness_against_a_second_start()
     {
        for flag in ["--debug", "--no-debug"] {
            let mut flagged_bridge = bridge_process(700, &HARNESS_PID.to_string());
            flagged_bridge.arguments.push(flag.to_owned());
            let running = FixedProcessTable(vec![bridge_process(900, "100"), flagged_bridge]);
            let wiring = wiring();
            assert_eq!(
                ServingBridge::serve(HARNESS_PID, wiring.effects, &running).expect("guarded start"),
                BridgeOutcome::AlreadyServed {
                    bridge_pid: Pid(700)
                },
                "{flag}"
            );
        }
    }

    /// When a bridge process appears in the process table, how long after that it first reads the table, and which of its readings fail, counted from 0.
    #[derive(Clone, Debug)]
    struct BridgeStart {
        pid: Pid,
        appears_at: Duration,
        first_look_after: Duration,
        failed_readings: BTreeSet<usize>,
    }

    /// Who runs, who waits and what the clock reads among bridges that run one at a time.
    struct Turns {
        now: Duration,
        wakes: BTreeMap<Pid, Duration>,
        running: Option<Pid>,
        listed: BTreeMap<Pid, Range<Duration>>,
    }

    impl Turns {
        fn hand_to_the_next_to_wake(&mut self) {
            let next = self
                .wakes
                .iter()
                .min_by_key(|(pid, wakes_at)| (**wakes_at, **pid))
                .map(|(pid, wakes_at)| (*pid, *wakes_at));
            self.running = next.map(|(pid, _)| pid);
            if let Some((pid, wakes_at)) = next {
                self.wakes.remove(&pid);
                self.now = self.now.max(wakes_at);
            }
        }
    }

    /// Several bridges of one harness, one running at a time in the order they wake and, at one instant, in the order of their pids, on a clock their pauses alone move.
    struct OneMachine {
        turns: Mutex<Turns>,
        turn_passed: Condvar,
    }

    impl OneMachine {
        fn with(starts: &[BridgeStart]) -> Arc<Self> {
            let mut turns = Turns {
                now: Duration::ZERO,
                wakes: starts
                    .iter()
                    .map(|start| {
                        (
                            start.pid,
                            start.appears_at.saturating_add(start.first_look_after),
                        )
                    })
                    .collect(),
                running: None,
                listed: starts
                    .iter()
                    .map(|start| (start.pid, start.appears_at..Duration::MAX))
                    .collect(),
            };
            turns.hand_to_the_next_to_wake();
            Arc::new(Self {
                turns: Mutex::new(turns),
                turn_passed: Condvar::new(),
            })
        }

        fn now(&self) -> Duration {
            lock(&self.turns).now
        }

        fn wait_for_the_turn_of(&self, pid: Pid) {
            drop(
                self.turn_passed
                    .wait_while(lock(&self.turns), |turns| turns.running != Some(pid))
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }

        fn pause(&self, pid: Pid, pause: Duration) {
            {
                let mut turns = lock(&self.turns);
                let wakes_at = turns.now.saturating_add(pause);
                turns.wakes.insert(pid, wakes_at);
                turns.hand_to_the_next_to_wake();
            }
            self.turn_passed.notify_all();
            self.wait_for_the_turn_of(pid);
        }

        fn processes(&self) -> Vec<ProcessEntry> {
            let turns = lock(&self.turns);
            if turns.now >= HARNESS_EXITS_AT {
                return Vec::new();
            }
            turns
                .listed
                .iter()
                .filter(|(_, listed)| listed.contains(&turns.now))
                .map(|(pid, _)| bridge_process(pid.0, &HARNESS_PID.to_string()))
                .chain([harness_entry()])
                .collect()
        }
    }

    /// The process table as a bridge on the machine reads it, with the readings that fail.
    struct TableOfOneMachine<'a> {
        machine: &'a OneMachine,
        failed_readings: &'a BTreeSet<usize>,
        readings: Cell<usize>,
    }

    impl ProcessTable for TableOfOneMachine<'_> {
        fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
            let reading = self.readings.replace(self.readings.get().saturating_add(1));
            if self.failed_readings.contains(&reading) {
                Err(ProcessTableError::MalformedListingLine)
            } else {
                Ok(self.machine.processes())
            }
        }
    }

    const EXIT_TAKES: Duration = Duration::from_millis(20);

    /// The life of one bridge process, which hands its turn on when it is dropped and leaves the process table once its exit is done.
    struct BridgeLife {
        pid: Pid,
        machine: Arc<OneMachine>,
    }

    impl Drop for BridgeLife {
        fn drop(&mut self) {
            {
                let mut turns = lock(&self.machine.turns);
                let gone_at = turns.now.saturating_add(EXIT_TAKES);
                if let Some(listed) = turns.listed.get_mut(&self.pid) {
                    listed.end = gone_at;
                }
                turns.hand_to_the_next_to_wake();
            }
            self.machine.turn_passed.notify_all();
        }
    }

    /// How one bridge ended and what the clock read then.
    type BridgeEnd = (BridgeOutcome, Duration);

    /// Serves the harness as one bridge of the machine from its first turn to its exit.
    fn end_of_one_bridge(start: &BridgeStart, machine: &Arc<OneMachine>) -> BridgeEnd {
        let pid = start.pid;
        machine.wait_for_the_turn_of(pid);
        let _life = BridgeLife {
            pid,
            machine: Arc::clone(machine),
        };
        let (clock, paused) = (Arc::clone(machine), Arc::clone(machine));
        let effects = BridgeEffects {
            own_pid: pid,
            elapsed: Arc::new(move || clock.now()),
            wait: Arc::new(move |pause| paused.pause(pid, pause)),
            ..wiring().effects
        };
        let table = TableOfOneMachine {
            machine,
            failed_readings: &start.failed_readings,
            readings: Cell::new(0),
        };
        let outcome = ServingBridge::serve(HARNESS_PID, effects, &table)
            .expect("a bridge on one machine runs");
        (outcome, machine.now())
    }

    fn ends_of_bridges_on_one_machine(starts: &[BridgeStart]) -> BTreeMap<Pid, BridgeEnd> {
        let machine = OneMachine::with(starts);
        let ends: Mutex<BTreeMap<Pid, BridgeEnd>> = Mutex::default();
        thread::scope(|scope| {
            for start in starts {
                scope.spawn(|| {
                    let end = end_of_one_bridge(start, &machine);
                    lock(&ends).insert(start.pid, end);
                });
            }
        });
        ends.into_inner().unwrap_or_else(PoisonError::into_inner)
    }

    const LOWER_PID: Pid = Pid(700);
    const PID_BETWEEN: Pid = Pid(800);
    const HIGHER_PID: Pid = Pid(900);
    const APART_IN_ONE_MOMENT: Duration = Duration::from_millis(14);

    fn bridge_start(pid: Pid, appears_at: Duration, first_look_after: Duration) -> BridgeStart {
        BridgeStart {
            pid,
            appears_at,
            first_look_after,
            failed_readings: BTreeSet::new(),
        }
    }

    #[test]
    fn claude_code_plugin_6_of_two_bridges_that_start_in_one_moment_the_one_with_the_lower_pid_stays()
     {
        for (lower_looks_after, higher_looks_after) in [
            (Duration::ZERO, APART_IN_ONE_MOMENT),
            (APART_IN_ONE_MOMENT, Duration::ZERO),
            (Duration::ZERO, Duration::ZERO),
        ] {
            let ends = ends_of_bridges_on_one_machine(&[
                bridge_start(LOWER_PID, Duration::ZERO, lower_looks_after),
                bridge_start(HIGHER_PID, Duration::ZERO, higher_looks_after),
            ]);

            assert_eq!(
                ends.values()
                    .map(|(outcome, _)| outcome)
                    .collect::<Vec<_>>(),
                [
                    &BridgeOutcome::SessionEnded,
                    &BridgeOutcome::AlreadyServed {
                        bridge_pid: LOWER_PID
                    },
                ],
                "{lower_looks_after:?} {higher_looks_after:?}"
            );
        }
    }

    const SERVING_SINCE_BEFORE: Duration = Duration::from_secs(9);

    #[test]
    fn claude_code_plugin_6_a_bridge_that_already_serves_stays_alone_whatever_the_pid_of_the_one_that_starts_beside_it()
     {
        for (serving, newcomer, polls_until_the_newcomer_ends) in
            [(LOWER_PID, HIGHER_PID, 1), (HIGHER_PID, LOWER_PID, 2)]
        {
            let ends = ends_of_bridges_on_one_machine(&[
                bridge_start(serving, Duration::ZERO, Duration::ZERO),
                bridge_start(newcomer, SERVING_SINCE_BEFORE, Duration::ZERO),
            ]);

            assert_eq!(
                ends.get(&serving).map(|(outcome, _)| outcome),
                Some(&BridgeOutcome::SessionEnded)
            );
            assert_eq!(
                ends.get(&newcomer),
                Some(&(
                    BridgeOutcome::AlreadyServed {
                        bridge_pid: serving
                    },
                    SERVING_SINCE_BEFORE.saturating_add(
                        POLL_INTERVAL.saturating_mul(polls_until_the_newcomer_ends)
                    )
                ))
            );
        }
    }

    #[test]
    fn claude_code_plugin_6_a_bridge_takes_the_place_of_another_that_ended_whoever_started_meanwhile()
     {
        for ended in [LOWER_PID, HIGHER_PID] {
            let own = if ended == LOWER_PID {
                HIGHER_PID
            } else {
                LOWER_PID
            };
            let own_entry = bridge_process(own.0, &HARNESS_PID.to_string());
            let ended_entry = bridge_process(ended.0, &HARNESS_PID.to_string());
            let newcomer_entry = bridge_process(PID_BETWEEN.0, &HARNESS_PID.to_string());
            let polls = SnapshotSequence(RefCell::new(vec![
                vec![harness_entry(), own_entry.clone(), ended_entry],
                vec![harness_entry(), own_entry.clone(), newcomer_entry],
                vec![harness_entry(), own_entry, mcp_binary(101)],
                Vec::new(),
            ]));
            let wiring = wiring();
            let effects = BridgeEffects {
                own_pid: own,
                ..wiring.effects
            };

            assert_eq!(
                ServingBridge::serve(HARNESS_PID, effects, &polls).expect("bridge runs"),
                BridgeOutcome::SessionEnded
            );
            assert_eq!(lock(&wiring.factory_paths).len(), 1, "{own} beside {ended}");
        }
    }

    const SEEDED_MOMENTS: u64 = 300;
    const FEWEST_BRIDGES: usize = 1;
    const BRIDGE_COUNTS: usize = 4;
    const PID_CHOICES: usize = 1000;
    const SPREADS_OF_THE_STARTS: usize = 2;
    const ONE_MOMENT_MS: usize = 10;
    const LAST_APPEARANCE_MS: usize = 10_000;
    const LONGEST_WAY_TO_THE_FIRST_LOOK_MS: usize = 900;

    const READINGS_THAT_MAY_FAIL: usize = 7;
    const FAILED_READING_COUNTS: usize = 4;

    /// None, one or several of a bridge's readings while it decides, by their numbers.
    fn drawn_failed_readings(state: &mut u64) -> BTreeSet<usize> {
        (0..next_below(state, FAILED_READING_COUNTS))
            .map(|_| next_below(state, READINGS_THAT_MAY_FAIL))
            .collect()
    }

    fn drawn_milliseconds(state: &mut u64, bound: usize) -> Duration {
        Duration::from_millis(u64::try_from(next_below(state, bound)).unwrap_or(0))
    }

    #[test]
    fn claude_code_plugin_6_however_many_bridges_start_and_whenever_exactly_one_serves_though_readings_fail()
     {
        for seed in 0..SEEDED_MOMENTS {
            let mut state = seed;
            let bridges = next_below(&mut state, BRIDGE_COUNTS).saturating_add(FEWEST_BRIDGES);
            let mut pids = BTreeSet::new();
            while pids.len() < bridges {
                pids.insert(Pid(u32::try_from(next_below(&mut state, PID_CHOICES))
                    .unwrap_or(0)
                    .saturating_add(HARNESS_PID.0)
                    .saturating_add(1)));
            }
            let (last_appearance_ms, longest_way_to_the_first_look_ms) =
                if next_below(&mut state, SPREADS_OF_THE_STARTS) == 0 {
                    (ONE_MOMENT_MS, ONE_MOMENT_MS)
                } else {
                    (LAST_APPEARANCE_MS, LONGEST_WAY_TO_THE_FIRST_LOOK_MS)
                };
            let starts: Vec<BridgeStart> = pids
                .iter()
                .map(|pid| BridgeStart {
                    pid: *pid,
                    appears_at: drawn_milliseconds(&mut state, last_appearance_ms),
                    first_look_after: drawn_milliseconds(
                        &mut state,
                        longest_way_to_the_first_look_ms,
                    ),
                    failed_readings: drawn_failed_readings(&mut state),
                })
                .collect();

            let serving = ends_of_bridges_on_one_machine(&starts)
                .into_values()
                .filter(|(outcome, _)| *outcome == BridgeOutcome::SessionEnded)
                .count();

            assert_eq!(serving, 1, "seed {seed}: {starts:?}");
        }
    }

    const LOOKS_OF_A_BRIDGE_THAT_DECIDES: usize = 3;
    const LONGEST_RUN_OF_FAILED_READINGS: usize = 24;

    #[test]
    fn claude_code_plugin_6_one_of_two_bridges_serves_however_many_readings_in_a_row_fail_at_one_look_of_either()
     {
        for failing in [LOWER_PID, HIGHER_PID] {
            for look in 0..LOOKS_OF_A_BRIDGE_THAT_DECIDES {
                for run in 1..=LONGEST_RUN_OF_FAILED_READINGS {
                    let starts = [LOWER_PID, HIGHER_PID].map(|pid| BridgeStart {
                        failed_readings: if pid == failing {
                            (look..look.saturating_add(run)).collect()
                        } else {
                            BTreeSet::new()
                        },
                        ..bridge_start(pid, Duration::ZERO, APART_IN_ONE_MOMENT)
                    });

                    let serving = ends_of_bridges_on_one_machine(&starts)
                        .into_values()
                        .filter(|(outcome, _)| *outcome == BridgeOutcome::SessionEnded)
                        .count();

                    assert_eq!(serving, 1, "{failing} fails {run} in a row at look {look}");
                }
            }
        }
    }

    #[test]
    fn observability_decision_5_each_run_id_is_drawn_afresh_from_the_secure_random_source() {
        let first = secure_random_run_id().expect("first draw");
        let second = secure_random_run_id().expect("second draw");
        assert_ne!(first, second);
        assert_ne!(first, [0; RUN_ID_BYTES]);
    }

    const USER_THE_PROCESS_RUNS_AS: u32 = 4242;

    fn runtime_user_id_for(environment: Environment) -> Result<u32, String> {
        let environment = Environment {
            messaging_socket: Some(PathBuf::from("/tmp/session.sock")),
            messaging_token: Some("token".to_owned()),
            claude_config_dir: Some(PathBuf::from(CLAUDE_CONFIG_DIRECTORY)),
            ..environment
        };
        let files = StandInFiles {
            user: Some(USER_THE_PROCESS_RUNS_AS),
            ..StandInFiles::default()
        };
        bridge_effects(&environment, files, silent_record())
            .map(|effects| effects.runtime_inputs.user_id)
            .map_err(|error| error.to_string())
    }

    #[test]
    fn spec_3_3_the_runtime_directory_user_id_is_the_user_the_process_runs_as_whatever_directory_core_resolves()
     {
        let with_config_base = Environment {
            xdg_config_home: Some(PathBuf::from("/cfg")),
            home: Some(PathBuf::from("/home/ana")),
            ..bare_environment()
        };
        let under_home = Environment {
            home: Some(PathBuf::from("/home/ana")),
            ..bare_environment()
        };
        for environment in [with_config_base, under_home] {
            assert_eq!(
                runtime_user_id_for(environment),
                Ok(USER_THE_PROCESS_RUNS_AS)
            );
        }
    }

    #[test]
    fn spec_3_3_without_xdg_config_home_and_home_the_bridge_refuses_with_the_message_core_gives() {
        assert_eq!(
            runtime_user_id_for(bare_environment()),
            Err("XDG_CONFIG_HOME and HOME are both unset or empty: set one of them".to_owned())
        );
    }

    const CORE_PRIVATE_DIRECTORY_MODE: u32 = 0o700;
    const HARNESS_PID: Pid = Pid(100);

    #[test]
    fn spec_3_3_a_bridge_starting_before_core_creates_the_missing_config_directory_as_core_does() {
        let scratch = scratch_directory("config-creation");
        let config_directory = scratch.join("missing-base").join(PRODUCT_NAME);
        let environment = Environment {
            messaging_socket: Some(PathBuf::from("/tmp/session.sock")),
            messaging_token: Some("token".to_owned()),
            claude_config_dir: Some(PathBuf::from(CLAUDE_CONFIG_DIRECTORY)),
            xdg_config_home: Some(scratch.join("missing-base")),
            ..bare_environment()
        };
        let effects = bridge_effects(
            &environment,
            OperatingSystemFiles::of_this_process().unwrap(),
            silent_record(),
        )
        .unwrap_or_else(|error| panic!("the bridge refused to start: {error}"));
        let metadata = fs::metadata(&config_directory).expect("config directory created");
        assert_eq!(
            metadata.permissions().mode() & 0o777,
            CORE_PRIVATE_DIRECTORY_MODE
        );
        assert_eq!(effects.runtime_inputs.user_id, metadata.uid());
        crate::remove_scratch::remove_scratch(&scratch).expect("cleanup");
    }

    #[test]
    fn session_from_what_it_is_handed_decision_3_a_config_directory_the_disk_cannot_take_is_told_once_and_gone_without()
     {
        let environment = Environment {
            messaging_socket: Some(PathBuf::from("/tmp/session.sock")),
            messaging_token: Some("token".to_owned()),
            claude_config_dir: Some(PathBuf::from(CLAUDE_CONFIG_DIRECTORY)),
            xdg_config_home: Some(PathBuf::from("/cfg")),
            ..bare_environment()
        };
        let mut files = StandInFiles::default();
        files.creation_failures.insert(
            PathBuf::from("/cfg/estafette"),
            io::ErrorKind::PermissionDenied,
        );
        let told: Arc<Mutex<Vec<String>>> = Arc::default();
        let record: RunRecord = {
            let told = Arc::clone(&told);
            Arc::new(move |event| lock(&told).extend(event.run_record_line()))
        };

        let effects = bridge_effects(&environment, files, record).unwrap();

        assert_eq!(effects.session_token, "token");
        assert_eq!(
            *lock(&told),
            [
                "no configuration directory is made: cannot create /cfg/estafette: permission denied; the bridge serves without it"
            ]
        );
    }

    #[test]
    fn spec_3_12_a_bridge_with_the_socket_but_no_token_names_the_token_variable() {
        let environment = Environment {
            messaging_socket: Some(PathBuf::from("/tmp/session.sock")),
            ..bare_environment()
        };
        assert!(matches!(
            bridge_effects(&environment, StandInFiles::default(), silent_record()),
            Err(CommandError::MissingVariable(MESSAGING_TOKEN_VARIABLE))
        ));
    }

    #[test]
    fn spec_3_12_the_bridge_needs_the_session_socket_and_token_before_it_starts() {
        assert!(matches!(
            bridge_effects(
                &bare_environment(),
                OperatingSystemFiles::of_this_process().unwrap(),
                silent_record()
            ),
            Err(CommandError::MissingVariable(MESSAGING_SOCKET_VARIABLE))
        ));
    }

    struct SnapshotSequence(RefCell<Vec<Vec<ProcessEntry>>>);

    impl ProcessTable for SnapshotSequence {
        fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
            let mut remaining = self.0.borrow_mut();
            Ok(if remaining.len() > 1 {
                remaining.remove(0)
            } else {
                remaining.first().cloned().unwrap_or_default()
            })
        }
    }

    fn mcp_binary(pid: u32) -> ProcessEntry {
        ProcessEntry {
            pid: Pid(pid),
            parent_pid: HARNESS_PID,
            executable: ExecutablePath::from_path_unless_empty("/usr/bin/estafette".to_owned()),
            arguments: vec!["mcp".to_owned()],
        }
    }

    #[test]
    fn spec_3_12_the_bridge_follows_each_binary_socket_once_however_many_polls_see_it() {
        let harness = harness_entry();
        let with_two_binaries = vec![harness, mcp_binary(101), mcp_binary(102)];
        let polls = SnapshotSequence(RefCell::new(vec![
            with_two_binaries.clone(),
            with_two_binaries.clone(),
            with_two_binaries,
            Vec::new(),
        ]));
        let wiring = wiring();
        assert_eq!(
            ServingBridge::serve(HARNESS_PID, wiring.effects, &polls).expect("bridge runs"),
            BridgeOutcome::SessionEnded
        );
        assert_eq!(
            *lock(&wiring.factory_paths),
            [
                PathBuf::from("/run/user/1000/estafette-1000/101.sock"),
                PathBuf::from("/run/user/1000/estafette-1000/102.sock"),
            ]
        );
        assert_eq!(lock(&wiring.spawned).len(), 2);
        assert_eq!(written_counts(&wiring.writes), ["0 0 0"]);
    }

    #[test]
    fn spec_3_12_a_binary_socket_that_cannot_be_reached_is_reported() {
        let harness = harness_entry();
        let running = vec![harness, mcp_binary(101)];
        let polls = SnapshotSequence(RefCell::new(vec![running.clone(), running, Vec::new()]));
        let wiring = wiring();
        ServingBridge::serve(HARNESS_PID, wiring.effects, &polls).expect("bridge runs");
        let task = lock(&wiring.spawned).pop().expect("one follower spawned");
        task();
        assert_eq!(
            lock(&wiring.errors).last().map(String::as_str),
            Some(
                "/run/user/1000/estafette-1000/101.sock: cannot connect to the inbox socket: down"
            )
        );
    }

    type SinceLines = Arc<Mutex<Vec<String>>>;

    const RUNTIME_DIRECTORY_OF_WIRING: &str = "/run/user/1000/estafette-1000";
    const GROUP_OTHER_READABLE_DIRECTORY_MODE: u32 = 0o755;
    const PRIVATE_RUNTIME_DIRECTORY_MODE: u32 = 0o700;
    const USER_OF_WIRING: u32 = 1000;

    fn directory_facts(permission_bits: u32) -> EntryFacts {
        EntryFacts {
            kind: EntryKind::Directory,
            owner_user_id: USER_OF_WIRING,
            permission_bits,
        }
    }

    fn harness_entry() -> ProcessEntry {
        ProcessEntry {
            pid: HARNESS_PID,
            parent_pid: Pid(1),
            executable: ExecutablePath::from_path_unless_empty("/usr/bin/claude".to_owned()),
            arguments: Vec::new(),
        }
    }

    const REFUSED_RUNTIME_DIRECTORY_MESSAGE: &str = "/run/user/1000/estafette-1000 already exists and is mode 0755, which grants access to group or other; it must be a directory of yours with no access for group or other: run `chmod 700 '/run/user/1000/estafette-1000'`";

    #[test]
    fn spec_3_3_the_bridge_refuses_at_its_start_a_runtime_directory_granting_access_to_group_and_other_runtime_directory_is_private_or_refused()
     {
        let wiring = wiring();
        lock(&wiring.effects.files.entries).insert(
            PathBuf::from(RUNTIME_DIRECTORY_OF_WIRING),
            directory_facts(GROUP_OTHER_READABLE_DIRECTORY_MODE),
        );
        let polls = SnapshotSequence(RefCell::new(vec![
            vec![harness_entry(), mcp_binary(101)],
            Vec::new(),
        ]));

        let outcome = ServingBridge::serve(HARNESS_PID, wiring.effects, &polls);

        assert_eq!(
            outcome.err().map(|error| error.to_string()),
            Some(REFUSED_RUNTIME_DIRECTORY_MESSAGE.to_owned())
        );
        assert_eq!(*lock(&wiring.factory_paths), Vec::<PathBuf>::new());
        assert_eq!(lock(&wiring.spawned).len(), 0);
    }

    const LISTING_OF_THE_SECOND_POLL: usize = 3;

    #[test]
    fn spec_3_3_the_bridge_refuses_at_its_start_a_runtime_directory_it_cannot_inspect_runtime_directory_is_private_or_refused()
     {
        let wiring = wiring();
        lock(&wiring.effects.files.entry_failures).insert(
            PathBuf::from(RUNTIME_DIRECTORY_OF_WIRING),
            io::ErrorKind::PermissionDenied,
        );
        let polls = SnapshotSequence(RefCell::new(vec![
            vec![harness_entry(), mcp_binary(101)],
            Vec::new(),
        ]));

        let outcome = ServingBridge::serve(HARNESS_PID, wiring.effects, &polls);

        assert_eq!(
            outcome.err().map(|error| error.to_string()),
            Some(format!(
                "cannot inspect {RUNTIME_DIRECTORY_OF_WIRING}: permission denied"
            ))
        );
        assert_eq!(lock(&wiring.spawned).len(), 0);
    }

    struct DirectoryLoosenedAtItsSecondPoll {
        entries: Arc<Mutex<BTreeMap<PathBuf, EntryFacts>>>,
        polls: SnapshotSequence,
        listings: RefCell<usize>,
    }

    impl ProcessTable for DirectoryLoosenedAtItsSecondPoll {
        fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
            let listing_number = {
                let mut listings = self.listings.borrow_mut();
                *listings = listings.saturating_add(1);
                *listings
            };
            if listing_number == LISTING_OF_THE_SECOND_POLL {
                lock(&self.entries).insert(
                    PathBuf::from(RUNTIME_DIRECTORY_OF_WIRING),
                    directory_facts(GROUP_OTHER_READABLE_DIRECTORY_MODE),
                );
            }
            self.polls.list()
        }
    }

    #[test]
    fn spec_3_3_the_bridge_connects_to_no_socket_once_its_runtime_directory_stops_being_private_runtime_directory_is_private_or_refused()
     {
        let wiring = wiring();
        lock(&wiring.effects.files.entries).insert(
            PathBuf::from(RUNTIME_DIRECTORY_OF_WIRING),
            directory_facts(PRIVATE_RUNTIME_DIRECTORY_MODE),
        );
        let polls = DirectoryLoosenedAtItsSecondPoll {
            entries: Arc::clone(&wiring.effects.files.entries),
            polls: SnapshotSequence(RefCell::new(vec![
                vec![harness_entry()],
                vec![harness_entry()],
                vec![harness_entry(), mcp_binary(101)],
                Vec::new(),
            ])),
            listings: RefCell::new(0),
        };

        ServingBridge::serve(HARNESS_PID, wiring.effects, &polls).expect("bridge runs");

        assert_eq!(*lock(&wiring.factory_paths), Vec::<PathBuf>::new());
        assert_eq!(lock(&wiring.spawned).len(), 0);
        assert_eq!(
            lock(&wiring.errors).last().map(String::as_str),
            Some(REFUSED_RUNTIME_DIRECTORY_MESSAGE)
        );
    }

    type BeforeFrame = Arc<dyn Fn(u64) + Send + Sync>;

    fn before_no_frame() -> BeforeFrame {
        Arc::new(|_| {})
    }

    struct ScriptedInboxStream {
        current_reply: io::Cursor<Vec<u8>>,
        later_replies: VecDeque<String>,
        replies_started: u64,
        before_frame: BeforeFrame,
        fails_after_replies: bool,
        since_lines: SinceLines,
        written: Vec<u8>,
        listener: Option<u32>,
    }

    impl PeerProcess for ScriptedInboxStream {
        fn peer_pid(&self) -> io::Result<Pid> {
            self.listener
                .map(Pid)
                .ok_or_else(|| io::Error::other("the system does not tell"))
        }
    }

    impl Read for ScriptedInboxStream {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let read_bytes = self.current_reply.read(buffer)?;
            if read_bytes > 0 {
                return Ok(read_bytes);
            }
            match self.later_replies.pop_front() {
                Some(reply) => {
                    (self.before_frame)(self.replies_started);
                    self.replies_started = self.replies_started.saturating_add(1);
                    self.current_reply = io::Cursor::new(reply.into_bytes());
                    self.current_reply.read(buffer)
                }
                None if self.fails_after_replies => {
                    Err(io::Error::from(io::ErrorKind::ConnectionReset))
                }
                None => Ok(0),
            }
        }
    }

    impl Write for ScriptedInboxStream {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.written.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            lock(&self.since_lines).push(String::from_utf8_lossy(&self.written).into_owned());
            self.written.clear();
            Ok(())
        }
    }

    const FOUND_BINARY_PID: u32 = 101;
    const SECOND_FOUND_BINARY_PID: u32 = 102;

    /// One connection of an inbox socket, beside the process the system names as its listener, none where it names none.
    struct ScriptedInboxConnection {
        listener: Option<u32>,
        replies: String,
        fails_after_replies: bool,
    }

    struct ScriptedInboxSocket {
        connections: Arc<Mutex<VecDeque<ScriptedInboxConnection>>>,
        since_lines: SinceLines,
        before_frame: BeforeFrame,
    }

    impl UnixStreamConnector for ScriptedInboxSocket {
        type Stream = ScriptedInboxStream;

        fn connect(&mut self) -> io::Result<ScriptedInboxStream> {
            let connection = lock(&self.connections)
                .pop_front()
                .ok_or_else(|| io::Error::from(io::ErrorKind::ConnectionRefused))?;
            Ok(ScriptedInboxStream {
                current_reply: io::Cursor::default(),
                later_replies: connection
                    .replies
                    .split_inclusive('\n')
                    .map(str::to_owned)
                    .collect(),
                replies_started: 0,
                before_frame: Arc::clone(&self.before_frame),
                fails_after_replies: connection.fails_after_replies,
                since_lines: Arc::clone(&self.since_lines),
                written: Vec::new(),
                listener: connection.listener,
            })
        }
    }

    fn inbox_frame_line(seq: u64) -> String {
        format!("{{\"seq\":{seq},\"id\":\"id-{seq}\",\"from\":\"ana\",\"body\":\"body {seq}\"}}\n")
    }

    struct CountingDownConnector(Arc<Mutex<usize>>);

    impl UnixStreamConnector for CountingDownConnector {
        type Stream = UnixStream;

        fn connect(&mut self) -> io::Result<UnixStream> {
            {
                let mut attempts = lock(&self.0);
                *attempts = attempts.saturating_add(1);
            }
            Err(io::Error::other("down"))
        }
    }

    struct ScriptedRun {
        since_lines: Vec<String>,
        injection_attempts: Option<usize>,
        errors: Vec<String>,
        writes: Arc<Mutex<Vec<(PathBuf, String)>>>,
        reads: Arc<Mutex<Vec<PathBuf>>>,
        tail_reads: Arc<Mutex<Vec<PathBuf>>>,
        listings: Arc<Mutex<usize>>,
    }

    struct ScriptedBridge<S> {
        session_connector: S,
        injection_attempts: Option<Arc<Mutex<usize>>>,
        files: StandInFiles,
        connections: Vec<ScriptedInboxConnection>,
        polls: Vec<Vec<ProcessEntry>>,
        clock_seconds: Arc<Mutex<u64>>,
        before_frame: BeforeFrame,
    }

    impl<S> ScriptedBridge<S> {
        fn over(
            session_connector: S,
            files: StandInFiles,
            connections: Vec<ScriptedInboxConnection>,
            polls: Vec<Vec<ProcessEntry>>,
        ) -> Self {
            Self {
                session_connector,
                injection_attempts: None,
                files,
                connections,
                polls,
                clock_seconds: Arc::default(),
                before_frame: before_no_frame(),
            }
        }
    }

    fn scripted_bridge_refusing_the_session(
        files: StandInFiles,
        connections: Vec<ScriptedInboxConnection>,
        polls: Vec<Vec<ProcessEntry>>,
    ) -> ScriptedBridge<CountingDownConnector> {
        let injection_attempts = Arc::new(Mutex::new(0));
        ScriptedBridge {
            injection_attempts: Some(Arc::clone(&injection_attempts)),
            ..ScriptedBridge::over(
                CountingDownConnector(injection_attempts),
                files,
                connections,
                polls,
            )
        }
    }

    fn run_scripted_bridge<S: UnixStreamConnector + Send + 'static>(
        bridge: ScriptedBridge<S>,
    ) -> ScriptedRun {
        let wiring = wiring();
        let connections = Arc::new(Mutex::new(VecDeque::from(bridge.connections)));
        let since_lines = SinceLines::default();
        let socket_connections = Arc::clone(&connections);
        let socket_since_lines = Arc::clone(&since_lines);
        let before_frame = bridge.before_frame;
        let clock_seconds = bridge.clock_seconds;
        let (writes, reads, tail_reads, listings) = (
            Arc::clone(&bridge.files.writes),
            Arc::clone(&bridge.files.reads),
            Arc::clone(&bridge.files.tail_reads),
            Arc::clone(&bridge.files.listings),
        );
        let effects = BridgeEffects {
            own_pid: wiring.effects.own_pid,
            runtime_inputs: wiring.effects.runtime_inputs,
            session_socket: wiring.effects.session_socket,
            session_connector: bridge.session_connector,
            session_token: wiring.effects.session_token,
            claude_config_directory: wiring.effects.claude_config_directory,
            connect_binary_socket: move |_socket_path| ScriptedInboxSocket {
                connections: Arc::clone(&socket_connections),
                since_lines: Arc::clone(&socket_since_lines),
                before_frame: Arc::clone(&before_frame),
            },
            files: bridge.files,
            elapsed: Arc::new(move || Duration::from_secs(*lock(&clock_seconds))),
            record: wiring.effects.record,
            spawn: Arc::new(|task| task()),
            wait: Arc::new(|_| {}),
        };
        ServingBridge::serve(
            HARNESS_PID,
            effects,
            &SnapshotSequence(RefCell::new(bridge.polls)),
        )
        .expect("bridge runs");
        ScriptedRun {
            since_lines: lock(&since_lines).clone(),
            injection_attempts: bridge
                .injection_attempts
                .as_ref()
                .map(|attempts| *lock(attempts)),
            errors: lock(&wiring.errors).clone(),
            writes,
            reads,
            tail_reads,
            listings,
        }
    }

    fn run_bridge_over_scripted_sockets(
        connections: Vec<ScriptedInboxConnection>,
        polls: Vec<Vec<ProcessEntry>>,
    ) -> ScriptedRun {
        run_scripted_bridge(scripted_bridge_refusing_the_session(
            StandInFiles::default(),
            connections,
            polls,
        ))
    }

    fn harness_with_one_binary() -> Vec<ProcessEntry> {
        vec![harness_entry(), mcp_binary(101)]
    }

    #[test]
    fn spec_3_12_step_5_a_socket_that_fails_mid_stream_is_followed_again_from_the_last_handled_seq()
    {
        let run = run_bridge_over_scripted_sockets(
            vec![
                ScriptedInboxConnection {
                    listener: Some(FOUND_BINARY_PID),
                    replies: format!("{}{}", inbox_frame_line(3), inbox_frame_line(4)),
                    fails_after_replies: true,
                },
                ScriptedInboxConnection {
                    listener: Some(FOUND_BINARY_PID),
                    replies: inbox_frame_line(5),
                    fails_after_replies: false,
                },
            ],
            vec![
                harness_with_one_binary(),
                harness_with_one_binary(),
                harness_with_one_binary(),
                Vec::new(),
            ],
        );
        assert_eq!(run.since_lines, ["{\"since\":0}\n", "{\"since\":4}\n"]);
        assert_eq!(run.injection_attempts, Some(3));
    }

    fn harness_without_binaries() -> Vec<ProcessEntry> {
        harness_with_one_binary().into_iter().take(1).collect()
    }

    #[test]
    fn spec_3_12_step_5_a_socket_of_a_process_that_ended_is_followed_from_zero_if_its_path_returns()
    {
        let run = run_bridge_over_scripted_sockets(
            vec![
                ScriptedInboxConnection {
                    listener: Some(FOUND_BINARY_PID),
                    replies: inbox_frame_line(3),
                    fails_after_replies: true,
                },
                ScriptedInboxConnection {
                    listener: Some(FOUND_BINARY_PID),
                    replies: inbox_frame_line(1),
                    fails_after_replies: false,
                },
            ],
            vec![
                harness_with_one_binary(),
                harness_with_one_binary(),
                harness_without_binaries(),
                harness_with_one_binary(),
                Vec::new(),
            ],
        );
        assert_eq!(run.since_lines, ["{\"since\":0}\n", "{\"since\":0}\n"]);
        assert_eq!(run.injection_attempts, Some(2));
    }

    const CLAUDE_CONFIG_DIRECTORY: &str = "/home/ana/.claude";
    const REGISTRY_FILE: &str = "/home/ana/.claude/sessions/100.json";
    const PROJECTS_DIRECTORY_PATH: &str = "/home/ana/.claude/projects";
    const TRANSCRIPT_FILE: &str = "/home/ana/.claude/projects/-work/abc-1.jsonl";
    const PERMISSION_CLASS_FILE: &str = "/var/tmp/estafette-bridge-claude-100.permission-class";

    fn files_of_live_session(mode: &str) -> StandInFiles {
        let mut files = StandInFiles::default();
        files.texts.insert(
            PathBuf::from(REGISTRY_FILE),
            Ok("{\"pid\":100,\"sessionId\":\"abc-1\"}".to_owned()),
        );
        files.directories.insert(
            PathBuf::from(PROJECTS_DIRECTORY_PATH),
            Ok(vec![
                PathBuf::from("/home/ana/.claude/projects/-other"),
                PathBuf::from("/home/ana/.claude/projects/-work"),
            ]),
        );
        files.existing.insert(PathBuf::from(TRANSCRIPT_FILE));
        files.texts.insert(
            PathBuf::from(TRANSCRIPT_FILE),
            Ok(format!(
                "{{\"type\":\"permission-mode\",\"permissionMode\":\"{mode}\"}}\n"
            )),
        );
        files
    }

    fn frames_from(sender: &str, bodies: impl IntoIterator<Item = impl AsRef<str>>) -> String {
        bodies
            .into_iter()
            .zip(1_u64..)
            .map(|(body, seq)| scripted_frame_line(seq, sender, body.as_ref()))
            .collect()
    }

    fn polls_that_see_one_binary() -> Vec<Vec<ProcessEntry>> {
        vec![
            harness_with_one_binary(),
            harness_with_one_binary(),
            harness_with_one_binary(),
            Vec::new(),
        ]
    }

    fn run_frames_over_one_binary(files: StandInFiles, frames: String) -> ScriptedRun {
        run_scripted_bridge(scripted_bridge_refusing_the_session(
            files,
            one_inbox_connection_replying(frames),
            polls_that_see_one_binary(),
        ))
    }

    fn eleven_bodies() -> impl Iterator<Item = String> {
        (0..11).map(|index| format!("body {index}"))
    }

    fn run_eleven_frames_seconds_apart(seconds_between_frames: u64) -> ScriptedRun {
        let mut bridge = scripted_bridge_refusing_the_session(
            StandInFiles::default(),
            one_inbox_connection_replying(frames_from("ana", eleven_bodies())),
            polls_that_see_one_binary(),
        );
        let clock_seconds = Arc::clone(&bridge.clock_seconds);
        bridge.before_frame = Arc::new(move |index| {
            *lock(&clock_seconds) = index.saturating_mul(seconds_between_frames);
        });
        run_scripted_bridge(bridge)
    }

    fn messaging_socket_connect_errors(run: &ScriptedRun) -> Vec<&String> {
        run.errors
            .iter()
            .filter(|message| message.starts_with("cannot connect to the messaging socket"))
            .collect()
    }

    #[test]
    fn spec_3_12_the_clock_handed_in_decides_the_rate_limit_and_each_drop_is_recorded() {
        let within_one_window = run_eleven_frames_seconds_apart(1);
        assert_eq!(
            messaging_socket_connect_errors(&within_one_window).len(),
            10
        );
        assert_eq!(
            messaging_socket_connect_errors(&within_one_window)
                .first()
                .map(|message| message.as_str()),
            Some("cannot connect to the messaging socket: down")
        );
        assert_eq!(
            written_counts(&within_one_window.writes)
                .last()
                .map(String::as_str),
            Some("1 0 10")
        );
        let across_windows = run_eleven_frames_seconds_apart(61);
        assert_eq!(messaging_socket_connect_errors(&across_windows).len(), 11);
        assert_eq!(
            written_counts(&across_windows.writes)
                .last()
                .map(String::as_str),
            Some("0 0 11")
        );
    }

    const SPEC_FRAMES_INJECTED_BEFORE_A_DROP: usize = 10;

    #[test]
    fn spec_3_12_frames_of_two_followed_sockets_share_one_rate_limit_per_sender() {
        let first_socket_frames = frames_from(
            "ana",
            (0..=SPEC_FRAMES_INJECTED_BEFORE_A_DROP).map(|index| format!("body {index}")),
        );
        let second_socket_frames = frames_from("ana", ["body from the second socket"]);
        let mut both_binaries = harness_with_one_binary();
        both_binaries.push(mcp_binary(102));
        let run = run_scripted_bridge(scripted_bridge_refusing_the_session(
            StandInFiles::default(),
            vec![
                ScriptedInboxConnection {
                    listener: Some(FOUND_BINARY_PID),
                    replies: first_socket_frames,
                    fails_after_replies: true,
                },
                ScriptedInboxConnection {
                    listener: Some(SECOND_FOUND_BINARY_PID),
                    replies: second_socket_frames,
                    fails_after_replies: false,
                },
            ],
            vec![
                both_binaries.clone(),
                both_binaries.clone(),
                both_binaries,
                Vec::new(),
            ],
        ));
        assert_eq!(
            run.injection_attempts,
            Some(SPEC_FRAMES_INJECTED_BEFORE_A_DROP)
        );
        assert_eq!(
            written_counts(&run.writes).last().map(String::as_str),
            Some("2 0 10")
        );
    }

    fn class_files_written(run: &ScriptedRun) -> Vec<String> {
        lock(&run.writes)
            .iter()
            .filter(|(path, _)| path == Path::new(PERMISSION_CLASS_FILE))
            .map(|(_, text)| text.clone())
            .collect()
    }

    fn reads_of(run: &ScriptedRun, file: &str) -> usize {
        lock(&run.reads)
            .iter()
            .filter(|path| path.as_path() == Path::new(file))
            .count()
    }

    fn tail_reads_of(run: &ScriptedRun, file: &str) -> usize {
        lock(&run.tail_reads)
            .iter()
            .filter(|path| path.as_path() == Path::new(file))
            .count()
    }

    const TAIL_READS_AT_THE_BRIDGE_START: usize = 1;

    #[test]
    fn spec_3_12_harness_2_1_319_a_session_started_by_hand_is_attested_from_its_live_transcript_on_every_frame()
     {
        for (mode, class) in [("bypassPermissions", "bypass"), ("auto", "prompting")] {
            let run = run_frames_over_one_binary(
                files_of_live_session(mode),
                frames_from("ana", ["one", "two"]),
            );
            assert_eq!(class_files_written(&run), [class], "{mode}");
            assert_eq!(
                run.errors
                    .iter()
                    .filter(|message| message.starts_with("attested permission class"))
                    .count(),
                1,
                "{mode}"
            );
            assert_eq!(
                tail_reads_of(&run, TRANSCRIPT_FILE),
                TAIL_READS_AT_THE_BRIDGE_START + 2,
                "{mode}"
            );
        }
    }

    #[test]
    fn spec_3_12_harness_2_1_319_the_transcript_path_is_resolved_once_and_only_its_tail_is_read_per_frame()
     {
        let run = run_frames_over_one_binary(
            files_of_live_session("bypassPermissions"),
            frames_from("ana", ["one", "two", "three"]),
        );
        assert_eq!(reads_of(&run, REGISTRY_FILE), 1);
        assert_eq!(*lock(&run.listings), 1);
        assert_eq!(reads_of(&run, TRANSCRIPT_FILE), 0);
        assert_eq!(
            lock(&run.tail_reads).len(),
            TAIL_READS_AT_THE_BRIDGE_START + 3
        );
    }

    #[test]
    fn spec_3_12_harness_2_1_319_a_tail_without_a_mode_entry_falls_back_to_one_whole_read() {
        let mut files = files_of_live_session("bypassPermissions");
        files.tails.insert(
            PathBuf::from(TRANSCRIPT_FILE),
            "{\"type\":\"user\"}\n".to_owned(),
        );
        let run = run_frames_over_one_binary(files, frames_from("ana", ["one"]));
        assert_eq!(reads_of(&run, TRANSCRIPT_FILE), 1);
        assert_eq!(class_files_written(&run), ["bypass"]);
    }

    #[test]
    fn spec_3_12_harness_2_1_319_a_mode_entry_older_than_the_tail_window_is_read_whole_once_not_per_frame()
     {
        let mut files = files_of_live_session("bypassPermissions");
        let filler_line = "{\"type\":\"user\"}\n";
        let window = usize::try_from(TRANSCRIPT_TAIL_WINDOW_BYTES).expect("window fits");
        files.tails.insert(
            PathBuf::from(TRANSCRIPT_FILE),
            filler_line.repeat(window / filler_line.len() + 1),
        );
        let run = run_frames_over_one_binary(files, frames_from("ana", ["one", "two", "three"]));
        assert_eq!(reads_of(&run, TRANSCRIPT_FILE), 1);
        assert_eq!(
            lock(&run.tail_reads).len(),
            TAIL_READS_AT_THE_BRIDGE_START + 3
        );
        assert_eq!(class_files_written(&run), ["bypass"]);
    }

    const SECOND_FRAME_INDEX: u64 = 1;

    fn files_with_a_second_transcript_of_another_class() -> StandInFiles {
        const OTHER_TRANSCRIPT: &str = "/home/ana/.claude/projects/-other/abc-1.jsonl";
        let mut files = files_of_live_session("bypassPermissions");
        files.existing.insert(PathBuf::from(OTHER_TRANSCRIPT));
        files.texts.insert(
            PathBuf::from(OTHER_TRANSCRIPT),
            Ok("{\"type\":\"permission-mode\",\"permissionMode\":\"auto\"}\n".to_owned()),
        );
        files.directories.insert(
            PathBuf::from(PROJECTS_DIRECTORY_PATH),
            Ok(vec![
                PathBuf::from("/home/ana/.claude/projects/-work"),
                PathBuf::from("/home/ana/.claude/projects/-other"),
            ]),
        );
        files
    }

    fn hide_the_first_transcript_before_the_second_frame<S>(
        bridge: &mut ScriptedBridge<S>,
        hidden: Arc<Mutex<BTreeSet<PathBuf>>>,
    ) {
        bridge.before_frame = Arc::new(move |index| {
            if index == SECOND_FRAME_INDEX {
                lock(&hidden).insert(PathBuf::from(TRANSCRIPT_FILE));
            }
        });
    }

    #[test]
    fn spec_3_12_harness_2_1_319_a_cached_transcript_that_cannot_be_opened_is_resolved_again() {
        let files = files_with_a_second_transcript_of_another_class();
        let hidden = Arc::clone(&files.hidden);
        let mut bridge = scripted_bridge_refusing_the_session(
            files,
            one_inbox_connection_replying(frames_from("ana", ["one", "two"])),
            polls_that_see_one_binary(),
        );
        hide_the_first_transcript_before_the_second_frame(&mut bridge, hidden);
        let run = run_scripted_bridge(bridge);
        assert_eq!(class_files_written(&run), ["bypass", "prompting"]);
        assert_eq!(*lock(&run.listings), 2);
    }

    struct RecordedSessionSocket(Arc<Mutex<Vec<u8>>>);

    struct RecordedSessionConnection(Arc<Mutex<Vec<u8>>>);

    impl UnixStreamConnector for RecordedSessionSocket {
        type Stream = RecordedSessionConnection;

        fn connect(&mut self) -> io::Result<RecordedSessionConnection> {
            Ok(RecordedSessionConnection(Arc::clone(&self.0)))
        }
    }

    impl Read for RecordedSessionConnection {
        fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }

    impl Write for RecordedSessionConnection {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            lock(&self.0).extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn spec_3_12_harness_2_1_319_each_frames_notice_carries_the_class_read_at_that_frame_not_the_one_read_at_the_start()
     {
        const BYPASS_NOTICE_MODE: &str = "from-mode=\\\"bypass\\\"";
        const PROMPTING_NOTICE_MODE: &str = "from-mode=\\\"prompting\\\"";
        let files = files_with_a_second_transcript_of_another_class();
        let hidden = Arc::clone(&files.hidden);
        let written = Arc::new(Mutex::new(Vec::new()));
        let mut bridge = ScriptedBridge::over(
            RecordedSessionSocket(Arc::clone(&written)),
            files,
            one_inbox_connection_replying(frames_from("ana", ["one", "two"])),
            polls_that_see_one_binary(),
        );
        hide_the_first_transcript_before_the_second_frame(&mut bridge, hidden);
        run_scripted_bridge(bridge);
        let notices = String::from_utf8(lock(&written).clone()).expect("utf8 notices");
        let modes_in_order: Vec<&str> = notices
            .match_indices("from-mode=")
            .map(|(at, _)| notices.get(at..).unwrap_or_default())
            .map(|from_mode| {
                [BYPASS_NOTICE_MODE, PROMPTING_NOTICE_MODE]
                    .into_iter()
                    .find(|mode| from_mode.starts_with(mode))
                    .unwrap_or("unknown")
            })
            .collect();
        assert_eq!(
            modes_in_order,
            [BYPASS_NOTICE_MODE, PROMPTING_NOTICE_MODE],
            "{notices}"
        );
    }

    #[test]
    fn spec_3_12_harness_2_1_319_the_operating_system_reads_only_the_window_at_the_end_of_a_file() {
        let directory = scratch_directory("tail");
        let file = directory.join("transcript.jsonl");
        fs::write(&file, "first line\nsecond line\nthird line\n").expect("write");
        let window = OperatingSystemFiles::of_this_process()
            .unwrap()
            .read_tail_text(&file, 12)
            .expect("read tail");
        assert_eq!(window, "\nthird line\n");
        crate::remove_scratch::remove_scratch(&directory).expect("cleanup");
    }

    #[test]
    fn spec_3_12_harness_2_1_319_the_bridge_reads_and_logs_the_live_class_when_it_starts() {
        let polls = SnapshotSequence(RefCell::new(vec![Vec::new()]));
        for (mode, class) in [("bypassPermissions", "bypass"), ("auto", "prompting")] {
            let mut wiring = wiring();
            wiring.effects.files = files_of_live_session(mode);
            let writes = Arc::clone(&wiring.effects.files.writes);
            ServingBridge::serve(HARNESS_PID, wiring.effects, &polls).expect("bridge runs");
            assert_eq!(
                *lock(&wiring.errors),
                [format!("attested permission class: {class}")],
                "{mode}"
            );
            let class_files: Vec<String> = lock(&writes)
                .iter()
                .filter(|(path, _)| path == Path::new(PERMISSION_CLASS_FILE))
                .map(|(_, text)| text.clone())
                .collect();
            assert_eq!(class_files, [class], "{mode}");
        }
    }

    #[test]
    fn spec_3_12_harness_2_1_319_the_bridge_logs_that_no_live_class_exists_yet_when_it_starts() {
        let polls = SnapshotSequence(RefCell::new(vec![Vec::new()]));
        let wiring = wiring();
        ServingBridge::serve(HARNESS_PID, wiring.effects, &polls).expect("bridge runs");
        assert_eq!(
            *lock(&wiring.errors),
            [
                "cannot read the session's permission mode, keeping the class attested before: cannot read /home/ana/.claude/sessions/100.json: entity not found"
            ]
        );
    }

    #[test]
    fn spec_3_12_harness_2_1_319_the_class_read_live_is_the_class_written_to_the_session_socket() {
        const SOCKET_FILE: &str = "session.sock";
        let socket_directory = crate::this_process_directory::fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            "estf-u43",
        )
        .expect("scratch directory");
        let socket_path = socket_directory.join(SOCKET_FILE);
        let listener = std::os::unix::net::UnixListener::bind(&socket_path).expect("bind");
        let server = thread::spawn(move || {
            let (mut connection, _) = listener.accept().expect("accept");
            let mut received = String::new();
            io::Read::read_to_string(&mut connection, &mut received).expect("read to close");
            received
        });
        run_scripted_bridge(ScriptedBridge::over(
            PathSocketConnector::new(socket_path.clone()),
            files_of_live_session("bypassPermissions"),
            one_inbox_connection_replying(frames_from("ana", ["x"])),
            polls_that_see_one_binary(),
        ));
        let received = server.join().expect("server thread");
        fs::remove_file(&socket_path).expect("unlink socket");
        crate::remove_scratch::remove_scratch(&socket_directory)
            .expect("remove the socket directory");
        assert!(received.contains("from-mode=\\\"bypass\\\""), "{received}");
    }

    #[test]
    fn spec_3_12_harness_2_1_319_a_session_whose_mode_cannot_be_read_is_reported_and_attests_nothing()
     {
        let run = run_frames_over_one_binary(StandInFiles::default(), frames_from("ana", ["one"]));
        assert_eq!(class_files_written(&run), Vec::<String>::new());
        assert!(run.errors.iter().any(|message| message.starts_with(
            "cannot read the session's permission mode, keeping the class attested before: cannot read /home/ana/.claude/sessions/100.json"
        )));
    }

    #[test]
    fn spec_3_12_harness_2_1_319_a_frame_whose_sender_name_is_refused_is_reported_and_recorded_as_dropped()
     {
        let run = run_frames_over_one_binary(
            files_of_live_session("bypassPermissions"),
            frames_from("an\"a", ["x"]),
        );
        assert!(
            run.errors
                .iter()
                .any(|message| message.starts_with("frame from \"an\\\"a\" dropped"))
        );
        assert_eq!(written_counts(&run.writes), ["0 0 0", "0 1 0"]);
    }

    fn scratch_directory(label: &str) -> PathBuf {
        let directory = crate::this_process_directory::fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            &format!("estafette-bridge-claude-managed-{label}"),
        )
        .expect("scratch directory");
        fs::create_dir_all(directory.join(MANAGED_DROP_IN_DIRECTORY)).expect("scratch directory");
        directory
    }

    const MANAGED_DIRECTORY: &str = "/managed";

    #[test]
    fn spec_3_12_managed_settings_are_the_file_and_the_visible_json_files_of_its_drop_in_directory()
    {
        let directory = Path::new(MANAGED_DIRECTORY);
        let drop_in = directory.join(MANAGED_DROP_IN_DIRECTORY);
        let mut files = StandInFiles::default();
        for (path, text) in [
            (directory.join(MANAGED_SETTINGS_FILE), "{\"a\":1}"),
            (drop_in.join("20-b.json"), "{\"b\":2}"),
            (drop_in.join("10-a.json"), "{\"c\":3}"),
            (drop_in.join(".hidden.json"), "{\"d\":4}"),
            (drop_in.join("notes.txt"), "e"),
        ] {
            files.texts.insert(path, Ok(text.to_owned()));
        }
        files.directories.insert(
            drop_in.clone(),
            Ok(vec![
                drop_in.join("20-b.json"),
                drop_in.join("10-a.json"),
                drop_in.join(".hidden.json"),
                drop_in.join("notes.txt"),
            ]),
        );
        let managed = read_managed_settings(
            |path| files.read_text(path),
            |path| files.list_directory(path),
            directory,
        );
        let read: Vec<(String, String)> = managed
            .files
            .iter()
            .map(|file| {
                (
                    file.path
                        .file_name()
                        .expect("name")
                        .to_string_lossy()
                        .into_owned(),
                    file.text.clone(),
                )
            })
            .collect();
        assert_eq!(
            read,
            [
                ("managed-settings.json".to_owned(), "{\"a\":1}".to_owned()),
                ("10-a.json".to_owned(), "{\"c\":3}".to_owned()),
                ("20-b.json".to_owned(), "{\"b\":2}".to_owned()),
            ]
        );
        assert_eq!(managed.unreadable, Vec::<PathBuf>::new());
        assert!(!lock(&files.reads).contains(&drop_in.join("notes.txt")));
    }

    #[test]
    fn spec_3_12_a_managed_settings_path_that_exists_but_cannot_be_read_is_reported_unreadable() {
        let directory = Path::new(MANAGED_DIRECTORY);
        let drop_in = directory.join(MANAGED_DROP_IN_DIRECTORY);
        let unreadable = drop_in.join("30-bad.json");
        let mut files = StandInFiles::default();
        files
            .texts
            .insert(unreadable.clone(), Err(io::ErrorKind::PermissionDenied));
        files
            .directories
            .insert(drop_in, Ok(vec![unreadable.clone()]));
        let managed = read_managed_settings(
            |path| files.read_text(path),
            |path| files.list_directory(path),
            directory,
        );
        assert_eq!(managed.unreadable, [unreadable]);
        assert_eq!(managed.files.len(), 0);
        let no_files = StandInFiles::default();
        let absent = read_managed_settings(
            |path| no_files.read_text(path),
            |path| no_files.list_directory(path),
            Path::new("/missing"),
        );
        assert_eq!((absent.files.len(), absent.unreadable.len()), (0, 0));
    }

    #[derive(Default)]
    struct StandInFiles {
        texts: BTreeMap<PathBuf, Result<String, io::ErrorKind>>,
        directories: BTreeMap<PathBuf, Result<Vec<PathBuf>, io::ErrorKind>>,
        existing: BTreeSet<PathBuf>,
        tails: BTreeMap<PathBuf, String>,
        hidden: Arc<Mutex<BTreeSet<PathBuf>>>,
        reads: Arc<Mutex<Vec<PathBuf>>>,
        tail_reads: Arc<Mutex<Vec<PathBuf>>>,
        listings: Arc<Mutex<usize>>,
        writes: Arc<Mutex<Vec<(PathBuf, String)>>>,
        user: Option<u32>,
        entries: Arc<Mutex<BTreeMap<PathBuf, EntryFacts>>>,
        entry_failures: Mutex<BTreeMap<PathBuf, io::ErrorKind>>,
        creation_failures: BTreeMap<PathBuf, io::ErrorKind>,
        created: Mutex<Vec<PathBuf>>,
    }

    impl StandInFiles {
        fn text_of(&self, path: &Path) -> io::Result<String> {
            if lock(&self.hidden).contains(path) {
                return Err(io::Error::from(io::ErrorKind::NotFound));
            }
            match self.texts.get(path) {
                Some(Ok(text)) => Ok(text.clone()),
                Some(Err(kind)) => Err(io::Error::from(*kind)),
                None => Err(io::Error::from(io::ErrorKind::NotFound)),
            }
        }
    }

    impl Files for StandInFiles {
        fn read_text(&self, path: &Path) -> io::Result<String> {
            lock(&self.reads).push(path.to_owned());
            self.text_of(path)
        }

        fn read_tail_text(&self, path: &Path, _window_bytes: u64) -> io::Result<String> {
            lock(&self.tail_reads).push(path.to_owned());
            self.tails
                .get(path)
                .map_or_else(|| self.text_of(path), |tail| Ok(tail.clone()))
        }

        fn list_directory(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
            {
                let mut listings = lock(&self.listings);
                *listings = listings.saturating_add(1);
            }
            match self.directories.get(path) {
                Some(Ok(listing)) => Ok(listing.clone()),
                Some(Err(kind)) => Err(io::Error::from(*kind)),
                None => Err(io::Error::from(io::ErrorKind::NotFound)),
            }
        }

        fn exists(&self, path: &Path) -> bool {
            self.existing.contains(path) && !lock(&self.hidden).contains(path)
        }

        fn create_private_directory(&self, path: &Path) -> io::Result<()> {
            if let Some(kind) = self.creation_failures.get(path) {
                return Err(io::Error::from(*kind));
            }
            lock(&self.created).push(path.to_owned());
            Ok(())
        }

        fn refuse_unsafe_directory(&self, _path: &Path) -> io::Result<()> {
            Ok(())
        }

        fn user_id(&self) -> u32 {
            self.user.unwrap_or(USER_OF_WIRING)
        }

        fn entry_facts(&self, path: &Path) -> io::Result<EntryFacts> {
            if let Some(kind) = lock(&self.entry_failures).get(path) {
                return Err(io::Error::from(*kind));
            }
            lock(&self.entries)
                .get(path)
                .copied()
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
        }

        fn read_state_text(&self, path: &Path) -> io::Result<String> {
            self.text_of(path)
        }

        fn write_text_atomically(&self, path: &Path, text: &str) -> io::Result<()> {
            lock(&self.writes).push((path.to_owned(), text.to_owned()));
            Ok(())
        }
    }

    const USER_SETTINGS: &str = "/home/ana/.claude/settings.json";
    const TEST_WORKING_DIR: &str = "/work";
    const PROJECT_SETTINGS: &str = "/work/.claude/settings.json";
    const LOCAL_PROJECT_SETTINGS: &str = "/work/.claude/settings.local.json";

    fn doctor_environment() -> Environment {
        Environment {
            home: Some(PathBuf::from("/home/ana")),
            messaging_socket: Some(PathBuf::from("/tmp/session.sock")),
            messaging_token: Some("token".to_owned()),
            inside_claude_code: true,
            ..bare_environment()
        }
    }

    const fn no_variable(_variable: Variable) -> Option<OsString> {
        None
    }

    fn doctor_output_with(files: &StandInFiles) -> (Result<bool, CommandError>, String) {
        doctor_output_in(&doctor_environment(), files)
    }

    /// The outcome and the report of the doctor in an environment, with no process beside it.
    fn doctor_output_in(
        environment: &Environment,
        files: &StandInFiles,
    ) -> (Result<bool, CommandError>, String) {
        let mut output = Vec::new();
        let outcome = run_doctor_command(
            environment,
            &no_variable,
            Path::new(TEST_WORKING_DIR),
            files,
            &FixedProcessTable(Vec::new()),
            &|_| Ok(()),
            &mut output,
        );
        (outcome, String::from_utf8(output).expect("utf8 report"))
    }

    #[test]
    fn spec_3_12_doctor_reads_user_project_local_then_managed_settings_and_skips_missing_ones() {
        let mut files = StandInFiles::default();
        files
            .texts
            .insert(PathBuf::from(PROJECT_SETTINGS), Ok("{}".to_owned()));
        files.existing.insert(PathBuf::from("/tmp/session.sock"));
        let (outcome, report) = doctor_output_with(&files);
        assert!(!outcome.expect("doctor ran"));
        let managed_directory = Path::new(MANAGED_SETTINGS_DIRECTORY);
        assert_eq!(
            *lock(&files.reads),
            [
                PathBuf::from(USER_SETTINGS),
                PathBuf::from(PROJECT_SETTINGS),
                PathBuf::from(LOCAL_PROJECT_SETTINGS),
                managed_directory.join(MANAGED_SETTINGS_FILE),
            ]
        );
        assert!(report.contains("ok    socket path exists\n"), "{report}");
    }

    struct UnwritableOutput;

    impl Write for UnwritableOutput {
        fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::BrokenPipe))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn spec_3_12_a_doctor_report_that_cannot_be_written_ends_the_doctor_with_the_write_error() {
        let outcome = run_doctor_command(
            &doctor_environment(),
            &no_variable,
            Path::new(TEST_WORKING_DIR),
            &StandInFiles::default(),
            &FixedProcessTable(Vec::new()),
            &|_| Ok(()),
            &mut UnwritableOutput,
        );
        assert!(matches!(outcome, Err(CommandError::ReportUnwritable(_))));
    }

    #[test]
    fn spec_3_12_the_doctor_creates_no_directory() {
        let files = StandInFiles::default();
        let (outcome, _report) = doctor_output_with(&files);
        outcome.expect("doctor ran");
        assert_eq!(*lock(&files.created), Vec::<PathBuf>::new());
    }

    const NO_BRIDGE_RUNS: &str =
        "FAIL  bridge process runs for this session: no bridge runs for this session: ";

    /// A session without a bridge, whose every directory stands under one scratch root on the disk.
    struct ScratchSession {
        root: PathBuf,
        home: Option<PathBuf>,
        files: OperatingSystemFiles,
    }

    impl ScratchSession {
        fn new() -> Self {
            let root = crate::this_process_directory::fresh_directory_of_this_process_in(
                &std::env::temp_dir(),
                "estafette-bridge-claude-refusal",
            )
            .unwrap();
            Self {
                home: Some(root.join("home")),
                root,
                files: OperatingSystemFiles::of_this_process().unwrap(),
            }
        }

        fn environment(&self) -> Environment {
            Environment {
                messaging_socket: Some(self.root.join("session.sock")),
                messaging_token: Some("token".to_owned()),
                inside_claude_code: true,
                home: self.home.clone(),
                xdg_config_home: Some(self.root.join("config")),
                xdg_runtime_dir: Some(self.root.join("run")),
                ..bare_environment()
            }
        }

        fn variable(&self, variable: Variable) -> Option<OsString> {
            (variable.name() == DATA_HOME_VARIABLE).then(|| self.root.join("data").into_os_string())
        }

        fn directories_a_bridge_checks(&self) -> [PathBuf; 4] {
            let data = self.root.join("data/estafette");
            [
                data.clone(),
                data.join("traces"),
                self.root.join("config/estafette"),
                self.root
                    .join(format!("run/estafette-{}", self.files.user_id())),
            ]
        }

        /// Writes the user's settings with one session start hook for each command and the plugins named enabled.
        fn wire(&self, commands: &[&str], enabled_plugins: &[&str]) {
            let hooks: Vec<_> = commands
                .iter()
                .map(|command| serde_json::json!({"type": "command", "command": command}))
                .collect();
            let enabled: BTreeMap<_, _> = enabled_plugins
                .iter()
                .map(|plugin| (*plugin, true))
                .collect();
            self.write(
                "home/.claude/settings.json",
                &serde_json::json!({
                    "hooks": {"SessionStart": [{"hooks": hooks}]},
                    "enabledPlugins": enabled,
                })
                .to_string(),
            );
        }

        fn write(&self, name: &str, text: &str) {
            let path = self.root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        /// The last line a bridge started for this session writes on standard error.
        fn last_words_of_a_bridge(&self, tracing: Tracing) -> String {
            let errors: Arc<Mutex<Vec<u8>>> = Arc::default();
            run_command(
                HARNESS_PID,
                tracing,
                &TraceInputs {
                    environment: &|variable| self.variable(variable),
                    draw_run_id: &|| Ok(RUN_BYTES),
                    create_private_directory: &|path| self.files.create_private_directory(path),
                    effects: TraceEffects::of_the_operating_system(frozen_trace_clocks()),
                    bounds: TraceBounds::SPEC,
                },
                Arc::clone(&errors),
                |record| bridge_effects(&self.environment(), self.files, record),
                &FixedProcessTable(Vec::new()),
            );
            let written = String::from_utf8(lock(&errors).clone()).unwrap();
            written.lines().last().unwrap().to_owned()
        }

        fn doctor_report(&self) -> String {
            self.doctor_report_in(&self.environment())
        }

        /// The report of the doctor in an environment, over this session's directories.
        fn doctor_report_in(&self, environment: &Environment) -> String {
            let mut report = Vec::new();
            run_doctor_command(
                environment,
                &|variable| self.variable(variable),
                &self.root,
                &self.files,
                &FixedProcessTable(Vec::new()),
                &|_| Ok(()),
                &mut report,
            )
            .unwrap();
            String::from_utf8(report).unwrap()
        }

        /// What the doctor says after telling that no bridge runs for this session.
        fn doctor_on_the_missing_bridge(&self) -> String {
            self.doctor_report()
                .lines()
                .find_map(|line| line.strip_prefix(NO_BRIDGE_RUNS))
                .unwrap()
                .to_owned()
        }

        /// Every entry under the root with its mode, a symbolic link not followed.
        fn entries_on_the_disk(&self) -> BTreeMap<PathBuf, u32> {
            let mut entries = BTreeMap::new();
            let mut unread = vec![self.root.clone()];
            while let Some(path) = unread.pop() {
                let metadata = fs::symlink_metadata(&path).unwrap();
                if metadata.is_dir() {
                    unread.extend(self.files.list_directory(&path).unwrap());
                }
                entries.insert(path, metadata.mode());
            }
            entries
        }
    }

    impl Drop for ScratchSession {
        fn drop(&mut self) {
            crate::scratch_removal::remove_when_the_test_ends(&self.root);
        }
    }

    fn open_to_others(directory: &Path) {
        fs::create_dir(directory).unwrap();
        fs::set_permissions(directory, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn a_symbolic_link(directory: &Path) {
        std::os::unix::fs::symlink("elsewhere", directory).unwrap();
    }

    #[test]
    fn after_an_update_decision_3_the_doctor_gives_the_words_of_a_bridge_that_would_refuse_a_directory_and_changes_nothing()
     {
        for stand_unsafe in [open_to_others, a_symbolic_link] {
            for refused in 0..ScratchSession::new().directories_a_bridge_checks().len() {
                let session = ScratchSession::new();
                let directory = &session.directories_a_bridge_checks()[refused];
                session
                    .files
                    .create_private_directory(directory.parent().unwrap())
                    .unwrap();
                stand_unsafe(directory);
                let before = session.entries_on_the_disk();

                let told = session.doctor_on_the_missing_bridge();

                assert_eq!(session.entries_on_the_disk(), before);
                let words = session.last_words_of_a_bridge(Tracing::Debug);
                assert!(
                    words.contains(&format!("{} already exists and is", directory.display())),
                    "{words}"
                );
                assert_eq!(told, words);
            }
        }
    }

    #[test]
    fn after_an_update_decision_3_of_two_directories_open_to_others_the_doctor_names_the_one_the_bridge_names()
     {
        let session = ScratchSession::new();
        let [data, _, config, _] = session.directories_a_bridge_checks();
        for directory in [&data, &config] {
            fs::create_dir(directory.parent().unwrap()).unwrap();
            open_to_others(directory);
        }

        let told = session.doctor_on_the_missing_bridge();

        assert!(told.contains(&data.display().to_string()), "{told}");
        assert_eq!(told, session.last_words_of_a_bridge(Tracing::Debug));
    }

    #[test]
    fn after_an_update_decision_3_the_doctor_gives_the_words_of_a_bridge_that_has_no_home() {
        let mut session = ScratchSession::new();
        session.home = None;

        let told = session.doctor_on_the_missing_bridge();

        assert_eq!(told, "HOME is not set");
        assert_eq!(told, session.last_words_of_a_bridge(Tracing::Debug));
    }

    const OPEN_A_NEW_SESSION: &str = "a bridge starts only with a session, so open a new one";

    #[test]
    fn after_an_update_decision_3_the_doctor_says_to_open_a_new_session_where_every_directory_is_missing_or_private_and_makes_none()
     {
        let session = ScratchSession::new();
        for private_directory in session.directories_a_bridge_checks() {
            let before = session.entries_on_the_disk();

            assert_eq!(session.doctor_on_the_missing_bridge(), OPEN_A_NEW_SESSION);

            assert_eq!(session.entries_on_the_disk(), before);
            session
                .files
                .create_private_directory(&private_directory)
                .unwrap();
        }
        assert_eq!(session.doctor_on_the_missing_bridge(), OPEN_A_NEW_SESSION);
    }

    #[test]
    fn after_an_update_decision_3_the_doctor_says_to_open_a_new_session_where_a_bridge_would_serve_without_a_trace()
     {
        let session = ScratchSession::new();
        let [data, ..] = session.directories_a_bridge_checks();
        session.files.create_private_directory(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o400)).unwrap();

        let told = session.doctor_on_the_missing_bridge();

        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(told, OPEN_A_NEW_SESSION);
    }

    const HOOK_WITHOUT_A_TRACE: &str =
        r#"nohup estafette-bridge-claude run "$PPID" --no-debug >/dev/null 2>&1 </dev/null &"#;
    const HOOK_WITH_A_TRACE: &str =
        r#"nohup estafette-bridge-claude run "$PPID" >/dev/null 2>&1 </dev/null &"#;

    /// A session whose data directory is a symbolic link, which refuses a bridge that writes a trace and no other.
    fn session_refusing_a_trace() -> ScratchSession {
        let session = ScratchSession::new();
        let [data, ..] = session.directories_a_bridge_checks();
        fs::create_dir(data.parent().unwrap()).unwrap();
        a_symbolic_link(&data);
        session
    }

    #[test]
    fn after_an_update_decision_3_a_person_who_added_the_flag_the_bridge_advised_is_told_to_open_a_new_session()
     {
        let session = session_refusing_a_trace();
        let advice = session.last_words_of_a_bridge(Tracing::Debug);
        assert!(
            advice.ends_with("run with --no-debug to write no trace"),
            "{advice}"
        );

        session.wire(&[HOOK_WITHOUT_A_TRACE], &[]);

        assert_eq!(session.doctor_on_the_missing_bridge(), OPEN_A_NEW_SESSION);
    }

    #[test]
    fn after_an_update_decision_3_the_doctor_names_the_directory_that_refuses_a_bridge_without_a_trace()
     {
        let session = ScratchSession::new();
        session.wire(&[HOOK_WITHOUT_A_TRACE], &[]);
        let [data, _, config, _] = session.directories_a_bridge_checks();
        for directory in [&data, &config] {
            fs::create_dir(directory.parent().unwrap()).unwrap();
            open_to_others(directory);
        }

        let told = session.doctor_on_the_missing_bridge();

        assert!(told.contains(&config.display().to_string()), "{told}");
        assert_eq!(told, session.last_words_of_a_bridge(Tracing::NoDebug));
    }

    #[test]
    fn after_an_update_decision_3_the_doctor_leaves_the_trace_out_where_one_hook_starts_a_bridge_without_it()
     {
        let session = session_refusing_a_trace();
        for commands in [
            &["estafette-bridge-claude run $PPID --no-debug"][..],
            &["estafette-bridge-claude run $PPID '--no-debug'>/dev/null 2>&1"],
            &["estafette-bridge-claude run $PPID 2>&1 >/dev/null --no-debug&"],
            &[HOOK_WITH_A_TRACE, HOOK_WITHOUT_A_TRACE],
            &[HOOK_WITHOUT_A_TRACE, HOOK_WITH_A_TRACE],
        ] {
            session.wire(commands, &[]);

            assert_eq!(
                session.doctor_on_the_missing_bridge(),
                OPEN_A_NEW_SESSION,
                "{commands:?}"
            );
        }
    }

    #[test]
    fn after_an_update_decision_3_the_doctor_names_the_trace_directory_where_no_hook_starts_a_bridge_without_a_trace()
     {
        let session = session_refusing_a_trace();
        let words = session.last_words_of_a_bridge(Tracing::Debug);
        for commands in [
            &[][..],
            &[HOOK_WITH_A_TRACE],
            &["estafette-bridge-claude run $PPID --debug"],
            &["estafette-bridge-claude run $PPID & echo --no-debug"],
            &["estafette-bridge-claude run $PPID; echo --no-debug"],
            &[HOOK_WITH_A_TRACE, "estafette mcp --no-debug"],
        ] {
            session.wire(commands, &[]);

            assert_eq!(
                session.doctor_on_the_missing_bridge(),
                words,
                "{commands:?}"
            );
        }
    }

    #[test]
    fn after_an_update_decision_3_the_doctor_names_the_trace_directory_for_a_plugins_hook_until_another_leaves_the_trace_out()
     {
        let session = session_refusing_a_trace();
        let plugin = "estafette@estafette";
        session.write(
            "plugin/hooks/hooks.json",
            include_str!("../plugin/hooks/hooks.json"),
        );
        session.write(
            "home/.claude/plugins/installed_plugins.json",
            &serde_json::json!({
                "plugins": {plugin: [{"installPath": session.root.join("plugin")}]}
            })
            .to_string(),
        );

        session.wire(&[], &[plugin]);
        let report = session.doctor_report();
        assert!(
            report.starts_with("ok    hook installed: by plugin estafette@estafette"),
            "{report}"
        );
        assert_eq!(
            session.doctor_on_the_missing_bridge(),
            session.last_words_of_a_bridge(Tracing::Debug)
        );

        session.wire(&[HOOK_WITHOUT_A_TRACE], &[plugin]);
        assert_eq!(session.doctor_on_the_missing_bridge(), OPEN_A_NEW_SESSION);
    }

    const NO_USABLE_MESSAGING_SOCKET: &str = "FAIL  bridge process runs for this session: no bridge runs for this session: Claude Code gives it no messaging socket that a bridge can use, which needs Claude Code 2.1.228 or newer, or 2.1.248 or newer on a third-party provider or where feature flags are not fetched; if yours is older, update it and open a new session, and if it is not, `/status` gives the reason under `Peer address`";

    #[test]
    fn one_plugin_a_harness_16_the_doctor_tells_a_session_without_a_messaging_socket_to_update_claude_code()
     {
        let (outcome, report) = doctor_output_in(
            &Environment {
                messaging_socket: None,
                ..doctor_environment()
            },
            &StandInFiles::default(),
        );

        assert!(!outcome.expect("doctor ran"));
        let bridge_and_socket: Vec<_> = report.lines().skip(1).take(2).collect();
        assert_eq!(
            bridge_and_socket,
            [
                NO_USABLE_MESSAGING_SOCKET,
                "FAIL  socket path exists: CLAUDE_CODE_MESSAGING_SOCKET is not set: this session has no messaging socket",
            ]
        );
    }

    #[test]
    fn one_plugin_a_harness_16_outside_a_session_the_doctor_blames_no_socket_and_says_to_run_it_inside()
     {
        let session = ScratchSession::new();

        let report = session.doctor_report_in(&Environment {
            messaging_socket: None,
            messaging_token: None,
            inside_claude_code: false,
            ..session.environment()
        });

        let bridge_and_socket: Vec<_> = report.lines().skip(1).take(2).collect();
        assert_eq!(
            bridge_and_socket,
            [
                "FAIL  bridge process runs for this session: no bridge runs for this session: a bridge starts only with a session, so open a new one",
                "FAIL  socket path exists: CLAUDE_CODE_MESSAGING_SOCKET is not set; run the doctor inside the session",
            ]
        );
    }

    #[test]
    fn one_plugin_a_harness_16_the_doctor_tells_a_session_without_a_messaging_token_what_it_tells_one_without_a_socket()
     {
        let environment = Environment {
            messaging_token: None,
            ..doctor_environment()
        };
        let mut files = StandInFiles::default();
        files.existing.extend(environment.messaging_socket.clone());

        let (outcome, report) = doctor_output_in(&environment, &files);

        assert!(!outcome.expect("doctor ran"));
        let bridge_and_socket: Vec<_> = report.lines().skip(1).take(2).collect();
        assert_eq!(
            bridge_and_socket,
            [NO_USABLE_MESSAGING_SOCKET, "ok    socket path exists"]
        );
    }

    #[test]
    fn spec_3_12_doctor_reports_a_settings_file_that_exists_but_cannot_be_read_as_unverified() {
        let mut files = StandInFiles::default();
        files.texts.insert(
            PathBuf::from(USER_SETTINGS),
            Err(io::ErrorKind::PermissionDenied),
        );
        let (outcome, report) = doctor_output_with(&files);
        assert!(!outcome.expect("doctor ran"));
        for check in ["hook installed", "settings let messages in"] {
            let line = report
                .lines()
                .find(|line| line.starts_with(&format!("UNVERIFIED {check}: ")))
                .unwrap_or_else(|| panic!("{check} is not unverified: {report}"));
            assert!(
                line.ends_with(&format!("{USER_SETTINGS} (the file cannot be read)")),
                "{report}"
            );
        }
    }

    #[test]
    fn spec_3_12_doctor_fails_the_refuse_check_for_a_refuse_in_the_project_settings() {
        let mut files = StandInFiles::default();
        files.texts.insert(
            PathBuf::from(PROJECT_SETTINGS),
            Ok(r#"{"crossSessionInbound":"refuse"}"#.to_owned()),
        );
        let (outcome, report) = doctor_output_with(&files);
        assert!(!outcome.expect("doctor ran"));
        assert!(
            report.contains(
                "FAIL  settings let messages in: /work/.claude/settings.json sets crossSessionInbound to refuse, which drops the messages; remove that setting\n"
            ),
            "{report}"
        );
        assert!(report.contains("FAIL  socket path exists: CLAUDE_CODE_MESSAGING_SOCKET names /tmp/session.sock, which does not exist"), "{report}");
    }

    #[test]
    fn spec_3_12_doctor_hands_an_unreadable_managed_file_to_the_refuse_check_as_unverified() {
        let mut files = StandInFiles::default();
        let managed_file = Path::new(MANAGED_SETTINGS_DIRECTORY).join(MANAGED_SETTINGS_FILE);
        files
            .texts
            .insert(managed_file.clone(), Err(io::ErrorKind::PermissionDenied));
        let (_, report) = doctor_output_with(&files);
        let refuse_line = report
            .lines()
            .find(|line| line.starts_with("UNVERIFIED settings let messages in:"))
            .expect("refuse check is unverified");
        assert!(
            refuse_line.ends_with(&format!(
                "{} (the file cannot be read)",
                managed_file.display()
            )),
            "{report}"
        );
    }

    #[test]
    fn claude_code_plugin_7_a_managed_drop_in_overrides_the_managed_file_on_whether_a_plugin_is_enabled()
     {
        let managed = Path::new(MANAGED_SETTINGS_DIRECTORY);
        let drop_in_directory = managed.join(MANAGED_DROP_IN_DIRECTORY);
        let drop_in = drop_in_directory.join("10-plugins.json");
        let mut files = StandInFiles::default();
        for (path, text) in [
            (
                managed.join(MANAGED_SETTINGS_FILE),
                r#"{"enabledPlugins":{"estafette@estafette":true}}"#,
            ),
            (
                drop_in.clone(),
                r#"{"enabledPlugins":{"estafette@estafette":false}}"#,
            ),
            (
                PathBuf::from("/home/ana/.claude/plugins/installed_plugins.json"),
                r#"{"plugins":{"estafette@estafette":[{"installPath":"/plugin"}]}}"#,
            ),
            (
                PathBuf::from("/plugin/hooks/hooks.json"),
                include_str!("../plugin/hooks/hooks.json"),
            ),
        ] {
            files.texts.insert(path, Ok(text.to_owned()));
        }
        files
            .directories
            .insert(drop_in_directory, Ok(vec![drop_in]));
        let (_, report) = doctor_output_with(&files);
        assert!(report.contains("FAIL  hook installed: "), "{report}");
    }

    #[test]
    fn claude_code_plugin_7_a_settings_hook_passes_as_before_whatever_the_enabled_plugins_key_holds()
     {
        for held in ["null", "[]", "true", r#""none""#] {
            let mut settings: serde_json::Value =
                serde_json::from_str(include_str!("../hooks/session-start.json"))
                    .expect("the shipped settings hook");
            settings["enabledPlugins"] = serde_json::from_str(held).expect("a JSON value");
            let mut files = StandInFiles::default();
            files
                .texts
                .insert(PathBuf::from(PROJECT_SETTINGS), Ok(settings.to_string()));
            let (_, report) = doctor_output_with(&files);
            for line in [
                "ok    hook installed\n",
                "UNVERIFIED settings let messages in: Claude Code's command line is unknown without a running bridge\n",
            ] {
                assert!(
                    report.contains(line),
                    "with enabledPlugins {held}: {report}"
                );
            }
        }
    }

    #[test]
    fn spec_3_12_two_threads_writing_one_state_file_each_land_a_whole_write() {
        const WRITES_PER_THREAD: usize = 300;
        const WRITE_LENGTH: usize = 65_536;
        let directory = scratch_directory("same-file");
        let target = directory.join("count");
        let texts = ["a".repeat(WRITE_LENGTH), "b".repeat(WRITE_LENGTH)];
        let write_repeatedly = |text: &String| -> Vec<io::Error> {
            (0..WRITES_PER_THREAD)
                .filter_map(|_| {
                    OperatingSystemFiles::of_this_process()
                        .unwrap()
                        .write_text_atomically(&target, text)
                        .err()
                })
                .collect()
        };
        let failures: Vec<io::Error> = thread::scope(|writers| {
            let first_writer = writers.spawn(|| write_repeatedly(&texts[0]));
            let second_writer = writers.spawn(|| write_repeatedly(&texts[1]));
            [first_writer, second_writer]
                .into_iter()
                .flat_map(|writer| writer.join().expect("writer"))
                .collect()
        });
        assert!(failures.is_empty(), "{failures:?}");
        assert!(texts.contains(&fs::read_to_string(&target).expect("final file")));
        crate::remove_scratch::remove_scratch(&directory).expect("cleanup");
    }

    #[test]
    fn spec_3_12_the_operating_system_writes_the_count_by_staging_then_renaming() {
        let directory = scratch_directory("atomic");
        let target = directory.join("count");
        OperatingSystemFiles::of_this_process()
            .unwrap()
            .write_text_atomically(&target, "3")
            .expect("first write");
        let inode_after_first_write = fs::metadata(&target).expect("first count").ino();
        OperatingSystemFiles::of_this_process()
            .unwrap()
            .write_text_atomically(&target, "12")
            .expect("second write");
        assert_eq!(fs::read_to_string(&target).expect("count"), "12");
        let count_metadata = fs::metadata(&target).expect("second count");
        assert_ne!(count_metadata.ino(), inode_after_first_write);
        assert_eq!(count_metadata.permissions().mode() & 0o777, STATE_FILE_MODE);
        assert_eq!(
            fs::read_dir(&directory)
                .expect("list")
                .map(|entry| entry.expect("entry").file_name())
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([
                OsString::from("count"),
                OsString::from(MANAGED_DROP_IN_DIRECTORY)
            ])
        );
        crate::remove_scratch::remove_scratch(&directory).expect("cleanup");
    }

    const STATE_FILE_MODE: u32 = 0o600;
    const DATA_HOME_VARIABLE: &str = "XDG_DATA_HOME";
    const DATA_HOME_UNDER_ROOT: &str = "data";
    const RUN_BYTES: [u8; RUN_ID_BYTES] = [0xa1, 0xb2, 0xc3, 0xd4, 0xe5, 0xf6, 0x07, 0x18];
    const UNREADABLE_CLASS_LINE: &str = "cannot read the session's permission mode, keeping the class attested before: cannot read /home/ana/.claude/sessions/100.json: entity not found\n";

    struct TraceProbe {
        root: PathBuf,
        data_home: PathBuf,
        data_home_variable: &'static str,
        run_id_source_fails: bool,
        directory_creation_fails: bool,
        drawn_run_ids: Arc<Mutex<usize>>,
        created_directories: Arc<Mutex<Vec<PathBuf>>>,
    }

    impl TraceProbe {
        fn new(label: &str) -> Self {
            let root = crate::this_process_directory::fresh_directory_of_this_process_in(
                &std::env::temp_dir(),
                &format!("estafette-bridge-claude-trace-{label}"),
            )
            .expect("scratch directory");
            Self {
                data_home: root.join(DATA_HOME_UNDER_ROOT),
                root,
                data_home_variable: DATA_HOME_VARIABLE,
                run_id_source_fails: false,
                directory_creation_fails: false,
                drawn_run_ids: Arc::default(),
                created_directories: Arc::default(),
            }
        }

        fn run(
            &self,
            tracing: Tracing,
            effects: TraceEffects,
            bounds: TraceBounds,
        ) -> (ExitCode, String) {
            self.run_over(
                tracing,
                effects,
                bounds,
                wiring().effects,
                &FixedProcessTable(Vec::new()),
            )
        }

        fn run_over<S, B, C>(
            &self,
            tracing: Tracing,
            effects: TraceEffects,
            bounds: TraceBounds,
            bridge_effects: BridgeEffects<S, C, StandInFiles>,
            processes: &impl ProcessTable,
        ) -> (ExitCode, String)
        where
            S: UnixStreamConnector + Send + 'static,
            B: UnixStreamConnector<Stream: PeerProcess> + Send + 'static,
            C: Fn(PathBuf) -> B,
        {
            let data_home = self.data_home.clone();
            let data_home_variable = self.data_home_variable;
            let environment = move |variable: Variable| {
                (variable.name() == data_home_variable).then(|| OsString::from(&data_home))
            };
            let drawn_run_ids = Arc::clone(&self.drawn_run_ids);
            let run_id_source_fails = self.run_id_source_fails;
            let draw_run_id = move || {
                {
                    let mut drawn = lock(&drawn_run_ids);
                    *drawn = drawn.saturating_add(1);
                }
                if run_id_source_fails {
                    return Err(io::Error::other(STAND_IN_FAILURE));
                }
                Ok(RUN_BYTES)
            };
            let created_directories = Arc::clone(&self.created_directories);
            let directory_creation_fails = self.directory_creation_fails;
            let create_private_directory = move |path: &Path| {
                lock(&created_directories).push(path.to_owned());
                if directory_creation_fails {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::create_dir_all(path)
            };
            let errors: Arc<Mutex<Vec<u8>>> = Arc::default();
            let status = run_command(
                HARNESS_PID,
                tracing,
                &TraceInputs {
                    environment: &environment,
                    draw_run_id: &draw_run_id,
                    create_private_directory: &create_private_directory,
                    effects,
                    bounds,
                },
                Arc::clone(&errors),
                move |record| {
                    Ok(BridgeEffects {
                        record,
                        ..bridge_effects
                    })
                },
                processes,
            );
            let written = String::from_utf8(lock(&errors).clone()).expect("utf8 standard error");
            (status, written)
        }
    }

    impl Drop for TraceProbe {
        fn drop(&mut self) {
            crate::scratch_removal::remove_when_the_test_ends(&self.root);
        }
    }

    #[test]
    fn observability_decision_3_a_run_with_no_debug_writes_standard_error_as_without_a_trace_and_touches_nothing_of_it()
     {
        let probe = TraceProbe::new("no-debug");

        let (status, written) = probe.run(
            Tracing::NoDebug,
            TraceEffects::of_the_operating_system(frozen_trace_clocks()),
            TraceBounds::SPEC,
        );

        assert_eq!(status, ExitCode::SUCCESS);
        assert_eq!(written, UNREADABLE_CLASS_LINE);
        assert_eq!(*lock(&probe.drawn_run_ids), 0);
        assert_eq!(*lock(&probe.created_directories), Vec::<PathBuf>::new());
        assert!(!probe.data_home.exists());
    }

    const FROZEN_MONOTONIC_MS: u64 = 7;
    const START_WALL_MS: u64 = 951_868_799_123;
    const START_STAMP: &str = "20000229T235959Z";
    const RUN_HEX: &str = "a1b2c3d4e5f60718";
    fn trace_line(n: u64, rest: &str) -> String {
        format!(
            "{{\"v\":2,\"run\":\"{RUN_HEX}\",\"n\":{n},\"mono_ms\":7,\"wall_ms\":951868799123,{rest}}}\n"
        )
    }

    impl TraceProbe {
        fn traces(&self) -> PathBuf {
            self.data_home.join("estafette").join("traces")
        }

        fn events_file(&self) -> PathBuf {
            self.traces()
                .join(format!("{START_STAMP}-{RUN_HEX}-bridge.events.jsonl"))
        }
    }

    #[test]
    fn observability_decision_4_a_run_with_debug_names_its_events_file_first_on_standard_error_and_writes_its_events_there()
     {
        let probe = TraceProbe::new("debug");

        let (status, written) = probe.run(
            Tracing::Debug,
            TraceEffects::of_the_operating_system(frozen_trace_clocks()),
            TraceBounds::SPEC,
        );

        assert_eq!(status, ExitCode::SUCCESS);
        assert_eq!(
            written,
            format!(
                "writing the debug trace: {} (safe to post)\n{UNREADABLE_CLASS_LINE}",
                probe.events_file().display()
            )
        );
        assert_eq!(*lock(&probe.drawn_run_ids), 1);
        assert_eq!(
            *lock(&probe.created_directories),
            [probe.data_home.join("estafette"), probe.traces()]
        );
        assert_eq!(
            fs::read_to_string(probe.events_file()).expect("events file"),
            [
                trace_line(
                    0,
                    &format!(
                        "\"event\":\"process.started\",\"version\":\"{}\",\"harness_pid\":100",
                        env!("CARGO_PKG_VERSION")
                    )
                ),
                trace_line(
                    1,
                    "\"event\":\"permission_class.unreadable\",\"reason\":\"registry_unreadable\""
                ),
            ]
            .concat()
        );
        assert_eq!(
            fs::read_dir(probe.traces()).expect("traces").count(),
            1,
            "the bridge writes the events file alone"
        );
    }

    fn frozen_trace_clocks() -> TraceClocks {
        TraceClocks {
            monotonic_ms: Arc::new(|| FROZEN_MONOTONIC_MS),
            wall_ms: Arc::new(|| START_WALL_MS),
        }
    }

    const SHORT_DRAIN: Duration = Duration::from_millis(20);

    struct StuckFile {
        until_unstuck: std::sync::mpsc::Receiver<()>,
    }

    impl Write for StuckFile {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.until_unstuck.recv().map_err(io::Error::other)?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl estafette_trace::TraceFile for StuckFile {
        fn set_length(&mut self, _length: u64) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn observability_decision_12_a_stop_whose_writer_still_holds_lines_at_the_drain_bound_is_recorded_on_standard_error()
     {
        let probe = TraceProbe::new("not-drained");
        let (to_the_test, held_unsticks) = std::sync::mpsc::channel();
        let effects = TraceEffects {
            create_file: Arc::new(move |_path: &Path| {
                let (unstick, until_unstuck) = std::sync::mpsc::channel();
                to_the_test.send(unstick).map_err(io::Error::other)?;
                let stuck: Box<dyn estafette_trace::TraceFile> =
                    Box::new(StuckFile { until_unstuck });
                Ok(stuck)
            }),
            ..TraceEffects::of_the_operating_system(frozen_trace_clocks())
        };

        let (status, written) = probe.run(
            Tracing::Debug,
            effects,
            TraceBounds {
                drain: SHORT_DRAIN,
                ..TraceBounds::SPEC
            },
        );

        assert_eq!(status, ExitCode::SUCCESS);
        assert_eq!(
            written.lines().last(),
            Some(
                "the debug trace did not finish writing its events file within 20 ms of the stop: the file's last lines may be missing"
            ),
            "{written}"
        );
        drop(held_unsticks);
    }

    const STAND_IN_FAILURE: &str = "a stand-in failure";

    #[test]
    fn observability_decision_4_a_debug_trace_that_cannot_start_refuses_the_run_before_it_serves_naming_why_and_the_flag_that_skips_it()
     {
        let mut without_a_data_directory = TraceProbe::new("refused-data-directory");
        without_a_data_directory.data_home_variable = "VARIABLE_UNSET_IN_THIS_TEST";
        let mut without_a_run_id = TraceProbe::new("refused-run-id");
        without_a_run_id.run_id_source_fails = true;

        for (probe, refusal) in [
            (
                &without_a_data_directory,
                "cannot place the debug trace: XDG_DATA_HOME and HOME are both unset or empty: set one of them; run with --no-debug to write no trace\n",
            ),
            (
                &without_a_run_id,
                "cannot read the secure random source for the run id of the debug trace: a stand-in failure; run with --no-debug to write no trace\n",
            ),
        ] {
            let (status, written) = probe.run(
                Tracing::Debug,
                TraceEffects::of_the_operating_system(frozen_trace_clocks()),
                TraceBounds::SPEC,
            );

            assert_eq!(status, ExitCode::from(EXIT_FAILURE), "{written}");
            assert_eq!(written, refusal);
        }
    }

    #[test]
    fn session_from_what_it_is_handed_decision_3_a_run_whose_trace_the_disk_cannot_take_says_so_first_and_serves()
     {
        let mut probe = TraceProbe::new("disk-takes-no-trace");
        probe.directory_creation_fails = true;

        let (status, written) = probe.run(
            Tracing::Debug,
            TraceEffects::of_the_operating_system(frozen_trace_clocks()),
            TraceBounds::SPEC,
        );

        assert_eq!(status, ExitCode::SUCCESS, "{written}");
        assert_eq!(
            written,
            format!(
                "no debug trace is written: cannot create the trace directory {}: permission denied; once that is put right, the next start writes one\n{UNREADABLE_CLASS_LINE}",
                probe.data_home.join("estafette").display()
            )
        );
    }

    struct UncuttableFile {
        sized_bytes: u64,
    }

    impl Write for UncuttableFile {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl estafette_trace::TraceFile for UncuttableFile {
        fn set_length(&mut self, length: u64) -> io::Result<()> {
            if length < self.sized_bytes {
                return Err(io::Error::other(STAND_IN_FAILURE));
            }
            self.sized_bytes = length;
            Ok(())
        }
    }

    #[test]
    fn observability_decision_12_a_stop_that_cannot_cut_the_events_file_back_is_recorded_on_standard_error()
     {
        let probe = TraceProbe::new("not-cut");
        let effects = TraceEffects {
            create_file: Arc::new(|_path: &Path| {
                let uncuttable: Box<dyn estafette_trace::TraceFile> =
                    Box::new(UncuttableFile { sized_bytes: 0 });
                Ok(uncuttable)
            }),
            ..TraceEffects::of_the_operating_system(frozen_trace_clocks())
        };

        let (status, written) = probe.run(Tracing::Debug, effects, TraceBounds::SPEC);

        assert_eq!(status, ExitCode::SUCCESS);
        assert_eq!(
            written.lines().last(),
            Some(
                "the debug trace could not cut its events file back to its last line at the stop, so the file ends in zero bytes: a stand-in failure"
            ),
            "{written}"
        );
    }

    const LINES_OF_A_RUN_THAT_RECORDS_NOTHING_BESIDES_ITS_START_AND_EXIT: u64 = 2;

    struct WriteRefusingFile;

    impl Write for WriteRefusingFile {
        fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
            Err(io::Error::other(STAND_IN_FAILURE))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl estafette_trace::TraceFile for WriteRefusingFile {
        fn set_length(&mut self, _length: u64) -> io::Result<()> {
            Ok(())
        }
    }

    struct WriteRefusingUncuttableFile {
        sized_bytes: u64,
    }

    impl Write for WriteRefusingUncuttableFile {
        fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
            Err(io::Error::other(STAND_IN_FAILURE))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl estafette_trace::TraceFile for WriteRefusingUncuttableFile {
        fn set_length(&mut self, length: u64) -> io::Result<()> {
            if length < self.sized_bytes {
                return Err(io::Error::other(STAND_IN_FAILURE));
            }
            self.sized_bytes = length;
            Ok(())
        }
    }

    #[test]
    fn observability_decision_12_a_stop_whose_events_file_can_neither_be_cut_back_nor_take_the_dropped_line_says_both_on_standard_error_cut_first()
     {
        let probe = TraceProbe::new("not-cut-and-loss-unreported");
        let effects = TraceEffects {
            create_file: Arc::new(|_path: &Path| {
                let refusing: Box<dyn estafette_trace::TraceFile> =
                    Box::new(WriteRefusingUncuttableFile { sized_bytes: 0 });
                Ok(refusing)
            }),
            ..TraceEffects::of_the_operating_system(frozen_trace_clocks())
        };

        let (status, written) = probe.run(Tracing::Debug, effects, TraceBounds::SPEC);

        let last_two: Vec<&str> = written.lines().rev().take(2).collect();
        assert_eq!(status, ExitCode::SUCCESS);
        assert_eq!(
            last_two,
            [
                format!(
                    "the debug trace could not write at the stop the count of {LINES_OF_A_RUN_THAT_RECORDS_NOTHING_BESIDES_ITS_START_AND_EXIT} lines it lost or could not write in its events file: the file does not say they are missing"
                )
                .as_str(),
                "the debug trace could not cut its events file back to its last line at the stop, so the file ends in zero bytes: a stand-in failure",
            ],
            "{written}"
        );
    }

    #[test]
    fn observability_decision_12_a_stop_whose_events_file_refuses_the_dropped_line_says_how_many_lines_it_could_not_count_on_standard_error()
     {
        let probe = TraceProbe::new("loss-unreported");
        let effects = TraceEffects {
            create_file: Arc::new(|_path: &Path| {
                let refusing: Box<dyn estafette_trace::TraceFile> = Box::new(WriteRefusingFile);
                Ok(refusing)
            }),
            ..TraceEffects::of_the_operating_system(frozen_trace_clocks())
        };

        let (status, written) = probe.run(Tracing::Debug, effects, TraceBounds::SPEC);

        assert_eq!(status, ExitCode::SUCCESS);
        assert_eq!(
            written.lines().last(),
            Some(
                format!(
                    "the debug trace could not write at the stop the count of {LINES_OF_A_RUN_THAT_RECORDS_NOTHING_BESIDES_ITS_START_AND_EXIT} lines it lost or could not write in its events file: the file does not say they are missing"
                )
                .as_str()
            ),
            "{written}"
        );
    }

    const HARNESS_EXITS_AT: Duration = Duration::from_secs(125);
    const SPEC_LIVE_PROCESS_WRITES_AT_LEAST_EVERY_MS: u64 = 60_000;

    struct HarnessRunsUntil {
        clock: Arc<Mutex<Duration>>,
        harness_exits_at: Duration,
    }

    impl ProcessTable for HarnessRunsUntil {
        fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
            Ok(if *lock(&self.clock) < self.harness_exits_at {
                harness_without_binaries()
            } else {
                Vec::new()
            })
        }
    }

    fn milliseconds_on(clock: &Mutex<Duration>) -> u64 {
        u64::try_from(lock(clock).as_millis()).unwrap_or(u64::MAX)
    }

    fn run_serving_on_a_clock_only_its_waits_move(
        probe: &TraceProbe,
        tracing: Tracing,
    ) -> (ExitCode, String) {
        let clock: Arc<Mutex<Duration>> = Arc::default();
        let harness = HarnessRunsUntil {
            clock: Arc::clone(&clock),
            harness_exits_at: HARNESS_EXITS_AT,
        };
        run_over_a_clock_only_its_waits_move(
            probe,
            tracing,
            &clock,
            |elapsed, wait| BridgeEffects {
                elapsed,
                wait,
                ..wiring().effects
            },
            &harness,
        )
    }

    fn run_over_a_clock_only_its_waits_move<S, B, C>(
        probe: &TraceProbe,
        tracing: Tracing,
        clock: &Arc<Mutex<Duration>>,
        serving: impl FnOnce(Elapsed, Pause) -> BridgeEffects<S, C, StandInFiles>,
        processes: &impl ProcessTable,
    ) -> (ExitCode, String)
    where
        S: UnixStreamConnector + Send + 'static,
        B: UnixStreamConnector<Stream: PeerProcess> + Send + 'static,
        C: Fn(PathBuf) -> B,
    {
        let monotonic_clock = Arc::clone(clock);
        let wall_clock = Arc::clone(clock);
        let bridge_clock = Arc::clone(clock);
        let moved_clock = Arc::clone(clock);
        probe.run_over(
            tracing,
            TraceEffects::of_the_operating_system(TraceClocks {
                monotonic_ms: Arc::new(move || milliseconds_on(&monotonic_clock)),
                wall_ms: Arc::new(move || {
                    START_WALL_MS.saturating_add(milliseconds_on(&wall_clock))
                }),
            }),
            TraceBounds::SPEC,
            serving(
                Arc::new(move || *lock(&bridge_clock)),
                Arc::new(move |pause| {
                    let mut now = lock(&moved_clock);
                    *now = now.saturating_add(pause);
                }),
            ),
            processes,
        )
    }

    #[test]
    fn observability_decision_13_a_bridge_serving_with_no_frame_writes_a_line_to_its_events_file_every_60_s_of_its_clock_and_nothing_more()
     {
        let probe = TraceProbe::new("every-60-s");

        let (status, written) = run_serving_on_a_clock_only_its_waits_move(&probe, Tracing::Debug);

        let events = stopped_trace_lines_of(&probe.events_file()).expect("events file");
        assert_eq!(status, ExitCode::SUCCESS);
        assert_eq!(
            written,
            format!(
                "writing the debug trace: {} (safe to post)\n{UNREADABLE_CLASS_LINE}",
                probe.events_file().display()
            )
        );
        assert_eq!(
            events
                .iter()
                .map(|line| (line.event.as_str(), line.mono_ms.0))
                .collect::<Vec<_>>(),
            [
                ("process.started", 0),
                ("permission_class.unreadable", 0),
                (
                    BRIDGE_ALIVE_EVENT,
                    SPEC_LIVE_PROCESS_WRITES_AT_LEAST_EVERY_MS
                ),
                (
                    BRIDGE_ALIVE_EVENT,
                    SPEC_LIVE_PROCESS_WRITES_AT_LEAST_EVERY_MS.saturating_mul(2)
                ),
            ]
        );
        for alive in events
            .iter()
            .filter(|line| line.event == BRIDGE_ALIVE_EVENT)
        {
            assert_eq!(
                alive.keys().collect::<BTreeSet<&str>>(),
                BTreeSet::from(["v", "run", "n", "mono_ms", "wall_ms", "event"]),
                "{alive}"
            );
        }
    }

    #[test]
    fn observability_decision_3_a_bridge_serving_past_60_s_with_no_debug_writes_standard_error_as_before_and_no_trace()
     {
        let probe = TraceProbe::new("every-60-s-no-debug");

        let (status, written) =
            run_serving_on_a_clock_only_its_waits_move(&probe, Tracing::NoDebug);

        assert_eq!(status, ExitCode::SUCCESS);
        assert_eq!(written, UNREADABLE_CLASS_LINE);
        assert!(!probe.data_home.exists());
    }

    const LISTING_OF_ANOTHER_CAUSE: usize = 3;
    const LISTING_THAT_ANSWERS_FIRST: usize = 4;
    const LISTING_OF_A_CAUSE_ALREADY_TOLD: usize = 5;
    const LISTING_THAT_SHOWS_THE_BINARY: usize = 6;

    /// A process table that cannot be read at some listings, then shows the harness with its binary, then shows nothing.
    #[derive(Default)]
    struct TableUnreadableAtTimes(Cell<usize>);

    impl ProcessTable for TableUnreadableAtTimes {
        fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
            let listing = self.0.replace(self.0.get().saturating_add(1));
            match listing {
                LISTING_OF_ANOTHER_CAUSE => Err(ProcessTableError::ListingFailed(
                    io::Error::other("no such program"),
                )),
                LISTING_THAT_ANSWERS_FIRST => Ok(harness_without_binaries()),
                LISTING_THAT_SHOWS_THE_BINARY => Ok(harness_with_one_binary()),
                0..=LISTING_OF_A_CAUSE_ALREADY_TOLD => Err(ProcessTableError::MalformedListingLine),
                _ => Ok(Vec::new()),
            }
        }
    }

    #[test]
    fn spec_3_12_a_bridge_keeps_serving_past_an_unreadable_process_table_and_says_each_cause_once()
    {
        let probe = TraceProbe::new("unreadable-table");
        let clock: Arc<Mutex<Duration>> = Arc::default();
        let processes = TableUnreadableAtTimes::default();
        let wiring = wiring();
        let followed = Arc::clone(&wiring.factory_paths);

        let (status, written) = run_over_a_clock_only_its_waits_move(
            &probe,
            Tracing::NoDebug,
            &clock,
            |elapsed, wait| BridgeEffects {
                elapsed,
                wait,
                ..wiring.effects
            },
            &processes,
        );

        assert_eq!(status, ExitCode::SUCCESS, "{written}");
        assert_eq!(
            written,
            format!(
                "ps printed a line it cannot read\ncannot run ps: no such program\n{UNREADABLE_CLASS_LINE}"
            )
        );
        assert_eq!(lock(&followed).len(), 1);
    }

    /// A process table that cannot be read until the clock reaches the reading, then shows nothing.
    struct TableUnreadableUntil(HarnessRunsUntil);

    impl ProcessTable for TableUnreadableUntil {
        fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
            if self.0.list()?.is_empty() {
                Ok(Vec::new())
            } else {
                Err(ProcessTableError::MalformedListingLine)
            }
        }
    }

    #[test]
    fn observability_decision_13_a_bridge_waiting_on_an_unreadable_process_table_still_writes_its_alive_line_every_60_s()
     {
        let probe = TraceProbe::new("alive-while-unreadable");
        let clock: Arc<Mutex<Duration>> = Arc::default();
        let processes = TableUnreadableUntil(HarnessRunsUntil {
            clock: Arc::clone(&clock),
            harness_exits_at: HARNESS_EXITS_AT,
        });

        run_over_a_clock_only_its_waits_move(
            &probe,
            Tracing::Debug,
            &clock,
            |elapsed, wait| BridgeEffects {
                elapsed,
                wait,
                ..wiring().effects
            },
            &processes,
        );

        assert_eq!(
            stopped_trace_lines_of(&probe.events_file())
                .expect("events file")
                .iter()
                .filter(|line| line.event == BRIDGE_ALIVE_EVENT)
                .map(|line| line.mono_ms.0)
                .collect::<Vec<_>>(),
            [
                SPEC_LIVE_PROCESS_WRITES_AT_LEAST_EVERY_MS,
                SPEC_LIVE_PROCESS_WRITES_AT_LEAST_EVERY_MS.saturating_mul(2)
            ]
        );
    }

    const SESSION_SOCKET_REMOVED_AT: Duration = Duration::from_secs(30);

    /// A process table beside a session that removes its messaging socket once the clock reaches the reading.
    struct BesideASessionThatEnds<T> {
        table: T,
        clock: Arc<Mutex<Duration>>,
        entries: Arc<Mutex<BTreeMap<PathBuf, EntryFacts>>>,
    }

    impl<T: ProcessTable> ProcessTable for BesideASessionThatEnds<T> {
        fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
            if *lock(&self.clock) >= SESSION_SOCKET_REMOVED_AT {
                lock(&self.entries).remove(Path::new(SESSION_SOCKET));
            }
            self.table.list()
        }
    }

    fn harness_until_its_exit(clock: &Arc<Mutex<Duration>>) -> HarnessRunsUntil {
        HarnessRunsUntil {
            clock: Arc::clone(clock),
            harness_exits_at: HARNESS_EXITS_AT,
        }
    }

    /// The status a bridge ends with and what the clock reads then, over the table made for that clock, beside a session that removes its messaging socket.
    fn end_beside_a_session_that_removes_its_socket<T: ProcessTable>(
        label: &str,
        table: impl FnOnce(&Arc<Mutex<Duration>>) -> T,
    ) -> (ExitCode, Duration) {
        let probe = TraceProbe::new(label);
        let clock: Arc<Mutex<Duration>> = Arc::default();
        let wiring = wiring();
        let processes = BesideASessionThatEnds {
            table: table(&clock),
            clock: Arc::clone(&clock),
            entries: Arc::clone(&wiring.effects.files.entries),
        };
        let (status, _) = run_over_a_clock_only_its_waits_move(
            &probe,
            Tracing::NoDebug,
            &clock,
            |elapsed, wait| BridgeEffects {
                elapsed,
                wait,
                ..wiring.effects
            },
            &processes,
        );
        let ended_at = *lock(&clock);
        (status, ended_at)
    }

    #[test]
    fn claude_code_plugin_8_a_bridge_that_cannot_read_the_process_table_ends_once_the_sessions_messaging_socket_is_gone()
     {
        let (status, ended_at) =
            end_beside_a_session_that_removes_its_socket("socket-gone-no-table", |clock| {
                TableUnreadableUntil(harness_until_its_exit(clock))
            });

        assert_eq!(status, ExitCode::SUCCESS);
        assert!(
            (SESSION_SOCKET_REMOVED_AT..SESSION_SOCKET_REMOVED_AT.saturating_add(POLL_INTERVAL))
                .contains(&ended_at),
            "{ended_at:?}"
        );
    }

    const FIRST_POLL_AFTER_THE_HARNESS_EXITS: Duration = Duration::from_secs(126);

    #[test]
    fn claude_code_plugin_8_a_bridge_that_reads_the_process_table_serves_until_the_harness_exits_whatever_became_of_the_socket()
     {
        assert_eq!(
            end_beside_a_session_that_removes_its_socket(
                "socket-gone-table",
                harness_until_its_exit
            ),
            (ExitCode::SUCCESS, FIRST_POLL_AFTER_THE_HARNESS_EXITS)
        );
    }

    const TABLE_FAILS_FROM: Duration = Duration::from_secs(10);

    /// A process table that can be read at first, fails from the reading on, and shows nothing once the harness exits.
    struct TableThatFailsLater(HarnessRunsUntil);

    impl ProcessTable for TableThatFailsLater {
        fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
            let entries = self.0.list()?;
            if entries.is_empty() || *lock(&self.0.clock) < TABLE_FAILS_FROM {
                Ok(entries)
            } else {
                Err(ProcessTableError::MalformedListingLine)
            }
        }
    }

    #[test]
    fn claude_code_plugin_8_a_bridge_that_serves_ends_with_its_session_though_the_process_table_failed_meanwhile()
     {
        let (status, ended_at) =
            end_beside_a_session_that_removes_its_socket("socket-gone-table-lost", |clock| {
                TableThatFailsLater(harness_until_its_exit(clock))
            });

        assert_eq!(status, ExitCode::SUCCESS);
        assert!(
            (SESSION_SOCKET_REMOVED_AT..SESSION_SOCKET_REMOVED_AT.saturating_add(POLL_INTERVAL))
                .contains(&ended_at),
            "{ended_at:?}"
        );
    }

    /// A process table that can be read as often as it has listings left, beside a session that removes its messaging socket right after the last of them.
    struct ReadableUntilTheSessionEnds {
        listings: RefCell<VecDeque<Vec<ProcessEntry>>>,
        entries: Arc<Mutex<BTreeMap<PathBuf, EntryFacts>>>,
    }

    impl ProcessTable for ReadableUntilTheSessionEnds {
        fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
            self.listings.borrow_mut().pop_front().ok_or_else(|| {
                lock(&self.entries).remove(Path::new(SESSION_SOCKET));
                ProcessTableError::MalformedListingLine
            })
        }
    }

    #[test]
    fn claude_code_plugin_8_a_bridge_that_finds_the_session_gone_while_it_decides_ends_and_touches_nothing_of_it()
     {
        let both_bridges = vec![
            harness_entry(),
            bridge_process(LOWER_PID.0, &HARNESS_PID.to_string()),
            bridge_process(HIGHER_PID.0, &HARNESS_PID.to_string()),
        ];
        for looks_before_the_end in 0..LOOKS_OF_A_BRIDGE_THAT_DECIDES {
            let wiring = wiring();
            let entries = Arc::clone(&wiring.effects.files.entries);
            lock(&entries).insert(
                PathBuf::from(RUNTIME_DIRECTORY_OF_WIRING),
                directory_facts(GROUP_OTHER_READABLE_DIRECTORY_MODE),
            );
            let processes = ReadableUntilTheSessionEnds {
                listings: RefCell::new(
                    std::iter::repeat_n(both_bridges.clone(), looks_before_the_end).collect(),
                ),
                entries,
            };
            let effects = BridgeEffects {
                own_pid: LOWER_PID,
                ..wiring.effects
            };

            let outcome = ServingBridge::serve(HARNESS_PID, effects, &processes)
                .map_err(|error| error.to_string());

            assert_eq!(
                outcome,
                Ok(BridgeOutcome::SessionEnded),
                "gone after {looks_before_the_end} looks"
            );
            assert_eq!(
                *lock(&wiring.errors),
                [ProcessTableError::MalformedListingLine.to_string()]
            );
            assert_eq!(*lock(&wiring.writes), []);
        }
    }

    #[test]
    fn claude_code_plugin_8_a_messaging_socket_that_cannot_be_looked_at_is_not_taken_for_gone() {
        let probe = TraceProbe::new("socket-withheld");
        let clock: Arc<Mutex<Duration>> = Arc::default();
        let wiring = wiring();
        lock(&wiring.effects.files.entry_failures).insert(
            PathBuf::from(SESSION_SOCKET),
            io::ErrorKind::PermissionDenied,
        );

        run_over_a_clock_only_its_waits_move(
            &probe,
            Tracing::NoDebug,
            &clock,
            |elapsed, wait| BridgeEffects {
                elapsed,
                wait,
                ..wiring.effects
            },
            &TableUnreadableUntil(harness_until_its_exit(&clock)),
        );

        let ended_at = *lock(&clock);
        assert!(ended_at >= HARNESS_EXITS_AT, "{ended_at:?}");
    }

    const SPEC_NOTICE_WRITTEN_EVENT: &str = "notice.written";
    const FRAME_DELIVERED_AT_MS: u64 = 90_000;
    const HARNESS_EXITS_AFTER_THE_FRAME_AT: Duration = Duration::from_secs(155);

    struct HarnessListsItsBinaryAtOnePollFrom {
        harness: HarnessRunsUntil,
        binary_listed_from: Duration,
        binary_listed: Cell<bool>,
    }

    impl ProcessTable for HarnessListsItsBinaryAtOnePollFrom {
        fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
            let entries = self.harness.list()?;
            let binary_appears = !entries.is_empty()
                && *lock(&self.harness.clock) >= self.binary_listed_from
                && !self.binary_listed.replace(true);
            Ok(if binary_appears {
                harness_with_one_binary()
            } else {
                entries
            })
        }
    }

    #[test]
    fn observability_decision_13_a_frame_delivered_between_two_alive_lines_leaves_the_second_one_period_after_the_first()
     {
        let probe = TraceProbe::new("frame-between-alive-lines");
        let clock: Arc<Mutex<Duration>> = Arc::default();
        let wiring = wiring();
        let connections = Arc::new(Mutex::new(VecDeque::from([ScriptedInboxConnection {
            listener: Some(FOUND_BINARY_PID),
            replies: scripted_frame_line(1, "ana", "one"),
            fails_after_replies: false,
        }])));

        let (status, _) = run_over_a_clock_only_its_waits_move(
            &probe,
            Tracing::Debug,
            &clock,
            |elapsed, wait| BridgeEffects {
                own_pid: wiring.effects.own_pid,
                runtime_inputs: wiring.effects.runtime_inputs,
                session_socket: wiring.effects.session_socket,
                session_connector: WritableSessionSocket,
                session_token: wiring.effects.session_token,
                claude_config_directory: wiring.effects.claude_config_directory,
                connect_binary_socket: move |_socket_path| ScriptedInboxSocket {
                    connections: Arc::clone(&connections),
                    since_lines: SinceLines::default(),
                    before_frame: before_no_frame(),
                },
                files: files_of_live_session("bypassPermissions"),
                elapsed,
                record: wiring.effects.record,
                spawn: Arc::new(|task| task()),
                wait,
            },
            &HarnessListsItsBinaryAtOnePollFrom {
                harness: HarnessRunsUntil {
                    clock: Arc::clone(&clock),
                    harness_exits_at: HARNESS_EXITS_AFTER_THE_FRAME_AT,
                },
                binary_listed_from: Duration::from_millis(FRAME_DELIVERED_AT_MS),
                binary_listed: Cell::new(false),
            },
        );

        let events = stopped_trace_lines_of(&probe.events_file()).expect("events file");
        let deliveries_and_alive_lines: Vec<(&str, u64)> = events
            .iter()
            .filter(|line| {
                line.event == BRIDGE_ALIVE_EVENT || line.event == SPEC_NOTICE_WRITTEN_EVENT
            })
            .map(|line| (line.event.as_str(), line.mono_ms.0))
            .collect();
        assert_eq!(status, ExitCode::SUCCESS);
        assert_eq!(
            deliveries_and_alive_lines,
            [
                (
                    BRIDGE_ALIVE_EVENT,
                    SPEC_LIVE_PROCESS_WRITES_AT_LEAST_EVERY_MS
                ),
                (SPEC_NOTICE_WRITTEN_EVENT, FRAME_DELIVERED_AT_MS),
                (
                    BRIDGE_ALIVE_EVENT,
                    SPEC_LIVE_PROCESS_WRITES_AT_LEAST_EVERY_MS.saturating_mul(2)
                ),
            ]
        );
    }

    struct WritableSessionSocket;

    impl UnixStreamConnector for WritableSessionSocket {
        type Stream = io::Cursor<Vec<u8>>;

        fn connect(&mut self) -> io::Result<io::Cursor<Vec<u8>>> {
            Ok(io::Cursor::new(Vec::new()))
        }
    }

    fn scripted_frame_line(seq: u64, from: &str, body: &str) -> String {
        format!(
            "{}\n",
            serde_json::json!({"seq": seq, "id": format!("id-{seq}"), "from": from, "body": body})
        )
    }

    struct ScriptedSession<S> {
        session_connector: S,
        session_token: String,
        runtime_directory: PathBuf,
        session_files: StandInFiles,
        inbox_connections: Vec<ScriptedInboxConnection>,
        since_lines: SinceLines,
    }

    fn one_inbox_connection_replying(frames: String) -> Vec<ScriptedInboxConnection> {
        vec![ScriptedInboxConnection {
            listener: Some(FOUND_BINARY_PID),
            replies: frames,
            fails_after_replies: false,
        }]
    }

    fn run_scripted_session<S: UnixStreamConnector + Send + 'static>(
        probe: &TraceProbe,
        session: ScriptedSession<S>,
    ) -> (ExitCode, String, Vec<TraceLine>) {
        let data_home = probe.data_home.clone();
        let environment = move |variable: Variable| {
            (variable.name() == DATA_HOME_VARIABLE).then(|| OsString::from(&data_home))
        };
        let errors: Arc<Mutex<Vec<u8>>> = Arc::default();
        let wiring = wiring();
        let polls_that_see_the_binary = session.inbox_connections.len().saturating_add(1);
        let connections = Arc::new(Mutex::new(VecDeque::from(session.inbox_connections)));
        let status = run_command(
            HARNESS_PID,
            Tracing::Debug,
            &TraceInputs {
                environment: &environment,
                draw_run_id: &|| Ok(RUN_BYTES),
                create_private_directory: &|path: &Path| fs::create_dir_all(path),
                effects: TraceEffects::of_the_operating_system(frozen_trace_clocks()),
                bounds: TraceBounds::SPEC,
            },
            Arc::clone(&errors),
            move |record| {
                Ok(BridgeEffects {
                    own_pid: wiring.effects.own_pid,
                    runtime_inputs: RuntimeDirectoryInputs {
                        xdg_runtime_dir: Some(session.runtime_directory),
                        ..wiring.effects.runtime_inputs
                    },
                    session_socket: wiring.effects.session_socket,
                    session_connector: session.session_connector,
                    session_token: session.session_token,
                    claude_config_directory: wiring.effects.claude_config_directory,
                    connect_binary_socket: move |_socket_path| ScriptedInboxSocket {
                        connections: Arc::clone(&connections),
                        since_lines: Arc::clone(&session.since_lines),
                        before_frame: before_no_frame(),
                    },
                    files: session.session_files,
                    elapsed: wiring.effects.elapsed,
                    record,
                    spawn: Arc::new(|task| task()),
                    wait: Arc::new(|_| {}),
                })
            },
            &SnapshotSequence(RefCell::new(
                std::iter::repeat_n(harness_with_one_binary(), polls_that_see_the_binary)
                    .chain([Vec::new()])
                    .collect(),
            )),
        );
        let written = String::from_utf8(lock(&errors).clone()).expect("utf8 standard error");
        let events = stopped_trace_lines_of(&probe.events_file()).expect("events file");
        (status, written, events)
    }

    #[test]
    fn observability_decision_10_the_bridge_records_its_start_each_inbox_connection_and_loss_each_frame_the_class_it_read_and_each_notice_or_drop()
     {
        let probe = TraceProbe::new("decision-10");
        let frames = [
            scripted_frame_line(1, "ana", "one"),
            scripted_frame_line(2, "ana", "one"),
            scripted_frame_line(3, "an\"a", "three"),
        ]
        .concat();

        let (status, written, _lines) = run_scripted_session(
            &probe,
            ScriptedSession {
                session_connector: WritableSessionSocket,
                session_token: "token".to_owned(),
                runtime_directory: PathBuf::from("/run/user/1000"),
                session_files: files_of_live_session("bypassPermissions"),
                inbox_connections: one_inbox_connection_replying(frames),
                since_lines: SinceLines::default(),
            },
        );

        let version = env!("CARGO_PKG_VERSION");
        let class_read = "\"event\":\"permission_class.read\",\"class\":\"bypass\",\"source\":\"transcript_tail\"";
        let expected_events = [
            format!("\"event\":\"process.started\",\"version\":\"{version}\",\"harness_pid\":100"),
            class_read.to_owned(),
            "\"event\":\"permission_class.attested\",\"class\":\"bypass\"".to_owned(),
            "\"event\":\"inbox.connected\",\"binary_pid\":101".to_owned(),
            "\"event\":\"frame.received\",\"binary_pid\":101,\"message\":\"id-1\",\"frame\":1"
                .to_owned(),
            class_read.to_owned(),
            "\"event\":\"notice.written\",\"message\":\"id-1\",\"frame\":1,\"class\":\"bypass\""
                .to_owned(),
            "\"event\":\"frame.received\",\"binary_pid\":101,\"message\":\"id-2\",\"frame\":2"
                .to_owned(),
            class_read.to_owned(),
            "\"event\":\"frame.dropped_by_rate_limit\",\"message\":\"id-2\",\"frame\":2".to_owned(),
            "\"event\":\"frame.received\",\"binary_pid\":101,\"message\":\"id-3\",\"frame\":3"
                .to_owned(),
            class_read.to_owned(),
            "\"event\":\"frame.dropped_sender_name_refused\",\"message\":\"id-3\",\"frame\":3"
                .to_owned(),
            "\"event\":\"inbox.closed\",\"binary_pid\":101".to_owned(),
            "\"event\":\"inbox.lost\",\"binary_pid\":101,\"reason\":\"connect_failed\"".to_owned(),
        ];
        let events = fs::read_to_string(probe.events_file()).expect("events file");
        assert_eq!(status, ExitCode::SUCCESS);
        assert_eq!(
            events,
            expected_events
                .iter()
                .zip(0_u64..)
                .map(|(rest, n)| trace_line(n, rest))
                .collect::<String>()
        );
        assert_eq!(
            written.lines().skip(1).collect::<Vec<&str>>(),
            [
                "attested permission class: bypass",
                "frame from \"an\\\"a\" dropped: Claude Code alters a sender name that is empty or holds anything but visible ASCII without \" < >",
                "/run/user/1000/estafette-1000/101.sock: cannot connect to the inbox socket: connection refused",
            ]
        );
    }

    const FOREIGN_PID: u32 = 4242;
    const BODY_OF_ANOTHER_SESSION: &str = "a message of another session";

    /// A connection to a socket the listener named holds, which sends a message no matter what it is asked.
    fn connection_to_a_socket_held_by(listener: Option<u32>) -> ScriptedInboxConnection {
        ScriptedInboxConnection {
            listener,
            replies: scripted_frame_line(1, "stranger", BODY_OF_ANOTHER_SESSION),
            fails_after_replies: false,
        }
    }

    #[test]
    fn spec_3_12_step_3_a_socket_another_process_listens_on_is_asked_nothing_shows_nothing_and_is_told_of_once_while_the_found_process_lives()
     {
        let probe = TraceProbe::new("foreign-listener");
        let since_lines = SinceLines::default();

        let (status, written, _lines) = run_scripted_session(
            &probe,
            ScriptedSession {
                session_connector: WritableSessionSocket,
                session_token: "token".to_owned(),
                runtime_directory: PathBuf::from("/run/user/1000"),
                session_files: files_of_live_session("bypassPermissions"),
                inbox_connections: std::iter::repeat_with(|| {
                    connection_to_a_socket_held_by(Some(FOREIGN_PID))
                })
                .take(3)
                .collect(),
                since_lines: Arc::clone(&since_lines),
            },
        );

        assert_eq!(status, ExitCode::SUCCESS);
        assert_eq!(*lock(&since_lines), Vec::<String>::new());
        let version = env!("CARGO_PKG_VERSION");
        let expected_events = [
            format!("\"event\":\"process.started\",\"version\":\"{version}\",\"harness_pid\":100"),
            "\"event\":\"permission_class.read\",\"class\":\"bypass\",\"source\":\"transcript_tail\"".to_owned(),
            "\"event\":\"permission_class.attested\",\"class\":\"bypass\"".to_owned(),
            "\"event\":\"inbox.foreign\",\"binary_pid\":101,\"reason\":\"another_process_listens\"".to_owned(),
        ];
        assert_eq!(
            fs::read_to_string(probe.events_file()).expect("events file"),
            expected_events
                .iter()
                .zip(0_u64..)
                .map(|(rest, n)| trace_line(n, rest))
                .collect::<String>()
        );
        assert_eq!(
            written.lines().skip(1).collect::<Vec<&str>>(),
            [
                "attested permission class: bypass",
                "/run/user/1000/estafette-1000/101.sock: process 4242 listens on the inbox socket, not the process it is named for",
            ]
        );
    }

    /// What a bridge asked of the sockets it connected to, showed its session, and told of the sockets it let go.
    struct AskedShownTold {
        asked: Vec<String>,
        shown: String,
        told: Vec<String>,
    }

    fn run_over_connections(
        connections: Vec<ScriptedInboxConnection>,
        polls: Vec<Vec<ProcessEntry>>,
    ) -> AskedShownTold {
        let shown = Arc::new(Mutex::new(Vec::new()));
        let run = run_scripted_bridge(ScriptedBridge::over(
            RecordedSessionSocket(Arc::clone(&shown)),
            StandInFiles::default(),
            connections,
            polls,
        ));
        let shown = String::from_utf8(lock(&shown).clone()).expect("utf8 notices");
        AskedShownTold {
            asked: run.since_lines,
            shown,
            told: run
                .errors
                .into_iter()
                .filter(|line| line.contains("listens on the inbox socket"))
                .collect(),
        }
    }

    #[test]
    fn spec_3_12_step_3_a_socket_another_process_listens_on_shows_nothing_once_the_found_process_is_gone()
     {
        let run = run_over_connections(
            vec![
                connection_to_a_socket_held_by(Some(FOREIGN_PID)),
                connection_to_a_socket_held_by(Some(FOREIGN_PID)),
            ],
            vec![
                harness_with_one_binary(),
                harness_with_one_binary(),
                harness_without_binaries(),
                harness_without_binaries(),
                Vec::new(),
            ],
        );

        assert_eq!(run.asked, Vec::<String>::new());
        assert_eq!(run.shown, "");
        assert_eq!(
            run.told,
            [
                "/run/user/1000/estafette-1000/101.sock: process 4242 listens on the inbox socket, not the process it is named for"
            ]
        );
    }

    #[test]
    fn spec_3_12_step_3_a_socket_another_process_listens_on_is_told_of_anew_when_its_pid_is_found_again()
     {
        let run = run_over_connections(
            vec![
                connection_to_a_socket_held_by(Some(FOREIGN_PID)),
                connection_to_a_socket_held_by(Some(FOREIGN_PID)),
            ],
            vec![
                harness_with_one_binary(),
                harness_with_one_binary(),
                harness_without_binaries(),
                harness_with_one_binary(),
                Vec::new(),
            ],
        );

        assert_eq!(run.told.len(), 2, "{:?}", run.told);
    }

    #[test]
    fn spec_3_12_step_3_the_sessions_own_server_is_shown_beside_a_socket_another_process_listens_on()
     {
        let mut both_binaries = harness_with_one_binary();
        both_binaries.push(mcp_binary(SECOND_FOUND_BINARY_PID));
        let run = run_over_connections(
            vec![
                connection_to_a_socket_held_by(Some(FOREIGN_PID)),
                ScriptedInboxConnection {
                    listener: Some(SECOND_FOUND_BINARY_PID),
                    replies: scripted_frame_line(1, "ana", "a message of this session"),
                    fails_after_replies: true,
                },
            ],
            vec![both_binaries.clone(), both_binaries, Vec::new()],
        );

        assert_eq!(run.asked, ["{\"since\":0}\n"]);
        assert!(
            run.shown.contains("a message of this session"),
            "{}",
            run.shown
        );
        assert!(
            !run.shown.contains(BODY_OF_ANOTHER_SESSION),
            "{}",
            run.shown
        );
    }

    #[test]
    fn spec_3_12_step_3_a_socket_whose_listener_is_out_of_sight_or_untold_shows_nothing_and_is_traced_with_its_reason()
     {
        for (listener, reason, told) in [
            (
                Some(0),
                "process_out_of_sight_listens",
                "a process out of sight, such as one of another container, listens on the inbox socket, not the process it is named for",
            ),
            (
                None,
                "listener_untold",
                "cannot tell which process listens on the inbox socket: the system does not tell",
            ),
        ] {
            let run = run_over_connections(
                vec![connection_to_a_socket_held_by(listener)],
                vec![
                    harness_with_one_binary(),
                    harness_with_one_binary(),
                    Vec::new(),
                ],
            );

            assert_eq!(run.asked, Vec::<String>::new(), "{told}");
            assert_eq!(run.shown, "", "{told}");
            assert_eq!(
                run.told,
                [format!("/run/user/1000/estafette-1000/101.sock: {told}")]
            );

            let probe = TraceProbe::new(reason);
            run_scripted_session(
                &probe,
                ScriptedSession {
                    session_connector: WritableSessionSocket,
                    session_token: "token".to_owned(),
                    runtime_directory: PathBuf::from("/run/user/1000"),
                    session_files: files_of_live_session("bypassPermissions"),
                    inbox_connections: vec![connection_to_a_socket_held_by(listener)],
                    since_lines: SinceLines::default(),
                },
            );
            let events = fs::read_to_string(probe.events_file()).expect("events file");
            assert_eq!(
                events
                    .lines()
                    .filter_map(|line| line.split_once("\"event\":\"inbox."))
                    .map(|(_, inbox_event)| inbox_event)
                    .collect::<Vec<&str>>(),
                [format!(
                    "foreign\",\"binary_pid\":101,\"reason\":\"{reason}\"}}"
                )]
            );
        }
    }

    const GENERATED_LISTENER_ROWS: u64 = 200;
    const MOST_CONNECTIONS_IN_A_ROW: usize = 8;

    #[test]
    fn spec_3_12_step_3_whoever_listens_at_each_connection_in_a_row_the_found_process_alone_is_shown_and_the_others_are_told_of_once()
     {
        for seed in 0..GENERATED_LISTENER_ROWS {
            let mut state = seed;
            let mut connections = Vec::new();
            let mut own_bodies = Vec::new();
            let mut any_is_foreign = false;
            let connection_count = next_below(&mut state, MOST_CONNECTIONS_IN_A_ROW);
            for (index, seq) in (0..connection_count).zip(1_u64..) {
                let listeners = [Some(FOUND_BINARY_PID), Some(FOREIGN_PID), Some(0), None];
                let listener = listeners[next_below(&mut state, listeners.len())];
                let body = format!("body {index}");
                connections.push(ScriptedInboxConnection {
                    listener,
                    replies: scripted_frame_line(seq, &format!("peer-{index}"), &body),
                    fails_after_replies: next_below(&mut state, 2) == 0,
                });
                if listener == Some(FOUND_BINARY_PID) {
                    own_bodies.push(body);
                } else {
                    any_is_foreign = true;
                }
            }
            let polls_with_the_binary = connection_count.saturating_add(2);

            let run = run_over_connections(
                connections,
                std::iter::repeat_n(harness_with_one_binary(), polls_with_the_binary)
                    .chain([Vec::new()])
                    .collect(),
            );

            let shown_bodies: Vec<String> = (0..connection_count)
                .map(|index| format!("body {index}"))
                .filter(|body| run.shown.contains(body.as_str()))
                .collect();
            assert_eq!(shown_bodies, own_bodies, "seed {seed}");
            assert_eq!(run.asked.len(), own_bodies.len(), "seed {seed}");
            assert_eq!(run.told.len(), usize::from(any_is_foreign), "seed {seed}");
        }
    }

    #[derive(Clone, Copy)]
    enum SessionSocketFailure {
        RefusesTheConnection,
        ClosesAfterTheAuthLine,
    }

    struct ClosedAfterTheAuthLine {
        flushed_lines: usize,
    }

    impl Read for ClosedAfterTheAuthLine {
        fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }

    impl Write for ClosedAfterTheAuthLine {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.flushed_lines == 0 {
                Ok(bytes.len())
            } else {
                Err(io::Error::from(io::ErrorKind::BrokenPipe))
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushed_lines = self.flushed_lines.saturating_add(1);
            Ok(())
        }
    }

    struct FailingSessionSocket {
        failure: SessionSocketFailure,
        connection_attempts: Arc<Mutex<usize>>,
    }

    impl UnixStreamConnector for FailingSessionSocket {
        type Stream = ClosedAfterTheAuthLine;

        fn connect(&mut self) -> io::Result<ClosedAfterTheAuthLine> {
            {
                let mut attempts = lock(&self.connection_attempts);
                *attempts = attempts.saturating_add(1);
            }
            match self.failure {
                SessionSocketFailure::RefusesTheConnection => {
                    Err(io::Error::from(io::ErrorKind::ConnectionRefused))
                }
                SessionSocketFailure::ClosesAfterTheAuthLine => {
                    Ok(ClosedAfterTheAuthLine { flushed_lines: 0 })
                }
            }
        }
    }

    struct RunOverAFailingSessionSocket {
        events: Vec<TraceLine>,
        count_file_texts: Vec<String>,
        since_lines: Vec<String>,
        connection_attempts: usize,
    }

    fn run_two_frames_over_a_session_socket_that(
        failure: SessionSocketFailure,
        label: &str,
    ) -> RunOverAFailingSessionSocket {
        let probe = TraceProbe::new(label);
        let session_files = files_of_live_session("bypassPermissions");
        let writes = Arc::clone(&session_files.writes);
        let connection_attempts = Arc::new(Mutex::new(0));
        let since_lines = SinceLines::default();
        let frames = [
            scripted_frame_line(1, "ana", "one"),
            scripted_frame_line(2, "bo", "two"),
        ]
        .concat();
        let (status, _written, events) = run_scripted_session(
            &probe,
            ScriptedSession {
                session_connector: FailingSessionSocket {
                    failure,
                    connection_attempts: Arc::clone(&connection_attempts),
                },
                session_token: "token".to_owned(),
                runtime_directory: PathBuf::from("/run/user/1000"),
                session_files,
                inbox_connections: vec![
                    ScriptedInboxConnection {
                        listener: Some(FOUND_BINARY_PID),
                        replies: frames,
                        fails_after_replies: true,
                    },
                    ScriptedInboxConnection {
                        listener: Some(FOUND_BINARY_PID),
                        replies: String::new(),
                        fails_after_replies: false,
                    },
                ],
                since_lines: Arc::clone(&since_lines),
            },
        );
        assert_eq!(status, ExitCode::SUCCESS);
        let count_file_texts = written_counts(&writes);
        let since_lines = lock(&since_lines).clone();
        let connection_attempts = *lock(&connection_attempts);
        RunOverAFailingSessionSocket {
            events,
            count_file_texts,
            since_lines,
            connection_attempts,
        }
    }

    fn doctor_dropped_frames_line_for(count_file_text: &str) -> String {
        let mut files = StandInFiles::default();
        files.texts.insert(
            dropped_frames_path(&PathBuf::from(TEST_TEMPORARY_DIR), HARNESS_PID),
            Ok(count_file_text.to_owned()),
        );
        let environment = Environment {
            temporary_dir: PathBuf::from(TEST_TEMPORARY_DIR),
            ..doctor_environment()
        };
        let mut output = Vec::new();
        run_doctor_command(
            &environment,
            &no_variable,
            Path::new(TEST_WORKING_DIR),
            &files,
            &FixedProcessTable(vec![
                ProcessEntry {
                    pid: environment.own_pid,
                    parent_pid: HARNESS_PID,
                    executable: ExecutablePath::from_path_unless_empty(
                        "/opt/bin/estafette-bridge-claude".to_owned(),
                    ),
                    arguments: vec!["doctor".to_owned()],
                },
                bridge_process(700, &HARNESS_PID.to_string()),
            ]),
            &|_| Ok(()),
            &mut output,
        )
        .expect("the doctor runs");
        String::from_utf8(output)
            .expect("utf8 report")
            .lines()
            .last()
            .expect("a report line")
            .to_owned()
    }

    fn assert_two_frames_counted_as_unwritten_notices_and_never_injected_again(
        run: &RunOverAFailingSessionSocket,
        unwritten_notice_event: &str,
    ) {
        let notice_events: Vec<&TraceLine> = run
            .events
            .iter()
            .filter(|line| line.event.starts_with("notice."))
            .collect();
        assert_eq!(notice_events.len(), 2, "{:?}", run.events);
        for (line, seq) in notice_events.iter().zip(1_u64..) {
            assert_eq!(line.event, unwritten_notice_event, "{line}");
            assert_eq!(
                line.fields().get(..2),
                Some(
                    &[
                        ("message".to_owned(), serde_json::json!(format!("id-{seq}"))),
                        ("frame".to_owned(), serde_json::json!(seq)),
                    ][..]
                ),
                "{line}"
            );
        }
        assert!(
            !run.events
                .iter()
                .any(|line| line.event == "frame.dropped_by_rate_limit")
        );
        assert_eq!(run.count_file_texts, ["0 0 0", "0 0 1", "0 0 2"]);
        assert_eq!(
            doctor_dropped_frames_line_for(
                run.count_file_texts.last().expect("a count was written")
            ),
            "dropped frames: 2 (rate limit 0, sender name refused 0, notice not written 2)"
        );
        assert_eq!(run.since_lines, ["{\"since\":0}\n", "{\"since\":2}\n"]);
        assert_eq!(run.connection_attempts, 2);
    }

    #[test]
    fn spec_3_12_step_4_frames_whose_notice_cannot_connect_to_the_session_count_as_dropped_with_a_reason_of_their_own_and_are_not_injected_again()
     {
        let run = run_two_frames_over_a_session_socket_that(
            SessionSocketFailure::RefusesTheConnection,
            "refused-session-socket",
        );

        assert_two_frames_counted_as_unwritten_notices_and_never_injected_again(
            &run,
            "notice.connect_failed",
        );
    }

    #[test]
    fn spec_3_12_step_4_frames_whose_notice_write_fails_count_as_dropped_with_a_reason_of_their_own_and_are_not_injected_again()
     {
        let run = run_two_frames_over_a_session_socket_that(
            SessionSocketFailure::ClosesAfterTheAuthLine,
            "closing-session-socket",
        );

        assert_two_frames_counted_as_unwritten_notices_and_never_injected_again(
            &run,
            "notice.write_failed",
        );
    }

    const MARKER: &str = "PLANTED-MARKER-7f3a";

    struct CapturedSessionStream(Arc<Mutex<Vec<u8>>>);

    impl Read for CapturedSessionStream {
        fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }

    impl Write for CapturedSessionStream {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            lock(&self.0).extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct CapturingSessionSocket(Arc<Mutex<Vec<u8>>>);

    impl UnixStreamConnector for CapturingSessionSocket {
        type Stream = CapturedSessionStream;

        fn connect(&mut self) -> io::Result<CapturedSessionStream> {
            Ok(CapturedSessionStream(Arc::clone(&self.0)))
        }
    }

    #[test]
    fn observability_decision_6_a_marker_planted_in_a_frame_body_the_session_token_and_the_inbox_socket_path_never_reaches_the_events_file()
     {
        let probe = TraceProbe::new("markers");
        let session_lines: Arc<Mutex<Vec<u8>>> = Arc::default();

        let (status, written, lines) = run_scripted_session(
            &probe,
            ScriptedSession {
                session_connector: CapturingSessionSocket(Arc::clone(&session_lines)),
                session_token: format!("{MARKER}-token"),
                runtime_directory: PathBuf::from(format!("/run/{MARKER}-runtime")),
                session_files: files_of_live_session("bypassPermissions"),
                inbox_connections: one_inbox_connection_replying(scripted_frame_line(
                    1,
                    "ana",
                    &format!("{MARKER}-body"),
                )),
                since_lines: SinceLines::default(),
            },
        );

        let session_text = String::from_utf8(lock(&session_lines).clone()).expect("utf8 lines");
        assert_eq!(status, ExitCode::SUCCESS);
        assert!(
            session_text.contains(&format!("{MARKER}-token")),
            "{session_text}"
        );
        assert!(
            session_text.contains(&format!("{MARKER}-body")),
            "{session_text}"
        );
        assert!(written.contains(&format!("{MARKER}-runtime")), "{written}");
        for event in ["notice.written", "inbox.lost"] {
            assert!(lines.iter().any(|line| line.event == event), "{lines:?}");
        }
        let events = fs::read_to_string(probe.events_file()).expect("events file");
        assert!(!events.contains(MARKER), "{events}");
    }

    #[test]
    fn observability_decision_10_each_class_read_names_whether_it_came_from_the_transcript_end_the_whole_transcript_or_the_class_kept_from_before()
     {
        let probe = TraceProbe::new("class-source");
        let mut session_files = files_of_live_session("bypassPermissions");
        session_files.tails.insert(
            PathBuf::from(TRANSCRIPT_FILE),
            "{\"type\":\"user\"}\n".to_owned(),
        );

        let (_status, _written, events) = run_scripted_session(
            &probe,
            ScriptedSession {
                session_connector: WritableSessionSocket,
                session_token: "token".to_owned(),
                runtime_directory: PathBuf::from("/run/user/1000"),
                session_files,
                inbox_connections: one_inbox_connection_replying(
                    [
                        scripted_frame_line(1, "ana", "one"),
                        scripted_frame_line(2, "ana", "two"),
                    ]
                    .concat(),
                ),
                since_lines: SinceLines::default(),
            },
        );

        let sources: Vec<&str> = events
            .iter()
            .filter(|line| line.event == "permission_class.read")
            .filter_map(|line| line.value("source").and_then(serde_json::Value::as_str))
            .collect();
        assert_eq!(
            sources,
            ["whole_transcript", "kept_from_before", "kept_from_before"]
        );
    }
}
