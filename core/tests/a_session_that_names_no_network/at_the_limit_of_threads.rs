//! A session whose program the system refuses every new thread, as a machine or a container at its limit of processes does, through the shipped binary.

use std::time::{Duration, Instant};

use estafette_private_entry::process_user_id;
use nix::libc::{SYS_futex, SYS_read};

use super::handed_its_network_alone::home_that_keeps_no_network;
use super::*;

/// The program of util-linux that sets a limit of one process.
const PRLIMIT: &str = "prlimit";
/// The option that names to `prlimit` the process to limit.
const LIMITED_PROCESS: &str = "--pid";
/// The limit under which a process of a user who is not root makes no thread, since the user has one process already.
const NO_NEW_THREAD: &str = "--nproc=1";
/// The user whom no limit of processes holds.
const ROOT: u32 = 0;
/// The name tokio gives each thread on which a runtime of one thread reads, writes and waits.
const BLOCKING_THREAD: &str = "tokio-rt-worker";
/// What the system tells of the call of a thread that stands in none.
const IN_NO_CALL: &str = "running";
/// How the system writes the time a thread waits where it waits for ever.
const FOR_EVER: &str = "0x0";
/// Where the time that a thread waits stands among the words that the system tells of its call.
const TIME_WAITED: usize = 4;
/// How long the server's idle threads may take to end: chosen, not measured, far above the ten seconds that tokio keeps one.
const IDLE_THREADS_END_WITHIN: Duration = Duration::from_secs(60);

/// Whether the thread in the call that the system tells of waits for what a file or a pipe brings.
fn is_reading(call: &str) -> bool {
    call.split_whitespace().next() == Some(SYS_read.to_string().as_str())
}

/// Whether the thread in the call that the system tells of is at work or ends once it has waited long enough.
fn is_yet_to_settle(call: &str) -> bool {
    let words: Vec<&str> = call.split_whitespace().collect();
    let waits_for_work = words[0] == SYS_futex.to_string();
    words[0] == IN_NO_CALL || (waits_for_work && words[TIME_WAITED] != FOR_EVER)
}

impl Session {
    /// The calls in which the server's blocking threads stand now, a thread that ends meanwhile left out.
    fn calls_of_the_blocking_threads(&self) -> Vec<String> {
        fs::read_dir(format!("/proc/{}/task", self.child.id()))
            .unwrap()
            .map(|thread| thread.unwrap().path())
            .filter(|thread| {
                fs::read_to_string(thread.join("comm"))
                    .is_ok_and(|name| name.trim_end() == BLOCKING_THREAD)
            })
            .filter_map(|thread| fs::read_to_string(thread.join("syscall")).ok())
            .collect()
    }

    /// Waits until every blocking thread of the server that ends for want of work has ended, on a system that tells where a thread stands.
    #[track_caller]
    fn wait_until_the_idle_threads_ended(&self) {
        fs::read_to_string(format!("/proc/{}/syscall", self.child.id())).unwrap();
        let asked_first = Instant::now();
        loop {
            let calls = self.calls_of_the_blocking_threads();
            if !calls.iter().any(|call| is_yet_to_settle(call)) {
                return;
            }
            assert!(
                asked_first.elapsed() < IDLE_THREADS_END_WITHIN,
                "idle threads of the server had not ended after {IDLE_THREADS_END_WITHIN:?}: {calls:?}"
            );
            std::thread::yield_now();
        }
    }

    /// Has the system refuse the server every new thread from now on.
    #[track_caller]
    fn refuse_new_threads(&self) {
        assert_ne!(process_user_id().unwrap(), ROOT, "no limit holds for root");
        let limited = Command::new(PRLIMIT)
            .args([LIMITED_PROCESS, &self.child.id().to_string(), NO_NEW_THREAD])
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert!(limited.status.success(), "{limited:?}");
    }

    /// The answer to the call of the tool after a quiet while, from when on the system refuses the server every new thread.
    #[track_caller]
    fn answer_without_a_new_thread(&mut self, tool: &str, arguments: &Value) -> Value {
        self.wait_until_the_idle_threads_ended();
        self.refuse_new_threads();
        self.call(tool, arguments)
    }
}

#[test]
fn spec_3_10_reads_what_its_client_asks_on_none_of_the_threads_that_answer_of_which_one_stays() {
    let home = home_that_keeps_no_network("limit-read");
    let mut anna = home.start_session("anna", &[]);
    anna.shake_hands();
    anna.wait_until_the_idle_threads_ended();

    let calls = anna.calls_of_the_blocking_threads();

    assert_ne!(calls, Vec::<String>::new());
    assert!(!calls.iter().any(|call| is_reading(call)), "{calls:?}");
}

#[test]
fn spec_3_10_is_told_who_is_here_after_a_quiet_while() {
    let home = home_that_keeps_no_network("limit-peers");
    let mut anna = home.start_session("anna", &[]);
    anna.shake_hands();
    anna.join_as("anna");

    let listed = anna.answer_without_a_new_thread("peers", &json!({}));

    assert_eq!(listed["you"], json!("anna"), "{listed}");
}

#[test]
fn spec_3_10_joins_after_a_quiet_while() {
    let home = home_that_keeps_no_network("limit-join");
    let mut anna = home.start_session("anna", &[]);
    anna.shake_hands();

    let joined = anna.answer_without_a_new_thread("join", &json!({"name": "anna"}));

    assert_eq!(joined["joined"], json!("anna"), "{joined}");
}

#[test]
fn spec_3_10_sends_after_a_quiet_while() {
    let home = Home::empty("limit-send");
    let mut anna = home.start_session_beside_the_keeper("anna", &[]);
    let mut ben = home.start_session_beside_the_keeper("ben", &[]);
    anna.take_part_as("anna");
    ben.take_part_as("ben");
    anna.wait_until_here("ben");

    let sent = anna.answer_without_a_new_thread("send", &json!({"to": "ben", "message": "hello"}));

    assert_eq!(sent["delivered"], json!(true), "{sent}");
    ben.wait_until_received("hello");
}

#[test]
fn spec_3_9_that_is_refused_a_thread_at_its_start_ends_as_failed_and_says_what_was_refused_and_what_helps()
 {
    let home = home_that_keeps_no_network("limit-start");

    let refused = home
        .command_of(
            Path::new(PRLIMIT),
            &[NO_NEW_THREAD, BINARY, "mcp", NO_DEBUG],
        )
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(
        String::from_utf8(refused.stderr).unwrap(),
        "the system refuses estafette a thread it needs, so this session has no tools: end programs that run beside it or raise the limit on processes and threads of this user or container, then start it again\n"
    );
    assert_eq!(refused.status.code(), Some(FAILURE_CODE));
    assert_eq!(refused.stdout, b"");
}
