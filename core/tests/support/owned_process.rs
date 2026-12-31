use std::ffi::OsStr;
use std::fs;
use std::io::{self, PipeReader, Read};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::bounded_command::{reaped_within, reaped_within_ending_by, sent_kill_signal};
use super::killed_with_all_it_started::LeftByAKill;
use super::print_to_standard_error;

/// The extension of the file that marks a process whose kill or wait failed, beside the run records its machine keeps.
pub const END_FAILED_EXTENSION: &str = "end-failed";
/// How long the end of a test's stand-in may take to reach the pipe only it holds once its owner ended it: chosen, not measured, far above a kill and a wait.
pub const STAND_IN_ENDED_WITHIN: Duration = Duration::from_secs(10);
/// The variable a parent test sets, naming the fixture it runs in a child process, so the fixture refuses to run anywhere else.
pub const FIXTURE_VARIABLE: &str = "ESTAFETTE_FIXTURE_OF_A_PARENT_TEST";
/// How long a fixture a parent test runs as a child test binary may take to end: chosen, not measured, far above a fixture that starts one machine and fails.
pub const FIXTURE_ENDED_WITHIN: Duration = Duration::from_secs(60);
/// The file a test sends a fixture's standard error to, in a scratch directory of its own.
pub const FIXTURE_STANDARD_ERROR: &str = "fixture.stderr";
/// The exit code of a test binary whose test failed, as against a signal that ends one that aborts.
pub const FAILED_TEST_EXIT_CODE: i32 = 101;
/// What a test is failed with when a child it runs closed its standard output and outlived the bound on its exit.
const OUTLIVED_ITS_OUTPUT: &str = "closed its standard output and had not exited";
/// What a test is failed with when it asks for a process whose exit the wait already took.
const EXIT_TAKEN: &str = "the exit of the process was already taken, and the child with it";

/// A spawned process owned from its spawn and ended when dropped, killed and waited for, so no failure after its spawn leaves it running unmarked.
pub struct OwnedProcess {
    child: Option<Child>,
    process_id: u32,
    label: String,
    end_marks: EndMarks,
    /// What a kill of it as a crash had left, which its end waits for.
    left_by_a_kill: LeftByAKill,
}

/// Where the processes of one owner mark a failed end, and every failed end they met, held whether or not its mark could be written.
#[derive(Clone)]
pub struct EndMarks {
    directory: PathBuf,
    failed: Arc<Mutex<Vec<FailedEnd>>>,
}

/// A process whose kill or wait failed: the label it was spawned under and its process id.
#[derive(Clone)]
pub struct FailedEnd {
    pub(super) label: String,
    pub(super) process_id: u32,
}

impl EndMarks {
    /// Marks written in the directory, no failed end met yet.
    pub fn in_directory(directory: &Path) -> Self {
        Self {
            directory: directory.to_path_buf(),
            failed: Arc::default(),
        }
    }

    /// Every failed end met so far, in the order met.
    pub(super) fn failed(&self) -> Vec<FailedEnd> {
        self.failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether a process that marks its failed end here is still owned by somebody.
    pub(super) fn has_a_process(&self) -> bool {
        Arc::strong_count(&self.failed) > 1
    }

    /// Holds the failed end, then writes to standard error, and to its mark in the directory, that it failed and why, a mark that cannot be written reported on standard error alone.
    fn mark(&self, failed: FailedEnd, failure: &io::Error) {
        let mark = format!(
            "the end of {}, process {}, failed, so it may have run on while its machine's data was kept: {failure}\n",
            failed.label, failed.process_id
        );
        let marked = self.directory.join(failed.mark_name());
        self.failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(failed);
        print_to_standard_error(mark.trim_end());
        if let Err(unwritten) = fs::write(&marked, mark) {
            print_to_standard_error(&format!("{}: {unwritten}", marked.display()));
        }
    }
}

impl FailedEnd {
    /// The name of the file that marks this failed end.
    pub(super) fn mark_name(&self) -> String {
        format!("{}-{}.{END_FAILED_EXTENSION}", self.label, self.process_id)
    }
}

impl OwnedProcess {
    /// The child process owned, failing the test once the wait for its exit took it.
    #[track_caller]
    pub fn child(&self) -> &Child {
        self.child.as_ref().expect(EXIT_TAKEN)
    }

    /// The child process owned, for the calls that change it, failing the test once the wait for its exit took it.
    #[track_caller]
    pub fn child_mut(&mut self) -> &mut Child {
        self.child.as_mut().expect(EXIT_TAKEN)
    }

    /// Closes the process's standard input, nothing once the wait for its exit took it.
    pub fn close_standard_input(&mut self) {
        if let Some(child) = self.child.as_mut() {
            drop(child.stdin.take());
        }
    }

    /// Kills the process with SIGKILL, what it had started and a kill that fails left to the end that follows, nothing once the wait for its exit took it.
    pub fn kill(&mut self) {
        if let Some(child) = self.child.as_mut() {
            drop(self.left_by_a_kill.kill(child));
        }
    }

    /// Spawns the command, owning the process in the value it returns, a failed end of it to be held and marked by the end marks under the label.
    #[track_caller]
    pub fn spawned(command: &mut Command, end_marks: &EndMarks, label: &str) -> Self {
        let child = command.spawn().unwrap();
        Self {
            process_id: child.id(),
            child: Some(child),
            label: label.to_owned(),
            end_marks: end_marks.clone(),
            left_by_a_kill: LeftByAKill::default(),
        }
    }

    /// The process's exit once it reaps within the bound, none when it ran on and was killed, the child handed to the wait, so a wait that fails is held, written to standard error and marked by the end marks.
    pub fn reaped_within(&mut self, within: Duration) -> io::Result<Option<ExitStatus>> {
        self.reaped_within_ending_by(within, sent_kill_signal)
    }

    /// The wait of `reaped_within`, the child that outlives the bound ended by the signal handed in.
    pub fn reaped_within_ending_by(
        &mut self,
        within: Duration,
        end_child: impl FnOnce(u32) -> io::Result<()>,
    ) -> io::Result<Option<ExitStatus>> {
        let child = self.child.take().expect(EXIT_TAKEN);
        let reaped = reaped_within_ending_by(child, within, end_child);
        if let Err(failure) = &reaped {
            self.marked_failed_end(failure);
        }
        reaped
    }

    /// The process's exit once it reaps within the bound, failing the test naming the process and the bound when it runs on or cannot be waited for.
    #[track_caller]
    pub fn exit_within(&mut self, within: Duration) -> ExitStatus {
        match self.reaped_within(within) {
            Ok(Some(status)) => status,
            Ok(None) => panic!("{} had not exited within {within:?}", self.label),
            Err(unwaited) => panic!(
                "the exit of {} could not be waited for: {unwaited}",
                self.label
            ),
        }
    }

    /// Kills the process and waits for it and for every program that it had started, never panicking: a kill or a wait that fails is held, written to standard error and marked by its end marks; a no-op once all of them have ended.
    pub fn end(&mut self) {
        let mut left = std::mem::take(&mut self.left_by_a_kill);
        self.end_through(|process| left.kill(process).and_then(|()| process.wait()));
        if let Err(failure) = left.ended_in_time() {
            self.marked_failed_end(&failure);
        }
    }

    /// Ends the process through the kill and wait handed in, never panicking: one that fails is held, written to standard error and marked by its end marks, and a process whose exit was taken is already ended.
    pub fn end_through(
        &mut self,
        kill_then_wait: impl FnOnce(&mut Child) -> io::Result<ExitStatus>,
    ) {
        let Some(child) = self.child.as_mut() else {
            return;
        };
        if let Err(failure) = kill_then_wait(child) {
            self.marked_failed_end(&failure);
        }
    }

    /// Holds the failed end of this process, writes it to standard error and marks it by the end marks under the process's label.
    fn marked_failed_end(&self, failure: &io::Error) {
        let failed = FailedEnd {
            label: self.label.clone(),
            process_id: self.process_id,
        };
        self.end_marks.mark(failed, failure);
    }
}

impl Drop for OwnedProcess {
    fn drop(&mut self) {
        self.end();
    }
}

/// How a fixture run as a child process ended: its exit and every byte it wrote to standard output.
pub struct FixtureRun {
    pub exit: ExitStatus,
    pub standard_output: Vec<u8>,
}

/// Runs an ignored fixture of the running test binary as a child process, the fixture variable naming it beside the variables handed in and its standard error sent where handed, requires the child to close its standard output within the bound and then to exit within the bound, ending it and failing the test when it does not, and returns how it ended.
#[track_caller]
pub fn fixture_run_within(
    fixture: &str,
    variables: &[(&str, &OsStr)],
    standard_error: Stdio,
    within: Duration,
) -> FixtureRun {
    let mut fixture_run = Command::new(std::env::current_exe().unwrap());
    fixture_run
        .args(["--exact", fixture, "--ignored", "--nocapture"])
        .env(FIXTURE_VARIABLE, fixture)
        .envs(variables.iter().copied())
        .stdin(Stdio::null())
        .stderr(standard_error);
    ran_within(fixture_run, &format!("the fixture {fixture}"), within)
}

/// Spawns the command, its standard output on a pipe only the child holds, requires the child to close that pipe within the bound and then to exit within the bound, ending it and failing the test when it does not, and returns how it ended.
#[track_caller]
fn ran_within(mut command: Command, named: &str, within: Duration) -> FixtureRun {
    let (only_the_child_writes, child_output) = io::pipe().unwrap();
    let mut child = command.stdout(child_output).spawn().unwrap();
    drop(command);
    let after = format!("{named} started");
    let ended = catch_unwind(AssertUnwindSafe(|| {
        written_until_the_stand_in_ended_within(only_the_child_writes, within, &after)
    }));
    let standard_output = ended.unwrap_or_else(|still_running| {
        if let Err(unended) = child.kill().and_then(|()| child.wait()) {
            print_unended(named, child.id(), &unended);
        }
        resume_unwind(still_running)
    });
    FixtureRun {
        exit: exited_within(child, named, within),
        standard_output,
    }
}

/// How the child exited, its exit taken through the handle that owns it within the bound, failing the test when its exit cannot be taken, or when it outlives the bound and is killed.
#[track_caller]
fn exited_within(child: Child, named: &str, within: Duration) -> ExitStatus {
    let process_id = child.id();
    match reaped_within(child, within) {
        Ok(Some(status)) => status,
        Ok(None) => panic!("{named} {OUTLIVED_ITS_OUTPUT} {within:?} later"),
        Err(unwaited) => {
            print_unended(named, process_id, &unwaited);
            panic!("the exit of {named}, process {process_id}, could not be waited for: {unwaited}")
        }
    }
}

/// Writes to standard error that the named process could not be ended, and why.
fn print_unended(named: &str, process_id: u32, unended: &io::Error) {
    print_to_standard_error(&format!(
        "{named}, process {process_id}, could not be ended: {unended}"
    ));
}

/// Requires that the pipe only a test's stand-in holds open closes within the bound, the sign the stand-in ended, failing the test when it stays open or cannot be read; read on a thread of its own so no signal is sent to any process.
#[track_caller]
pub fn require_stand_in_ended_within(
    only_the_stand_in_writes: PipeReader,
    within: Duration,
    after: &str,
) {
    drop(written_until_the_stand_in_ended_within(
        only_the_stand_in_writes,
        within,
        after,
    ));
}

/// Every byte written to the pipe only a test's stand-in holds open, read until it closes within the bound, the sign the stand-in ended, failing the test when it stays open or cannot be read; read on a thread of its own so no signal is sent to any process.
#[track_caller]
fn written_until_the_stand_in_ended_within(
    only_the_stand_in_writes: PipeReader,
    within: Duration,
    after: &str,
) -> Vec<u8> {
    let (closed, close_seen) = mpsc::channel();
    std::thread::spawn(move || {
        let mut written = Vec::new();
        let read = (&only_the_stand_in_writes).read_to_end(&mut written);
        drop(closed.send(read.map(|_bytes_read| written)));
    });
    match close_seen.recv_timeout(within) {
        Ok(Ok(written)) => written,
        Ok(Err(failure)) => panic!(
            "the stand-in's pipe could not be read after {after}, so whether the stand-in ended is unknown: {failure}"
        ),
        Err(RecvTimeoutError::Timeout) => {
            panic!("the stand-in still ran {within:?} after {after}")
        }
        Err(RecvTimeoutError::Disconnected) => {
            panic!("the thread reading the stand-in's pipe ended without an answer after {after}")
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    /// The shell a test's outliving child runs in.
    const SHELL: &str = "sh";
    /// A script that closes its standard output, then reads a standard input the test holds open, so the child outlives any bound with no sleep.
    const CLOSE_OUTPUT_THEN_READ_INPUT: &str = "exec >&-; read -r line";
    /// What the test calls its outliving child.
    const OUTLIVING_CHILD: &str = "the child that outlives its output";
    /// The bound the test hands the run: chosen, not measured, far above a shell's start.
    const EXIT_BOUND: Duration = Duration::from_secs(2);
    /// A script that exits at once with a status the test tells from success.
    const EXIT_WITH_THREE: &str = "exit 3";
    /// The status `EXIT_WITH_THREE` exits with.
    const THREE: i32 = 3;
    /// A bound a process that never exits runs out of at once.
    const RUNS_OUT_AT_ONCE: Duration = Duration::from_millis(1);
    /// What the test calls the processes it waits for.
    const WAITED_FOR: &str = "the waited-for process";
    /// What the planted signal failure says.
    const PLANTED_REFUSAL: &str = "the signal was refused";
    /// A directory no mark can be written in, so a failed end the test plants leaves no file.
    const UNWRITABLE_DIRECTORY: &str = "/dev/null";

    fn waited_for(script: &str, input: Stdio) -> OwnedProcess {
        OwnedProcess::spawned(
            Command::new(SHELL)
                .args(["-c", script])
                .stdin(input)
                .stderr(Stdio::null()),
            &EndMarks::in_directory(&std::env::temp_dir()),
            WAITED_FOR,
        )
    }

    #[test]
    fn harness_a_process_that_exits_is_waited_for_with_its_status() {
        let mut exiting = waited_for(EXIT_WITH_THREE, Stdio::null());

        assert_eq!(exiting.exit_within(EXIT_BOUND).code(), Some(THREE));
    }

    #[test]
    fn harness_a_process_that_outlives_the_bound_fails_the_test_naming_it_and_the_bound() {
        let (child_input, only_the_test_writes) = io::pipe().unwrap();
        let mut outliving = waited_for(CLOSE_OUTPUT_THEN_READ_INPUT, Stdio::from(child_input));

        let failure = catch_unwind(AssertUnwindSafe(|| outliving.exit_within(RUNS_OUT_AT_ONCE)))
            .unwrap_err()
            .downcast::<String>()
            .unwrap();

        assert_eq!(
            *failure,
            format!("{WAITED_FOR} had not exited within {RUNS_OUT_AT_ONCE:?}")
        );
        drop(only_the_test_writes);
    }

    #[test]
    fn harness_a_wait_that_runs_out_leaves_no_process_running() {
        let (child_input, mut only_the_test_writes) = io::pipe().unwrap();
        let mut outliving = waited_for(CLOSE_OUTPUT_THEN_READ_INPUT, Stdio::from(child_input));

        let reaped = outliving.reaped_within(RUNS_OUT_AT_ONCE).unwrap();

        assert_eq!(reaped, None);
        assert_eq!(
            only_the_test_writes
                .write_all(b"\n")
                .map_err(|unwritten| unwritten.kind()),
            Err(io::ErrorKind::BrokenPipe),
            "{WAITED_FOR} still reads its standard input"
        );
    }

    #[test]
    fn harness_a_process_whose_exit_was_taken_is_closed_killed_and_ended_without_failing() {
        let mut exiting = waited_for(EXIT_WITH_THREE, Stdio::piped());
        exiting.exit_within(EXIT_BOUND);

        exiting.close_standard_input();
        exiting.kill();
        exiting.end();
    }

    #[test]
    fn harness_a_wait_whose_signal_cannot_be_sent_holds_and_marks_the_failed_end() {
        let (child_input, only_the_test_writes) = io::pipe().unwrap();
        let end_marks = EndMarks::in_directory(Path::new(UNWRITABLE_DIRECTORY));
        let mut outliving = OwnedProcess::spawned(
            Command::new(SHELL)
                .args(["-c", CLOSE_OUTPUT_THEN_READ_INPUT])
                .stdin(Stdio::from(child_input))
                .stderr(Stdio::null()),
            &end_marks,
            WAITED_FOR,
        );
        let process_id = outliving.child().id();

        let failure = outliving
            .reaped_within_ending_by(RUNS_OUT_AT_ONCE, |_process_id| {
                Err(io::Error::other(PLANTED_REFUSAL))
            })
            .unwrap_err();

        assert!(failure.to_string().contains(PLANTED_REFUSAL), "{failure}");
        assert_eq!(
            end_marks
                .failed()
                .iter()
                .map(|failed| (failed.label.as_str(), failed.process_id))
                .collect::<Vec<_>>(),
            [(WAITED_FOR, process_id)]
        );
        drop(only_the_test_writes);
    }

    #[test]
    fn harness_a_child_that_closes_its_standard_output_and_does_not_exit_fails_the_test_within_the_bound_and_is_ended()
     {
        let (child_input, only_the_test_writes) = io::pipe().unwrap();
        let mut outliving = Command::new(SHELL);
        outliving
            .args(["-c", CLOSE_OUTPUT_THEN_READ_INPUT])
            .stdin(child_input)
            .stderr(Stdio::null());
        let (answered, answer) = mpsc::channel();
        std::thread::spawn(move || {
            let ran = catch_unwind(AssertUnwindSafe(|| {
                ran_within(outliving, OUTLIVING_CHILD, EXIT_BOUND)
            }));
            drop(answered.send(ran.err().map(|panicked| {
                panicked
                    .downcast::<String>()
                    .map_or_else(|_unworded| String::new(), |worded| *worded)
            })));
        });

        let failure = answer
            .recv_timeout(EXIT_BOUND + STAND_IN_ENDED_WITHIN)
            .unwrap_or_else(|unanswered| {
                panic!(
                    "the run of {OUTLIVING_CHILD} did not end within {:?}: {unanswered}",
                    EXIT_BOUND + STAND_IN_ENDED_WITHIN
                )
            })
            .unwrap_or_else(|| panic!("the run of {OUTLIVING_CHILD} did not fail the test"));

        assert!(
            failure.contains(&format!("{OUTLIVING_CHILD} {OUTLIVED_ITS_OUTPUT}")),
            "{failure}"
        );
        assert_eq!(
            (&only_the_test_writes)
                .write_all(b"\n")
                .map_err(|unwritten| unwritten.kind()),
            Err(io::ErrorKind::BrokenPipe),
            "{OUTLIVING_CHILD} still reads its standard input"
        );
    }
}
