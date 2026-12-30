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
/// How the system writes the descriptor of standard input.
const STANDARD_INPUT: &str = "0x0";
/// How long the server's threads may take to stand as a test awaits them: chosen, not measured, far above the ten seconds that tokio keeps an idle one.
const THREADS_SETTLE_WITHIN: Duration = Duration::from_secs(60);

/// A thread of a server.
#[derive(Debug)]
struct Thread {
    name: String,
    /// What the system tells of the call in which the thread stands.
    call: String,
}

impl Thread {
    /// Whether the thread waits for what the server's client writes.
    fn reads_standard_input(&self) -> bool {
        self.call
            .starts_with(&format!("{SYS_read} {STANDARD_INPUT} "))
    }

    /// Whether the thread is one of those that answer and is at work, or ends once it has waited long enough.
    fn is_yet_to_settle(&self) -> bool {
        let words: Vec<&str> = self.call.split_whitespace().collect();
        let waits_for_work = words[0] == SYS_futex.to_string();
        self.name == BLOCKING_THREAD
            && (words[0] == IN_NO_CALL || (waits_for_work && words[TIME_WAITED] != FOR_EVER))
    }
}

impl Session {
    /// The threads of the server now, one that ends meanwhile left out, on a system that tells where a thread stands.
    fn threads(&self) -> Vec<Thread> {
        let server = PathBuf::from(format!("/proc/{}", self.child.id()));
        fs::read_to_string(server.join("syscall")).unwrap();
        fs::read_dir(server.join("task"))
            .unwrap()
            .map(|thread| thread.unwrap().path())
            .filter_map(|thread| {
                Some(Thread {
                    name: fs::read_to_string(thread.join("comm"))
                        .ok()?
                        .trim_end()
                        .to_owned(),
                    call: fs::read_to_string(thread.join("syscall")).ok()?,
                })
            })
            .collect()
    }

    /// The server's threads once they meet the condition, failing with the last ones when the bound runs out.
    #[track_caller]
    fn threads_once(&self, awaited: &str, condition: impl Fn(&[Thread]) -> bool) -> Vec<Thread> {
        let asked_first = Instant::now();
        loop {
            let threads = self.threads();
            if condition(&threads) {
                return threads;
            }
            assert!(
                asked_first.elapsed() < THREADS_SETTLE_WITHIN,
                "no {awaited} within {THREADS_SETTLE_WITHIN:?}: {threads:?}"
            );
            std::thread::yield_now();
        }
    }

    /// Waits until every thread that answers and that ends for want of work has ended.
    #[track_caller]
    fn wait_until_the_idle_threads_ended(&self) {
        self.threads_once("end of the idle threads", |threads| {
            !threads.iter().any(Thread::is_yet_to_settle)
        });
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
fn spec_3_10_reads_what_its_client_asks_on_none_of_the_threads_that_answer() {
    let home = home_that_keeps_no_network("limit-read");
    let mut anna = home.start_session("anna", &[]);
    anna.shake_hands();

    let threads = anna.threads_once("read of standard input", |threads| {
        threads.iter().any(Thread::reads_standard_input)
    });

    let reading = threads.iter().find(|thread| thread.reads_standard_input());
    assert_ne!(reading.unwrap().name, BLOCKING_THREAD, "{threads:?}");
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
