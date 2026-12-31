use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::discover::{
    BinarySocket, Pid, ProcessEntry, ProcessTable, RuntimeDirectoryInputs, ancestor_pids,
    binary_sockets_under, runtime_directory,
};
use crate::dropped_frames::DroppedFrames;
use crate::inbox_client::LookFailed;
use crate::keeper::{KEEPER_EXECUTABLE_NAME, KeeperFound};
use crate::owned_entry::check_runtime_directory;
use crate::whose::{Membership, Whose};
use estafette_private_entry::EntryFacts;
use estafette_trace::{KEY_VARIABLE, MESSAGING_SOCKET_VARIABLE, Tracing};

/// The file name of the bridge's executable.
pub const BRIDGE_EXECUTABLE_NAME: &str = "estafette-bridge-claude";
const DROPPED_FRAMES_SUFFIX: &str = ".dropped-frames";
pub const RUN_SUBCOMMAND: &str = "run";
/// The flag of `run` that starts a bridge without a trace.
pub const NO_DEBUG_FLAG: &str = "--no-debug";
const CROSS_SESSION_INBOUND_KEY: &str = "crossSessionInbound";
const SETTINGS_FLAG: &str = "--settings";
const JSON_OBJECT_OPENER: char = '{';
const OPTION_FLAG_PREFIX: char = '-';
const COMMAND_LINE_SETTINGS_NAME: &str = "--settings on Claude Code's command line";
const UNREADABLE_FILE_NOTE: &str = "(the file cannot be read)";
const UNEXPECTED_JSON_NOTE: &str = "does not hold the JSON expected of it";
const OWN_VERSION: &str = env!("CARGO_PKG_VERSION");
const INSTALLER_LINE: &str = "curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh";
const RECONNECT_ADVICE: &str = "type `/mcp reconnect plugin:estafette:estafette`, since Claude Code leaves a server alone for 15 minutes after it failed";
const OPEN_A_NEW_SESSION_ADVICE: &str = "a bridge starts only with a session, so open a new one";
const RUN_THE_HOOK_BESIDE_THE_SESSION_ADVICE: &str = "Claude Code waits for the hook that starts the bridge, so the first turn after each start stands still until Claude Code ends the hook, and the bridge with it; add `\"async\": true` to the hook, and open a new session";
const NO_BRIDGE_RUNS: &str = "no bridge runs for this session";
const START_THE_BRIDGE_AS_A_CHILD_ADVICE: &str = "it is not, so on Linux a session that skips permission prompts holds its messages for approval and drops them after five minutes without it, though their senders read `delivered`; update the plugin with `claude plugin marketplace update estafette` and `claude plugin update estafette@estafette`, or, if you wrote the hook yourself, write it as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#connect-claude-code-by-hand has it, and open a new session";
const UPDATE_CLAUDE_CODE_ADVICE: &str = "Claude Code gives it no messaging socket that a bridge can use, which needs Claude Code 2.1.228 or newer, or 2.1.248 or newer on a third-party provider or where feature flags are not fetched; if yours is older, update it and open a new session, and if it is not, `/status` gives the reason under `Peer address`";
const ACCEPT_VALUE: &str = "accept";
const HOLD_VALUE: &str = "hold";
/// The words that may stand before the bridge in a hook's command: `exec`, and the `nohup` of a hook written before the bridge stayed a child of Claude Code.
const WORDS_THAT_RUN_THE_BRIDGE: [&str; 2] = ["exec", "nohup"];
const UNSET_BUILTIN: &str = "unset";
const SHELL_QUOTES: [char; 2] = ['"', '\''];
const SHELL_BACKGROUND: char = '&';
const SHELL_AND: &str = "&&";
const SHELL_SEQUENCE: char = ';';
const SHELL_COMMAND_ENDS: [char; 3] = ['&', ';', '|'];
const SHELL_OPERATORS: [char; 5] = ['&', ';', '|', '<', '>'];
const REFUSE_VALUE: &str = "refuse";
const PLUGIN_BRIDGE_COMMAND: &str = r#"sh "${CLAUDE_PLUGIN_ROOT}/estafette.sh" bridge "$PPID""#;
const PLUGINS_DIRECTORY: &str = "plugins";
const INSTALLED_PLUGINS_FILE: &str = "installed_plugins.json";
const PLUGIN_HOOKS_FILE: &str = "hooks/hooks.json";
const KNOWN_MARKETPLACES_FILE: &str = "known_marketplaces.json";
const MARKETPLACE_FILE: &str = ".claude-plugin/marketplace.json";
const DIRECTORY_SOURCE: &str = "directory";
const FILE_SOURCE: &str = "file";
const LEVELS_FROM_MARKETPLACE_FILE_TO_ROOT: usize = 2;
const MARKETPLACE_SEPARATOR: char = '@';
const MARKETPLACE_ROOT_SOURCE: &str = ".";
const PATH_SEPARATOR: char = '/';

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Check {
    HookInstalled,
    BridgeRunning,
    BridgeIsAChild,
    SocketPathExists,
    NoRefuseApplies,
    BinaryProcessFound,
    KeeperFound,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Verdict {
    Passed,
    PassedBy(String),
    /// The session's server has joined, as whom and in which network the text says.
    JoinedAs(String),
    Failed(String),
    Unverified(String),
}

#[derive(Debug)]
pub struct DoctorReport {
    hook_installed: Verdict,
    bridge_running: Verdict,
    bridge_is_a_child: Verdict,
    socket_path_exists: Verdict,
    no_refuse_applies: Verdict,
    binary_process_found: Verdict,
    /// None where the session can start without a keeper and none stands beside the program.
    keeper_found: Option<Verdict>,
    /// The network to look at for the session's server, none where it tells of none or was not reached.
    pub network: Option<String>,
    pub dropped_frames: Option<DroppedFrames>,
}

impl DoctorReport {
    /// Gives the verdict of one check that was made.
    #[cfg(test)]
    #[must_use]
    fn verdict(&self, wanted: Check) -> &Verdict {
        self.verdicts_in_report_order()
            .find_map(|(check, verdict)| (check == wanted).then_some(verdict))
            .expect("the check was made")
    }

    fn verdicts_in_report_order(&self) -> impl Iterator<Item = (Check, &Verdict)> {
        let Self {
            hook_installed,
            bridge_running,
            bridge_is_a_child,
            socket_path_exists,
            no_refuse_applies,
            binary_process_found,
            keeper_found,
            network: _,
            dropped_frames: _,
        } = self;
        [
            (Check::HookInstalled, hook_installed),
            (Check::BridgeRunning, bridge_running),
            (Check::BridgeIsAChild, bridge_is_a_child),
            (Check::SocketPathExists, socket_path_exists),
            (Check::NoRefuseApplies, no_refuse_applies),
            (Check::BinaryProcessFound, binary_process_found),
        ]
        .into_iter()
        .chain(
            keeper_found
                .iter()
                .map(|verdict| (Check::KeeperFound, verdict)),
        )
    }

    /// Tells whether every check passed.
    #[must_use]
    pub fn all_passed(&self) -> bool {
        self.verdicts_in_report_order().all(|(_, verdict)| {
            matches!(
                verdict,
                Verdict::Passed | Verdict::PassedBy(_) | Verdict::JoinedAs(_)
            )
        })
    }
}

impl fmt::Display for Check {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::HookInstalled => "hook installed",
            Self::BridgeRunning => "bridge process runs for this session",
            Self::BridgeIsAChild => "bridge is a child of Claude Code",
            Self::SocketPathExists => "socket path exists",
            Self::NoRefuseApplies => "settings let messages in",
            Self::BinaryProcessFound => "binary process found",
            Self::KeeperFound => "keeper of this version found",
        })
    }
}

impl fmt::Display for DoctorReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (check, verdict) in self.verdicts_in_report_order() {
            match verdict {
                Verdict::Passed => writeln!(formatter, "ok    {check}")?,
                Verdict::PassedBy(source) => writeln!(formatter, "ok    {check}: by {source}")?,
                Verdict::JoinedAs(as_whom) => {
                    writeln!(formatter, "ok    {check}: joined as {as_whom}")?;
                }
                Verdict::Failed(reason) => writeln!(formatter, "FAIL  {check}: {reason}")?,
                Verdict::Unverified(reason) => {
                    writeln!(formatter, "UNVERIFIED {check}: {reason}")?;
                }
            }
        }
        match self.dropped_frames {
            Some(dropped) => write!(formatter, "dropped frames: {dropped}"),
            None => write!(formatter, "dropped frames: unknown"),
        }
    }
}

pub struct SettingsFile {
    pub path: PathBuf,
    pub text: String,
}

pub enum MessagingSocket {
    Unset,
    Missing(PathBuf),
    Present(PathBuf),
}

pub struct DoctorInputs {
    pub own_pid: Pid,
    pub messaging_socket: MessagingSocket,
    pub bridge_has_session_access: bool,
    pub inside_claude_code: bool,
    pub settings_files: Vec<SettingsFile>,
    pub managed_settings: Vec<SettingsFile>,
    pub unreadable_settings: Vec<PathBuf>,
    pub claude_config_directory: Option<PathBuf>,
    pub project_directory: PathBuf,
    pub runtime_inputs: RuntimeDirectoryInputs,
    /// The words with which a bridge started now would refuse one of its directories.
    pub bridge_refusal: Option<String>,
    pub keeper: KeeperFound,
}

/// Names the file inside the temporary directory in which the bridge of this harness process keeps its count of dropped frames.
#[must_use]
pub fn dropped_frames_path(temporary_dir: &Path, harness_pid: Pid) -> PathBuf {
    temporary_dir.join(format!(
        "{BRIDGE_EXECUTABLE_NAME}-{harness_pid}{DROPPED_FRAMES_SUFFIX}"
    ))
}

/// Judges the wiring of the bridge to this session from what the environment, the settings files, the process table and the bridge's state file show.
#[must_use]
pub fn run_doctor(
    inputs: &DoctorInputs,
    processes: &impl ProcessTable,
    read_text_file: &impl Fn(&Path) -> io::Result<String>,
    read_state_file: &impl Fn(&Path) -> Option<String>,
    inspect_entry: &impl Fn(&Path) -> io::Result<EntryFacts>,
    look_whose: &impl Fn(&BinarySocket) -> Result<Whose, LookFailed>,
) -> DoctorReport {
    let listing = processes.list().map_err(|fault| fault.to_string());
    let harness_pid = listing
        .as_ref()
        .ok()
        .and_then(|entries| harness_of_bridge_for_session(inputs.own_pid, entries));
    let command_line = match &listing {
        Ok(entries) => settings_of_harness_command_line(harness_pid, entries, read_text_file),
        Err(cause) => CommandLineSettings {
            files: Vec::new(),
            unverified: vec![cause.clone()],
        },
    };
    let servers = match &listing {
        Ok(entries) => judge_binary_process_found(
            harness_pid,
            entries,
            &inputs.runtime_inputs,
            inspect_entry,
            look_whose,
        ),
        Err(cause) => JudgedServers::failed(cause.clone()),
    };
    DoctorReport {
        hook_installed: judge_hook_installed(inputs, harness_pid, &command_line, read_text_file),
        bridge_running: match &listing {
            Ok(_) => judge_bridge_running(
                harness_pid,
                inputs.inside_claude_code && !inputs.bridge_has_session_access,
                inputs.bridge_refusal.as_deref(),
            ),
            Err(cause) => Verdict::Failed(cause.clone()),
        },
        bridge_is_a_child: match &listing {
            Ok(entries) => judge_bridge_is_a_child(harness_pid, entries),
            Err(cause) => Verdict::Failed(cause.clone()),
        },
        socket_path_exists: judge_socket_path_exists(
            &inputs.messaging_socket,
            inputs.inside_claude_code,
        ),
        no_refuse_applies: judge_no_refuse_applies(
            inputs
                .settings_files
                .iter()
                .chain(&inputs.managed_settings)
                .chain(&command_line.files),
            command_line
                .unverified
                .iter()
                .cloned()
                .chain(unreadable_settings_notes(&inputs.unreadable_settings)),
        ),
        binary_process_found: servers.verdict,
        keeper_found: judge_keeper_found(&inputs.keeper),
        network: servers.network,
        dropped_frames: harness_pid
            .and_then(|pid| {
                read_state_file(&dropped_frames_path(
                    &inputs.runtime_inputs.temporary_dir,
                    pid,
                ))
            })
            .and_then(|text| DroppedFrames::from_state_file_text(&text)),
    }
}

/// Says of each settings file that could not be read that it could not.
fn unreadable_settings_notes(paths: &[PathBuf]) -> impl Iterator<Item = String> {
    paths
        .iter()
        .map(|path| format!("{} {UNREADABLE_FILE_NOTE}", path.display()))
}

/// Says that a settings file is not one Claude Code can read settings from.
fn invalid_settings_note(file: &SettingsFile) -> String {
    format!("{} is not valid settings JSON", file.path.display())
}

/// Judges whether the session messaging socket exists, sending a doctor that runs outside Claude Code into the session.
fn judge_socket_path_exists(socket: &MessagingSocket, inside_claude_code: bool) -> Verdict {
    match socket {
        MessagingSocket::Present(_) => Verdict::Passed,
        MessagingSocket::Missing(path) => Verdict::Failed(format!(
            "{MESSAGING_SOCKET_VARIABLE} names {}, which does not exist",
            path.display()
        )),
        MessagingSocket::Unset if inside_claude_code => Verdict::Failed(format!(
            "{MESSAGING_SOCKET_VARIABLE} is not set: this session has no messaging socket"
        )),
        MessagingSocket::Unset => Verdict::Failed(format!(
            "{MESSAGING_SOCKET_VARIABLE} is not set; run the doctor inside the session"
        )),
    }
}

/// Judges that no settings source sets refuse, reporting any source it could not verify.
fn judge_no_refuse_applies<'a>(
    settings_files: impl Iterator<Item = &'a SettingsFile>,
    unreadable_sources: impl Iterator<Item = String>,
) -> Verdict {
    let mut unverified: Vec<String> = unreadable_sources.collect();
    for file in settings_files {
        match parse_settings(file) {
            Some(document) => {
                if let Some(effect) = delivery_stopping_effect(document.cross_session_inbound) {
                    return Verdict::Failed(format!(
                        "{} sets {CROSS_SESSION_INBOUND_KEY} to {effect}; remove that setting",
                        file.path.display()
                    ));
                }
            }
            None => unverified.push(invalid_settings_note(file)),
        }
    }
    if unverified.is_empty() {
        Verdict::Passed
    } else {
        Verdict::Unverified(unverified.join("; "))
    }
}

/// Names what a `crossSessionInbound` value does to the bridge's frames, giving nothing for an unset or accept value.
fn delivery_stopping_effect(value: Option<serde_json::Value>) -> Option<String> {
    let value = value?;
    match value.as_str() {
        Some(ACCEPT_VALUE) => None,
        Some(REFUSE_VALUE) => Some(format!("{REFUSE_VALUE}, which drops the messages")),
        Some(HOLD_VALUE) => Some(format!(
            "{HOLD_VALUE}, which shows a notice for each message and delivers none"
        )),
        _ => Some(format!(
            "{value}, which is none of {ACCEPT_VALUE}, {HOLD_VALUE} or {REFUSE_VALUE} and stops the messages"
        )),
    }
}

struct CommandLineSettings {
    files: Vec<SettingsFile>,
    unverified: Vec<String>,
}

/// Collects the settings the harness process was started with and the sources it cannot verify.
fn settings_of_harness_command_line(
    harness_pid: Option<Pid>,
    entries: &[ProcessEntry],
    read_text_file: &impl Fn(&Path) -> io::Result<String>,
) -> CommandLineSettings {
    let mut settings = CommandLineSettings {
        files: Vec::new(),
        unverified: Vec::new(),
    };
    let Some(harness_pid) = harness_pid else {
        settings
            .unverified
            .push("Claude Code's command line is unknown without a running bridge".to_owned());
        return settings;
    };
    let Some(harness) = entries.iter().find(|entry| entry.pid == harness_pid) else {
        settings
            .unverified
            .push(format!("process {harness_pid} is not in the process table"));
        return settings;
    };
    for words in settings_flag_words(&harness.arguments) {
        match settings_from_flag_words(&words, read_text_file) {
            Ok(file) => settings.files.push(file),
            Err(unverified) => settings.unverified.push(unverified),
        }
    }
    settings
}

/// The words after a settings flag, cut at the next dash word and uncut, each led by the text after an `=`.
struct FlagWords<'a> {
    up_to_the_next_dash_word: Vec<&'a str>,
    every_following_word: Vec<&'a str>,
}

/// Reads the settings a flag names as inline JSON or as the first run of its words that names a readable file.
fn settings_from_flag_words(
    flag_words: &FlagWords,
    read_text_file: &impl Fn(&Path) -> io::Result<String>,
) -> Result<SettingsFile, String> {
    let first_word = flag_words
        .up_to_the_next_dash_word
        .first()
        .copied()
        .unwrap_or_default();
    let starts_inline_json = flag_words
        .every_following_word
        .first()
        .is_some_and(|word| word.trim_start().starts_with(JSON_OBJECT_OPENER));
    if starts_inline_json {
        return Ok(SettingsFile {
            path: PathBuf::from(COMMAND_LINE_SETTINGS_NAME),
            text: shortest_valid_json_run(&flag_words.every_following_word)
                .unwrap_or_else(|| flag_words.up_to_the_next_dash_word.join(" ")),
        });
    }
    word_runs_from_the_first(&flag_words.up_to_the_next_dash_word)
        .find_map(|run| {
            read_text_file(Path::new(&run))
                .ok()
                .map(|text| SettingsFile {
                    path: PathBuf::from(run),
                    text,
                })
        })
        .ok_or_else(|| format!("{first_word} (the {SETTINGS_FLAG} file cannot be read)"))
}

/// Joins the leading words of a list by single spaces, from the first word alone to all of them.
fn word_runs_from_the_first<'a>(words: &'a [&str]) -> impl Iterator<Item = String> + 'a {
    (1..=words.len())
        .filter_map(|length| words.get(..length))
        .map(|run| run.join(" "))
}

/// Finds the shortest run of leading words that joins into a valid JSON text.
fn shortest_valid_json_run(words: &[&str]) -> Option<String> {
    word_runs_from_the_first(words)
        .find(|run| serde_json::from_str::<serde_json::Value>(run).is_ok())
}

/// Lists, for each settings flag, the words that may make up its value, led by the text after an `=`.
fn settings_flag_words(arguments: &[String]) -> Vec<FlagWords<'_>> {
    let inline_prefix = format!("{SETTINGS_FLAG}=");
    arguments
        .iter()
        .enumerate()
        .filter_map(|(position, argument)| {
            let inline_head = argument.strip_prefix(&inline_prefix);
            if inline_head.is_none() && argument != SETTINGS_FLAG {
                return None;
            }
            let following = arguments.get(position.saturating_add(1)..)?;
            let following_words = following.iter().map(String::as_str);
            Some(FlagWords {
                up_to_the_next_dash_word: inline_head
                    .into_iter()
                    .chain(
                        following_words
                            .clone()
                            .take_while(|word| !word.starts_with(OPTION_FLAG_PREFIX)),
                    )
                    .collect(),
                every_following_word: inline_head.into_iter().chain(following_words).collect(),
            })
        })
        .collect()
}

/// The verdict on the session's servers, and the network to look at for the one it rests on.
struct JudgedServers {
    verdict: Verdict,
    network: Option<String>,
}

impl JudgedServers {
    /// The verdict where no server was reached, for the reason.
    const fn failed(reason: String) -> Self {
        Self {
            verdict: Verdict::Failed(reason),
            network: None,
        }
    }
}

/// Judges whether the binary runs in MCP mode under the harness process, in a runtime directory that is private and the user's, has joined and has its messages taken up.
fn judge_binary_process_found(
    harness_pid: Option<Pid>,
    entries: &[ProcessEntry],
    runtime_inputs: &RuntimeDirectoryInputs,
    inspect_entry: &impl Fn(&Path) -> io::Result<EntryFacts>,
    look_whose: &impl Fn(&BinarySocket) -> Result<Whose, LookFailed>,
) -> JudgedServers {
    let Some(harness_pid) = harness_pid else {
        return JudgedServers::failed(
            "the session is unknown without a running bridge, so no binary process can be looked for".to_owned(),
        );
    };
    let sockets = binary_sockets_under(harness_pid, runtime_inputs, entries);
    if sockets.is_empty() {
        return JudgedServers::failed(format!(
            "estafette does not run in this session: open a new session; if that has no estafette tools, {RECONNECT_ADVICE}"
        ));
    }
    check_runtime_directory(
        runtime_inputs.user_id,
        &runtime_directory(runtime_inputs),
        inspect_entry,
    )
    .map_or_else(
        |problem| JudgedServers::failed(problem.to_string()),
        |()| judge_servers(&sockets, look_whose),
    )
}

/// Judges whether the keeper that the session's server asks stands beside the program and is of this version, unless none stands there and the session can start without one.
fn judge_keeper_found(keeper: &KeeperFound) -> Option<Verdict> {
    let fault = match keeper {
        KeeperFound::NoneNeededToStart => return None,
        KeeperFound::Here { version, .. } if version == OWN_VERSION => {
            return Some(Verdict::Passed);
        }
        KeeperFound::Here { path, version } => {
            format!(
                "{} is of version {version}, and this program of {OWN_VERSION}",
                path.display()
            )
        }
        KeeperFound::Mute(path) => format!("{} does not tell its version", path.display()),
        KeeperFound::NoneAt(path) => format!(
            "no {KEEPER_EXECUTABLE_NAME} can be run at {}, beside estafette",
            path.display()
        ),
        KeeperFound::NoProgramToStandBeside => {
            "no estafette can be run in ~/.local/bin or in a directory of `PATH`".to_owned()
        }
    };
    Some(Verdict::Failed(format!(
        "{fault}; the line that installs it is `{INSTALLER_LINE}`; run it and open a new session, and if that has no estafette tools, {RECONNECT_ADVICE}"
    )))
}

/// Judges by what each found server says of itself, passing with the first that has joined and has its messages taken up.
fn judge_servers(
    sockets: &[BinarySocket],
    look_whose: &impl Fn(&BinarySocket) -> Result<Whose, LookFailed>,
) -> JudgedServers {
    let mut faults = Vec::new();
    let mut network = None;
    for socket in sockets {
        match look_whose(socket) {
            Ok(whose) => {
                let named = whose.network_to_look_at().map(str::to_owned);
                match as_whom_a_member_is_reached(whose) {
                    Ok(as_whom) => {
                        return JudgedServers {
                            verdict: Verdict::JoinedAs(as_whom),
                            network: named,
                        };
                    }
                    Err(fault) => faults.push(fault),
                }
                network = network.or(named);
            }
            Err(failure) => faults.push(format!("{}: {failure}", socket.path().display())),
        }
    }
    JudgedServers {
        verdict: Verdict::Failed(faults.join("; ")),
        network,
    }
}

/// Says as whom a server is in its network, by the network's name too where it knows one, where its messages are taken up, or else what is amiss with it.
fn as_whom_a_member_is_reached(whose: Whose) -> Result<String, String> {
    let in_its_network = whose
        .network
        .map_or_else(String::new, |network| format!(" in the network {network}"));
    match whose.membership {
        Membership::Joined { name } if whose.attached => Ok(format!("{name}{in_its_network}")),
        Membership::Joined { name } => Err(format!(
            "estafette has joined as {name}{in_its_network}, and nothing takes up its messages, so none appears in this session by itself; if every check above passes, open a new session"
        )),
        Membership::Joining { joining } => Err(format!(
            "estafette has not joined yet: it still asks for the name {joining}; run this again in a minute"
        )),
        Membership::NotJoined { not_joined } => {
            Err(format!("estafette has not joined: {not_joined}"))
        }
    }
}

/// Judges whether a bridge runs for an ancestor of the doctor, saying where none does that the session has no messaging socket one can use, or else with what words a new one would refuse to start.
fn judge_bridge_running(
    harness_pid: Option<Pid>,
    session_lacks_a_usable_socket: bool,
    bridge_refusal: Option<&str>,
) -> Verdict {
    if harness_pid.is_some() {
        return Verdict::Passed;
    }
    let cause = if session_lacks_a_usable_socket {
        UPDATE_CLAUDE_CODE_ADVICE
    } else {
        bridge_refusal.unwrap_or(OPEN_A_NEW_SESSION_ADVICE)
    };
    Verdict::Failed(format!("{NO_BRIDGE_RUNS}: {cause}"))
}

/// Judges whether every bridge of the harness process stands beneath it, without which a session on Linux that skips permission prompts holds what the bridge sends.
fn judge_bridge_is_a_child(harness_pid: Option<Pid>, entries: &[ProcessEntry]) -> Verdict {
    let Some(harness_pid) = harness_pid else {
        return Verdict::Failed(NO_BRIDGE_RUNS.to_owned());
    };
    let every_bridge_is_a_child = entries
        .iter()
        .filter(|entry| served_harness_pid(entry) == Some(harness_pid))
        .all(|bridge| ancestor_pids(bridge.pid, entries).contains(&harness_pid));
    if every_bridge_is_a_child {
        Verdict::Passed
    } else {
        Verdict::Failed(START_THE_BRIDGE_AS_A_CHILD_ADVICE.to_owned())
    }
}

/// Finds the nearest ancestor of this process that a running bridge serves.
fn harness_of_bridge_for_session(own_pid: Pid, entries: &[ProcessEntry]) -> Option<Pid> {
    let served: BTreeSet<Pid> = entries.iter().filter_map(served_harness_pid).collect();
    ancestor_pids(own_pid, entries)
        .into_iter()
        .find(|ancestor| served.contains(ancestor))
}

/// Names the pid of every bridge process of the harness process other than this one.
#[must_use]
pub fn other_bridges_of(harness_pid: Pid, own_pid: Pid, entries: &[ProcessEntry]) -> BTreeSet<Pid> {
    entries
        .iter()
        .filter(|entry| entry.pid != own_pid && served_harness_pid(entry) == Some(harness_pid))
        .map(|entry| entry.pid)
        .collect()
}

/// Reads the harness pid a bridge process serves from its arguments.
fn served_harness_pid(entry: &ProcessEntry) -> Option<Pid> {
    if is_bridge_process(entry) {
        entry.arguments.get(1)?.parse().ok()
    } else {
        None
    }
}

/// Tells whether a process runs the bridge executable with the run subcommand.
fn is_bridge_process(entry: &ProcessEntry) -> bool {
    entry.executable_path().is_some_and(is_bridge_executable)
        && entry.arguments.first().map(String::as_str) == Some(RUN_SUBCOMMAND)
}

/// Tells whether a path names the bridge executable.
fn is_bridge_executable(path: &str) -> bool {
    Path::new(path).file_name() == Some(OsStr::new(BRIDGE_EXECUTABLE_NAME))
}

#[derive(Default, Deserialize)]
struct SettingsDocument {
    #[serde(default)]
    hooks: HooksSection,
    #[serde(rename = "crossSessionInbound")]
    cross_session_inbound: Option<serde_json::Value>,
    #[serde(rename = "enabledPlugins", default)]
    enabled_plugins: serde_json::Value,
}

#[derive(Default, Deserialize)]
struct HooksSection {
    #[serde(rename = "SessionStart", default)]
    session_start: Vec<HookGroup>,
}

#[derive(Deserialize)]
struct HookGroup {
    #[serde(default)]
    hooks: Vec<HookEntry>,
}

#[derive(Deserialize)]
struct HookEntry {
    command: Option<String>,
    #[serde(rename = "async", default)]
    runs_beside_the_session: bool,
}

/// Parses a settings file, giving nothing when it is not valid settings JSON.
fn parse_settings(file: &SettingsFile) -> Option<SettingsDocument> {
    serde_json::from_str(&file.text).ok()
}

/// Gives the words after the run subcommand of a hook command that runs the bridge executable, after any removal of the member key and any word that runs what follows it.
fn words_of_a_bridge_run(command: &str) -> Option<impl Iterator<Item = &str>> {
    let command = command.trim_start();
    let removal_of_the_member_key = format!("{UNSET_BUILTIN} {KEY_VARIABLE};");
    let mut words = command
        .strip_prefix(&removal_of_the_member_key)
        .unwrap_or(command)
        .split_whitespace()
        .skip_while(|word| WORDS_THAT_RUN_THE_BRIDGE.contains(word));
    (words.next().is_some_and(is_bridge_executable) && words.next() == Some(RUN_SUBCOMMAND))
        .then_some(words)
}

/// Tells whether a hook command starts a bridge.
fn command_starts_bridge(command: &str) -> bool {
    words_of_a_bridge_run(command).is_some()
}

/// Tells whether a hook command starts a bridge that writes no trace, reading its words to the end of that shell command.
fn command_starts_bridge_without_a_trace(command: &str) -> bool {
    words_of_a_bridge_run(command).is_some_and(|mut words| {
        words
            .find_map(|word| {
                let argument = word
                    .split(SHELL_OPERATORS)
                    .next()
                    .map(|argument| argument.trim_matches(SHELL_QUOTES));
                if argument == Some(NO_DEBUG_FLAG) {
                    Some(true)
                } else {
                    word.ends_with(SHELL_COMMAND_ENDS).then_some(false)
                }
            })
            .unwrap_or_default()
    })
}

/// Tells whether a hook command that starts a bridge sends it to the background of its shell.
fn command_sends_the_bridge_to_the_background(command: &str) -> bool {
    words_of_a_bridge_run(command)
        .and_then(|mut words| {
            words.find(|word| {
                word.ends_with(SHELL_SEQUENCE)
                    || (word.ends_with(SHELL_BACKGROUND) && !word.ends_with(SHELL_AND))
            })
        })
        .is_some_and(|last_word| last_word.ends_with(SHELL_BACKGROUND))
}

/// Tells what every bridge that this session's hooks start has in common: no trace once one hook in the settings asks for none, which no plugin's hook does.
#[must_use]
pub fn tracing_common_to_hooked_bridges<'a>(
    mut settings_files: impl Iterator<Item = &'a SettingsFile>,
) -> Tracing {
    if settings_files.any(|file| {
        parse_settings(file).is_some_and(|document| {
            session_start_commands(&document)
                .any(|(command, _)| command_starts_bridge_without_a_trace(command))
        })
    }) {
        Tracing::NoDebug
    } else {
        Tracing::Debug
    }
}

/// Lists the `SessionStart` hooks of a document that run a command, each with that command.
fn session_start_commands(document: &SettingsDocument) -> impl Iterator<Item = (&str, &HookEntry)> {
    document
        .hooks
        .session_start
        .iter()
        .flat_map(|group| &group.hooks)
        .filter_map(|hook| Some((hook.command.as_deref()?, hook)))
}

/// Judges the hooks of the settings that start the bridge, failing where Claude Code waits for one and giving nothing where there is none.
fn judge_settings_hooks<'a>(settings: impl Iterator<Item = &'a SettingsFile>) -> Option<Verdict> {
    let documents: Vec<SettingsDocument> = settings.filter_map(parse_settings).collect();
    let bridge_hooks: Vec<(&str, &HookEntry)> = documents
        .iter()
        .flat_map(session_start_commands)
        .filter(|(command, _)| command_starts_bridge(command))
        .collect();
    if bridge_hooks.is_empty() {
        return None;
    }
    let none_is_waited_for = bridge_hooks.iter().all(|(command, hook)| {
        hook.runs_beside_the_session || command_sends_the_bridge_to_the_background(command)
    });
    Some(if none_is_waited_for {
        Verdict::Passed
    } else {
        Verdict::Failed(RUN_THE_HOOK_BESIDE_THE_SESSION_ADVICE.to_owned())
    })
}

/// Judges whether a settings hook or an enabled plugin starts the bridge at session start.
fn judge_hook_installed(
    inputs: &DoctorInputs,
    harness_pid: Option<Pid>,
    command_line: &CommandLineSettings,
    read_text_file: &impl Fn(&Path) -> io::Result<String>,
) -> Verdict {
    if let Some(verdict) =
        judge_settings_hooks(inputs.settings_files.iter().chain(&inputs.managed_settings))
    {
        return verdict;
    }
    let in_rising_precedence = || {
        inputs
            .settings_files
            .iter()
            .chain(&command_line.files)
            .chain(&inputs.managed_settings)
    };
    let enabled = enabled_plugins(in_rising_precedence().filter_map(parse_settings));
    let search = inputs.claude_config_directory.as_deref().map_or_else(
        || Err(Vec::new()),
        |directory| {
            plugin_starting_the_bridge(
                &enabled,
                directory,
                &inputs.project_directory,
                read_text_file,
            )
        },
    );
    let unverified_records = match search {
        Ok(found) => return Verdict::PassedBy(found.to_string()),
        Err(unverified) => unverified,
    };
    let unverified: Vec<String> = unreadable_settings_notes(&inputs.unreadable_settings)
        .chain(
            harness_pid
                .into_iter()
                .flat_map(|_| command_line.unverified.iter().cloned()),
        )
        .chain(
            in_rising_precedence()
                .filter(|file| parse_settings(file).is_none())
                .map(invalid_settings_note),
        )
        .chain(unverified_records)
        .collect();
    if unverified.is_empty() {
        Verdict::Failed(format!(
            "no SessionStart hook in the user, project or local settings, and no enabled plugin, starts {BRIDGE_EXECUTABLE_NAME}"
        ))
    } else {
        Verdict::Unverified(unverified.join("; "))
    }
}

#[derive(Deserialize)]
struct InstalledPlugins {
    plugins: BTreeMap<String, Vec<Installation>>,
}

#[derive(Deserialize)]
struct Installation {
    #[serde(rename = "installPath")]
    install_path: PathBuf,
    #[serde(rename = "projectPath")]
    project_path: Option<PathBuf>,
}

#[derive(Deserialize)]
struct KnownMarketplace {
    source: MarketplaceSource,
    #[serde(rename = "installLocation")]
    install_location: PathBuf,
}

#[derive(Deserialize)]
struct MarketplaceSource {
    source: String,
}

#[derive(Deserialize)]
struct MarketplaceListing {
    #[serde(default)]
    metadata: MarketplaceMetadata,
    plugins: Vec<ListedPlugin>,
}

#[derive(Default, Deserialize)]
struct MarketplaceMetadata {
    #[serde(rename = "pluginRoot", default)]
    plugin_root: PathBuf,
}

#[derive(Deserialize)]
struct ListedPlugin {
    name: String,
    source: serde_json::Value,
}

/// Names the directory of a relative source within its marketplace, a bare name standing under the plugin root.
fn source_directory(source: &str, plugin_root: &Path) -> PathBuf {
    if source == MARKETPLACE_ROOT_SOURCE || source.contains(PATH_SEPARATOR) {
        PathBuf::from(source)
    } else {
        plugin_root.join(source)
    }
}

struct LocalMarketplace {
    root: PathBuf,
    listing_file: PathBuf,
}

/// Locates the root and the listing of a marketplace added from a local path, giving nothing for any other.
fn local_marketplace(known: &KnownMarketplace) -> Option<LocalMarketplace> {
    let location = &known.install_location;
    match known.source.source.as_str() {
        DIRECTORY_SOURCE => Some(LocalMarketplace {
            root: location.clone(),
            listing_file: location.join(MARKETPLACE_FILE),
        }),
        FILE_SOURCE => Some(LocalMarketplace {
            root: location
                .ancestors()
                .nth(LEVELS_FROM_MARKETPLACE_FILE_TO_ROOT)?
                .to_path_buf(),
            listing_file: location.clone(),
        }),
        _ => None,
    }
}

/// Names the directory Claude Code reads a plugin from: in place for a relative path of a local marketplace, which needs no installation, or else its installed copy.
fn plugin_root(
    plugin: &str,
    records: &Path,
    installed_copy: impl FnOnce() -> Result<Option<PathBuf>, String>,
    read_text_file: &impl Fn(&Path) -> io::Result<String>,
) -> Result<Option<PathBuf>, String> {
    let Some((name, marketplace_name)) = plugin.split_once(MARKETPLACE_SEPARATOR) else {
        return installed_copy();
    };
    let known: Option<BTreeMap<String, KnownMarketplace>> =
        read_record(&records.join(KNOWN_MARKETPLACES_FILE), read_text_file)?;
    let Some(marketplace) = known
        .as_ref()
        .and_then(|known| known.get(marketplace_name))
        .and_then(local_marketplace)
    else {
        return installed_copy();
    };
    let listing: Option<MarketplaceListing> =
        read_record(&marketplace.listing_file, read_text_file)?;
    let Some((metadata, listed)) = listing.and_then(|listing| {
        let listed = listing
            .plugins
            .into_iter()
            .find(|listed| listed.name == name)?;
        Some((listing.metadata, listed))
    }) else {
        return Ok(None);
    };
    listed
        .source
        .as_str()
        .map_or_else(installed_copy, |source| {
            Ok(Some(
                marketplace
                    .root
                    .join(source_directory(source, &metadata.plugin_root))
                    .components()
                    .collect(),
            ))
        })
}

/// Picks the installation made for this project, or else the one made for every project.
fn installation_reaching<'a>(
    installations: &'a [Installation],
    project_directory: &Path,
) -> Option<&'a Installation> {
    let made_for = |wanted: Option<&Path>| {
        installations
            .iter()
            .find(|installation| installation.project_path.as_deref() == wanted)
    };
    made_for(Some(project_directory)).or_else(|| made_for(None))
}

struct PluginHook {
    plugin: String,
    hooks_file: PathBuf,
}

impl fmt::Display for PluginHook {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "plugin {}, {}",
            self.plugin,
            self.hooks_file.display()
        )
    }
}

/// Names the plugins that settings documents, in rising order of precedence, leave enabled.
fn enabled_plugins(documents: impl Iterator<Item = SettingsDocument>) -> BTreeSet<String> {
    documents
        .filter_map(|document| match document.enabled_plugins {
            serde_json::Value::Object(plugins) => Some(plugins),
            _ => None,
        })
        .flatten()
        .collect::<BTreeMap<_, _>>()
        .into_iter()
        .filter(|(_, enabled)| *enabled == serde_json::Value::Bool(true))
        .map(|(plugin, _)| plugin)
        .collect()
}

/// Finds an enabled plugin whose hooks file starts the bridge, or else the records that kept it from ruling one out.
fn plugin_starting_the_bridge(
    enabled: &BTreeSet<String>,
    claude_config_directory: &Path,
    project_directory: &Path,
    read_text_file: &impl Fn(&Path) -> io::Result<String>,
) -> Result<PluginHook, Vec<String>> {
    if enabled.is_empty() {
        return Err(Vec::new());
    }
    let records = claude_config_directory.join(PLUGINS_DIRECTORY);
    let installed: Result<Option<InstalledPlugins>, String> =
        read_record(&records.join(INSTALLED_PLUGINS_FILE), read_text_file);
    let mut unverified = BTreeSet::new();
    for plugin in enabled {
        let installed_copy = || {
            installed
                .as_ref()
                .map(|installed| {
                    let installations = installed.as_ref()?.plugins.get(plugin)?;
                    installation_reaching(installations, project_directory)
                        .map(|installation| installation.install_path.clone())
                })
                .map_err(Clone::clone)
        };
        match hooks_file_starting_the_bridge(plugin, &records, installed_copy, read_text_file) {
            Ok(Some(hooks_file)) => {
                return Ok(PluginHook {
                    plugin: plugin.clone(),
                    hooks_file,
                });
            }
            Ok(None) => {}
            Err(note) => {
                unverified.insert(note);
            }
        }
    }
    Err(unverified.into_iter().collect())
}

/// Reads a JSON record of Claude Code, giving nothing when there is none and saying why when it cannot be understood.
fn read_record<Record: DeserializeOwned>(
    path: &Path,
    read_text_file: &impl Fn(&Path) -> io::Result<String>,
) -> Result<Option<Record>, String> {
    match read_text_file(path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|_unexpected| format!("{} {UNEXPECTED_JSON_NOTE}", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(format!("{} {UNREADABLE_FILE_NOTE}", path.display())),
    }
}

/// Names the hooks file of a plugin when it starts the bridge at session start.
fn hooks_file_starting_the_bridge(
    plugin: &str,
    records: &Path,
    installed_copy: impl FnOnce() -> Result<Option<PathBuf>, String>,
    read_text_file: &impl Fn(&Path) -> io::Result<String>,
) -> Result<Option<PathBuf>, String> {
    let Some(root) = plugin_root(plugin, records, installed_copy, read_text_file)? else {
        return Ok(None);
    };
    let hooks_file = root.join(PLUGIN_HOOKS_FILE);
    let document: Option<SettingsDocument> = read_record(&hooks_file, read_text_file)?;
    Ok(document
        .filter(|document| {
            session_start_commands(document).any(|(command, _)| command == PLUGIN_BRIDGE_COMMAND)
        })
        .map(|_| hooks_file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discover::{ProcessEntry, ProcessTableError};
    use crate::inbox_client::InboxClientError;
    use crate::peer_process::ForeignListener;
    use crate::seeded::next_below;
    use estafette_private_entry::EntryKind;

    const TEST_TEMPORARY_DIR: &str = "/var/tmp";
    const DROPPED_FRAMES_FILE_OF_HARNESS_100: &str =
        "/var/tmp/estafette-bridge-claude-100.dropped-frames";

    fn read_only_the_state_file_of_harness_100(path: &Path) -> Option<String> {
        (path == Path::new(DROPPED_FRAMES_FILE_OF_HARNESS_100)).then(|| "3 1 2\n".to_owned())
    }

    fn no_such_entry(_: &Path) -> io::Result<EntryFacts> {
        Err(io::ErrorKind::NotFound.into())
    }

    fn no_such_text(_: &Path) -> io::Result<String> {
        Err(io::ErrorKind::NotFound.into())
    }

    /// What the server of a joined session whose messages are shown says.
    fn whose_of_anna() -> Whose {
        Whose {
            membership: Membership::Joined {
                name: "anna".to_owned(),
            },
            network: None,
            attached: true,
        }
    }

    fn doctor_report(inputs: &DoctorInputs, processes: &FixedProcessTable) -> DoctorReport {
        run_doctor(
            inputs,
            processes,
            &no_such_text,
            &read_only_the_state_file_of_harness_100,
            &no_such_entry,
            &|_| Ok(whose_of_anna()),
        )
    }

    struct FixedProcessTable(Vec<ProcessEntry>);

    impl ProcessTable for FixedProcessTable {
        fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
            Ok(self.0.clone())
        }
    }

    fn inputs_without_any_wiring() -> DoctorInputs {
        DoctorInputs {
            own_pid: Pid(500),
            messaging_socket: MessagingSocket::Unset,
            bridge_has_session_access: false,
            inside_claude_code: false,
            settings_files: Vec::new(),
            managed_settings: Vec::new(),
            unreadable_settings: Vec::new(),
            claude_config_directory: None,
            project_directory: PathBuf::from("/work"),
            runtime_inputs: RuntimeDirectoryInputs {
                xdg_runtime_dir: Some(PathBuf::from("/run/user/1000")),
                temporary_dir: PathBuf::from(TEST_TEMPORARY_DIR),
                user_id: 1000,
            },
            bridge_refusal: None,
            keeper: KeeperFound::NoneNeededToStart,
        }
    }

    #[test]
    fn spec_3_12_doctor_without_a_session_start_hook_fails_the_hook_check() {
        let report = doctor_report(&inputs_without_any_wiring(), &FixedProcessTable(Vec::new()));
        assert!(matches!(
            report.verdict(Check::HookInstalled),
            Verdict::Failed(_)
        ));
        assert!(!report.all_passed());
    }

    const SHIPPED_HOOK_SNIPPET: &str = include_str!("../hooks/session-start.json");
    const BRIDGE_ON_ANOTHER_EVENT: &str = r#"{"hooks":{"PreToolUse":[{"hooks":[{"type":"command","command":"estafette-bridge-claude run 1"}]}],"SessionStart":[{"hooks":[{"type":"command","command":"echo started"}]}]}}"#;

    fn inputs_with_settings(text: &str) -> DoctorInputs {
        DoctorInputs {
            settings_files: vec![SettingsFile {
                path: PathBuf::from("/home/ana/.claude/settings.json"),
                text: text.to_owned(),
            }],
            ..inputs_without_any_wiring()
        }
    }

    fn hook_verdict_for(text: &str) -> Verdict {
        let report = doctor_report(&inputs_with_settings(text), &FixedProcessTable(Vec::new()));
        report.verdict(Check::HookInstalled).clone()
    }

    #[test]
    fn spec_3_12_doctor_accepts_the_shipped_hook_snippet_and_only_a_session_start_hook() {
        assert_eq!(hook_verdict_for(SHIPPED_HOOK_SNIPPET), Verdict::Passed);
        assert!(matches!(
            hook_verdict_for(BRIDGE_ON_ANOTHER_EVENT),
            Verdict::Failed(_)
        ));
    }

    fn session_start_hook_beside_the_session_running(command: &str) -> String {
        format!(
            r#"{{"hooks":{{"SessionStart":[{{"hooks":[{{"type":"command","command":"{command}","async":true}}]}}]}}}}"#
        )
    }

    #[test]
    fn spec_3_12_doctor_passes_a_session_start_hook_only_when_it_runs_the_bridge_with_the_run_subcommand()
     {
        for command in [
            "estafette-bridge-claude run 1",
            "/opt/bin/estafette-bridge-claude run 1",
            "nohup /opt/bin/estafette-bridge-claude run 1 &",
            "unset ESTAFETTE_KEY; estafette-bridge-claude run 1",
            "unset ESTAFETTE_KEY; nohup /opt/bin/estafette-bridge-claude run 1 &",
            "exec estafette-bridge-claude run 1",
            "unset ESTAFETTE_KEY; exec /opt/bin/estafette-bridge-claude run 1",
        ] {
            assert_eq!(
                hook_verdict_for(&session_start_hook_beside_the_session_running(command)),
                Verdict::Passed,
                "{command}"
            );
        }
        for command in [
            "echo estafette-bridge-claude run 1",
            "estafette-bridge-claude doctor",
            "estafette-bridge-claude",
            "my-estafette-bridge-claude run 1",
            "unset HOME; estafette-bridge-claude run 1",
            "unset ESTAFETTE_KEY; echo estafette-bridge-claude run 1",
            "exec echo estafette-bridge-claude run 1",
        ] {
            assert!(
                matches!(
                    hook_verdict_for(&session_start_hook_beside_the_session_running(command)),
                    Verdict::Failed(_)
                ),
                "{command}"
            );
        }
    }

    #[test]
    fn the_doctor_fails_a_hook_whose_bridge_the_session_waits_for_and_says_what_to_add() {
        let waited_for = Verdict::Failed("Claude Code waits for the hook that starts the bridge, so the first turn after each start stands still until Claude Code ends the hook, and the bridge with it; add `\"async\": true` to the hook, and open a new session".to_owned());
        for (hook, verdict) in [
            (
                r#"{"type":"command","command":"unset ESTAFETTE_KEY; exec estafette-bridge-claude run 1 >/dev/null 2>&1 </dev/null","async":true}"#,
                Verdict::Passed,
            ),
            (
                r#"{"type":"command","command":"nohup estafette-bridge-claude run 1 >/dev/null 2>&1 </dev/null &"}"#,
                Verdict::Passed,
            ),
            (
                r#"{"type":"command","command":"estafette-bridge-claude run 1&"}"#,
                Verdict::Passed,
            ),
            (
                r#"{"type":"command","command":"unset ESTAFETTE_KEY; exec estafette-bridge-claude run 1 >/dev/null 2>&1 </dev/null"}"#,
                waited_for.clone(),
            ),
            (
                r#"{"type":"command","command":"exec estafette-bridge-claude run 1","async":false}"#,
                waited_for.clone(),
            ),
            (
                r#"{"type":"command","command":"estafette-bridge-claude run 1 && echo ended"}"#,
                waited_for.clone(),
            ),
            (
                r#"{"type":"command","command":"estafette-bridge-claude run 1; echo ended &"}"#,
                waited_for.clone(),
            ),
            (
                r#"{"type":"command","command":"exec estafette-bridge-claude run 1"},{"type":"command","command":"exec estafette-bridge-claude run 1","async":true}"#,
                waited_for,
            ),
        ] {
            assert_eq!(
                hook_verdict_for(&format!(
                    r#"{{"hooks":{{"SessionStart":[{{"hooks":[{hook}]}}]}}}}"#
                )),
                verdict,
                "{hook}"
            );
        }
    }

    fn session_with_doctor_beneath_harness_100() -> Vec<ProcessEntry> {
        vec![
            ProcessEntry::from_plain_values(1, 0, "/sbin/init", &[]),
            ProcessEntry::from_plain_values(100, 1, "/usr/bin/claude", &[]),
            ProcessEntry::from_plain_values(400, 100, "/bin/zsh", &["-c"]),
            ProcessEntry::from_plain_values(
                500,
                400,
                "/opt/bin/estafette-bridge-claude",
                &["doctor"],
            ),
        ]
    }

    fn bridge_verdict_among(extra: Vec<ProcessEntry>) -> Verdict {
        let mut entries = session_with_doctor_beneath_harness_100();
        entries.extend(extra);
        doctor_report(&inputs_without_any_wiring(), &FixedProcessTable(entries))
            .verdict(Check::BridgeRunning)
            .clone()
    }

    #[test]
    fn spec_3_12_doctor_passes_the_bridge_check_only_for_a_bridge_of_an_ancestor_session() {
        let bridge_of_this_session = ProcessEntry::from_plain_values(
            700,
            1,
            "/opt/bin/estafette-bridge-claude",
            &["run", "100"],
        );
        let bridge_of_another_session = ProcessEntry::from_plain_values(
            701,
            1,
            "/opt/bin/estafette-bridge-claude",
            &["run", "999"],
        );
        assert_eq!(
            bridge_verdict_among(vec![
                bridge_of_another_session.clone(),
                bridge_of_this_session
            ]),
            Verdict::Passed
        );
        assert!(matches!(
            bridge_verdict_among(vec![bridge_of_another_session]),
            Verdict::Failed(_)
        ));
    }

    fn bridge_of(harness_pid: &str, pid: u32, parent_pid: u32) -> ProcessEntry {
        ProcessEntry::from_plain_values(
            pid,
            parent_pid,
            "/opt/bin/estafette-bridge-claude",
            &["run", harness_pid],
        )
    }

    fn child_verdict_among(entries: Vec<ProcessEntry>) -> Verdict {
        doctor_report(&inputs_without_any_wiring(), &FixedProcessTable(entries))
            .verdict(Check::BridgeIsAChild)
            .clone()
    }

    #[test]
    fn the_doctor_passes_a_bridge_at_any_depth_beneath_its_claude_code_and_fails_the_session_that_has_another()
     {
        let shell_of_a_hook =
            ProcessEntry::from_plain_values(600, 100, "/bin/sh", &["-c", "estafette.sh"]);
        for (beside_the_doctor, is_a_child) in [
            (vec![bridge_of("100", 700, 100)], true),
            (vec![shell_of_a_hook, bridge_of("100", 700, 600)], true),
            (vec![bridge_of("100", 700, 1)], false),
            (
                vec![bridge_of("100", 700, 100), bridge_of("100", 701, 1)],
                false,
            ),
            (
                vec![bridge_of("100", 700, 100), bridge_of("999", 701, 1)],
                true,
            ),
        ] {
            let mut entries = session_with_doctor_beneath_harness_100();
            entries.extend(beside_the_doctor);

            assert_eq!(
                child_verdict_among(entries.clone()) == Verdict::Passed,
                is_a_child,
                "{entries:?}"
            );
        }
    }

    #[test]
    fn the_doctor_judges_no_child_where_no_bridge_runs() {
        assert_eq!(
            child_verdict_among(session_with_doctor_beneath_harness_100()),
            Verdict::Failed("no bridge runs for this session".to_owned())
        );
    }

    #[test]
    fn the_doctor_of_a_session_within_a_session_judges_the_bridge_of_its_own() {
        let mut entries = vec![
            ProcessEntry::from_plain_values(50, 1, "/usr/bin/claude", &[]),
            bridge_of("50", 60, 1),
        ];
        entries.extend(session_with_doctor_beneath_harness_100());
        entries.retain(|entry| entry.pid != Pid(100));
        entries.push(ProcessEntry::from_plain_values(
            100,
            50,
            "/usr/bin/claude",
            &[],
        ));
        entries.push(bridge_of("100", 700, 100));

        assert_eq!(child_verdict_among(entries), Verdict::Passed);
    }

    const REFUSING_SETTINGS: &str = r#"{"crossSessionInbound":"refuse"}"#;
    const ACCEPTING_SETTINGS: &str = r#"{"crossSessionInbound":"accept"}"#;

    fn settings_file(path: &str, text: &str) -> SettingsFile {
        SettingsFile {
            path: PathBuf::from(path),
            text: text.to_owned(),
        }
    }

    fn healthy_session() -> (DoctorInputs, FixedProcessTable) {
        let mut entries = session_with_doctor_beneath_harness_100();
        entries.push(ProcessEntry::from_plain_values(
            700,
            100,
            "/opt/bin/estafette-bridge-claude",
            &["run", "100"],
        ));
        entries.push(ProcessEntry::from_plain_values(
            800,
            100,
            "/usr/bin/estafette",
            &["mcp"],
        ));
        let inputs = DoctorInputs {
            messaging_socket: MessagingSocket::Present(PathBuf::from("/tmp/cc-socks-1000/s.sock")),
            bridge_has_session_access: true,
            inside_claude_code: true,
            settings_files: vec![
                settings_file("/home/ana/.claude/settings.json", SHIPPED_HOOK_SNIPPET),
                settings_file("/work/.claude/settings.json", ACCEPTING_SETTINGS),
            ],
            ..inputs_without_any_wiring()
        };
        (inputs, FixedProcessTable(entries))
    }

    fn report_of_healthy_session_after(
        change: impl FnOnce(&mut DoctorInputs, &mut FixedProcessTable),
    ) -> DoctorReport {
        let (mut inputs, mut processes) = healthy_session();
        change(&mut inputs, &mut processes);
        doctor_report(&inputs, &processes)
    }

    struct UnreadableProcessTable;

    impl ProcessTable for UnreadableProcessTable {
        fn list(&self) -> Result<Vec<ProcessEntry>, ProcessTableError> {
            Err(ProcessTableError::MalformedListingLine)
        }
    }

    #[test]
    fn spec_3_12_doctor_fails_each_check_of_an_unreadable_process_table_with_its_cause() {
        let (inputs, _) = healthy_session();

        let report = run_doctor(
            &inputs,
            &UnreadableProcessTable,
            &no_such_text,
            &read_only_the_state_file_of_harness_100,
            &no_such_entry,
            &|_| Ok(whose_of_anna()),
        );

        let cause = "ps printed a line it cannot read".to_owned();
        assert_eq!(
            report.verdict(Check::BridgeRunning),
            &Verdict::Failed(cause.clone())
        );
        assert_eq!(
            report.verdict(Check::BridgeIsAChild),
            &Verdict::Failed(cause.clone())
        );
        assert_eq!(
            report.verdict(Check::BinaryProcessFound),
            &Verdict::Failed(cause.clone())
        );
        assert_eq!(
            report.verdict(Check::NoRefuseApplies),
            &Verdict::Unverified(cause)
        );
        assert_eq!(report.verdict(Check::HookInstalled), &Verdict::Passed);
        assert_eq!(report.verdict(Check::SocketPathExists), &Verdict::Passed);
    }

    #[test]
    fn spec_3_12_doctor_passes_every_check_of_a_wired_session_and_reports_dropped_frames() {
        let report = report_of_healthy_session_after(|_, _| {});
        assert!(report.all_passed(), "{report}");
        assert_eq!(
            report.dropped_frames,
            Some(DroppedFrames {
                rate_limit: 3,
                sender_name_refused: 1,
                notice_not_written: 2
            })
        );
    }

    fn binary_process_verdict_when_the_runtime_directory_is(
        kind: EntryKind,
        permission_bits: u32,
    ) -> (Verdict, PathBuf) {
        let (inputs, processes) = healthy_session();
        let sockets = binary_sockets_under(Pid(100), &inputs.runtime_inputs, &processes.0);
        let runtime_directory = sockets[0].path().parent().unwrap().to_path_buf();
        let facts_of_the_runtime_directory = |path: &Path| {
            if path == runtime_directory {
                Ok(EntryFacts {
                    kind,
                    owner_user_id: inputs.runtime_inputs.user_id,
                    permission_bits,
                })
            } else {
                no_such_entry(path)
            }
        };
        let report = run_doctor(
            &inputs,
            &processes,
            &no_such_text,
            &read_only_the_state_file_of_harness_100,
            &facts_of_the_runtime_directory,
            &|_| Ok(whose_of_anna()),
        );
        (
            report.verdict(Check::BinaryProcessFound).clone(),
            runtime_directory,
        )
    }

    #[test]
    fn spec_3_3_doctor_fails_the_binary_process_check_for_a_runtime_directory_granting_access_to_group_and_other_runtime_directory_is_private_or_refused()
     {
        let (verdict, directory) =
            binary_process_verdict_when_the_runtime_directory_is(EntryKind::Directory, 0o755);
        assert_eq!(
            verdict,
            Verdict::Failed(format!(
                "{directory} already exists and is mode 0755, which grants access to group or other; it must be a directory of yours with no access for group or other: run `chmod 700 '{directory}'`",
                directory = directory.display()
            ))
        );
    }

    #[test]
    fn spec_3_3_doctor_fails_the_binary_process_check_for_a_runtime_directory_granting_access_to_group_alone_or_other_alone_runtime_directory_is_private_or_refused()
     {
        for (permission_bits, rendered_mode) in [(0o750, "0750"), (0o705, "0705")] {
            let (verdict, directory) = binary_process_verdict_when_the_runtime_directory_is(
                EntryKind::Directory,
                permission_bits,
            );
            assert_eq!(
                verdict,
                Verdict::Failed(format!(
                    "{directory} already exists and is mode {rendered_mode}, which grants access to group or other; it must be a directory of yours with no access for group or other: run `chmod 700 '{directory}'`",
                    directory = directory.display()
                ))
            );
        }
    }

    #[test]
    fn spec_3_3_doctor_fails_the_binary_process_check_for_a_symbolic_link_in_place_of_the_runtime_directory_runtime_directory_is_private_or_refused()
     {
        let (verdict, directory) =
            binary_process_verdict_when_the_runtime_directory_is(EntryKind::SymbolicLink, 0o777);
        assert_eq!(
            verdict,
            Verdict::Failed(format!(
                "{} already exists and is a symbolic link; it must be a directory of yours with no access for group or other",
                directory.display()
            ))
        );
    }

    #[test]
    fn spec_3_3_doctor_passes_the_binary_process_check_for_a_private_runtime_directory_of_the_user_runtime_directory_is_private_or_refused()
     {
        let (verdict, _) =
            binary_process_verdict_when_the_runtime_directory_is(EntryKind::Directory, 0o700);
        assert_eq!(verdict, Verdict::JoinedAs("anna".to_owned()));
    }

    #[test]
    fn spec_3_3_doctor_fails_the_binary_process_check_for_a_runtime_directory_it_cannot_inspect_runtime_directory_is_private_or_refused()
     {
        let (inputs, processes) = healthy_session();
        let sockets = binary_sockets_under(Pid(100), &inputs.runtime_inputs, &processes.0);
        let runtime_directory = sockets[0].path().parent().unwrap().to_path_buf();

        let report = run_doctor(
            &inputs,
            &processes,
            &no_such_text,
            &read_only_the_state_file_of_harness_100,
            &|_: &Path| Err(io::ErrorKind::PermissionDenied.into()),
            &|_| Ok(whose_of_anna()),
        );

        assert_eq!(
            report.verdict(Check::BinaryProcessFound),
            &Verdict::Failed(format!(
                "cannot inspect {}: permission denied",
                runtime_directory.display()
            ))
        );
    }

    fn binary_process_verdict_when_inboxes_answer(
        look_whose: &impl Fn(&BinarySocket) -> Result<Whose, LookFailed>,
    ) -> Verdict {
        report_when_inboxes_answer(look_whose)
            .verdict(Check::BinaryProcessFound)
            .clone()
    }

    fn report_when_inboxes_answer(
        look_whose: &impl Fn(&BinarySocket) -> Result<Whose, LookFailed>,
    ) -> DoctorReport {
        let (inputs, mut processes) = healthy_session();
        processes.0.push(ProcessEntry::from_plain_values(
            801,
            100,
            "/usr/bin/estafette",
            &["mcp", "--help"],
        ));
        run_doctor(
            &inputs,
            &processes,
            &no_such_text,
            &read_only_the_state_file_of_harness_100,
            &no_such_entry,
            look_whose,
        )
    }

    fn another_process_listens(_: &BinarySocket) -> Result<Whose, LookFailed> {
        Err(LookFailed::Client(InboxClientError::ForeignListener(
            ForeignListener::OutOfSight,
        )))
    }

    fn nobody_listens(_: &BinarySocket) -> Result<Whose, LookFailed> {
        Err(LookFailed::Client(InboxClientError::ConnectFailed(
            io::ErrorKind::ConnectionRefused.into(),
        )))
    }

    #[test]
    fn spec_3_12_doctor_calls_no_socket_this_sessions_that_another_process_listens_on() {
        const TOLD: &str = "a process out of sight, such as one of another container, listens on the inbox socket, not the process it is named for";

        assert_eq!(
            binary_process_verdict_when_inboxes_answer(&another_process_listens),
            Verdict::Failed(format!(
                "/run/user/1000/estafette-1000/800.sock: {TOLD}; /run/user/1000/estafette-1000/801.sock: {TOLD}"
            ))
        );
        assert_eq!(
            binary_process_verdict_when_inboxes_answer(&|socket| {
                if socket.pid() == Pid(801) {
                    another_process_listens(socket)
                } else {
                    nobody_listens(socket)
                }
            }),
            Verdict::Failed(format!(
                "/run/user/1000/estafette-1000/800.sock: cannot connect to the inbox socket: connection refused; /run/user/1000/estafette-1000/801.sock: {TOLD}"
            ))
        );
    }

    #[test]
    fn spec_3_12_doctor_passes_the_binary_process_check_with_a_joined_server_beside_a_foreign_socket_or_a_mute_one()
     {
        for own in [Pid(800), Pid(801)] {
            for beside in [another_process_listens, nobody_listens] {
                assert_eq!(
                    binary_process_verdict_when_inboxes_answer(&|socket| {
                        if socket.pid() == own {
                            Ok(whose_of_anna())
                        } else {
                            beside(socket)
                        }
                    }),
                    Verdict::JoinedAs("anna".to_owned()),
                    "{own}"
                );
            }
        }
    }

    /// Points 15 and 4b of the page on what the server says: the check fails where the server has not joined or where nobody takes up its messages, each with what to do, and the keeper's doctor is led to that server's network all the same.
    #[test]
    fn the_server_says_as_whom_15_the_doctor_fails_a_server_that_has_not_joined_or_whose_messages_nobody_takes_up()
     {
        for (membership, attached, told) in [
            (
                Membership::NotJoined {
                    not_joined: "Join first, with the name you were given.".to_owned(),
                },
                true,
                "estafette has not joined: Join first, with the name you were given.",
            ),
            (
                Membership::Joining {
                    joining: "ben".to_owned(),
                },
                true,
                "estafette has not joined yet: it still asks for the name ben; run this again in a minute",
            ),
            (
                Membership::Joined {
                    name: "ben".to_owned(),
                },
                false,
                "estafette has joined as ben in the network team, and nothing takes up its messages, so none appears in this session by itself; if every check above passes, open a new session",
            ),
        ] {
            let said = Whose {
                membership,
                network: Some("team".to_owned()),
                attached,
            };

            let report = report_when_inboxes_answer(&|socket| {
                if socket.pid() == Pid(800) {
                    Ok(said.clone())
                } else {
                    Err(LookFailed::ClosedWithoutAWord)
                }
            });

            assert_eq!(
                report.verdict(Check::BinaryProcessFound),
                &Verdict::Failed(format!(
                    "{told}; /run/user/1000/estafette-1000/801.sock: the inbox socket closed without saying whose the server is"
                ))
            );
            assert_eq!(report.network.as_deref(), Some("team"), "{told}");
        }
    }

    #[test]
    fn spec_3_12_doctor_fails_the_socket_check_for_a_missing_socket() {
        let report = report_of_healthy_session_after(|inputs, _| {
            inputs.messaging_socket = MessagingSocket::Missing(PathBuf::from("/tmp/gone.sock"));
        });
        assert_eq!(
            report.verdict(Check::SocketPathExists),
            &Verdict::Failed(
                "CLAUDE_CODE_MESSAGING_SOCKET names /tmp/gone.sock, which does not exist"
                    .to_owned()
            )
        );
    }

    #[test]
    fn spec_3_12_doctor_fails_the_socket_check_for_an_unset_socket() {
        let report = report_of_healthy_session_after(|inputs, _| {
            inputs.messaging_socket = MessagingSocket::Unset;
        });
        assert_eq!(
            report.verdict(Check::SocketPathExists),
            &Verdict::Failed(
                "CLAUDE_CODE_MESSAGING_SOCKET is not set: this session has no messaging socket"
                    .to_owned()
            )
        );
    }

    #[test]
    fn one_plugin_a_harness_16_every_text_names_the_claude_code_versions_that_give_a_messaging_socket()
     {
        for version in ["2.1.228 or newer", "2.1.248 or newer"] {
            for (place, text) in [
                ("the doctor", UPDATE_CLAUDE_CODE_ADVICE),
                ("the plugin", include_str!("../plugin/estafette.sh")),
                ("the bridge's page", include_str!("../README.md")),
                ("the front page", include_str!("../../../README.md")),
            ] {
                assert!(text.contains(version), "{place} does not name {version}");
            }
        }
    }

    #[test]
    fn spec_3_12_doctor_judges_the_hook_check_apart_from_the_socket_check() {
        let report = report_of_healthy_session_after(|inputs, _| {
            inputs.messaging_socket = MessagingSocket::Unset;
        });
        assert_eq!(report.verdict(Check::HookInstalled), &Verdict::Passed);
    }

    #[test]
    fn spec_3_12_doctor_fails_the_refuse_check_naming_the_file_that_refuses() {
        let report = report_of_healthy_session_after(|inputs, _| {
            inputs.settings_files.push(settings_file(
                "/work/.claude/settings.local.json",
                REFUSING_SETTINGS,
            ));
        });
        assert_eq!(
            report.verdict(Check::NoRefuseApplies),
            &Verdict::Failed(
                "/work/.claude/settings.local.json sets crossSessionInbound to refuse, which drops the messages; remove that setting"
                    .to_owned()
            )
        );
    }

    #[test]
    fn spec_3_12_doctor_fails_the_refuse_check_for_a_hold_and_for_an_invalid_value_in_a_settings_file()
     {
        for (value, effect) in [
            (
                "\"hold\"",
                "hold, which shows a notice for each message and delivers none",
            ),
            (
                "\"allow\"",
                "\"allow\", which is none of accept, hold or refuse and stops the messages",
            ),
            (
                "7",
                "7, which is none of accept, hold or refuse and stops the messages",
            ),
        ] {
            let report = report_of_healthy_session_after(|inputs, _| {
                inputs.settings_files.push(settings_file(
                    "/work/.claude/settings.local.json",
                    &format!("{{\"crossSessionInbound\":{value}}}"),
                ));
            });
            assert_eq!(
                report.verdict(Check::NoRefuseApplies),
                &Verdict::Failed(format!(
                    "/work/.claude/settings.local.json sets crossSessionInbound to {effect}; remove that setting"
                )),
                "{value}"
            );
        }
    }

    #[test]
    fn spec_3_12_doctor_fails_the_refuse_check_for_a_hold_passed_inline_on_the_harness_command_line()
     {
        let (inputs, mut processes) = healthy_session();
        processes.0.retain(|entry| entry.pid != Pid(100));
        processes.0.push(harness_with_arguments(&[
            "--settings",
            "{\"crossSessionInbound\":\"hold\"}",
        ]));
        assert_eq!(
            doctor_report(&inputs, &processes).verdict(Check::NoRefuseApplies),
            &Verdict::Failed(
                "--settings on Claude Code's command line sets crossSessionInbound to hold, which shows a notice for each message and delivers none; remove that setting"
                    .to_owned()
            )
        );
    }

    #[test]
    fn spec_3_12_doctor_tells_a_session_without_a_bridge_to_open_a_new_one() {
        let report = report_of_healthy_session_after(|_, processes| {
            processes.0.retain(|entry| !super::is_bridge_process(entry));
        });
        assert_eq!(
            report.verdict(Check::BridgeRunning),
            &Verdict::Failed(
                "no bridge runs for this session: a bridge starts only with a session, so open a new one"
                    .to_owned()
            )
        );
    }

    #[test]
    fn spec_3_12_doctor_fails_the_binary_check_when_no_mcp_binary_runs_under_the_session() {
        let report = report_of_healthy_session_after(|_, processes| {
            processes.0.retain(|entry| entry.pid != Pid(800));
            processes.0.push(ProcessEntry::from_plain_values(
                801,
                1,
                "/usr/bin/estafette",
                &["mcp"],
            ));
            processes.0.push(ProcessEntry::from_plain_values(
                802,
                100,
                "/usr/bin/estafette",
                &["send"],
            ));
        });
        assert_eq!(
            report.verdict(Check::BinaryProcessFound),
            &Verdict::Failed(
                "estafette does not run in this session: open a new session; if that has no estafette tools, type `/mcp reconnect plugin:estafette:estafette`, since Claude Code leaves a server alone for 15 minutes after it failed"
                    .to_owned()
            )
        );
        assert_eq!(report.verdict(Check::BridgeRunning), &Verdict::Passed);
    }

    #[test]
    fn spec_3_12_doctor_renders_each_check_and_the_dropped_frame_count() {
        let report = report_of_healthy_session_after(|inputs, _| {
            inputs.messaging_socket = MessagingSocket::Unset;
        });
        assert_eq!(
            report.to_string(),
            "ok    hook installed\n\
             ok    bridge process runs for this session\n\
             ok    bridge is a child of Claude Code\n\
             FAIL  socket path exists: CLAUDE_CODE_MESSAGING_SOCKET is not set: this session has no messaging socket\n\
             ok    settings let messages in\n\
             ok    binary process found: joined as anna\n\
             dropped frames: 6 (rate limit 3, sender name refused 1, notice not written 2)"
        );
    }

    #[test]
    fn spec_3_12_doctor_reports_unknown_dropped_frames_when_the_file_is_unreadable_or_not_the_three_counts()
     {
        let (inputs, processes) = healthy_session();
        let count_after_reading = |text: Option<&str>| {
            run_doctor(
                &inputs,
                &processes,
                &no_such_text,
                &|_: &Path| text.map(str::to_owned),
                &no_such_entry,
                &|_| Ok(whose_of_anna()),
            )
            .dropped_frames
        };
        assert_eq!(count_after_reading(None), None);
        assert_eq!(count_after_reading(Some("many")), None);
        assert_eq!(count_after_reading(Some("12")), None);
        assert_eq!(count_after_reading(Some("1 2")), None);
        assert_eq!(count_after_reading(Some("1 2 3 4")), None);
        assert_eq!(count_after_reading(Some("1 2 x")), None);
        assert_eq!(
            count_after_reading(Some(" 4 5 6\n")),
            Some(DroppedFrames {
                rate_limit: 4,
                sender_name_refused: 5,
                notice_not_written: 6
            })
        );
    }

    fn harness_with_arguments(arguments: &[&str]) -> ProcessEntry {
        ProcessEntry::from_plain_values(100, 1, "/usr/bin/claude", arguments)
    }

    fn refuse_verdict_with_harness_arguments(
        arguments: &[&str],
        read_text_file: &impl Fn(&Path) -> Option<String>,
    ) -> Verdict {
        let (inputs, mut processes) = healthy_session();
        processes.0.retain(|entry| entry.pid != Pid(100));
        processes.0.push(harness_with_arguments(arguments));
        run_doctor(
            &inputs,
            &processes,
            &|path: &Path| read_text_file(path).ok_or_else(|| io::ErrorKind::NotFound.into()),
            &|_: &Path| None,
            &no_such_entry,
            &|_| Ok(whose_of_anna()),
        )
        .verdict(Check::NoRefuseApplies)
        .clone()
    }

    fn read_the_plugin_records_of_ana(path: &Path) -> io::Result<String> {
        match path.to_str() {
            Some("/home/ana/.claude/plugins/installed_plugins.json") => {
                Ok(r#"{"plugins":{"estafette@estafette":[{"installPath":"/plugin"}]}}"#.to_owned())
            }
            Some("/plugin/hooks/hooks.json") => {
                Ok(include_str!("../plugin/hooks/hooks.json").to_owned())
            }
            _ => Err(io::ErrorKind::NotFound.into()),
        }
    }

    fn hook_verdict_of_a_session_started_with(arguments: &[&str]) -> Verdict {
        hook_verdict_of_a_managed_session_started_with(Vec::new(), arguments)
    }

    fn hook_verdict_of_a_managed_session_started_with(
        managed_settings: Vec<SettingsFile>,
        arguments: &[&str],
    ) -> Verdict {
        let inputs = DoctorInputs {
            managed_settings,
            claude_config_directory: Some(PathBuf::from("/home/ana/.claude")),
            ..inputs_without_any_wiring()
        };
        let mut entries = session_with_doctor_beneath_harness_100();
        entries.retain(|entry| entry.pid != Pid(100));
        entries.push(harness_with_arguments(arguments));
        entries.push(ProcessEntry::from_plain_values(
            700,
            1,
            "/opt/bin/estafette-bridge-claude",
            &["run", "100"],
        ));
        run_doctor(
            &inputs,
            &FixedProcessTable(entries),
            &read_the_plugin_records_of_ana,
            &|_: &Path| None,
            &no_such_entry,
            &|_| Ok(whose_of_anna()),
        )
        .verdict(Check::HookInstalled)
        .clone()
    }

    #[test]
    fn claude_code_plugin_7_a_plugin_enabled_on_the_harness_command_line_passes_the_hook_check() {
        assert_eq!(
            hook_verdict_of_a_session_started_with(&[
                "--settings",
                r#"{"enabledPlugins":{"estafette@estafette":true}}"#,
            ]),
            Verdict::PassedBy("plugin estafette@estafette, /plugin/hooks/hooks.json".to_owned())
        );
    }

    #[test]
    fn claude_code_plugin_7_a_settings_file_on_the_harness_command_line_that_cannot_be_read_leaves_the_hook_check_unverified()
     {
        assert_eq!(
            hook_verdict_of_a_session_started_with(&["--settings", "/no/such/file"]),
            Verdict::Unverified("/no/such/file (the --settings file cannot be read)".to_owned())
        );
    }

    #[test]
    fn claude_code_plugin_7_a_plugin_the_managed_settings_disable_over_the_command_line_fails_the_hook_check()
     {
        let managed = settings_file(
            "/etc/claude-code/managed-settings.json",
            r#"{"enabledPlugins":{"estafette@estafette":false}}"#,
        );
        assert!(matches!(
            hook_verdict_of_a_managed_session_started_with(
                vec![managed],
                &[
                    "--settings",
                    r#"{"enabledPlugins":{"estafette@estafette":true}}"#,
                ]
            ),
            Verdict::Failed(_)
        ));
    }

    fn read_nothing(_: &Path) -> Option<String> {
        None
    }

    #[test]
    fn spec_3_12_doctor_fails_the_refuse_check_for_a_refuse_passed_inline_on_the_harness_command_line()
     {
        let refusing = Verdict::Failed(
            "--settings on Claude Code's command line sets crossSessionInbound to refuse, which drops the messages; remove that setting"
                .to_owned(),
        );
        for arguments in [
            vec!["--settings", REFUSING_SETTINGS],
            vec![
                "--model",
                "opus",
                "--settings",
                "{\"crossSessionInbound\":",
                "\"refuse\"}",
                "--verbose",
            ],
            vec!["--settings={\"crossSessionInbound\":\"refuse\"}"],
            vec![
                "--settings",
                r#"{"crossSessionInbound":"accept"}"#,
                "--settings",
                REFUSING_SETTINGS,
            ],
        ] {
            assert_eq!(
                refuse_verdict_with_harness_arguments(&arguments, &read_nothing),
                refusing,
                "{arguments:?}"
            );
        }
    }

    #[test]
    fn spec_3_12_doctor_reads_the_settings_file_alone_when_words_follow_it_on_the_command_line() {
        let read_refusing_file =
            |path: &Path| (path == Path::new("./s.json")).then(|| REFUSING_SETTINGS.to_owned());
        assert_eq!(
            refuse_verdict_with_harness_arguments(
                &["--settings", "./s.json", "fix", "the", "tests"],
                &read_refusing_file
            ),
            Verdict::Failed(
                "./s.json sets crossSessionInbound to refuse, which drops the messages; remove that setting"
                    .to_owned()
            )
        );
        assert_eq!(
            refuse_verdict_with_harness_arguments(
                &["--settings", "./missing.json", "fix"],
                &read_nothing
            ),
            Verdict::Unverified("./missing.json (the --settings file cannot be read)".to_owned())
        );
    }

    #[test]
    fn spec_3_12_doctor_reads_inline_settings_json_that_holds_a_dash_word() {
        let refusing = Verdict::Failed(
            "--settings on Claude Code's command line sets crossSessionInbound to refuse, which drops the messages; remove that setting"
                .to_owned(),
        );
        assert_eq!(
            refuse_verdict_with_harness_arguments(
                &[
                    "--settings",
                    "{\"crossSessionInbound\":\"refuse\",\"retries\":",
                    "-1}",
                    "fix"
                ],
                &read_nothing
            ),
            refusing
        );
    }

    #[test]
    fn spec_3_12_doctor_reads_no_file_when_a_dash_word_follows_the_settings_flag_directly() {
        let read_the_dash_word_as_a_refusing_file =
            |path: &Path| (path == Path::new("--verbose")).then(|| REFUSING_SETTINGS.to_owned());
        assert_eq!(
            refuse_verdict_with_harness_arguments(
                &["--settings", "--verbose"],
                &read_the_dash_word_as_a_refusing_file
            ),
            Verdict::Unverified(" (the --settings file cannot be read)".to_owned())
        );
    }

    #[test]
    fn spec_3_12_inline_settings_that_are_never_valid_json_are_kept_as_the_words_up_to_the_next_dash_word_for_any_words()
     {
        for seed in 0..GENERATED_CASES {
            let mut state = seed;
            let unparsable_words: Vec<String> = (0..=next_below(&mut state, 4))
                .map(|index| format!("w{}x{index}", next_below(&mut state, 1000)))
                .collect();
            let mut arguments = vec![
                SETTINGS_FLAG.to_owned(),
                "{\"crossSessionInbound\":".to_owned(),
            ];
            arguments.extend(unparsable_words.iter().cloned());
            arguments.extend(["--verbose".to_owned(), "trailing".to_owned()]);
            let flag_words = settings_flag_words(&arguments);
            let file = settings_from_flag_words(&flag_words[0], &no_such_text)
                .expect("inline JSON is kept as a source whatever it holds");
            assert_eq!(
                file.text,
                format!("{{\"crossSessionInbound\": {}", unparsable_words.join(" ")),
                "seed {seed}"
            );
        }
    }

    #[test]
    fn spec_3_12_doctor_reads_a_settings_file_named_on_the_harness_command_line() {
        let read_refusing_file = |path: &Path| {
            (path == Path::new("/work/session.json")).then(|| REFUSING_SETTINGS.to_owned())
        };
        assert_eq!(
            refuse_verdict_with_harness_arguments(
                &["--settings", "/work/session.json"],
                &read_refusing_file
            ),
            Verdict::Failed(
                "/work/session.json sets crossSessionInbound to refuse, which drops the messages; remove that setting"
                    .to_owned()
            )
        );
    }

    #[test]
    fn spec_3_12_doctor_cannot_verify_an_unreadable_settings_file_named_on_the_harness_command_line()
     {
        assert_eq!(
            refuse_verdict_with_harness_arguments(
                &["--settings", "/work/session.json"],
                &read_nothing
            ),
            Verdict::Unverified(
                "/work/session.json (the --settings file cannot be read)".to_owned()
            )
        );
    }

    #[test]
    fn spec_3_12_doctor_cannot_verify_inline_settings_that_are_not_valid_json() {
        assert_eq!(
            refuse_verdict_with_harness_arguments(
                &["--settings", "{\"crossSession"],
                &read_nothing
            ),
            Verdict::Unverified(
                "--settings on Claude Code's command line is not valid settings JSON".to_owned()
            )
        );
    }

    #[test]
    fn spec_3_12_doctor_never_passes_the_refuse_check_over_a_source_it_could_not_read() {
        let (mut inputs, processes) = healthy_session();
        inputs.unreadable_settings = vec![PathBuf::from("/etc/claude-code/managed-settings.json")];
        let report = doctor_report(&inputs, &processes);
        assert_eq!(
            report.verdict(Check::NoRefuseApplies),
            &Verdict::Unverified(
                "/etc/claude-code/managed-settings.json (the file cannot be read)".to_owned()
            )
        );
        assert!(!report.all_passed());
        inputs.settings_files.push(settings_file(
            "/etc/claude-code/managed-settings.d/10.json",
            REFUSING_SETTINGS,
        ));
        assert!(matches!(
            doctor_report(&inputs, &processes).verdict(Check::NoRefuseApplies),
            Verdict::Failed(_)
        ));
    }

    #[test]
    fn spec_3_12_doctor_cannot_verify_the_command_line_of_an_unknown_session() {
        let report = doctor_report(&inputs_without_any_wiring(), &FixedProcessTable(Vec::new()));
        assert_eq!(
            report.verdict(Check::NoRefuseApplies),
            &Verdict::Unverified(
                "Claude Code's command line is unknown without a running bridge".to_owned()
            )
        );
        assert!(report.to_string().contains(
            "UNVERIFIED settings let messages in: Claude Code's command line is unknown"
        ));
    }

    const GENERATED_CASES: u64 = 200;

    #[test]
    fn spec_3_12_settings_flag_tries_each_run_of_words_up_to_the_next_dash_word_as_a_path_for_any_command_line()
     {
        for seed in 0..GENERATED_CASES {
            let mut state = seed;
            let words: Vec<String> = (0..=next_below(&mut state, 4))
                .map(|index| format!("w{}x{index}", next_below(&mut state, 1000)))
                .collect();
            let settings_path = words.join(" ");
            let mut arguments = vec!["--model", "opus", SETTINGS_FLAG];
            arguments.extend(words.iter().map(String::as_str));
            arguments.extend(["--verbose", "trailing"]);
            let paths_asked = std::sync::Mutex::new(Vec::new());
            let verdict = refuse_verdict_with_harness_arguments(&arguments, &|path: &Path| {
                paths_asked
                    .lock()
                    .expect("no panic holds the lock")
                    .push(path.to_owned());
                (path == Path::new(&settings_path)).then(|| REFUSING_SETTINGS.to_owned())
            });
            assert!(matches!(verdict, Verdict::Failed(_)), "seed {seed}");
            let prefixes_up_to_the_path: Vec<PathBuf> = (1..=words.len())
                .map(|length| {
                    PathBuf::from(
                        words
                            .iter()
                            .take(length)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(" "),
                    )
                })
                .collect();
            assert_eq!(
                *paths_asked.lock().expect("no panic holds the lock"),
                prefixes_up_to_the_path,
                "seed {seed}"
            );
        }
    }

    #[test]
    fn spec_3_12_ancestor_walk_ends_on_any_process_table_even_a_cyclic_one() {
        const PROCESS_COUNT: usize = 8;
        for seed in 0..GENERATED_CASES {
            let mut state = seed;
            let entries: Vec<ProcessEntry> = (0..PROCESS_COUNT)
                .map(|pid| {
                    ProcessEntry::from_plain_values(
                        u32::try_from(pid).expect("small pid"),
                        u32::try_from(next_below(&mut state, PROCESS_COUNT.saturating_add(1)))
                            .expect("small pid"),
                        "/bin/x",
                        &[],
                    )
                })
                .collect();
            let ancestors = BTreeSet::from_iter(ancestor_pids(Pid(0), &entries));
            let parents: BTreeSet<Pid> = entries.iter().map(|entry| entry.parent_pid).collect();
            assert!(ancestors.is_subset(&parents), "seed {seed}");
            let first_parent = entries.first().map(|entry| entry.parent_pid);
            assert!(
                first_parent.is_some_and(|parent| ancestors.contains(&parent)),
                "seed {seed}"
            );
        }
    }
}
