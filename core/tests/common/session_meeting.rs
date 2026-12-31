use std::process::ExitStatus;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::close_standard_input::close_standard_input;
use super::mcp_session::Session;

/// The longest two sessions of one machine take to list each other, or a delivered message to stand in its receiver's inbox.
const MEETS_WITHIN: Duration = Duration::from_secs(20);
/// How long a session may take to end once nothing keeps it: chosen, not measured, far above its wait to depart.
const ENDS_WITHIN: Duration = Duration::from_secs(30);

impl Session {
    /// Joins under the handle, whose card it makes.
    pub fn take_a_new_card_as(&mut self, handle: &str) {
        let joined = self.call("join", &json!({"name": handle, "new": true}));
        assert_eq!(joined["joined"], json!(handle), "{joined}");
    }

    /// Joins under the name, whose card stands in the network the session serves.
    pub fn join_as(&mut self, name: &str) {
        let joined = self.call("join", &json!({"name": name}));
        assert_eq!(joined["joined"], json!(name), "{joined}");
    }

    /// Asks the tool until its answer meets the condition, failing with the last answer when the bound runs out.
    pub fn call_until(&mut self, tool: &str, awaited: &str, condition: impl Fn(&Value) -> bool) {
        let asked_first = Instant::now();
        loop {
            let answer = self.call(tool, &json!({}));
            if condition(&answer) {
                return;
            }
            assert!(
                asked_first.elapsed() < MEETS_WITHIN,
                "no {awaited} within {MEETS_WITHIN:?}: {answer}"
            );
        }
    }

    /// Waits until the session tells that the handle is here.
    pub fn wait_until_here(&mut self, handle: &str) {
        self.call_until("peers", &format!("{handle} here"), |listed| {
            listed["here"]
                .as_array()
                .is_some_and(|here| here.iter().any(|peer| peer["name"] == json!(handle)))
        });
    }

    /// What this session is told of the other one once that one is here.
    pub fn told_of(&mut self, name: &str) -> Value {
        self.wait_until_here(name);
        self.call("peers", &json!({"name": name}))
    }

    /// Sends the other session, which holds the handle, a message that must be delivered and stand in its inbox.
    pub fn delivers_to(&mut self, other: &mut Self, handle: &str) {
        let body = format!("a first message to {handle}");
        let sent = self.call("send", &json!({"to": handle, "message": body}));
        assert_eq!(sent["delivered"], json!(true), "{sent}");
        other.wait_until_received(&body);
    }

    /// Waits until the body stands in the session's inbox.
    pub fn wait_until_received(&mut self, body: &str) {
        self.call_until("inbox", &format!("{body:?} in the inbox"), |read| {
            read["messages"].as_array().is_some_and(|messages| {
                messages
                    .iter()
                    .any(|message| message["message"] == json!(body))
            })
        });
    }

    /// How the session's process ended, none where it ran on past the bound and was killed.
    #[track_caller]
    pub fn exit_in_time(&mut self) -> Option<ExitStatus> {
        self.child.exit_within(ENDS_WITHIN).unwrap()
    }

    /// Closes the session's requests and requires it to end well within the bound, failing with its standard error.
    pub fn ends_well_once_its_requests_end(&mut self) {
        close_standard_input(&mut self.child);
        let exit = self.exit_in_time();
        assert!(
            exit.is_some_and(|exit| exit.success()),
            "the session's end within {ENDS_WITHIN:?} was {exit:?}; standard error: {}",
            self.standard_error()
        );
    }
}
