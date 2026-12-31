use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::killed_with_all_it_started::LeftByAKill;

/// How long a session may take to answer: chosen, not measured, far above any answer of its.
const ANSWERS_WITHIN: Duration = Duration::from_secs(20);
/// How long a session may take to end once nothing keeps it: chosen, not measured, far above its wait to depart.
pub const ENDS_WITHIN: Duration = Duration::from_secs(30);

/// A running `estafette mcp` with its harness's side of the conversation, killed when dropped and waited for with every program that it had started.
pub struct Session {
    pub child: Child,
    pub requests: Option<ChildStdin>,
    answers: Receiver<String>,
    next_id: u64,
    pub standard_error: PathBuf,
    /// What a kill of it as a crash had left, which its drop waits for.
    left_by_a_kill: LeftByAKill,
}

impl Drop for Session {
    fn drop(&mut self) {
        let killed = self.kill();
        assert!(
            self.exit_in_time().is_some() || std::thread::panicking(),
            "the session had not ended {ENDS_WITHIN:?} after its kill"
        );
        let ended = killed.and_then(|()| self.left_by_a_kill.ended_in_time());
        assert!(ended.is_ok() || std::thread::panicking(), "{ended:?}");
    }
}

impl Session {
    /// Starts the command, its standard error kept in the file.
    pub fn start(command: &mut Command, standard_error: PathBuf) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(File::create(&standard_error).unwrap())
            .spawn()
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
            requests: child.stdin.take(),
            child,
            answers,
            next_id: 0,
            standard_error,
            left_by_a_kill: LeftByAKill::default(),
        }
    }

    /// Kills the session as a crash does, what it had started being left to end by itself.
    pub fn kill(&mut self) -> io::Result<()> {
        self.left_by_a_kill.kill(&mut self.child)
    }

    /// Writes one JSON-RPC message, a session that ended telling why at the wait for its answer.
    fn write(&mut self, message: &Value) {
        if let Some(requests) = &mut self.requests {
            drop(writeln!(requests, "{message}"));
        }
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

    /// How the session's process ended, none where it runs on when the bound runs out.
    pub fn exit_in_time(&mut self) -> Option<ExitStatus> {
        let asked_first = Instant::now();
        while asked_first.elapsed() < ENDS_WITHIN {
            if let Ok(Some(exit)) = self.child.try_wait() {
                return Some(exit);
            }
            std::thread::yield_now();
        }
        None
    }

    /// What the session wrote to standard error so far.
    pub fn standard_error(&self) -> String {
        fs::read_to_string(&self.standard_error).unwrap()
    }
}
