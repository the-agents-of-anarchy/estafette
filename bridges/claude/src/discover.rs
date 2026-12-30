use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs::Metadata;
use std::io::{self, ErrorKind};
use std::num::ParseIntError;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
#[cfg(target_os = "macos")]
use std::process::Output;
use std::str::FromStr;
use std::time::Duration;

#[cfg(any(target_os = "linux", test))]
use estafette_private_entry::same_entry;

#[cfg(target_os = "macos")]
use crate::child_command::command_without_what_is_withheld;

/// The pause `follow_binary_sockets` waits between two looks for the session's servers.
pub const POLL_INTERVAL: Duration = Duration::from_millis(2000);
/// How many looks go by for each one that asks for every process, so that a server that one look took for a stranger, or whose socket is not in the runtime directory, is found within a minute.
const LOOKS_FOR_EACH_WHOLE_ONE: u32 = 30;
pub(crate) const BINARY_EXECUTABLE_NAME: &str = "estafette";
/// The option of the binary that names the member to join as at its start.
const NAME_OPTION: &str = "--name";
const OPTION_VALUE_SEPARATOR: char = '=';
const MCP_MODE_ARGUMENT: &str = "mcp";
const RUNTIME_DIRECTORY_PREFIX: &str = "estafette-";
const SOCKET_FILE_SUFFIX: &str = ".sock";
const PS_PROGRAM: &str = "ps";
#[cfg(target_os = "macos")]
const PS_ALL_PROCESSES_FLAG: &str = "-A";
#[cfg(target_os = "macos")]
const PS_ONE_PROCESS_FLAG: &str = "-p";
#[cfg(target_os = "macos")]
const PS_EXIT_CODE_WHERE_NONE_IS_LISTED: i32 = 1;
#[cfg(target_os = "macos")]
const PS_OUTPUT_FORMAT_FLAG: &str = "-o";
#[cfg(target_os = "macos")]
const PS_COMMAND_LINE_COLUMNS: &str = "pid=,ppid=,args=";
#[cfg(target_os = "macos")]
const PS_EXECUTABLE_PATH_COLUMNS: &str = "pid=,comm=";
#[cfg(any(target_os = "linux", test))]
const PROC_DIRECTORY: &str = "/proc";
#[cfg(any(target_os = "linux", test))]
const EXECUTABLE_LINK_NAME: &str = "exe";
/// What Linux adds to the path of a running program once an update has renamed another file over it, or once it was removed.
#[cfg(any(target_os = "linux", test))]
const REPLACED_PROGRAM_ENDING: &str = " (deleted)";
#[cfg(any(target_os = "linux", test))]
const COMMAND_LINE_FILE_NAME: &str = "cmdline";
#[cfg(any(target_os = "linux", test))]
const STATUS_FILE_NAME: &str = "stat";
#[cfg(any(target_os = "linux", test))]
const THREAD_STATUS_FILE_NAME: &str = "status";
/// How the line begins in which a thread's status names the process it belongs to.
#[cfg(any(target_os = "linux", test))]
const PROCESS_OF_A_THREAD_LABEL: &str = "Tgid:";
#[cfg(any(target_os = "linux", test))]
const COMMAND_NAME_CLOSER: char = ')';
#[cfg(any(target_os = "linux", test))]
const PARENT_PID_FIELD_AFTER_COMMAND_NAME: usize = 1;
#[cfg(any(target_os = "linux", test))]
const NO_SUCH_PROCESS_ERROR_NUMBER: i32 = 3;
#[cfg(any(target_os = "linux", test))]
const ARGUMENT_TERMINATOR: u8 = 0;
/// The parent the system gives a process that no other one started.
const NO_PROCESS: Pid = Pid(0);

/// An operating system process id.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Pid(pub u32);

impl fmt::Display for Pid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl FromStr for Pid {
    type Err = ParseIntError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse().map(Self)
    }
}

/// One process, its arguments whole where the system delimits them and split on whitespace where it does not.
#[derive(Clone, Debug)]
pub struct ProcessEntry {
    pub pid: Pid,
    pub parent_pid: Pid,
    pub executable: Option<ExecutablePath>,
    pub arguments: Vec<String>,
}

impl ProcessEntry {
    /// The executable's path as text, where the system gave one.
    pub(crate) fn executable_path(&self) -> Option<&str> {
        self.executable.as_ref().map(ExecutablePath::as_str)
    }
}

#[cfg(test)]
impl ProcessEntry {
    /// Builds an entry from plain values, the executable being none when empty.
    pub(crate) fn from_plain_values(
        pid: u32,
        parent_pid: u32,
        executable: &str,
        arguments: &[&str],
    ) -> Self {
        Self {
            pid: Pid(pid),
            parent_pid: Pid(parent_pid),
            executable: ExecutablePath::from_path_unless_empty(executable.to_owned()),
            arguments: arguments
                .iter()
                .map(|argument| (*argument).to_owned())
                .collect(),
        }
    }
}

/// Why the process table could not be listed or read.
#[derive(Debug)]
pub enum ProcessTableError {
    ListingFailed(std::io::Error),
    #[cfg(any(target_os = "linux", test))]
    ProcDirectoryUnreadable(std::io::Error),
    ListingExitedUnsuccessfully(ExitStatus),
    MalformedListingLine,
}

impl fmt::Display for ProcessTableError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ListingFailed(source) => write!(formatter, "cannot run {PS_PROGRAM}: {source}"),
            #[cfg(any(target_os = "linux", test))]
            Self::ProcDirectoryUnreadable(source) => {
                write!(formatter, "cannot read {PROC_DIRECTORY}: {source}")
            }
            Self::ListingExitedUnsuccessfully(status) => {
                write!(formatter, "{PS_PROGRAM} failed: {status}")
            }
            Self::MalformedListingLine => {
                write!(formatter, "{PS_PROGRAM} printed a line it cannot read")
            }
        }
    }
}

impl std::error::Error for ProcessTableError {}

mod executable_path {
    /// The path of a process's executable, which is never empty.
    #[derive(Clone, Debug, Eq, PartialEq)]
    pub struct ExecutablePath(String);

    impl ExecutablePath {
        /// Wraps the path a link read or the process listing gave, and gives none for an empty one.
        #[must_use]
        pub fn from_path_unless_empty(path: String) -> Option<Self> {
            (!path.is_empty()).then_some(Self(path))
        }

        /// The path as text.
        #[must_use]
        pub(super) fn as_str(&self) -> &str {
            &self.0
        }
    }
}

pub use executable_path::ExecutablePath;

/// The process table of the operating system: read from `/proc` on Linux and asked of `ps` on macOS.
pub struct SystemProcessTable;

impl ProcessTable for SystemProcessTable {
    #[cfg(target_os = "linux")]
    fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
        entries_under_proc_directory(Path::new(PROC_DIRECTORY))
    }

    #[cfg(target_os = "macos")]
    fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
        let command_lines = list_every_process(PS_COMMAND_LINE_COLUMNS)?;
        let executables =
            executables_from_listing(&list_every_process(PS_EXECUTABLE_PATH_COLUMNS)?)?;
        entries_from_command_lines(&command_lines, &executables)
    }

    #[cfg(target_os = "linux")]
    fn list_lineages(
        &self,
        harness_pid: Pid,
        pids: &BTreeSet<Pid>,
    ) -> Result<Vec<ProcessEntry>, ProcessTableError> {
        lineages(harness_pid, pids, |pid| {
            entry_of_process(Path::new(PROC_DIRECTORY), pid)
        })
    }

    #[cfg(target_os = "macos")]
    fn list_lineages(
        &self,
        harness_pid: Pid,
        pids: &BTreeSet<Pid>,
    ) -> Result<Vec<ProcessEntry>, ProcessTableError> {
        lineages(harness_pid, pids, entry_told_by_ps)
    }
}

/// Lists the harness process, and with it each process asked for that runs and the ancestors of each, asking the system for one process at a time and for none twice.
fn lineages(
    harness_pid: Pid,
    pids: &BTreeSet<Pid>,
    ask_for_process: impl Fn(Pid) -> Result<Option<ProcessEntry>, ProcessTableError>,
) -> Result<Vec<ProcessEntry>, ProcessTableError> {
    let Some(harness) = ask_for_process(harness_pid)? else {
        return Ok(Vec::new());
    };
    let mut told = BTreeMap::from([(NO_PROCESS, None), (harness_pid, Some(harness))]);
    for pid in pids {
        let mut next = Some(*pid);
        while let Some(pid) = next.filter(|pid| !told.contains_key(pid)) {
            let process = ask_for_process(pid)?;
            next = process.as_ref().map(|process| process.parent_pid);
            told.insert(pid, process);
        }
    }
    Ok(told.into_values().flatten().collect())
}

/// Runs `ps` over the processes its words select, with the given output columns.
#[cfg(target_os = "macos")]
fn run_ps(selection: &[&str], columns: &str) -> Result<Output, ProcessTableError> {
    command_without_what_is_withheld(PS_PROGRAM)
        .args(selection)
        .args([PS_OUTPUT_FORMAT_FLAG, columns])
        .output()
        .map_err(ProcessTableError::ListingFailed)
}

/// Gives the text of a listing that `ps` took.
#[cfg(target_os = "macos")]
fn text_of_listing(listing: &Output) -> Result<String, ProcessTableError> {
    if !listing.status.success() {
        return Err(ProcessTableError::ListingExitedUnsuccessfully(
            listing.status,
        ));
    }
    Ok(String::from_utf8_lossy(&listing.stdout).into_owned())
}

/// Lists every process with the given output columns.
#[cfg(target_os = "macos")]
fn list_every_process(columns: &str) -> Result<String, ProcessTableError> {
    text_of_listing(&run_ps(&[PS_ALL_PROCESSES_FLAG], columns)?)
}

/// Lists one process with the given output columns, giving none where `ps` lists nothing and still lists this process, since it ends the same way where it fails.
#[cfg(target_os = "macos")]
fn list_one_process(pid: Pid, columns: &str) -> Result<Option<String>, ProcessTableError> {
    let list = |pid: Pid| run_ps(&[PS_ONE_PROCESS_FLAG, &pid.to_string()], columns);
    let listing = list(pid)?;
    if listing.stdout.is_empty() && listing.status.code() == Some(PS_EXIT_CODE_WHERE_NONE_IS_LISTED)
    {
        return text_of_listing(&list(Pid(std::process::id()))?).map(|_this_process| None);
    }
    text_of_listing(&listing).map(Some)
}

/// Asks `ps` for one process, and for its executable only where its command line can be the binary's.
#[cfg(target_os = "macos")]
fn entry_told_by_ps(pid: Pid) -> Result<Option<ProcessEntry>, ProcessTableError> {
    let Some(command_line) = list_one_process(pid, PS_COMMAND_LINE_COLUMNS)? else {
        return Ok(None);
    };
    let can_be_the_binary =
        command_line.contains(&format!("{BINARY_EXECUTABLE_NAME} {MCP_MODE_ARGUMENT}"));
    let executable = if can_be_the_binary {
        list_one_process(pid, PS_EXECUTABLE_PATH_COLUMNS)?.unwrap_or_default()
    } else {
        String::new()
    };
    let entries =
        entries_from_command_lines(&command_line, &executables_from_listing(&executable)?)?;
    match entries.into_iter().next() {
        Some(entry) if entry.pid == pid => Ok(Some(entry)),
        _ => Err(ProcessTableError::MalformedListingLine),
    }
}

/// Reads the `pid path` lines of a process listing into executables, leaving out a process whose path is empty.
#[cfg(any(target_os = "macos", test))]
fn executables_from_listing(
    listing: &str,
) -> Result<BTreeMap<Pid, ExecutablePath>, ProcessTableError> {
    let mut executables = BTreeMap::new();
    for line in listing.lines().filter(|line| !line.trim().is_empty()) {
        let (pid_text, path) = split_first_token(line);
        let Ok(pid) = pid_text.parse() else {
            return Err(ProcessTableError::MalformedListingLine);
        };
        if let Some(executable) = ExecutablePath::from_path_unless_empty(path.trim().to_owned()) {
            executables.insert(pid, executable);
        }
    }
    Ok(executables)
}

/// Reads every process of a process table laid out as `/proc` is.
#[cfg(any(target_os = "linux", test))]
fn entries_under_proc_directory(
    proc_directory: &Path,
) -> Result<Vec<ProcessEntry>, ProcessTableError> {
    let mut entries = Vec::new();
    for directory in
        std::fs::read_dir(proc_directory).map_err(ProcessTableError::ProcDirectoryUnreadable)?
    {
        let directory = directory.map_err(ProcessTableError::ProcDirectoryUnreadable)?;
        let Some(pid) = directory
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        else {
            continue;
        };
        entries.extend(entry_of_process_directory(&directory.path(), pid)?);
    }
    Ok(entries)
}

/// Reads one process by its pid from a process table laid out as `/proc` is, giving none for a process that ended or whose status is withheld, and none for the pid of a mere thread, which such a table shows only to who asks for it.
#[cfg(any(target_os = "linux", test))]
fn entry_of_process(
    proc_directory: &Path,
    pid: Pid,
) -> Result<Option<ProcessEntry>, ProcessTableError> {
    let process_directory = proc_directory.join(pid.to_string());
    let status = bytes_unless_ended_or_withheld(&process_directory.join(THREAD_STATUS_FILE_NAME))?
        .unwrap_or_default();
    if process_in_thread_status(&status) == Some(pid) {
        entry_of_process_directory(&process_directory, pid)
    } else {
        Ok(None)
    }
}

/// Reads which process a thread belongs to from the lines of its status.
#[cfg(any(target_os = "linux", test))]
fn process_in_thread_status(status: &[u8]) -> Option<Pid> {
    String::from_utf8_lossy(status)
        .lines()
        .find_map(|line| line.strip_prefix(PROCESS_OF_A_THREAD_LABEL))?
        .trim()
        .parse()
        .ok()
}

/// Reads one process from its directory, giving none for a process that ended or whose status is withheld.
#[cfg(any(target_os = "linux", test))]
fn entry_of_process_directory(
    process_directory: &Path,
    pid: Pid,
) -> Result<Option<ProcessEntry>, ProcessTableError> {
    let executable = executable_of_process_directory(process_directory)?;
    let command_line =
        bytes_unless_ended_or_withheld(&process_directory.join(COMMAND_LINE_FILE_NAME))?
            .unwrap_or_default();
    let status_path = process_directory.join(STATUS_FILE_NAME);
    let Some(status) = bytes_unless_ended_or_withheld(&status_path)? else {
        return Ok(None);
    };
    let parent_pid = parent_pid_in_status(&status).ok_or_else(|| {
        ProcessTableError::ProcDirectoryUnreadable(std::io::Error::new(
            ErrorKind::InvalidData,
            format!("{} names no parent process", status_path.display()),
        ))
    })?;
    let arguments = arguments_of_command_line(
        &command_line,
        executable.as_ref().map(ExecutablePath::as_str),
    );
    Ok(Some(ProcessEntry {
        pid,
        parent_pid,
        executable,
        arguments,
    }))
}

/// Reads a file of a process directory, giving none for a process that ended or is withheld.
#[cfg(any(target_os = "linux", test))]
fn bytes_unless_ended_or_withheld(path: &Path) -> Result<Option<Vec<u8>>, ProcessTableError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) => skip_process_unless_proc_unreadable(error).map(|()| None),
    }
}

/// Reads the parent's pid from a status line, whose command name in parentheses may hold spaces and parentheses of its own.
#[cfg(any(target_os = "linux", test))]
fn parent_pid_in_status(status: &[u8]) -> Option<Pid> {
    let status = String::from_utf8_lossy(status);
    let (_, after_command_name) = status.rsplit_once(COMMAND_NAME_CLOSER)?;
    after_command_name
        .split_whitespace()
        .nth(PARENT_PID_FIELD_AFTER_COMMAND_NAME)?
        .parse()
        .ok()
}

/// Gives the arguments after the program name, kept whole where the command line delimits them and split on whitespace where a process rewrote it.
#[cfg(any(target_os = "linux", test))]
fn arguments_of_command_line(command_line: &[u8], executable: Option<&str>) -> Vec<String> {
    arguments_after_program_name(command_line).unwrap_or_else(|| {
        let command_line = String::from_utf8_lossy(command_line).replace('\0', " ");
        arguments_after_executable(&command_line, executable)
    })
}

/// Reads the executable link of a process directory, giving none for a process that ended, is withheld or links nothing.
#[cfg(any(target_os = "linux", test))]
fn executable_of_process_directory(
    process_directory: &Path,
) -> Result<Option<ExecutablePath>, ProcessTableError> {
    let link = process_directory.join(EXECUTABLE_LINK_NAME);
    match std::fs::read_link(&link) {
        Ok(target) => Ok(ExecutablePath::from_path_unless_empty(
            path_the_program_was_started_by(&link, &target),
        )),
        Err(error) => skip_process_unless_proc_unreadable(error).map(|()| None),
    }
}

/// Gives the path a program was started by, without the ending the system adds once its file was replaced, and with one that the file's own name ends in.
#[cfg(any(target_os = "linux", test))]
fn path_the_program_was_started_by(link: &Path, target: &Path) -> String {
    let path = target.to_string_lossy();
    match path.strip_suffix(REPLACED_PROGRAM_ENDING) {
        Some(started_by) if !reach_the_same_file(link, target) => started_by.to_owned(),
        _ => path.into_owned(),
    }
}

/// Tells whether both paths lead to one file, which no path does that leads nowhere.
#[cfg(any(target_os = "linux", test))]
fn reach_the_same_file(one: &Path, other: &Path) -> bool {
    matches!(
        (std::fs::metadata(one), std::fs::metadata(other)),
        (Ok(one), Ok(other)) if same_entry(&one, &other)
    )
}

/// Lets a process whose `/proc` entry ended or is withheld be skipped, and ends the poll for any other error.
#[cfg(any(target_os = "linux", test))]
fn skip_process_unless_proc_unreadable(error: std::io::Error) -> Result<(), ProcessTableError> {
    let process_is_gone_or_withheld = matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::PermissionDenied
    ) || error.raw_os_error()
        == Some(NO_SUCH_PROCESS_ERROR_NUMBER);
    if process_is_gone_or_withheld {
        Ok(())
    } else {
        Err(ProcessTableError::ProcDirectoryUnreadable(error))
    }
}

/// Splits a command line the kernel terminated each word of with a zero byte, and drops its program name.
#[cfg(any(target_os = "linux", test))]
fn arguments_after_program_name(command_line: &[u8]) -> Option<Vec<String>> {
    let terminated_words = command_line.strip_suffix(&[ARGUMENT_TERMINATOR])?;
    Some(
        terminated_words
            .split(|byte| *byte == ARGUMENT_TERMINATOR)
            .skip(1)
            .map(|word| String::from_utf8_lossy(word).into_owned())
            .collect(),
    )
}

/// Splits text, after its leading whitespace, into its first token and the rest.
fn split_first_token(text: &str) -> (&str, &str) {
    let trimmed = text.trim_start();
    trimmed
        .split_once(char::is_whitespace)
        .unwrap_or((trimmed, ""))
}

/// Reads the `pid ppid args` lines of a process listing into entries, each joined to its executable.
#[cfg(any(target_os = "macos", test))]
fn entries_from_command_lines(
    listing: &str,
    executables: &BTreeMap<Pid, ExecutablePath>,
) -> Result<Vec<ProcessEntry>, ProcessTableError> {
    let mut entries = Vec::new();
    for line in listing.lines().filter(|line| !line.trim().is_empty()) {
        let (pid_text, after_pid) = split_first_token(line);
        let (parent_pid_text, command_line) = split_first_token(after_pid);
        let pid = pid_text
            .parse()
            .ok()
            .ok_or(ProcessTableError::MalformedListingLine)?;
        let parent_pid = parent_pid_text
            .parse()
            .ok()
            .ok_or(ProcessTableError::MalformedListingLine)?;
        let executable = executables.get(&pid).cloned();
        let arguments = arguments_after_executable(
            command_line,
            executable.as_ref().map(ExecutablePath::as_str),
        );
        entries.push(ProcessEntry {
            pid,
            parent_pid,
            executable,
            arguments,
        });
    }
    Ok(entries)
}

/// Splits a listed command line on whitespace after its executable path, or after its first token when the path does not begin it.
fn arguments_after_executable(command_line: &str, executable: Option<&str>) -> Vec<String> {
    let after_program_name = match executable.and_then(|path| command_line.strip_prefix(path)) {
        Some(rest) if rest.is_empty() || rest.starts_with(char::is_whitespace) => rest,
        _ => split_first_token(command_line).1,
    };
    after_program_name
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// Tells whether a path names the binary's executable.
fn is_binary_path(path: &str) -> bool {
    Path::new(path).file_name() == Some(OsStr::new(BINARY_EXECUTABLE_NAME))
}

/// The source of the operating system's process listing.
pub trait ProcessTable {
    /// Lists every process the operating system reports.
    /// # Errors
    /// Returns a `ProcessTableError` when the listing cannot be taken or read.
    fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError>;

    /// Lists the harness process, each process asked for and the ancestors of each, of those that run, which a table that cannot be asked for one process picks from every one.
    /// # Errors
    /// Returns a `ProcessTableError` when a process cannot be asked for or its answer read.
    fn list_lineages(
        &self,
        harness_pid: Pid,
        pids: &BTreeSet<Pid>,
    ) -> Result<Vec<ProcessEntry>, ProcessTableError> {
        let every_process = self.list()?;
        lineages(harness_pid, pids, |pid| {
            Ok(entry_of(pid, &every_process).cloned())
        })
    }
}

/// What the runtime directory of the inbox sockets is derived from.
pub struct RuntimeDirectoryInputs {
    pub xdg_runtime_dir: Option<PathBuf>,
    pub temporary_dir: PathBuf,
    pub user_id: u32,
}

/// The inbox socket of one MCP-mode process of the binary: the process's pid, the socket path it serves, and whether it was started to join under a name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BinarySocket {
    pid: Pid,
    path: PathBuf,
    was_started_with_a_name: bool,
}

/// Finds the entry of a process among those listed.
fn entry_of(pid: Pid, entries: &[ProcessEntry]) -> Option<&ProcessEntry> {
    entries.iter().find(|entry| entry.pid == pid)
}

impl BinarySocket {
    /// The pid of the binary process that serves this socket.
    #[must_use]
    pub const fn pid(&self) -> Pid {
        self.pid
    }

    /// The path of the inbox socket, named for the process's pid.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the process was started to join under a name.
    #[must_use]
    pub const fn was_started_with_a_name(&self) -> bool {
        self.was_started_with_a_name
    }
}

/// Which file a socket's name leads to, told from every file that had the name before or takes it later.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileIdentity {
    device: u64,
    inode: u64,
    changed_at: (i64, i64),
}

impl FileIdentity {
    /// The identity of the file the metadata describes, whose time of change tells it from an ended file whose inode it was given.
    #[must_use]
    pub fn of(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            changed_at: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

/// An inbox socket as the runtime directory has it: the pid it is named for, which made it, and the file it is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SocketFile {
    pub pid: Pid,
    pub file: FileIdentity,
}

/// Lists the inbox sockets in the runtime directory, and none where it does not exist.
/// # Errors
/// Returns the `io::Error` of a directory that cannot be read or a socket that cannot be looked at.
pub fn socket_files_in(runtime_dir: &Path) -> io::Result<Vec<SocketFile>> {
    let names = match std::fs::read_dir(runtime_dir) {
        Err(missing) if missing.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        names => names?,
    };
    let mut socket_files = Vec::new();
    for name in names {
        let name = name?;
        let Some(pid) = pid_in_socket_name(&name.file_name()) else {
            continue;
        };
        match name.metadata() {
            Ok(metadata) => socket_files.push(SocketFile {
                pid,
                file: FileIdentity::of(&metadata),
            }),
            Err(removed) if removed.kind() == ErrorKind::NotFound => {}
            Err(failure) => return Err(failure),
        }
    }
    Ok(socket_files)
}

/// Reads the pid an inbox socket is named for.
fn pid_in_socket_name(name: &OsStr) -> Option<Pid> {
    name.to_str()?
        .strip_suffix(SOCKET_FILE_SUFFIX)?
        .parse()
        .ok()
}

/// The processes one look asks the system for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AskedProcesses {
    /// Every process there is.
    Every,
    /// The harness, these processes and their ancestors.
    Lineages(BTreeSet<Pid>),
}

/// Reports the inbox sockets of the binary's MCP-mode processes under the harness at every look, until the harness exits: the first look and one in `LOOKS_FOR_EACH_WHOLE_ONE` ask for every process, and the others for the servers of the last look and for the makers of those sockets alone that no look since the last whole one gave to a stranger.
pub fn follow_binary_sockets(
    harness_pid: Pid,
    runtime_inputs: &RuntimeDirectoryInputs,
    list_socket_files: &mut impl FnMut() -> Vec<SocketFile>,
    list_processes: &mut impl FnMut(&AskedProcesses) -> Vec<ProcessEntry>,
    wait_for_next_look: &mut impl FnMut(Duration),
    report_sockets: &mut impl FnMut(&[BinarySocket]),
) {
    let mut servers: BTreeSet<Pid> = BTreeSet::new();
    let mut made_by_strangers: Vec<SocketFile> = Vec::new();
    for is_whole in (0..LOOKS_FOR_EACH_WHOLE_ONE).map(|look| look == 0).cycle() {
        if is_whole {
            made_by_strangers.clear();
        }
        let (known_strangers, to_judge): (Vec<SocketFile>, Vec<SocketFile>) = list_socket_files()
            .into_iter()
            .partition(|socket_file| made_by_strangers.contains(socket_file));
        let asked = if is_whole {
            AskedProcesses::Every
        } else {
            let makers = to_judge.iter().map(|socket_file| socket_file.pid);
            AskedProcesses::Lineages(makers.chain(servers).collect())
        };
        let entries = list_processes(&asked);
        if !is_running(harness_pid, &entries) {
            return;
        }
        let sockets = binary_sockets_under(harness_pid, runtime_inputs, &entries);
        servers = sockets.iter().map(BinarySocket::pid).collect();
        made_by_strangers = known_strangers;
        made_by_strangers.extend(
            to_judge
                .into_iter()
                .filter(|judged| is_a_stranger(judged.pid, harness_pid, &entries)),
        );
        report_sockets(&sockets);
        wait_for_next_look(POLL_INTERVAL);
    }
}

/// Tells whether a process has ended, or runs beneath the first one by ancestors that all run and are not the harness, which holds as the entries stand: a debugger that lets go gives a process its parent back.
fn is_a_stranger(pid: Pid, harness_pid: Pid, entries: &[ProcessEntry]) -> bool {
    let ancestors = ancestor_pids(pid, entries);
    !ancestors.contains(&harness_pid) && ancestors.last().is_none_or(|eldest| *eldest == NO_PROCESS)
}

/// Lists the pids of the ancestors of a process, nearest first, ending on a cyclic table.
pub(crate) fn ancestor_pids(pid: Pid, entries: &[ProcessEntry]) -> Vec<Pid> {
    let mut ancestors = Vec::new();
    let mut current = pid;
    while let Some(child) = entry_of(current, entries) {
        if ancestors.contains(&child.parent_pid) {
            break;
        }
        ancestors.push(child.parent_pid);
        current = child.parent_pid;
    }
    ancestors
}

/// Lists the inbox sockets of the binary's MCP-mode processes among the descendants of the harness process.
#[must_use]
pub(crate) fn binary_sockets_under(
    harness_pid: Pid,
    runtime_inputs: &RuntimeDirectoryInputs,
    entries: &[ProcessEntry],
) -> Vec<BinarySocket> {
    let runtime_dir = runtime_directory(runtime_inputs);
    let descendants = descendant_pids(harness_pid, entries);
    let mut sockets: Vec<BinarySocket> = entries
        .iter()
        .filter(|entry| descendants.contains(&entry.pid) && runs_binary_in_mcp_mode(entry))
        .map(|entry| BinarySocket {
            pid: entry.pid,
            path: socket_path(&runtime_dir, entry.pid),
            was_started_with_a_name: is_told_a_name(entry),
        })
        .collect();
    sockets.sort_by_key(BinarySocket::pid);
    sockets
}

/// Names the directory of the inbox sockets, the one place every socket path is derived from.
#[must_use]
pub fn runtime_directory(inputs: &RuntimeDirectoryInputs) -> PathBuf {
    let base = inputs
        .xdg_runtime_dir
        .clone()
        .unwrap_or_else(|| inputs.temporary_dir.clone());
    base.join(format!("{RUNTIME_DIRECTORY_PREFIX}{}", inputs.user_id))
}

/// Names the inbox socket of a process by its pid.
#[must_use]
pub fn inbox_socket_path(inputs: &RuntimeDirectoryInputs, pid: Pid) -> PathBuf {
    socket_path(&runtime_directory(inputs), pid)
}

/// Names the inbox socket of a process by its pid inside the runtime directory.
fn socket_path(runtime_dir: &Path, pid: Pid) -> PathBuf {
    runtime_dir.join(format!("{pid}{SOCKET_FILE_SUFFIX}"))
}

/// Tells whether a process with the pid is listed.
fn is_running(pid: Pid, entries: &[ProcessEntry]) -> bool {
    entry_of(pid, entries).is_some()
}

/// Collects every child, grandchild and further descendant of a process.
fn descendant_pids(harness_pid: Pid, entries: &[ProcessEntry]) -> BTreeSet<Pid> {
    let mut descendants = BTreeSet::new();
    let mut parents_to_expand = vec![harness_pid];
    while let Some(parent_pid) = parents_to_expand.pop() {
        for child in entries
            .iter()
            .filter(|entry| entry.parent_pid == parent_pid)
        {
            if descendants.insert(child.pid) {
                parents_to_expand.push(child.pid);
            }
        }
    }
    descendants
}

/// Tells whether a process is the binary started with `mcp` as its first argument.
fn runs_binary_in_mcp_mode(entry: &ProcessEntry) -> bool {
    entry.executable_path().is_some_and(is_binary_path)
        && entry.arguments.first().map(String::as_str) == Some(MCP_MODE_ARGUMENT)
}

/// Tells whether a process of the binary was started with the option that names the member to join as.
fn is_told_a_name(entry: &ProcessEntry) -> bool {
    entry.arguments.iter().any(|argument| {
        argument
            .strip_prefix(NAME_OPTION)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(OPTION_VALUE_SEPARATOR))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
    use crate::child_command::command_without_what_is_withheld;
    use crate::doctor::other_bridges_of;
    use crate::seeded::next_below;
    use std::cell::{Cell, RefCell};
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Stdio};
    use std::sync::mpsc;
    use std::time::Instant;

    /// The socket of a process as the runtime directory has it, made at the moment.
    fn socket_file(pid: u32, made_at: i64) -> SocketFile {
        SocketFile {
            pid: Pid(pid),
            file: FileIdentity {
                device: 1,
                inode: u64::from(pid),
                changed_at: (made_at, 0),
            },
        }
    }

    /// What the system shows at one look: the processes that run and the sockets in the runtime directory.
    #[derive(Clone, Default)]
    struct Shown {
        processes: Vec<ProcessEntry>,
        sockets: Vec<SocketFile>,
    }

    impl Shown {
        /// Shows the processes, each with a socket.
        fn each_with_a_socket(processes: Vec<ProcessEntry>) -> Self {
            let sockets = processes
                .iter()
                .map(|process| socket_file(process.pid.0, 0))
                .collect();
            Self { processes, sockets }
        }
    }

    /// What one look asked of the system.
    #[derive(Debug, PartialEq)]
    enum Asked {
        ForEvery,
        /// These pids, one at a time and in this order.
        ForEachOf(Vec<u32>),
    }

    /// What following the sockets of a harness did at each look.
    #[derive(Default)]
    struct Followed {
        reports: Vec<Vec<BinarySocket>>,
        asked: Vec<Asked>,
        waited: Vec<Duration>,
    }

    /// Follows the sockets of a harness over a system that answers for one process at a time and shows one thing after another, and nothing in the end.
    fn followed(harness_pid: u32, inputs: &RuntimeDirectoryInputs, shown: Vec<Shown>) -> Followed {
        let mut followed = Followed::default();
        let looks_until_the_end = shown.len();
        let mut looks = shown.into_iter();
        let now = RefCell::new(Shown::default());
        follow_binary_sockets(
            Pid(harness_pid),
            inputs,
            &mut || {
                now.replace(looks.next().unwrap_or_default());
                now.borrow().sockets.clone()
            },
            &mut |asked| {
                let shown = now.borrow();
                let asked_alone = RefCell::default();
                let entries = match asked {
                    AskedProcesses::Every => {
                        followed.asked.push(Asked::ForEvery);
                        return shown.processes.clone();
                    }
                    AskedProcesses::Lineages(pids) => lineages(Pid(harness_pid), pids, |pid| {
                        Vec::push(&mut asked_alone.borrow_mut(), pid.0);
                        Ok(entry_of(pid, &shown.processes).cloned())
                    }),
                };
                followed
                    .asked
                    .push(Asked::ForEachOf(asked_alone.into_inner()));
                entries.expect("the system answers")
            },
            &mut |pause| {
                followed.waited.push(pause);
                assert!(
                    followed.waited.len() <= looks_until_the_end,
                    "kept looking after the harness exited"
                );
            },
            &mut |sockets| followed.reports.push(sockets.to_vec()),
        );
        followed
    }

    #[cfg(target_os = "linux")]
    const PROCESS_NUMBER_WITHOUT_AN_ENTRY: &str = "4294967295";
    #[cfg(target_os = "linux")]
    const INVALID_ARGUMENT_ERROR_NUMBER: i32 = 22;
    const ESRCH_ERROR_NUMBER: i32 = 3;
    const NO_SUCH_FILE_ERROR_NUMBER: i32 = 2;
    const MOST_ERROR_NUMBER_PROBED: i32 = 4095;
    const SKIPPED_ERROR_NUMBERS: [i32; 4] = [1, 2, ESRCH_ERROR_NUMBER, 13];

    #[cfg(target_os = "linux")]
    /// The running test's executable path as text, the way the product reads it, with each byte that is no UTF-8 replaced.
    fn own_executable_path_as_the_product_reads_it() -> String {
        std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn spec_3_12_step_2_a_process_directory_with_no_entry_gives_no_executable() {
        let process_directory = Path::new(PROC_DIRECTORY).join(PROCESS_NUMBER_WITHOUT_AN_ENTRY);
        assert_eq!(
            executable_of_process_directory(&process_directory).unwrap(),
            None
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn spec_3_12_step_2_the_running_test_process_directory_gives_its_executable() {
        let process_directory = Path::new(PROC_DIRECTORY).join(std::process::id().to_string());
        assert_eq!(
            executable_of_process_directory(&process_directory)
                .unwrap()
                .as_ref()
                .map(ExecutablePath::as_str),
            Some(own_executable_path_as_the_product_reads_it().as_str())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn spec_3_12_step_2_an_executable_entry_that_is_no_link_is_refused_with_its_text() {
        let process_directory = crate::this_process_directory::fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            "estafette-discover-executable-entry-that-is-no-link",
        )
        .unwrap();
        std::fs::File::create(process_directory.join(EXECUTABLE_LINK_NAME)).unwrap();
        let outcome = executable_of_process_directory(&process_directory);
        crate::scratch_removal::remove_when_the_test_ends(&process_directory);
        let ProcessTableError::ProcDirectoryUnreadable(source) = outcome.unwrap_err() else {
            panic!(
                "a read that erred with {INVALID_ARGUMENT_ERROR_NUMBER} must end the poll as an unreadable /proc"
            );
        };
        assert_eq!(source.raw_os_error(), Some(INVALID_ARGUMENT_ERROR_NUMBER));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn spec_3_12_step_2_the_process_table_gives_the_running_test_process_its_own_executable() {
        let entries = SystemProcessTable.list().unwrap();
        let own_entry = entries
            .iter()
            .find(|entry| entry.pid == Pid(std::process::id()))
            .expect("the running test process is listed");
        assert_eq!(
            own_entry.executable_path(),
            Some(own_executable_path_as_the_product_reads_it().as_str())
        );
    }

    #[test]
    fn spec_3_12_step_2_a_process_that_ended_while_its_proc_entry_was_read_is_skipped() {
        let ended_while_read = std::io::Error::from_raw_os_error(ESRCH_ERROR_NUMBER);
        skip_process_unless_proc_unreadable(ended_while_read).unwrap();
    }

    #[test]
    fn spec_3_12_step_2_only_an_ended_or_withheld_process_is_skipped_and_any_other_error_is_refused()
     {
        for code in 0..=MOST_ERROR_NUMBER_PROBED {
            let outcome =
                skip_process_unless_proc_unreadable(std::io::Error::from_raw_os_error(code));
            if SKIPPED_ERROR_NUMBERS.contains(&code) {
                outcome
                    .unwrap_or_else(|refusal| panic!("error number {code} must skip: {refusal}"));
            } else {
                let refusal = outcome.expect_err(&format!("error number {code} must end the poll"));
                assert!(
                    refusal.to_string().starts_with("cannot read /proc: "),
                    "error number {code} ended the poll with: {refusal}"
                );
            }
        }
    }

    /// A directory laid out as `/proc` is, removed when the test ends.
    struct FakeProc(PathBuf);

    impl FakeProc {
        fn new() -> Self {
            Self(
                crate::this_process_directory::fresh_directory_of_this_process_in(
                    &std::env::temp_dir(),
                    "estafette-discover-proc",
                )
                .unwrap(),
            )
        }

        fn process(&self, pid: u32, parent_pid: u32, executable: &str, command_line: &[u8]) {
            self.process_named(pid, parent_pid, "a name", executable, command_line);
        }

        fn process_named(
            &self,
            pid: u32,
            parent_pid: u32,
            command_name: &str,
            executable: &str,
            command_line: &[u8],
        ) {
            let directory = self.0.join(pid.to_string());
            std::fs::create_dir(&directory).unwrap();
            std::fs::write(
                directory.join("stat"),
                format!("{pid} ({command_name}) S {parent_pid} {pid} {pid} 0 -1"),
            )
            .unwrap();
            std::os::unix::fs::symlink(executable, directory.join("exe")).unwrap();
            std::fs::write(directory.join("cmdline"), command_line).unwrap();
        }

        fn listed(&self) -> Vec<(u32, u32, Option<String>, Vec<String>)> {
            let mut listed: Vec<_> = entries_under_proc_directory(&self.0)
                .unwrap()
                .into_iter()
                .map(|entry| {
                    (
                        entry.pid.0,
                        entry.parent_pid.0,
                        entry.executable_path().map(str::to_owned),
                        entry.arguments,
                    )
                })
                .collect();
            listed.sort();
            listed
        }
    }

    impl Drop for FakeProc {
        fn drop(&mut self) {
            crate::scratch_removal::remove_when_the_test_ends(&self.0);
        }
    }

    fn listed_process(
        pid: u32,
        parent_pid: u32,
        executable: Option<&str>,
        arguments: &[&str],
    ) -> (u32, u32, Option<String>, Vec<String>) {
        (
            pid,
            parent_pid,
            executable.map(str::to_owned),
            arguments.iter().map(|word| (*word).to_owned()).collect(),
        )
    }

    #[test]
    fn spec_3_12_step_2_each_numbered_proc_directory_is_a_process_with_its_parent_executable_and_whole_arguments()
     {
        let proc = FakeProc::new();
        proc.process(100, 1, "/usr/bin/claude", b"claude\0");
        proc.process_named(
            101,
            100,
            "odd ) (name) R 7",
            "/home/Jo Doe/bin/estafette",
            b"estafette\0mcp\0a b\0\0",
        );
        std::fs::create_dir(proc.0.join("sys")).unwrap();
        std::fs::write(proc.0.join("uptime"), "1.0 2.0").unwrap();

        assert_eq!(
            proc.listed(),
            [
                listed_process(100, 1, Some("/usr/bin/claude"), &[]),
                listed_process(
                    101,
                    100,
                    Some("/home/Jo Doe/bin/estafette"),
                    &["mcp", "a b", ""]
                ),
            ]
        );
    }

    #[test]
    fn after_an_update_decision_1_a_server_and_a_bridge_whose_files_an_update_replaced_are_still_found()
     {
        let proc = FakeProc::new();
        proc.process(100, 1, "/usr/bin/claude", b"claude\0");
        proc.process(
            101,
            100,
            "/home/Jo Doe/bin/estafette (deleted)",
            b"estafette\0mcp\0",
        );
        proc.process(
            102,
            1,
            "/home/Jo Doe/bin/estafette-bridge-claude (deleted)",
            b"estafette-bridge-claude\0run\x00100\0",
        );

        let entries = entries_under_proc_directory(&proc.0).unwrap();

        assert_eq!(
            binary_sockets_under(Pid(100), &runtime_inputs(), &entries),
            [binary_socket(XDG_RUNTIME_DIRECTORY, 101)]
        );
        assert_eq!(
            other_bridges_of(Pid(100), Pid(103), &entries),
            BTreeSet::from([Pid(102)])
        );
    }

    #[test]
    fn after_an_update_decision_1_a_program_whose_own_file_name_ends_as_a_replaced_one_does_keeps_its_name()
     {
        let proc = FakeProc::new();
        let own_name = proc.0.join("estafette (deleted)");
        std::fs::write(&own_name, "a program").unwrap();
        let own_name = own_name.to_str().unwrap();
        proc.process(107, 1, own_name, b"estafette\0mcp\0");

        assert_eq!(
            proc.listed(),
            [listed_process(107, 1, Some(own_name), &["mcp"])]
        );
    }

    #[test]
    fn spec_3_12_step_2_a_process_whose_executable_link_cannot_be_read_keeps_its_place_in_the_table()
     {
        let proc = FakeProc::new();
        proc.process(102, 100, "/usr/bin/sudo", b"sudo\0estafette\0");
        std::fs::rename(proc.0.join("102/exe"), proc.0.join("102/unlinked")).unwrap();

        assert_eq!(
            proc.listed(),
            [listed_process(102, 100, None, &["estafette"])]
        );
    }

    #[test]
    fn spec_3_12_step_2_a_process_that_ended_between_the_reads_of_its_directory_is_not_listed() {
        let proc = FakeProc::new();
        proc.process(103, 100, "/usr/bin/estafette", b"estafette\0mcp\0");
        std::fs::rename(proc.0.join("103/stat"), proc.0.join("103/gone")).unwrap();
        std::fs::create_dir(proc.0.join("104")).unwrap();

        assert_eq!(proc.listed(), []);
    }

    #[test]
    fn spec_3_12_step_2_a_rewritten_command_line_without_its_terminator_is_split_on_whitespace() {
        let proc = FakeProc::new();
        proc.process(105, 1, "/usr/bin/claude", b"claude --settings x.json");

        assert_eq!(
            proc.listed(),
            [listed_process(
                105,
                1,
                Some("/usr/bin/claude"),
                &["--settings", "x.json"]
            )]
        );
    }

    #[test]
    fn spec_3_12_step_2_a_process_table_directory_that_cannot_be_read_is_refused_with_the_cause() {
        let proc = FakeProc::new();

        let refusal = entries_under_proc_directory(&proc.0.join("absent")).unwrap_err();

        assert_eq!(
            refusal.to_string(),
            format!(
                "cannot read /proc: {}",
                std::io::Error::from_raw_os_error(NO_SUCH_FILE_ERROR_NUMBER)
            )
        );
    }

    #[test]
    fn spec_3_12_step_2_a_process_status_naming_no_parent_is_refused_by_its_path() {
        let proc = FakeProc::new();
        proc.process(106, 1, "/usr/bin/claude", b"claude\0");
        std::fs::write(proc.0.join("106/stat"), "106 (claude) S").unwrap();

        let refusal = entries_under_proc_directory(&proc.0).unwrap_err();

        assert_eq!(
            refusal.to_string(),
            format!(
                "cannot read /proc: {} names no parent process",
                proc.0.join("106/stat").display()
            )
        );
    }

    const COMMAND_NAME_UNITS: [char; 8] = ['(', ')', ' ', '\n', '0', '7', 'S', 'a'];
    const LONGEST_COMMAND_NAME: usize = 15;

    #[test]
    fn spec_3_12_step_2_any_command_name_in_a_status_line_leaves_the_parent_pid_readable() {
        for seed in 0..PROPERTY_CASES {
            let mut state = seed;
            let command_name: String = (0..next_below(&mut state, LONGEST_COMMAND_NAME + 1))
                .map(|_| COMMAND_NAME_UNITS[next_below(&mut state, COMMAND_NAME_UNITS.len())])
                .collect();
            let parent_pid = u32::try_from(next_below(&mut state, usize::from(u16::MAX))).unwrap();
            let status = format!("4 ({command_name}) S {parent_pid} 4 4 0 -1");

            assert_eq!(
                parent_pid_in_status(status.as_bytes()),
                Some(Pid(parent_pid)),
                "seed {seed}: {status:?}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn spec_3_12_step_2_the_first_process_is_listed_whether_or_not_its_executable_may_be_read() {
        let entries = SystemProcessTable.list().unwrap();
        let first = entries
            .iter()
            .find(|entry| entry.pid == Pid(1))
            .expect("the first process is listed");
        let readable = std::fs::read_link("/proc/1/exe").is_ok();
        assert_eq!(first.parent_pid, Pid(0));
        assert_eq!(first.executable.is_some(), readable);
    }

    const NON_PID_TOKENS: [&str; 6] = ["abc", "-5", "1.5", "4294967296", "0x10", "12a"];
    const TOKEN_SUFFIXES: [&str; 3] = ["", "z", "9"];

    #[test]
    fn spec_3_12_step_2_a_listing_line_whose_first_token_is_not_a_pid_is_malformed() {
        for seed in 0..PROPERTY_CASES {
            let mut state = seed;
            let token = format!(
                "{}{}",
                NON_PID_TOKENS[next_below(&mut state, NON_PID_TOKENS.len())],
                TOKEN_SUFFIXES[next_below(&mut state, TOKEN_SUFFIXES.len())]
            );
            let parent_pid = next_below(&mut state, usize::from(u16::MAX));
            let line = format!("{token} {parent_pid} /bin/sh");
            let listing = entries_from_command_lines(&line, &BTreeMap::new());
            assert!(
                matches!(&listing, Err(ProcessTableError::MalformedListingLine)),
                "{line}"
            );
        }
    }

    fn runtime_inputs() -> RuntimeDirectoryInputs {
        RuntimeDirectoryInputs {
            xdg_runtime_dir: Some(PathBuf::from("/run/user/1000")),
            temporary_dir: PathBuf::from("/var/tmp"),
            user_id: 1000,
        }
    }

    fn binary_socket(runtime_dir: &str, pid: u32) -> BinarySocket {
        BinarySocket {
            pid: Pid(pid),
            path: PathBuf::from(format!("{runtime_dir}/{pid}.sock")),
            was_started_with_a_name: false,
        }
    }

    const XDG_RUNTIME_DIRECTORY: &str = "/run/user/1000/estafette-1000";

    fn collect_reports(
        harness_pid: u32,
        inputs: &RuntimeDirectoryInputs,
        snapshots: Vec<Vec<ProcessEntry>>,
    ) -> Vec<Vec<BinarySocket>> {
        let shown = snapshots
            .into_iter()
            .map(Shown::each_with_a_socket)
            .collect();
        followed(harness_pid, inputs, shown).reports
    }

    /// A pid that no process has any more.
    const ENDED: u32 = 301;

    #[test]
    fn a_look_asks_for_the_harness_its_servers_and_the_makers_of_new_sockets_and_for_no_stranger_twice()
     {
        let processes = vec![
            ProcessEntry::from_plain_values(1, 0, "/sbin/init", &[]),
            ProcessEntry::from_plain_values(100, 1, "/usr/bin/claude", &[]),
            ProcessEntry::from_plain_values(101, 100, "/usr/bin/estafette", &["mcp"]),
            ProcessEntry::from_plain_values(200, 1, "/usr/bin/claude", &[]),
            ProcessEntry::from_plain_values(201, 200, "/usr/bin/estafette", &["mcp"]),
            ProcessEntry::from_plain_values(300, 1, "/bin/sh", &[]),
        ];
        let sockets_named_for = |pids: &[u32]| Shown {
            processes: processes.clone(),
            sockets: pids.iter().map(|pid| socket_file(*pid, 0)).collect(),
        };

        let followed = followed(
            100,
            &runtime_inputs(),
            vec![
                sockets_named_for(&[101, 201, ENDED]),
                sockets_named_for(&[101, 201, ENDED]),
                sockets_named_for(&[101, 201]),
                sockets_named_for(&[101, 201, 300, ENDED]),
            ],
        );

        assert_eq!(
            followed.asked,
            [
                Asked::ForEvery,
                Asked::ForEachOf(vec![100, 101]),
                Asked::ForEachOf(vec![100, 101]),
                Asked::ForEachOf(vec![100, 101, 300, 1, ENDED]),
                Asked::ForEachOf(vec![100]),
            ]
        );
        assert_eq!(
            followed.reports,
            vec![vec![binary_socket(XDG_RUNTIME_DIRECTORY, 101)]; 4]
        );
    }

    #[test]
    fn a_server_that_takes_the_pid_and_so_the_socket_name_of_a_stranger_is_found_by_its_own_socket()
    {
        let harness = ProcessEntry::from_plain_values(100, 0, "/usr/bin/claude", &[]);
        let before = Shown {
            processes: vec![harness.clone()],
            sockets: vec![socket_file(101, 0)],
        };
        let after = Shown {
            processes: vec![
                harness,
                ProcessEntry::from_plain_values(101, 100, "/usr/bin/estafette", &["mcp"]),
            ],
            sockets: vec![socket_file(101, 1)],
        };

        assert_eq!(
            followed(100, &runtime_inputs(), vec![before, after]).reports,
            [vec![], vec![binary_socket(XDG_RUNTIME_DIRECTORY, 101)]]
        );
    }

    #[test]
    fn a_bridge_asks_for_every_process_at_its_first_look_and_once_a_minute() {
        const MINUTES: usize = 2;
        let looks_in_a_minute = usize::try_from(
            Duration::from_secs(60)
                .as_millis()
                .div_euclid(POLL_INTERVAL.as_millis()),
        )
        .unwrap();
        let shown = vec![
            Shown::each_with_a_socket(single_binary_under_harness());
            looks_in_a_minute.saturating_mul(MINUTES)
        ];

        let asked_for_every: Vec<usize> = followed(100, &runtime_inputs(), shown)
            .asked
            .iter()
            .enumerate()
            .filter(|(_, asked)| **asked == Asked::ForEvery)
            .map(|(look, _)| look)
            .collect();

        assert_eq!(
            asked_for_every,
            [
                0,
                looks_in_a_minute,
                looks_in_a_minute.saturating_mul(MINUTES)
            ]
        );
    }

    #[test]
    fn a_server_that_had_another_parent_for_one_look_is_found_again_within_a_minute() {
        const LOOKS_IN_A_MINUTE: usize = 30;
        let server_under = |parent_pid| {
            Shown::each_with_a_socket(vec![
                ProcessEntry::from_plain_values(1, 0, "/sbin/init", &[]),
                ProcessEntry::from_plain_values(100, 1, "/usr/bin/claude", &[]),
                ProcessEntry::from_plain_values(101, parent_pid, "/usr/bin/estafette", &["mcp"]),
                ProcessEntry::from_plain_values(200, 1, "/usr/bin/debugger", &[]),
            ])
        };
        let shown = std::iter::once(server_under(200))
            .chain(std::iter::repeat_n(server_under(100), LOOKS_IN_A_MINUTE))
            .collect();

        assert_eq!(
            followed(100, &runtime_inputs(), shown).reports.last(),
            Some(&vec![binary_socket(XDG_RUNTIME_DIRECTORY, 101)])
        );
    }

    #[test]
    fn a_server_whose_ancestor_ended_between_two_questions_is_asked_for_again() {
        let harness = ProcessEntry::from_plain_values(100, 0, "/usr/bin/claude", &[]);
        let server_under = |parent_pid| Shown {
            processes: vec![
                harness.clone(),
                ProcessEntry::from_plain_values(102, parent_pid, "/usr/bin/estafette", &["mcp"]),
            ],
            sockets: vec![socket_file(102, 0)],
        };

        assert_eq!(
            followed(
                100,
                &runtime_inputs(),
                vec![server_under(ENDED), server_under(100)]
            )
            .reports,
            [vec![], vec![binary_socket(XDG_RUNTIME_DIRECTORY, 102)]]
        );
    }

    #[test]
    fn a_server_whose_socket_file_is_gone_is_found_as_long_as_it_runs() {
        let mut without_the_file = Shown::each_with_a_socket(single_binary_under_harness());
        let with_the_file = without_the_file.clone();
        without_the_file.sockets.clear();

        assert_eq!(
            followed(
                100,
                &runtime_inputs(),
                vec![with_the_file, without_the_file]
            )
            .reports,
            vec![vec![binary_socket(XDG_RUNTIME_DIRECTORY, 101)]; 2]
        );
    }

    #[test]
    fn the_sockets_of_a_runtime_directory_are_told_apart_by_file_and_what_is_no_socket_name_is_passed_over()
     {
        let directory = crate::this_process_directory::fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            "estafette-discover-sockets",
        )
        .unwrap();
        for name in ["101.sock", "102.sock.bak", "anna.sock", "103"] {
            std::fs::write(directory.join(name), "").unwrap();
        }

        let first = socket_files_in(&directory).unwrap();
        let again = socket_files_in(&directory).unwrap();
        std::fs::rename(directory.join("103"), directory.join("101.sock")).unwrap();
        let replaced = socket_files_in(&directory).unwrap();
        let of_no_directory = socket_files_in(&directory.join("absent")).unwrap();
        crate::scratch_removal::remove_when_the_test_ends(&directory);

        let pids = |files: &[SocketFile]| files.iter().map(|file| file.pid).collect::<Vec<_>>();
        assert_eq!(pids(&first), [Pid(101)]);
        assert_eq!(first, again);
        assert_eq!(pids(&replaced), [Pid(101)]);
        assert_ne!(first, replaced);
        assert_eq!(of_no_directory, []);
    }

    #[test]
    fn a_socket_changed_in_place_is_told_from_the_one_before_as_one_given_its_inode_is() {
        const CHANGE_IS_SEEN_WITHIN: Duration = Duration::from_secs(5);
        let directory = crate::this_process_directory::fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            "estafette-discover-inode",
        )
        .unwrap();
        let socket = directory.join("101.sock");
        std::fs::write(&socket, "").unwrap();
        let inode_and_change = || {
            let facts = std::fs::metadata(&socket).unwrap();
            (facts.ino(), (facts.ctime(), facts.ctime_nsec()))
        };
        let (inode, first_change) = inode_and_change();
        let first = socket_files_in(&directory).unwrap();

        let started = Instant::now();
        while inode_and_change() == (inode, first_change) {
            assert!(
                started.elapsed() < CHANGE_IS_SEEN_WITHIN,
                "the file system moved no time of change within {CHANGE_IS_SEEN_WITHIN:?}"
            );
            std::fs::set_permissions(&socket, std::fs::metadata(&socket).unwrap().permissions())
                .unwrap();
        }
        let inode_after = inode_and_change().0;
        let changed = socket_files_in(&directory).unwrap();
        crate::scratch_removal::remove_when_the_test_ends(&directory);

        assert_eq!(inode_after, inode);
        assert_ne!(first, changed);
    }

    #[test]
    fn a_process_asked_for_by_its_pid_is_read_and_a_thread_or_an_ended_one_is_none() {
        let proc = FakeProc::new();
        for (pid, process_of_the_thread) in [(101, 101), (102, 101)] {
            proc.process(pid, 100, "/usr/bin/estafette", b"estafette\0mcp\0");
            std::fs::write(
                proc.0.join(format!("{pid}/status")),
                format!("Name:\testafette\nTgid:\t{process_of_the_thread}\nPid:\t{pid}\n"),
            )
            .unwrap();
        }
        let parent_of = |pid| {
            entry_of_process(&proc.0, Pid(pid))
                .unwrap()
                .map(|entry| (entry.pid, entry.parent_pid))
        };

        assert_eq!(parent_of(101), Some((Pid(101), Pid(100))));
        assert_eq!(parent_of(102), None);
        assert_eq!(parent_of(103), None);
    }

    #[test]
    fn spec_3_12_steps_1_2_reports_each_mcp_binary_among_all_descendants_with_its_pid_and_socket() {
        let tree = vec![
            ProcessEntry::from_plain_values(1, 0, "/sbin/init", &[]),
            ProcessEntry::from_plain_values(100, 1, "/usr/bin/claude", &[]),
            ProcessEntry::from_plain_values(101, 100, "/usr/bin/estafette", &["mcp"]),
            ProcessEntry::from_plain_values(102, 100, "/bin/sh", &["-c", "run"]),
            ProcessEntry::from_plain_values(103, 102, "/opt/bin/estafette", &["mcp"]),
            ProcessEntry::from_plain_values(104, 100, "/usr/bin/estafette", &["send"]),
            ProcessEntry::from_plain_values(105, 100, "/usr/bin/estafette-other", &["mcp"]),
            ProcessEntry::from_plain_values(106, 103, "/usr/bin/estafette", &["mcp"]),
            ProcessEntry::from_plain_values(200, 1, "/usr/bin/estafette", &["mcp"]),
        ];
        let reports = collect_reports(100, &runtime_inputs(), vec![tree, vec![]]);
        assert_eq!(
            reports,
            vec![vec![
                binary_socket(XDG_RUNTIME_DIRECTORY, 101),
                binary_socket(XDG_RUNTIME_DIRECTORY, 103),
                binary_socket(XDG_RUNTIME_DIRECTORY, 106),
            ]]
        );
    }

    #[test]
    fn spec_3_12_step_2_a_binary_whose_mcp_argument_is_not_the_first_is_not_in_mcp_mode() {
        let tree = vec![
            ProcessEntry::from_plain_values(100, 1, "/usr/bin/claude", &[]),
            ProcessEntry::from_plain_values(101, 100, "/usr/bin/estafette", &["send", "mcp"]),
            ProcessEntry::from_plain_values(102, 100, "/usr/bin/estafette", &["--verbose", "mcp"]),
        ];
        let reports = collect_reports(100, &runtime_inputs(), vec![tree, vec![]]);
        assert_eq!(reports, vec![Vec::<BinarySocket>::new()]);
    }

    fn single_binary_under_harness() -> Vec<ProcessEntry> {
        vec![
            ProcessEntry::from_plain_values(100, 1, "/usr/bin/claude", &[]),
            ProcessEntry::from_plain_values(101, 100, "/usr/bin/estafette", &["mcp"]),
        ]
    }

    #[test]
    fn spec_3_3_runtime_falls_back_to_temporary_dir_without_xdg_runtime_dir() {
        let inputs = RuntimeDirectoryInputs {
            xdg_runtime_dir: None,
            ..runtime_inputs()
        };
        let reports = collect_reports(100, &inputs, vec![single_binary_under_harness(), vec![]]);
        assert_eq!(
            reports,
            vec![vec![binary_socket("/var/tmp/estafette-1000", 101)]]
        );
    }

    #[test]
    fn spec_3_12_steps_5_6_polls_again_after_each_wait_and_returns_when_harness_exits() {
        let without_binary = vec![ProcessEntry::from_plain_values(
            100,
            1,
            "/usr/bin/claude",
            &[],
        )];
        let snapshots = vec![
            without_binary.clone(),
            single_binary_under_harness(),
            without_binary,
            vec![],
        ];
        let followed = followed(
            100,
            &runtime_inputs(),
            snapshots
                .into_iter()
                .map(Shown::each_with_a_socket)
                .collect(),
        );
        assert_eq!(
            followed.reports,
            vec![
                vec![],
                vec![binary_socket(XDG_RUNTIME_DIRECTORY, 101)],
                vec![],
            ]
        );
        assert_eq!(followed.waited, [Duration::from_millis(2000); 3]);
    }

    #[test]
    fn spec_3_12_step_6_returns_after_exactly_the_polls_made_while_harness_ran() {
        const MOST_POLLS_WHILE_HARNESS_RUNS: usize = 4;
        for polls_while_harness_runs in 0..=MOST_POLLS_WHILE_HARNESS_RUNS {
            let mut shown = vec![
                Shown::each_with_a_socket(single_binary_under_harness());
                polls_while_harness_runs
            ];
            shown.push(Shown::each_with_a_socket(vec![
                ProcessEntry::from_plain_values(101, 1, "/usr/bin/estafette", &["mcp"]),
            ]));
            let followed = followed(100, &runtime_inputs(), shown);
            assert_eq!(
                (followed.reports.len(), followed.waited.len()),
                (polls_while_harness_runs, polls_while_harness_runs)
            );
        }
    }

    fn executable_table(pid: u32, executable: &str) -> BTreeMap<Pid, ExecutablePath> {
        BTreeMap::from([(
            Pid(pid),
            ExecutablePath::from_path_unless_empty(executable.to_owned()).unwrap(),
        )])
    }

    fn only_entry(entries: &[ProcessEntry]) -> &ProcessEntry {
        let [entry] = entries else {
            panic!("exactly one entry expected, got {entries:?}");
        };
        entry
    }

    const MOST_DELIMITED_ARGUMENTS: usize = 5;
    const DELIMITED_WORD_ALPHABET: [&str; 4] = ["a", " ", "-", ""];

    #[test]
    fn spec_3_12_step_2_generated_kernel_command_lines_yield_their_arguments_whole() {
        for seed in 0..PROPERTY_CASES {
            let mut state = seed;
            let arguments: Vec<String> = (0..next_below(&mut state, MOST_DELIMITED_ARGUMENTS))
                .map(|_| {
                    (0..=next_below(&mut state, 4))
                        .map(|_| {
                            DELIMITED_WORD_ALPHABET
                                [next_below(&mut state, DELIMITED_WORD_ALPHABET.len())]
                        })
                        .collect()
                })
                .collect();
            let mut command_line = b"program\0".to_vec();
            for argument in &arguments {
                command_line.extend_from_slice(argument.as_bytes());
                command_line.push(ARGUMENT_TERMINATOR);
            }
            assert_eq!(
                arguments_after_program_name(&command_line),
                Some(arguments),
                "seed {seed}"
            );
        }
    }

    #[test]
    fn spec_3_12_step_2_a_kernel_command_line_without_its_terminator_is_not_trusted() {
        assert_eq!(arguments_after_program_name(b"program\0mcp"), None);
        assert_eq!(arguments_after_program_name(b""), None);
    }

    #[test]
    fn spec_3_12_step_2_executable_with_a_space_is_taken_whole_from_the_os() {
        let entries = entries_from_command_lines(
            "  77     1 /Users/First Last/bin/estafette mcp --x\n",
            &executable_table(77, "/Users/First Last/bin/estafette"),
        )
        .expect("parsed");
        let entry = only_entry(&entries);
        assert_eq!(
            entry.executable_path(),
            Some("/Users/First Last/bin/estafette")
        );
        assert_eq!(entry.arguments, ["mcp", "--x"]);
        assert!(runs_binary_in_mcp_mode(entry));
    }

    #[test]
    fn spec_3_12_step_2_interpreter_running_a_script_named_like_the_binary_is_not_the_binary() {
        let entries = entries_from_command_lines(
            "  78     1 /usr/bin/python3 scripts/estafette mcp\n",
            &executable_table(78, "/usr/bin/python3"),
        )
        .expect("parsed");
        let entry = only_entry(&entries);
        assert_eq!(entry.executable_path(), Some("/usr/bin/python3"));
        assert!(!runs_binary_in_mcp_mode(entry));
    }

    #[test]
    fn spec_3_12_step_2_binary_started_by_bare_name_has_its_arguments_after_the_name() {
        let entries = entries_from_command_lines(
            "  79     1 estafette mcp\n",
            &executable_table(79, "/opt/bin/estafette"),
        )
        .expect("parsed");
        let entry = only_entry(&entries);
        assert_eq!(entry.arguments, ["mcp"]);
        assert!(runs_binary_in_mcp_mode(entry));
    }

    #[test]
    fn spec_3_12_step_2_a_listing_line_with_an_empty_executable_path_is_skipped() {
        let executables =
            executables_from_listing("  41 /usr/bin/claude\n  42 \n  43 /opt/x y/bin\n").unwrap();
        let paths: Vec<(u32, &str)> = executables
            .iter()
            .map(|(pid, executable)| (pid.0, executable.as_str()))
            .collect();
        assert_eq!(paths, [(41, "/usr/bin/claude"), (43, "/opt/x y/bin")]);
    }

    #[test]
    fn spec_3_12_step_2_a_listing_line_with_no_pid_is_refused() {
        let outcome = executables_from_listing("abc /usr/bin/claude\n");
        assert!(matches!(
            outcome,
            Err(ProcessTableError::MalformedListingLine)
        ));
    }

    #[test]
    fn spec_3_12_step_2_process_without_an_os_executable_path_is_kept_without_one() {
        let entries = entries_from_command_lines("  80     1 estafette mcp\n", &BTreeMap::new())
            .expect("parsed");
        let entry = only_entry(&entries);
        assert_eq!(entry.executable, None);
        assert_eq!(entry.arguments, ["mcp"]);
        assert!(!runs_binary_in_mcp_mode(entry));
    }

    #[test]
    fn spec_3_12_step_6_harness_whose_executable_cannot_be_resolved_is_still_running() {
        let harness_without_executable = ProcessEntry::from_plain_values(100, 1, "", &[]);
        let snapshots = vec![
            vec![harness_without_executable.clone()],
            vec![harness_without_executable],
            vec![],
        ];
        let reports = collect_reports(100, &runtime_inputs(), snapshots);
        assert_eq!(reports.len(), 2);
    }

    #[test]
    fn spec_3_12_step_2_ps_listing_without_a_parent_pid_is_refused() {
        let refusal = entries_from_command_lines("  77 1 /bin/sh -c run\n  88\n", &BTreeMap::new())
            .expect_err("refused");
        assert_eq!(refusal.to_string(), "ps printed a line it cannot read");
    }

    #[test]
    fn spec_3_12_step_2_a_refused_ps_line_is_not_echoed_so_no_process_arguments_leak() {
        const ARGUMENT_SECRET: &str = "hunter2";
        let refusal = entries_from_command_lines(
            &format!("77 not-a-pid /bin/tool --token {ARGUMENT_SECRET}"),
            &BTreeMap::new(),
        )
        .expect_err("refused");
        assert!(!refusal.to_string().contains(ARGUMENT_SECRET));
    }

    const PROPERTY_CASES: u64 = 300;
    const WORD_ALPHABET: &str = "abcdefghijklmnopqrstuvwxyz0123456789-_.";
    const LONGEST_GENERATED_WORD: u64 = 8;
    const MOST_GENERATED_PATH_SEGMENTS: u64 = 3;
    const MOST_GENERATED_ARGUMENTS: u64 = 4;
    const MOST_GENERATED_PADDING: u64 = 4;

    struct SeededGenerator(u64);

    impl SeededGenerator {
        fn below(&mut self, bound: u64) -> u64 {
            let bound = usize::try_from(bound).unwrap_or_default();
            u64::try_from(next_below(&mut self.0, bound)).unwrap_or_default()
        }

        fn word(&mut self) -> String {
            let alphabet_size = u64::try_from(WORD_ALPHABET.len()).unwrap_or(1);
            let length = self.below(LONGEST_GENERATED_WORD).saturating_add(1);
            (0..length)
                .map(|_| {
                    let index = usize::try_from(self.below(alphabet_size)).unwrap_or_default();
                    WORD_ALPHABET.chars().nth(index).unwrap_or('a')
                })
                .collect()
        }

        fn path_segment(&mut self) -> String {
            let first_word = self.word();
            if self.below(2) == 0 {
                first_word
            } else {
                format!("{first_word} {}", self.word())
            }
        }

        fn absolute_path_that_may_contain_spaces(&mut self) -> String {
            let segment_count = self.below(MOST_GENERATED_PATH_SEGMENTS).saturating_add(1);
            let segments: Vec<String> = (0..segment_count).map(|_| self.path_segment()).collect();
            format!("/{}", segments.join("/"))
        }

        fn arguments(&mut self) -> Vec<String> {
            let argument_count = self.below(MOST_GENERATED_ARGUMENTS);
            (0..argument_count).map(|_| self.word()).collect()
        }

        fn pid(&mut self) -> u32 {
            u32::try_from(self.below(u64::from(u32::MAX))).unwrap_or_default()
        }
    }

    #[test]
    fn spec_3_12_step_2_generated_ps_lines_yield_their_pids_executable_and_arguments() {
        for seed in 0..PROPERTY_CASES {
            let mut generator = SeededGenerator(seed);
            let (pid, parent_pid) = (generator.pid(), generator.pid());
            let executable = generator.absolute_path_that_may_contain_spaces();
            let arguments = generator.arguments();
            let padding = " ".repeat(
                usize::try_from(generator.below(MOST_GENERATED_PADDING)).unwrap_or_default(),
            );
            let mut rendered_arguments = String::new();
            for argument in &arguments {
                rendered_arguments.push(' ');
                rendered_arguments.push_str(argument);
            }
            let line = format!("{padding}{pid} {parent_pid} {executable}{rendered_arguments}\n");
            let entries = entries_from_command_lines(&line, &executable_table(pid, &executable))
                .expect("a rendered line parses");
            let entry = only_entry(&entries);
            assert_eq!(
                (entry.pid, entry.parent_pid, entry.executable_path()),
                (Pid(pid), Pid(parent_pid), Some(executable.as_str())),
                "seed {seed}: {line}"
            );
            assert_eq!(entry.arguments, arguments, "seed {seed}: {line}");
        }
    }

    #[test]
    fn spec_3_12_step_2_generated_ps_lines_with_a_non_numeric_parent_pid_are_refused() {
        for seed in 0..PROPERTY_CASES {
            let mut generator = SeededGenerator(seed);
            let line = format!(
                "{} x{} {}",
                generator.pid(),
                generator.word(),
                generator.absolute_path_that_may_contain_spaces()
            );
            let refusal = entries_from_command_lines(&line, &BTreeMap::new()).expect_err("refused");
            assert_eq!(
                refusal.to_string(),
                "ps printed a line it cannot read",
                "seed {seed}: {line}"
            );
        }
    }

    const MOST_GENERATED_LISTING_LINES: u64 = 6;
    const GENERATED_LISTING_LINE_KINDS: u64 = 3;
    const MOST_GENERATED_GAP: u64 = 3;

    /// Renders generated `pid path` lines, some blank and some with no path, and gives them with the path of each pid that has one.
    fn generated_executable_listing(
        generator: &mut SeededGenerator,
    ) -> (String, BTreeMap<u32, String>) {
        let line_count = generator
            .below(MOST_GENERATED_LISTING_LINES)
            .saturating_add(1);
        let mut lines = Vec::new();
        let mut paths_by_pid = BTreeMap::new();
        for _ in 0..line_count {
            let padding = " ".repeat(
                usize::try_from(generator.below(MOST_GENERATED_PADDING)).unwrap_or_default(),
            );
            let pid = generator.pid();
            match generator.below(GENERATED_LISTING_LINE_KINDS) {
                0 => lines.push(padding),
                1 => lines.push(format!("{padding}{pid}{padding}")),
                _ => {
                    let path = generator.absolute_path_that_may_contain_spaces();
                    let gap = " ".repeat(
                        usize::try_from(generator.below(MOST_GENERATED_GAP).saturating_add(1))
                            .unwrap_or_default(),
                    );
                    lines.push(format!("{padding}{pid}{gap}{path}{padding}"));
                    paths_by_pid.insert(pid, path);
                }
            }
        }
        let mut listing = lines.join("\n");
        listing.push('\n');
        (listing, paths_by_pid)
    }

    #[test]
    fn spec_3_12_step_2_generated_listings_keep_the_path_of_each_line_that_has_one_and_skip_the_rest()
     {
        for seed in 0..PROPERTY_CASES {
            let (listing, expected) = generated_executable_listing(&mut SeededGenerator(seed));
            let executables = executables_from_listing(&listing).expect("a rendered listing");
            let paths: BTreeMap<u32, String> = executables
                .iter()
                .map(|(pid, executable)| (pid.0, executable.as_str().to_owned()))
                .collect();
            assert_eq!(paths, expected, "seed {seed}: {listing:?}");
        }
    }

    #[test]
    fn spec_3_12_step_2_generated_listings_with_a_line_whose_first_token_is_no_pid_are_refused() {
        for seed in 0..PROPERTY_CASES {
            let mut generator = SeededGenerator(seed);
            let (listing, _) = generated_executable_listing(&mut generator);
            let token = format!(
                "{}{}",
                NON_PID_TOKENS[next_below(&mut generator.0, NON_PID_TOKENS.len())],
                TOKEN_SUFFIXES[next_below(&mut generator.0, TOKEN_SUFFIXES.len())]
            );
            let refused_line = format!(
                "{token} {}\n",
                generator.absolute_path_that_may_contain_spaces()
            );
            let listing = if generator.below(2) == 0 {
                format!("{refused_line}{listing}")
            } else {
                format!("{listing}{refused_line}")
            };
            assert!(
                matches!(
                    executables_from_listing(&listing),
                    Err(ProcessTableError::MalformedListingLine)
                ),
                "seed {seed}: {listing:?}"
            );
        }
    }

    const WHICH_PROGRAM: &str = "which";
    const PERL_PROGRAM: &str = "perl";
    const SHELL_PROGRAM: &str = "sh";
    const SHELL_COMMAND_FLAG: &str = "-c";
    const KILL_PROGRAM: &str = "kill";
    const COPY_PROGRAM: &str = "cp";
    const OTHER_MODE_ARGUMENT: &str = "send";
    const SCRIPTS_DIRECTORY_NAME: &str = "scripts";
    const FAKE_PROCESS_COUNT: usize = 4;
    const FAKE_PROCESS_ANNOUNCEMENT_DEADLINE: Duration = Duration::from_secs(30);

    /// Forwards the first `FAKE_PROCESS_COUNT` lines of a stream from a thread, so a reader can wait on them within a deadline.
    fn lines_forwarded(stream: impl std::io::Read + Send + 'static) -> mpsc::Receiver<String> {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stream)
                .lines()
                .take(FAKE_PROCESS_COUNT)
                .map_while(Result::ok)
            {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        receiver
    }

    fn fake_binary_perl_program(label: &str) -> String {
        format!("$| = 1;\nprint \"{label} $$\\n\";\nselect(undef, undef, undef, undef);\n")
    }

    fn fake_tree_script() -> String {
        format!(
            r#"
        "$1" {MCP_MODE_ARGUMENT} &
        "$1" {OTHER_MODE_ARGUMENT} &
        "$2" {SCRIPTS_DIRECTORY_NAME}/{BINARY_EXECUTABLE_NAME} {MCP_MODE_ARGUMENT} &
        {SHELL_PROGRAM} -c '"$1" {MCP_MODE_ARGUMENT} & wait' _ "$1" &
        wait
    "#
        )
    }

    /// Copies an executable in a child process, so no process forked from this one inherits a descriptor writing the copy, which Linux would then refuse to run.
    fn copy_executable_in_a_child_process(executable: &Path, copy: &Path) {
        let copied = command_without_what_is_withheld(COPY_PROGRAM)
            .args([executable, copy])
            .output_within(COMMAND_ENDS_WITHIN)
            .expect("run cp");
        assert!(
            copied.status.success(),
            "copying {} ended with {}: {}",
            executable.display(),
            copied.status,
            String::from_utf8_lossy(&copied.stderr)
        );
    }

    struct FakeProcessTree {
        harness: Child,
        mcp_pids: Vec<u32>,
        every_binary_pid: Vec<u32>,
        directory: PathBuf,
    }

    impl FakeProcessTree {
        fn start(directory_label: &str) -> Self {
            let directory = crate::this_process_directory::fresh_directory_of_this_process_in(
                &std::env::temp_dir(),
                directory_label,
            )
            .expect("create fake binary directory");
            let fake_binary = directory.join(BINARY_EXECUTABLE_NAME);
            let perl_path = command_without_what_is_withheld(WHICH_PROGRAM)
                .arg(PERL_PROGRAM)
                .output_within(COMMAND_ENDS_WITHIN)
                .expect("run which")
                .stdout;
            let perl_path = String::from_utf8(perl_path).expect("utf8 path");
            copy_executable_in_a_child_process(Path::new(perl_path.trim()), &fake_binary);
            for mode_argument in [MCP_MODE_ARGUMENT, OTHER_MODE_ARGUMENT] {
                std::fs::write(
                    directory.join(mode_argument),
                    fake_binary_perl_program(mode_argument),
                )
                .expect("write the perl program named after a mode argument");
            }
            let scripts_directory = directory.join(SCRIPTS_DIRECTORY_NAME);
            std::fs::create_dir_all(&scripts_directory).expect("create scripts directory");
            std::fs::write(
                scripts_directory.join(BINARY_EXECUTABLE_NAME),
                fake_binary_perl_program(SCRIPTS_DIRECTORY_NAME),
            )
            .expect("write a perl script named like the binary");
            let mut harness = command_without_what_is_withheld(SHELL_PROGRAM)
                .args([SHELL_COMMAND_FLAG, fake_tree_script().as_str(), "_"])
                .arg(&fake_binary)
                .arg(perl_path.trim())
                .current_dir(&directory)
                .stdout(Stdio::piped())
                .spawn()
                .expect("start the fake harness");
            let stdout = harness.stdout.take().expect("harness stdout");
            let mut tree = Self {
                harness,
                mcp_pids: Vec::new(),
                every_binary_pid: Vec::new(),
                directory,
            };
            tree.record_announcements_within(
                &lines_forwarded(stdout),
                FAKE_PROCESS_ANNOUNCEMENT_DEADLINE,
            );
            tree
        }

        /// Records the label and pid each fake process announces, failing with how many announced when the deadline passes first.
        fn record_announcements_within(
            &mut self,
            announcements: &mpsc::Receiver<String>,
            deadline: Duration,
        ) {
            let started_waiting = Instant::now();
            for announced in 0..FAKE_PROCESS_COUNT {
                let line = announcements
                    .recv_timeout(deadline.saturating_sub(started_waiting.elapsed()))
                    .unwrap_or_else(|failure| {
                        panic!(
                            "{announced} of {FAKE_PROCESS_COUNT} fake processes announced themselves within {deadline:?}: {failure}"
                        )
                    });
                let (label, pid) = line.split_once(' ').expect("a label and a pid");
                let pid = pid.parse().expect("a pid");
                if label == MCP_MODE_ARGUMENT {
                    self.mcp_pids.push(pid);
                }
                self.every_binary_pid.push(pid);
            }
        }

        fn stop_harness(&mut self) {
            self.harness.kill().expect("stop the harness");
            self.harness.wait().expect("reap the harness");
        }
    }

    impl Drop for FakeProcessTree {
        fn drop(&mut self) {
            for pid in &self.every_binary_pid {
                if let Err(error) = command_without_what_is_withheld(KILL_PROGRAM)
                    .arg(pid.to_string())
                    .status()
                {
                    eprintln!("could not stop the fake process {pid}: {error}");
                }
            }
            crate::scratch_removal::remove_when_the_test_ends(&self.directory);
        }
    }

    #[test]
    fn spec_3_12_steps_2_5_6_process_table_finds_mcp_binaries_in_a_real_process_tree_and_stops_with_harness()
     {
        assert_process_table_finds_mcp_binaries_installed_in("estafette-discover");
    }

    #[test]
    fn spec_3_12_step_2_process_table_finds_a_binary_installed_under_a_path_with_a_space() {
        assert_process_table_finds_mcp_binaries_installed_in("discover with space");
    }

    #[test]
    fn after_an_update_decision_1_process_table_finds_mcp_binaries_that_run_on_after_their_file_was_replaced()
     {
        let tree = FakeProcessTree::start("estafette-replaced");
        let installed = tree.directory.join(BINARY_EXECUTABLE_NAME);
        let newer = tree.directory.join("newer");
        let named_as_a_replaced_one = tree
            .directory
            .join(format!("{BINARY_EXECUTABLE_NAME}{REPLACED_PROGRAM_ENDING}"));
        for copy in [&newer, &named_as_a_replaced_one] {
            copy_executable_in_a_child_process(&installed, copy);
        }

        std::fs::rename(&newer, &installed).unwrap();

        assert_process_table_finds_mcp_binaries_of(tree);
    }

    fn assert_process_table_finds_mcp_binaries_installed_in(directory_label: &str) {
        assert_process_table_finds_mcp_binaries_of(FakeProcessTree::start(directory_label));
    }

    fn assert_process_table_finds_mcp_binaries_of(mut tree: FakeProcessTree) {
        let mut expected_pids = tree.mcp_pids.clone();
        expected_pids.sort_unstable();
        let expected: Vec<BinarySocket> = expected_pids
            .iter()
            .map(|pid| binary_socket(XDG_RUNTIME_DIRECTORY, *pid))
            .collect();
        let matched = Cell::new(false);
        let harness_pid = Pid(tree.harness.id());
        let named_by_sockets = tree.every_binary_pid.iter().copied().map(Pid).collect();
        follow_binary_sockets(
            harness_pid,
            &runtime_inputs(),
            &mut Vec::new,
            &mut |_asked| {
                SystemProcessTable
                    .list_lineages(harness_pid, &named_by_sockets)
                    .expect("the process table is read")
            },
            &mut |_| tree.stop_harness(),
            &mut |sockets| matched.set(matched.get() || sockets == expected),
        );
        assert!(
            matched.get(),
            "the first poll after every fake process announced itself did not report exactly {expected:?}"
        );
    }
}
