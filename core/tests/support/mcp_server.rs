use std::io::{BufRead, BufReader, Write};
use std::process::ExitStatus;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use estafette_trace_reader::TraceLine;
use serde_json::{Value, json};

use crate::events_lines::HANDLE_FIELD;
use crate::events_lines::MESSAGE_FIELD;
use crate::member_events::MemberEvents;
use crate::scratch_machine::owned_process::OwnedProcess;

#[path = "../common/left_message.rs"]
mod left_message;
pub use left_message::LEFT_MESSAGE;

/// The JSON-RPC version MCP speaks.
const JSON_RPC_VERSION: &str = "2.0";
/// The MCP protocol version the client asks for.
const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
/// The name the client gives in its handshake.
const CLIENT_NAME: &str = "estafette-acceptance";
/// The version the client gives in its handshake.
const CLIENT_VERSION: &str = "0";
/// How long the server may take to answer a request: chosen, not measured, far above its slowest answer, a join that waits out the join timeout and the observer wait (spec 3.14), so only a hung server fails it.
const RESPONSE_WAIT: Duration = Duration::from_secs(60);
/// The tool a member joins with (spec/five-tools.md decision 8).
pub const JOIN_TOOL: &str = "join";
/// The join tool's argument holding the name to join under (spec/five-tools.md decision 8).
pub const NAME_ARGUMENT: &str = "name";
/// The key that a failure alone holds, its code (spec/five-tools.md decision 3).
const CODE_KEY: &str = "code";
/// The tool a member sends a message with (spec 3.10).
pub const SEND_TOOL: &str = "send";
/// The send tool's argument naming the member the message goes to (spec 3.10).
const TO_ARGUMENT: &str = "to";
/// The send tool's argument holding the text of the message (spec/five-tools.md decision 10).
const MESSAGE_ARGUMENT: &str = "message";
/// The tool a member lists its peers with (spec 3.10).
pub const PEERS_TOOL: &str = "peers";
/// The key of what is told of a peer that holds its name (spec/five-tools.md decision 9).
pub const NAME_KEY: &str = "name";
/// The key of what is told of a peer that holds its status (spec/five-tools.md decision 9).
const STATUS_KEY: &str = "status";
/// How long a member may take to list a peer as a test wants it, through gossip or the direct protocol.
pub const PRESENCE_WAIT: Duration = Duration::from_secs(20);
/// How long a server may take to exit once its input ended, it was killed or it refused its start: chosen, not measured, far above the 5000 ms departure wait of spec 3.14.
pub const SERVER_EXITS_WITHIN: Duration = Duration::from_secs(30);
/// The status the peers tool gives a peer whose Presence arrived (spec/five-tools.md decision 9).
const HERE: &str = "here";
/// The status the peers tool gives a peer whose Departure arrived (spec 3.1).
const GONE: &str = "gone";
/// The status the peers tool gives a peer that failed its probe (spec 3.1).
pub const UNREACHABLE_STATUS: &str = "unreachable";
/// The code of a send to a member that is no longer there (spec 3.10).
pub const UNREACHABLE_CODE: &str = "unreachable";
/// The event a member records for each send of a send or broadcast call it answered (spec/observability.md decision 9).
const SEND_ANSWERED_EVENT: &str = "tool.send_answered";
/// How long a server may take to record a send it has answered: chosen, not measured, far above a queued line's write.
const ANSWERED_SEND_RECORDED_WITHIN: Duration = Duration::from_secs(10);
/// The message of a send to a member that cannot be reached, which was never sent (spec/five-tools.md decision 10).
pub const UNREACHABLE_MESSAGE: &str = "Could not reach that member, so it does not have what you sent, and nothing waits for it. Send it again once `peers` tells that it is here.";

/// A running `estafette mcp` process driven as an MCP client over its standard streams, with the events it records, stopped when dropped.
pub struct McpServer {
    process: OwnedProcess,
    messages: Receiver<Value>,
    next_request_id: u64,
    events: MemberEvents,
}

/// A tool call written to the server whose answer has not been read yet.
pub struct PendingCall {
    request_id: u64,
}

impl McpServer {
    /// Takes the spawned server over its piped standard streams, owning it before anything can fail so a failure ends it, and completes the MCP handshake, its events read through the reader handed in.
    #[track_caller]
    pub fn handshaken(process: OwnedProcess, events: MemberEvents) -> Self {
        let (forward, messages) = mpsc::channel();
        let mut server = Self {
            process,
            messages,
            next_request_id: 1,
            events,
        };
        let output = BufReader::new(server.process.child_mut().standard_output.take().unwrap());
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                if let Ok(message) = serde_json::from_str(&line)
                    && forward.send(message).is_err()
                {
                    return;
                }
            }
        });
        server.request(
            "initialize",
            &json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": { "name": CLIENT_NAME, "version": CLIENT_VERSION }
            }),
        );
        server
            .write(&json!({ "jsonrpc": JSON_RPC_VERSION, "method": "notifications/initialized" }));
        server
    }

    /// The id of the server's process, which its inbox socket is named by.
    pub fn process_id(&self) -> u32 {
        self.process.child().id()
    }

    /// Sends the JSON-RPC request and returns the result its response carries.
    #[track_caller]
    pub fn request(&mut self, method: &str, params: &Value) -> Value {
        let request_id = self.send_request(method, params);
        self.response_to(request_id)["result"].clone()
    }

    /// Calls the tool and returns the JSON its answer holds.
    #[track_caller]
    pub fn call(&mut self, tool: &str, arguments: &Value) -> Value {
        let call = self.start_call(tool, arguments);
        self.answer(&call)
    }

    /// Sends the body to the handle through the send tool and returns the answer.
    #[track_caller]
    pub fn send(&mut self, to: &str, body: &str) -> Value {
        self.call(SEND_TOOL, &send_arguments(to, body))
    }

    /// The id of the message that the server's send of that number carried, its sends counted from 1, as its events record it.
    #[track_caller]
    pub fn message_id_of_send(&self, number: usize) -> Value {
        self.events.wait_until(
            &format!("{SEND_ANSWERED_EVENT} number {number} with its message"),
            ANSWERED_SEND_RECORDED_WITHIN,
            |lines| {
                lines
                    .iter()
                    .filter(|line| line.event == SEND_ANSWERED_EVENT)
                    .nth(number.checked_sub(1)?)
                    .and_then(|line| line.value(MESSAGE_FIELD).cloned())
            },
        )
    }

    /// The events the server records, awaited in its trace directory.
    pub const fn events(&self) -> &MemberEvents {
        &self.events
    }

    /// What the peers tool tells of the peer of that handle once the peer meets the condition, asked at once and again each time the server records a line naming the handle, requiring that within the wait.
    #[track_caller]
    pub fn peer_within(
        &mut self,
        handle: &str,
        within: Duration,
        condition: impl Fn(&Value) -> bool,
    ) -> Value {
        let events = self.events.clone();
        let mut lines_naming_the_peer = None;
        events.wait_until(&format!("{handle} listed as wanted"), within, |lines| {
            let naming = lines
                .iter()
                .filter(|line| names_the_peer(line, handle))
                .count();
            if lines_naming_the_peer.replace(naming) == Some(naming) {
                return None;
            }
            self.listed_peer(handle).filter(|peer| condition(peer))
        })
    }

    /// What the peers tool tells of the peer of that handle now, none when it knows no such peer.
    #[track_caller]
    pub fn listed_peer(&mut self, handle: &str) -> Option<Value> {
        Some(self.call(PEERS_TOOL, &json!({ (NAME_ARGUMENT): handle }))).filter(call_succeeded)
    }

    /// Writes the tool call without waiting for its answer.
    pub fn start_call(&mut self, tool: &str, arguments: &Value) -> PendingCall {
        PendingCall {
            request_id: self.send_request(
                "tools/call",
                &json!({ "name": tool, "arguments": arguments }),
            ),
        }
    }

    /// The JSON the answer to the pending call holds as its one text.
    #[track_caller]
    pub fn answer(&self, call: &PendingCall) -> Value {
        answer_in(&self.response_to(call.request_id)["result"])
    }

    /// Closes the server's standard input, the end of input that stops its session.
    pub fn close_standard_input(&mut self) {
        self.process_mut().close_standard_input();
    }

    /// The process owned, for the calls that change it.
    pub const fn process_mut(&mut self) -> &mut OwnedProcess {
        &mut self.process
    }

    /// Kills the process with SIGKILL.
    pub fn kill(&mut self) {
        self.process_mut().kill();
    }

    /// Waits for the process to exit within the bound and returns how it exited, failing the test when it runs on.
    #[track_caller]
    pub fn wait_for_exit(&mut self) -> ExitStatus {
        self.process.exit_within(SERVER_EXITS_WITHIN)
    }

    /// Ends the process at once, killed before the end of its input could have it take its leave, and waited for with every program that it had started, never panicking, so nothing of it runs on once this returns unless a mark beside what its machine keeps says its end failed.
    pub fn end(&mut self) {
        self.process.end();
    }

    /// Writes the request and returns its id.
    fn send_request(&mut self, method: &str, params: &Value) -> u64 {
        let request_id = self.next_request_id;
        self.next_request_id = request_id.checked_add(1).unwrap();
        self.write(&json!({
            "jsonrpc": JSON_RPC_VERSION,
            "id": request_id,
            "method": method,
            "params": params
        }));
        request_id
    }

    /// The response to the request of that id, skipping every other message.
    #[track_caller]
    fn response_to(&self, request_id: u64) -> Value {
        loop {
            let message = match self.messages.recv_timeout(RESPONSE_WAIT) {
                Ok(message) => message,
                Err(failure) => panic!(
                    "no response to request {request_id} within {RESPONSE_WAIT:?}: {failure}"
                ),
            };
            if message["id"] == json!(request_id) {
                return message;
            }
        }
    }

    /// Writes one JSON-RPC message as a line on the server's standard input.
    fn write(&mut self, message: &Value) {
        let input = self.process.child_mut();
        writeln!(input, "{message}").unwrap();
        input.flush().unwrap();
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.end();
    }
}

/// Whether the events line names the peer of that handle.
fn names_the_peer(line: &TraceLine, handle: &str) -> bool {
    line.value(HANDLE_FIELD) == Some(&json!(handle))
}

/// The join tool's arguments under the name of that card.
pub fn join_arguments(card: &str) -> Value {
    json!({ (NAME_ARGUMENT): card })
}

/// The JSON that the one text of a tool's result holds.
#[track_caller]
pub fn answer_in(result: &Value) -> Value {
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

/// Whether the tool's answer is none of a failure, which alone holds a code.
pub fn call_succeeded(answer: &Value) -> bool {
    answer.get(CODE_KEY).is_none()
}

/// The send tool's arguments for the body to the handle (spec 3.10).
pub fn send_arguments(to: &str, body: &str) -> Value {
    json!({ (TO_ARGUMENT): to, (MESSAGE_ARGUMENT): body })
}

/// Whether the peers tool tells that the peer is here.
pub fn here(peer: &Value) -> bool {
    peer[STATUS_KEY] == json!(HERE)
}

/// Whether the peers tool tells that the peer has left.
pub fn gone(peer: &Value) -> bool {
    peer[STATUS_KEY] == json!(GONE)
}

/// Whether the peers tool tells that the peer is unreachable.
pub fn unreachable(peer: &Value) -> bool {
    peer[STATUS_KEY] == json!(UNREACHABLE_STATUS)
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::Path;
    use std::process::{Command, Stdio};

    use estafette_trace_reader::line_fixtures::MEMBER_LINE;
    use estafette_trace_reader::{WritingProcess, parse_trace_lines};
    use serde_json::{Value, json};

    use super::{
        CODE_KEY, GONE, HERE, McpServer, NAME_KEY, STATUS_KEY, UNREACHABLE_STATUS, call_succeeded,
        gone, here, names_the_peer, unreachable,
    };
    use crate::member_events::MemberEvents;
    use crate::scratch_machine::owned_process::{
        EndMarks, OwnedProcess, STAND_IN_ENDED_WITHIN, home_of_a_stand_in,
        require_stand_in_ended_within,
    };

    /// A command that runs until it is ended, reading nothing and printing nothing.
    const RUNS_UNTIL_ENDED: [&str; 3] = ["tail", "-f", "/dev/null"];
    /// How a failed end of the stand-in would be marked.
    const STAND_IN_LABEL: &str = "stand-in";

    #[test]
    fn harness_a_server_whose_handshake_fails_before_it_starts_is_ended_before_the_failure_reaches_its_machine()
     {
        let (only_the_stand_in_writes, stand_in_end) = io::pipe().unwrap();
        let home = home_of_a_stand_in();
        let process = OwnedProcess::spawned(
            Command::new(RUNS_UNTIL_ENDED[0])
                .args(&RUNS_UNTIL_ENDED[1..])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(stand_in_end),
            &EndMarks::in_directory(&home, &home.programs),
            STAND_IN_LABEL,
        );
        let events = MemberEvents::new("member with no output", Path::new("/nonexistent"));

        let handshake = catch_unwind(AssertUnwindSafe(|| McpServer::handshaken(process, events)));

        let Err(_failure) = handshake else {
            panic!("a server whose output is not piped was handshaken")
        };
        require_stand_in_ended_within(
            only_the_stand_in_writes,
            STAND_IN_ENDED_WITHIN,
            "its handshake failed",
        );
    }

    /// A judge of whether the peers tool lists a peer in one status.
    type StatusJudge = fn(&Value) -> bool;

    /// Every status word the peers tool gives a peer.
    const STATUS_WORDS: [&str; 3] = [HERE, GONE, UNREACHABLE_STATUS];

    #[test]
    fn spec_3_1_a_peer_is_here_gone_or_unreachable_by_its_own_status_word_alone() {
        let judges: [(&str, StatusJudge); 3] = [
            (HERE, here),
            (GONE, gone),
            (UNREACHABLE_STATUS, unreachable),
        ];

        for (word, judge) in judges {
            for status in STATUS_WORDS {
                assert_eq!(
                    judge(&json!({ (STATUS_KEY): status })),
                    status == word,
                    "{word} judged {status}"
                );
            }
            assert!(
                !judge(&json!({ (NAME_KEY): word })),
                "{word} read from no status"
            );
        }
    }

    #[test]
    fn five_tools_decision_3_a_tool_call_succeeded_unless_its_answer_holds_a_code() {
        assert!(call_succeeded(&json!({ (NAME_KEY): "amy" })));
        assert!(!call_succeeded(&json!({ (CODE_KEY): "timeout" })));
    }

    #[test]
    fn observability_decision_6_an_events_line_names_the_peer_of_its_own_handle_alone() {
        let line = parse_trace_lines(MEMBER_LINE.as_bytes(), WritingProcess::Ended)
            .unwrap()
            .remove(0);

        assert!(names_the_peer(&line, "bob"));
        assert!(!names_the_peer(&line, "amy"));
        assert!(!names_the_peer(&line, "unreachable"));
    }
}
