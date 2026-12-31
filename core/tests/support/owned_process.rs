use std::ffi::OsStr;
use std::fs;
use std::io::{self, PipeReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::bounded_command::sent_kill_signal;
use super::close_standard_input::close_standard_input;
use super::print_to_standard_error;
use super::started_program::test_home::{ProgramsOfAHome, TestHome};
use super::started_program::{SEEN_WITHIN, StartedProgram, started_by};
use super::this_process_directory::fresh_directory_of_this_process_in;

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

/// A started program whose failed end is held and marked beside the run records of its machine.
pub struct OwnedProcess {
    program: StartedProgram,
    label: String,
    end_marks: EndMarks,
}

/// Where the processes of one owner mark a failed end, and every failed end they met, held whether or not its mark could be written.
#[derive(Clone)]
pub struct EndMarks {
    directory: PathBuf,
    failed: Arc<Mutex<Vec<FailedEnd>>>,
    /// The processes that mark a failed end here and whose end was not seen yet.
    programs: ProgramsOfAHome,
}

/// A process whose kill or wait failed: the label it was spawned under and its process id.
#[derive(Clone)]
pub struct FailedEnd {
    pub(super) label: String,
    pub(super) process_id: u32,
}

impl EndMarks {
    /// Marks written in the directory for the programs of a home, no failed end met yet.
    pub fn in_directory(directory: &Path, programs: &ProgramsOfAHome) -> Self {
        Self {
            directory: directory.to_path_buf(),
            failed: Arc::default(),
            programs: programs.clone(),
        }
    }

    /// Every failed end met so far, in the order met.
    pub(super) fn failed(&self) -> Vec<FailedEnd> {
        self.failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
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
    /// The program owned.
    pub const fn child(&self) -> &StartedProgram {
        &self.program
    }

    /// The program owned, for the calls that change it.
    pub const fn child_mut(&mut self) -> &mut StartedProgram {
        &mut self.program
    }

    /// Closes the process's standard input, nothing once the wait for its exit took it.
    pub fn close_standard_input(&mut self) {
        if !self.program.is_over() {
            close_standard_input(&mut self.program);
        }
    }

    /// Kills the process with SIGKILL, what it had started and a kill that fails kept for the end that follows, nothing once the wait for its exit took it.
    pub fn kill(&mut self) {
        self.program.kill();
    }

    /// Spawns the command, owning the process in the value it returns, a failed end of it to be held and marked by the end marks under the label.
    #[track_caller]
    pub fn spawned(command: &mut Command, end_marks: &EndMarks, label: &str) -> Self {
        let program = StartedProgram::spawned(command, label, &end_marks.programs).unwrap();
        Self {
            program,
            label: label.to_owned(),
            end_marks: end_marks.clone(),
        }
    }

    /// The process's exit once it reaps within the bound, none when it ran on and was killed, once every program that it had started has ended too, a wait that fails being held, written to standard error and marked by the end marks.
    pub fn reaped_within(&mut self, within: Duration) -> io::Result<Option<ExitStatus>> {
        self.reaped_within_ending_by(within, sent_kill_signal)
    }

    /// The wait of `reaped_within`, the child that outlives the bound ended by the signal handed in.
    pub fn reaped_within_ending_by(
        &mut self,
        within: Duration,
        end_child: impl FnOnce(u32) -> io::Result<()>,
    ) -> io::Result<Option<ExitStatus>> {
        let reaped = self
            .program
            .exit_within_by(started_by, within, end_child, SEEN_WITHIN);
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
        self.end_through(StartedProgram::end);
    }

    /// Ends the process through the end handed in, never panicking: one that fails is held, written to standard error and marked by its end marks, and a process whose exit was taken is already ended.
    pub fn end_through(&mut self, end: impl FnOnce(&mut StartedProgram) -> io::Result<()>) {
        if self.program.is_over() {
            return;
        }
        if let Err(failure) = end(&mut self.program) {
            self.marked_failed_end(&failure);
        }
    }

    /// Holds the failed end of this process, writes it to standard error and marks it by the end marks under the process's label.
    fn marked_failed_end(&self, failure: &io::Error) {
        let failed = FailedEnd {
            label: self.label.clone(),
            process_id: self.program.id(),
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

/// A home for a program that keeps no file, in the temporary directory.
pub fn home_of_a_stand_in() -> TestHome {
    TestHome::at(
        fresh_directory_of_this_process_in(&std::env::temp_dir(), "estafette-stand-in").unwrap(),
    )
}

/// Spawns the command, its standard output on a pipe only the child holds, requires the child to close that pipe within the bound and then to exit within the bound, ending it and failing the test when it does not, and returns how it ended.
#[track_caller]
fn ran_within(mut command: Command, named: &str, within: Duration) -> FixtureRun {
    let (only_the_child_writes, child_output) = io::pipe().unwrap();
    let home = home_of_a_stand_in();
    let child =
        StartedProgram::spawned(command.stdout(child_output), named, &home.programs).unwrap();
    drop(command);
    let after = format!("{named} started");
    let standard_output =
        written_until_the_stand_in_ended_within(only_the_child_writes, within, &after);
    FixtureRun {
        exit: exited_within(child, named, within),
        standard_output,
    }
}

/// How the child exited, its exit taken through the handle that owns it within the bound, failing the test when its exit cannot be taken, or when it outlives the bound and is killed.
#[track_caller]
fn exited_within(mut child: StartedProgram, named: &str, within: Duration) -> ExitStatus {
    match child.exit_within(within) {
        Ok(Some(status)) => status,
        Ok(None) => panic!("{named} {OUTLIVED_ITS_OUTPUT} {within:?} later"),
        Err(unwaited) => panic!("the exit of {named} could not be waited for: {unwaited}"),
    }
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
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use super::super::over_after_what_it_started::{
        RUNS_UNTIL_KILLED, assert_over_after_what_it_started,
    };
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

    fn waited_for(home: &TestHome, script: &str, input: Stdio) -> OwnedProcess {
        OwnedProcess::spawned(
            Command::new(SHELL)
                .args(["-c", script])
                .stdin(input)
                .stderr(Stdio::null()),
            &EndMarks::in_directory(home, &home.programs),
            WAITED_FOR,
        )
    }

    #[test]
    fn harness_a_process_that_exits_is_waited_for_with_its_status() {
        let home = home_of_a_stand_in();
        let mut exiting = waited_for(&home, EXIT_WITH_THREE, Stdio::null());

        assert_eq!(exiting.exit_within(EXIT_BOUND).code(), Some(THREE));
    }

    #[test]
    fn harness_a_process_that_outlives_the_bound_fails_the_test_naming_it_and_the_bound() {
        let (child_input, only_the_test_writes) = io::pipe().unwrap();
        let home = home_of_a_stand_in();
        let mut outliving = waited_for(
            &home,
            CLOSE_OUTPUT_THEN_READ_INPUT,
            Stdio::from(child_input),
        );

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
        let home = home_of_a_stand_in();
        let mut outliving = waited_for(
            &home,
            CLOSE_OUTPUT_THEN_READ_INPUT,
            Stdio::from(child_input),
        );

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
        let home = home_of_a_stand_in();
        let mut exiting = waited_for(&home, EXIT_WITH_THREE, Stdio::piped());
        exiting.exit_within(EXIT_BOUND);

        exiting.close_standard_input();
        exiting.kill();
        exiting.end();
    }

    #[test]
    fn harness_the_end_of_an_owned_process_is_over_only_once_what_it_had_started_has_ended() {
        let home = home_of_a_stand_in();
        let mut leaving = waited_for(
            &home,
            &format!("{RUNS_UNTIL_KILLED} & exec cat"),
            Stdio::piped(),
        );

        assert_over_after_what_it_started(leaving.child().id(), || leaving.end());
    }

    #[test]
    fn harness_a_kill_in_the_middle_of_a_test_whose_look_failed_is_held_and_marked_at_the_end() {
        let home = home_of_a_stand_in();
        let end_marks = EndMarks::in_directory(Path::new(UNWRITABLE_DIRECTORY), &home.programs);
        let mut killed = OwnedProcess::spawned(
            Command::new(SHELL)
                .args(["-c", CLOSE_OUTPUT_THEN_READ_INPUT])
                .stdin(Stdio::piped()),
            &end_marks,
            WAITED_FOR,
        );

        killed
            .child_mut()
            .kill_looking_by(|_process_id| Err(io::Error::other(PLANTED_REFUSAL)));
        killed.end();

        assert_eq!(end_marks.failed().len(), 1);
    }

    #[test]
    fn harness_a_wait_whose_signal_cannot_be_sent_holds_and_marks_the_failed_end() {
        let (child_input, only_the_test_writes) = io::pipe().unwrap();
        let home = home_of_a_stand_in();
        let end_marks = EndMarks::in_directory(Path::new(UNWRITABLE_DIRECTORY), &home.programs);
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
