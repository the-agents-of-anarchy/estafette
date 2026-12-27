use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};

#[path = "../../../core/tests/common/bounded_command.rs"]
mod bounded_command;
#[path = "../../../core/tests/common/fresh_directory.rs"]
mod fresh_directory;
#[path = "../../../core/tests/common/remove_scratch.rs"]
mod remove_scratch;
#[path = "../../../core/src/scratch_removal.rs"]
mod scratch_removal;
#[path = "../../../core/tests/common/this_process_directory.rs"]
mod this_process_directory;

const PLUGIN_ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/plugin");
const SHIPPED_PLUGIN: &str = include_str!("../plugin/.claude-plugin/plugin.json");
const SHIPPED_PLUGIN_HOOKS: &str = include_str!("../plugin/hooks/hooks.json");
const MESSAGING_SOCKET: &str = "CLAUDE_CODE_MESSAGING_SOCKET";
const SYSTEM_PATH: &str = "/usr/bin:/bin";
const EXECUTABLE_BY_ALL: u32 = 0o755;
const KEEP_THE_HOOKS_OUTPUT_OPEN_TO_THE_BRIDGE: &str = "exec 3>&1";
const BRIDGE_STAND_IN: &str = "#!/bin/sh\necho \"bridge started: $*\" >&3\n";
const ESTAFETTE_STAND_IN: &str = "#!/bin/sh\necho \"estafette started: $*\"\n";
const NO_MESSAGE_APPEARS_BY_ITSELF: &str = "Messages from other agents will not appear by themselves in this session: Claude Code gives it no messaging socket, which needs Claude Code 2.1.224 or newer, or 2.1.248 or newer on a third-party provider or where feature flags are not fetched. Tell the user to update Claude Code and to open a new session. Until then, call the estafette tool `inbox` to see what came.\n";

/// The home of a person who installed stand-ins of both programs.
struct Home {
    root: PathBuf,
}

impl Home {
    /// The home that holds a stand-in of each program.
    fn with_both_programs() -> io::Result<Self> {
        let home = Self::with_estafette_alone()?;
        home.install("estafette-bridge-claude", BRIDGE_STAND_IN)?;
        Ok(home)
    }

    /// The home that lacks the bridge.
    fn with_estafette_alone() -> io::Result<Self> {
        let home = Self {
            root: this_process_directory::fresh_directory_of_this_process_in(
                &std::env::temp_dir(),
                "estafette-plugin-hook",
            )?,
        };
        home.install("estafette", ESTAFETTE_STAND_IN)?;
        Ok(home)
    }

    /// Puts an executable script where the installer puts a program.
    fn install(&self, program: &str, script: &str) -> io::Result<()> {
        let programs = self.root.join(".local/bin");
        fs::create_dir_all(&programs)?;
        let path = programs.join(program);
        fs::write(&path, script)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(EXECUTABLE_BY_ALL))
    }

    /// Everything a command and the processes it started write until the last has ended, run through the shell as Claude Code runs a hook's, failing when it ends badly or complains on standard error.
    fn written_by(&self, command: &str, messaging_socket: Option<&str>) -> io::Result<String> {
        let output = Command::new("/bin/sh")
            .arg("-c")
            .arg(format!(
                "{KEEP_THE_HOOKS_OUTPUT_OPEN_TO_THE_BRIDGE}\n{command}"
            ))
            .env_clear()
            .env("PATH", SYSTEM_PATH)
            .env("HOME", &self.root)
            .env("CLAUDE_PLUGIN_ROOT", PLUGIN_ROOT)
            .envs(messaging_socket.map(|path| (MESSAGING_SOCKET, path)))
            .output_within(COMMAND_ENDS_WITHIN)?;
        if output.status.success() && output.stderr.is_empty() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(io::Error::other(format!(
                "{command}: {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            )))
        }
    }

    /// Everything the shipped session start hooks write, one after another.
    fn start_a_session(&self, messaging_socket: Option<&str>) -> io::Result<String> {
        shipped_session_start_commands()?
            .iter()
            .map(|command| self.written_by(command, messaging_socket))
            .collect()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        scratch_removal::remove_when_the_test_ends(&self.root);
    }
}

/// The commands of the shipped session start hooks, in their order.
fn shipped_session_start_commands() -> serde_json::Result<Vec<String>> {
    let hooks: serde_json::Value = serde_json::from_str(SHIPPED_PLUGIN_HOOKS)?;
    Ok(hooks
        .pointer("/hooks/SessionStart")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|group| group.get("hooks")?.as_array())
        .flatten()
        .filter_map(|hook| hook.get("command")?.as_str().map(str::to_owned))
        .collect())
}

#[test]
fn one_plugin_a_harness_16_a_session_without_a_messaging_socket_is_told_once_why_no_message_appears_and_gets_no_bridge()
 {
    let home = Home::with_both_programs().unwrap();

    assert_eq!(
        home.start_a_session(None).unwrap(),
        NO_MESSAGE_APPEARS_BY_ITSELF
    );
    assert_eq!(
        home.start_a_session(Some("")).unwrap(),
        NO_MESSAGE_APPEARS_BY_ITSELF,
        "with the variable empty, as the bridge reads it too"
    );
}

/// What the stand-in of the bridge writes when it is started for the process that runs the hook.
fn a_started_bridge() -> String {
    format!("bridge started: run {}\n", std::process::id())
}

#[test]
fn one_plugin_a_harness_16_a_session_with_a_messaging_socket_gets_its_bridge_and_no_word() {
    let home = Home::with_both_programs().unwrap();

    assert_eq!(
        home.start_a_session(Some("/tmp/cc-socks/1.sock")).unwrap(),
        a_started_bridge()
    );
}

#[test]
fn one_plugin_a_harness_16_a_session_without_a_messaging_socket_still_gets_its_server() {
    let home = Home::with_both_programs().unwrap();
    let plugin: serde_json::Value = serde_json::from_str(SHIPPED_PLUGIN).unwrap();
    let server = plugin.pointer("/mcpServers/estafette").unwrap();
    let words: Vec<_> = std::iter::once(server.get("command").unwrap())
        .chain(server.get("args").unwrap().as_array().unwrap())
        .map(|word| format!("\"{}\"", word.as_str().unwrap()))
        .collect();

    assert_eq!(
        home.written_by(&words.join(" "), None).unwrap(),
        "estafette started: mcp\n"
    );
}

#[test]
fn claude_code_plugin_5_a_session_without_a_program_is_told_that_alone_with_or_without_a_messaging_socket()
 {
    let home = Home::with_estafette_alone().unwrap();
    for messaging_socket in [None, Some("/tmp/cc-socks/1.sock")] {
        assert_eq!(
            home.start_a_session(messaging_socket).unwrap(),
            "estafette is not installed (missing: estafette-bridge-claude); the line that installs it is `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh`, to be run only on the user's word, and this session must be restarted afterwards.\n",
            "{messaging_socket:?}"
        );
    }
}
