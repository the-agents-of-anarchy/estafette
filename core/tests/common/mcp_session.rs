use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::{Value, json};

use super::started_program::StartedProgram;
use super::started_program::programs_of_a_home::ProgramsOfAHome;

/// How long a session may take to answer: chosen, not measured, far above any answer of its.
const ANSWERS_WITHIN: Duration = Duration::from_secs(20);

/// A running `estafette mcp` with its harness's side of the conversation.
pub struct Session {
    pub child: StartedProgram,
    answers: Receiver<String>,
    next_id: u64,
    pub standard_error: PathBuf,
}

impl Session {
    /// Starts the command in the home, its standard error kept in the file, whose name before its extension is what a failure calls the session.
    pub fn start(command: &mut Command, standard_error: PathBuf, home: &ProgramsOfAHome) -> Self {
        let label = standard_error.file_stem().unwrap().to_string_lossy();
        let mut child = StartedProgram::spawned(
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(File::create(&standard_error).unwrap()),
            &label,
            home,
        )
        .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (forward, answers) = mpsc::channel();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                if forward.send(line).is_err() {
                    return;
                }
            }
        });
        Self {
            child,
            answers,
            next_id: 0,
            standard_error,
        }
    }

    /// Writes one JSON-RPC message, a session that ended telling why at the wait for its answer.
    fn write(&mut self, message: &Value) {
        drop(writeln!(self.child, "{message}"));
    }

    /// The result the request is answered with within the bound, failing with the session's standard error.
    fn request(&mut self, method: &str, params: &Value) -> Value {
        self.next_id = self.next_id.checked_add(1).unwrap();
        self.write(
            &json!({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params}),
        );
        let answer = self
            .answers
            .recv_timeout(ANSWERS_WITHIN)
            .unwrap_or_else(|failure| {
                panic!(
                    "no answer to {method} within {ANSWERS_WITHIN:?}: {failure}; standard error: {}",
                    self.standard_error()
                )
            });
        serde_json::from_str::<Value>(&answer).unwrap()["result"].clone()
    }

    /// Completes the MCP handshake and gives what the server told of itself.
    pub fn shake_hands(&mut self) -> Value {
        let told = self.request(
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "probe", "version": "0"}}),
        );
        self.write(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        told
    }

    /// The JSON the tool's answer holds as its one text.
    pub fn call(&mut self, tool: &str, arguments: &Value) -> Value {
        let result = self.request("tools/call", &json!({"name": tool, "arguments": arguments}));
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    /// What the session wrote to standard error so far.
    pub fn standard_error(&self) -> String {
        fs::read_to_string(&self.standard_error).unwrap()
    }
}
