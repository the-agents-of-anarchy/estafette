use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use estafette_trace::{Program, TraceDirectory, TraceFileKind, Variable, trace_file_of};
use estafette_trace_reader::{TraceLine, WallMs, WritingProcess, parse_trace_lines};
use serde_json::{Value, json};

use crate::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use crate::file_growth::GrowthWatch;
use crate::started_program::StartedProgram;
use crate::started_program::programs_of_a_home::ProgramsOfAHome;

pub const BRIDGE: &str = env!("CARGO_BIN_EXE_estafette-bridge-claude");
/// Where a system keeps the programs of its own, so that a test finds none of estafette's that the person's machine has.
pub const SYSTEM_PROGRAMS_PATH: &str = "/usr/bin:/bin";
const SCRATCH_PREFIX: &str = "eb35";
const DEFAULT_MESSAGING_TOKEN: &str = "acceptance-token";
const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
const FIRST_REQUEST_ID: u64 = 1;
const MCP_ANSWER_TIMEOUT: Duration = Duration::from_secs(30);
const SETTINGS_HOOK: &str = include_str!("../../hooks/session-start.json");
const BINARY_NAME: &str = "estafette";
pub const KEEPER_PROGRAM: &str = "estafette-keeper";
/// The option that names a keeper to `estafette`.
const KEEPER_OPTION: &str = "--keeper";
pub const HOME_DIRECTORY: &str = "home";
const CLAUDE_DIRECTORY: &str = ".claude";
const RUNTIME_DIRECTORY: &str = "runtime";
const TMP_DIRECTORY: &str = "tmp";
pub const CONFIG_HOME: &str = "config";
pub const DATA_HOME: &str = "data";
const DATA_HOME_VARIABLE: &str = "XDG_DATA_HOME";
mod alive_event;
pub use alive_event::BRIDGE_ALIVE_EVENT;
const RUN_NAME_SEPARATOR: char = '-';
const SETTINGS_FILE: &str = "settings.json";
const MESSAGING_SOCKET_FILE: &str = "messaging.sock";
pub const BRIDGE_STDERR_FILE: &str = "bridge-stderr.log";
const PROGRAMS_NOT_BUILT: &str = "build them first: cargo build -p estafette -p estafette-keeper";
const MISSING_PIPE: &str = "the spawned member has no piped standard stream";
type Outcome<T> = Result<T, Box<dyn std::error::Error>>;
type MemberLine = Result<Value, String>;

#[path = "../../../../core/tests/common/fresh_directory.rs"]
mod fresh_directory;
#[path = "../../../../core/tests/common/fresh_root_for_a_socket.rs"]
mod fresh_root_for_a_socket;
#[path = "../../../../core/tests/common/remove_scratch.rs"]
mod remove_scratch;
#[path = "../../../../core/src/scratch_removal.rs"]
mod scratch_removal;
#[path = "../../../../core/tests/common/this_process_directory.rs"]
mod this_process_directory;

pub struct Fixture {
    pub root: PathBuf,
    pub messaging_socket: PathBuf,
    pub messaging_token: String,
    /// The variables that every program of the fixture has beside or in place of its own.
    pub variables: Vec<(&'static str, OsString)>,
    /// The programs that the test started here and holds.
    pub programs: ProgramsOfAHome,
}

impl Fixture {
    pub fn new() -> io::Result<Self> {
        if ![Self::binary_path(), Self::keeper_path()]
            .iter()
            .all(|program| program.exists())
        {
            return Err(io::Error::new(io::ErrorKind::NotFound, PROGRAMS_NOT_BUILT));
        }
        let root = fresh_root_for_a_socket::fresh_root_for_a_socket(SCRATCH_PREFIX)?;
        let claude_directory = root.join(HOME_DIRECTORY).join(CLAUDE_DIRECTORY);
        for directory in [
            claude_directory.clone(),
            root.join(RUNTIME_DIRECTORY),
            root.join(TMP_DIRECTORY),
        ] {
            fs::create_dir_all(directory)?;
        }
        fs::write(claude_directory.join(SETTINGS_FILE), SETTINGS_HOOK)?;
        Ok(Self {
            messaging_socket: root.join(MESSAGING_SOCKET_FILE),
            messaging_token: DEFAULT_MESSAGING_TOKEN.to_owned(),
            variables: Vec::new(),
            programs: ProgramsOfAHome::default(),
            root,
        })
    }

    /// The `estafette` that was built beside the bridge.
    pub fn binary_path() -> PathBuf {
        Path::new(BRIDGE).with_file_name(BINARY_NAME)
    }

    /// The `estafette-keeper` that was built beside the bridge.
    pub fn keeper_path() -> PathBuf {
        Path::new(BRIDGE).with_file_name(KEEPER_PROGRAM)
    }

    /// The variables by which a program finds the fixture's own configuration, data and sockets.
    pub fn own_directories(&self) -> [(&'static str, OsString); 3] {
        [
            ("XDG_CONFIG_HOME", self.root.join(CONFIG_HOME).into()),
            (DATA_HOME_VARIABLE, self.data_home().into()),
            ("XDG_RUNTIME_DIR", self.root.join(RUNTIME_DIRECTORY).into()),
        ]
    }

    /// The program with the fixture's own directories and variables as its whole environment.
    pub fn program(&self, program: PathBuf) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .envs(self.own_directories())
            .envs(self.variables.iter().cloned());
        command
    }

    pub fn data_home(&self) -> PathBuf {
        self.root.join(DATA_HOME)
    }

    /// The trace directory every program the fixture starts writes its runs under.
    pub fn traces_directory(&self) -> io::Result<PathBuf> {
        traces_directory_under(&self.data_home())
    }

    pub fn temporary_directory(&self) -> PathBuf {
        self.root.join(TMP_DIRECTORY)
    }

    pub fn bridge(&self) -> Command {
        let mut command = Command::new(BRIDGE);
        command
            .env_clear()
            .env("PATH", SYSTEM_PROGRAMS_PATH)
            .env("HOME", self.root.join(HOME_DIRECTORY))
            .envs(self.own_directories())
            .env("TMPDIR", self.temporary_directory())
            .env("CLAUDE_CODE_MESSAGING_SOCKET", &self.messaging_socket)
            .env("CLAUDE_CODE_MESSAGING_TOKEN", &self.messaging_token)
            .envs(self.variables.iter().cloned())
            .current_dir(&self.root);
        command
    }

    /// The command of `estafette` beside the keeper of the fixture's files.
    pub fn command_beside_the_keeper(&self, command: &str) -> Command {
        let mut typed = self.program(Self::binary_path());
        typed
            .args([command, KEEPER_OPTION])
            .arg(Self::keeper_path());
        typed
    }

    /// Has the keeper of the fixture's files do what a person types to it, requiring success, and gives what it printed.
    pub fn type_to_the_keeper(&self, words: &[&str]) -> io::Result<String> {
        let output = self
            .program(Self::keeper_path())
            .args(words)
            .output_within(COMMAND_ENDS_WITHIN)?;
        if output.status.success() {
            String::from_utf8(output.stdout).map_err(io::Error::other)
        } else {
            Err(io::Error::other(format!(
                "{KEEPER_PROGRAM} {} failed: {}",
                words.first().unwrap_or(&""),
                String::from_utf8_lossy(&output.stderr)
            )))
        }
    }

    /// Starts a member beside the keeper of the fixture's files, and claims the card for it.
    pub fn spawn_claimed_member(&self, card: &str) -> Outcome<Member> {
        self.spawn_claimed_member_with_data_home(card, &self.data_home())
    }

    /// Starts a member as `spawn_claimed_member` does that keeps its data under the data home given.
    pub fn spawn_claimed_member_with_data_home(
        &self,
        card: &str,
        data_home: &Path,
    ) -> Outcome<Member> {
        let mut member = Member::over(
            self.command_beside_the_keeper("mcp")
                .env(DATA_HOME_VARIABLE, data_home),
            &self.programs,
        )?;
        member.claimed = member.call("join", &json!({"name": card}))?;
        Ok(member)
    }

    /// Starts the bridge for this test process's pid, its standard error written to `BRIDGE_STDERR_FILE` under the fixture's root.
    pub fn spawn_bridge(&self) -> io::Result<StartedProgram> {
        self.started_bridge(
            self.bridge()
                .args(["run", &std::process::id().to_string()])
                .stdout(Stdio::null())
                .stderr(File::create(self.root.join(BRIDGE_STDERR_FILE))?),
        )
    }

    /// Starts the command, which runs a bridge, in this fixture.
    pub fn started_bridge(&self, bridge: &mut Command) -> io::Result<StartedProgram> {
        StartedProgram::spawned(bridge, "the bridge", &self.programs)
    }
}

/// The trace directory of a program that keeps its data under the data home.
pub fn traces_directory_under(data_home: &Path) -> io::Result<PathBuf> {
    TraceDirectory::resolve(&|variable: Variable| {
        (variable.name() == DATA_HOME_VARIABLE).then(|| data_home.as_os_str().to_owned())
    })
    .map(|directory| directory.path())
    .map_err(io::Error::other)
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let none_left = self.programs.none_left();
        scratch_removal::remove_when_the_test_ends(&self.root);
        if let Err(left) = none_left {
            scratch_removal::fail_the_test_unless_already_failing(&left);
        }
    }
}

pub struct Member {
    pub claimed: Value,
    answers: Receiver<MemberLine>,
    next_request_id: u64,
    pub process: StartedProgram,
}

impl Member {
    /// Starts the command as an MCP server in the home and completes the handshake with it.
    pub fn over(server: &mut Command, home: &ProgramsOfAHome) -> Outcome<Self> {
        let mut process = StartedProgram::spawned(
            server
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
            "the member",
            home,
        )?;
        let mut member = Self {
            claimed: Value::Null,
            answers: forward_json_lines(process.stdout.take().ok_or(MISSING_PIPE)?),
            next_request_id: FIRST_REQUEST_ID,
            process,
        };
        member.shake_hands()?;
        Ok(member)
    }

    /// Completes the MCP handshake.
    fn shake_hands(&mut self) -> Outcome<()> {
        self.request(
            "initialize",
            &json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "acceptance", "version": "0"},
            }),
        )?;
        self.send_message(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
        Ok(())
    }

    /// The JSON the member's answer to the tool call holds as its one text.
    pub fn call(&mut self, tool: &str, arguments: &Value) -> Outcome<Value> {
        let answer = self.request("tools/call", &json!({"name": tool, "arguments": arguments}))?;
        let text = answer
            .pointer("/result/content/0/text")
            .and_then(Value::as_str)
            .ok_or_else(|| answer.to_string())?;
        Ok(serde_json::from_str(text)?)
    }

    /// The message the member answers the request with.
    fn request(&mut self, method: &str, params: &Value) -> Outcome<Value> {
        let request_id = self.next_request_id;
        self.next_request_id = request_id.saturating_add(1);
        self.send_message(
            &json!({"jsonrpc": "2.0", "id": request_id, "method": method, "params": params}),
        )?;
        answer_to(&self.answers, request_id)
    }

    /// Writes the message as one line to the standard input of the member's process.
    fn send_message(&mut self, message: &Value) -> Outcome<()> {
        writeln!(self.process, "{message}")?;
        self.process.flush()?;
        Ok(())
    }
}

/// Whether the events file of a bridge run in the trace directory holds an alive line stamped on the wall clock at or after `window_ends`.
pub fn bridge_alive_line_stamped_from(traces: &Path, window_ends: SystemTime) -> io::Result<bool> {
    for entry in fs::read_dir(traces)? {
        let path = entry?.path();
        if is_events_file_of(Program::Bridge, &path)
            && holds_alive_line_stamped_from(&fs::read(&path)?, window_ends)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Every line of the events files of the bridge runs in the trace directory, a file still being written read up to its last landed line.
pub fn bridge_events_lines(traces: &Path) -> io::Result<Vec<TraceLine>> {
    events_lines_of(Program::Bridge, traces)
}

/// Every line of the events files of the program's runs in the trace directory, a file still being written read up to its last landed line.
pub fn events_lines_of(program: Program, traces: &Path) -> io::Result<Vec<TraceLine>> {
    let mut lines = Vec::new();
    for entry in fs::read_dir(traces)? {
        let path = entry?.path();
        if is_events_file_of(program, &path) {
            lines.extend(
                parse_trace_lines(&fs::read(&path)?, WritingProcess::MayStillBeWriting)
                    .map_err(|failure| io::Error::other(failure.to_string()))?,
            );
        }
    }
    Ok(lines)
}

/// Watches each file of the directory for its growth, since a watched directory tells only which files appear in it.
pub fn watch_each_file_in(directory: &Path, watch: &mut GrowthWatch) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        watch.watch_path(&entry?.path()).map_err(io::Error::other)?;
    }
    Ok(())
}

/// Whether the path names the events file of a run of the program, or the file it rolled over into.
fn is_events_file_of(program: Program, path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .and_then(trace_file_of)
        .is_some_and(|(run_name, kind)| {
            kind == TraceFileKind::Events
                && run_name.rsplit(RUN_NAME_SEPARATOR).next() == Some(program.name())
        })
}

/// Whether the events file's bytes hold an alive line stamped on the wall clock at or after `window_ends`, passing over the zeros a live file is sized ahead with and refusing a line that is no trace line.
fn holds_alive_line_stamped_from(events: &[u8], window_ends: SystemTime) -> io::Result<bool> {
    let lines = parse_trace_lines(events, WritingProcess::MayStillBeWriting)
        .map_err(|failure| io::Error::other(failure.to_string()))?;
    Ok(lines
        .iter()
        .filter(|line| line.event == BRIDGE_ALIVE_EVENT)
        .any(|line| {
            let WallMs(wall_ms) = line.wall_ms;
            UNIX_EPOCH
                .checked_add(Duration::from_millis(wall_ms))
                .is_some_and(|stamped| stamped >= window_ends)
        }))
}

fn forward_json_lines(source: impl std::io::Read + Send + 'static) -> Receiver<MemberLine> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(source).lines().map_while(Result::ok) {
            let message = serde_json::from_str(&line).map_err(|failure| {
                format!("the member printed a line that is not JSON ({failure}): {line}")
            });
            if sender.send(message).is_err() {
                break;
            }
        }
    });
    receiver
}

fn answer_to(answers: &Receiver<MemberLine>, request_id: u64) -> Outcome<Value> {
    loop {
        let answer = answers.recv_timeout(MCP_ANSWER_TIMEOUT)??;
        if answer.get("id") == Some(&json!(request_id)) {
            return Ok(answer);
        }
    }
}
