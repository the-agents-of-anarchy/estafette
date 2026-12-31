#[path = "common/bounded_command.rs"]
mod bounded_command;
#[path = "common/bounded_lines.rs"]
mod bounded_lines;
#[path = "common/fresh_directory.rs"]
mod fresh_directory;
#[cfg(test)]
#[path = "common/started_program.rs"]
mod started_program;
#[path = "common/this_process_directory.rs"]
mod this_process_directory;

use std::io::{self, Read, Write};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use bounded_command::{
    COMMAND_ENDS_WITHIN, OutputWithinBound, reaped_within, reaped_within_ending_by,
    sent_kill_signal, wait_with_output_within,
};
use bounded_lines::first_lines_within;
use started_program::StartedProgram;
use started_program::test_home::TestHome;
use this_process_directory::fresh_directory_of_this_process_in;

/// The shell the tests' commands run in.
const SHELL: &str = "sh";
/// A script that writes one line to each stream and exits with a status the test tells from success.
const WRITES_BOTH_STREAMS_AND_EXITS_WITH_THREE: &str = "echo out; echo err >&2; exit 3";
/// The status `WRITES_BOTH_STREAMS_AND_EXITS_WITH_THREE` exits with.
const THREE: i32 = 3;
/// A script that reads a standard input the test holds open, so the child outlives any bound with no sleep.
const READ_INPUT: &str = "read -r line";
/// A script that closes both its output streams, then reads a standard input the test holds open.
const CLOSE_OUTPUT_THEN_READ_INPUT: &str = "exec >&- 2>&-; read -r line";
/// A bound a child that closed its output and never exits runs out of, far above a shell's start.
const EXIT_BOUND: Duration = Duration::from_secs(2);
/// A script that writes two lines and exits.
const WRITES_TWO_LINES: &str = "echo one; echo two";
/// A script that writes one line, then reads a standard input the test holds open.
const WRITES_ONE_LINE_THEN_READS_INPUT: &str = "echo one; read -r line";
/// A bound a pipe that stays open runs out of before the test could tell, far above a shell's first line.
const LINE_BOUND: Duration = Duration::from_secs(2);
/// A bound a process that never exits runs out of at once.
const RUNS_OUT_AT_ONCE: Duration = Duration::from_millis(1);
/// A script that writes one line and exits with a status the test tells from success.
const WRITES_ONE_LINE_THEN_EXITS_WITH_THREE: &str = "echo one; exit 3";
/// How many budgets, from none up by a nanosecond each, a child that has exited is waited on.
const BUDGETS: u64 = 40;
/// The variable that makes the test of the missing signal command run its body instead of starting itself.
const RUNS_WITH_NO_SIGNAL_COMMAND_ON_THE_PATH: &str =
    "ESTAFETTE_TEST_RUNS_WITH_NO_SIGNAL_COMMAND_ON_THE_PATH";
/// A search path that holds no command.
const EMPTY_SEARCH_PATH: &str = "/nonexistent";
/// A command that copies a standard input the test holds open, by its absolute path since the search path holds nothing, so the child outlives any bound.
const COPIES_INPUT: &str = "/bin/cat";
/// The shell by its absolute path, for the runs whose search path holds nothing.
const SHELL_BY_PATH: &str = "/bin/sh";
/// The variable that makes the test of the kill signal's standard error run its body instead of starting itself.
const RUNS_WITH_THE_STANDARD_ERROR_OF_A_REFUSED_SIGNAL: &str =
    "ESTAFETTE_TEST_RUNS_WITH_THE_STANDARD_ERROR_OF_A_REFUSED_SIGNAL";
/// What the planted signal failure says.
const PLANTED_REFUSAL: &str = "the signal was refused";
/// A bound within which a signal that cannot be sent must end the wait: chosen, not measured, far above the signal's own wait for the child's report and far below a child that never ends.
const SIGNAL_REFUSED_WITHIN: Duration = Duration::from_secs(10);
/// A bound a child reading a standard input the wait holds open runs out of, far above the instant a closed input would end it.
const INPUT_HELD_BOUND: Duration = Duration::from_millis(200);

/// A shell running the script with the read end of a pipe as its standard input, and the write end only the test holds.
fn shell_reading_a_held_input(script: &str) -> io::Result<(Child, io::PipeWriter)> {
    let (child_input, held_by_the_test) = io::pipe()?;
    let child = Command::new(SHELL)
        .args(["-c", script])
        .stdin(child_input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    Ok((child, held_by_the_test))
}

fn require_ended_by_the_failure(mut held_by_the_test: io::PipeWriter) {
    assert_eq!(
        held_by_the_test
            .write_all(b"\n")
            .map_err(|unwritten| unwritten.kind()),
        Err(io::ErrorKind::BrokenPipe),
        "the child still reads its standard input"
    );
}

#[test]
fn harness_a_command_that_ends_gives_its_status_and_both_streams() {
    let output = Command::new(SHELL)
        .args(["-c", WRITES_BOTH_STREAMS_AND_EXITS_WITH_THREE])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(output.status.code(), Some(THREE));
    assert_eq!(output.stdout, b"out\n");
    assert_eq!(output.stderr, b"err\n");
}

#[test]
fn harness_a_command_that_outlives_the_bound_fails_naming_the_bound_and_is_ended() {
    let (child, held_by_the_test) = shell_reading_a_held_input(READ_INPUT).unwrap();
    let child_id = child.id();

    let failure = wait_with_output_within(child, RUNS_OUT_AT_ONCE).unwrap_err();

    assert_eq!(
        failure.to_string(),
        format!(
            "process {child_id} had not closed its standard output within {RUNS_OUT_AT_ONCE:?}"
        )
    );
    require_ended_by_the_failure(held_by_the_test);
}

#[test]
fn harness_a_child_that_closes_its_output_and_outlives_the_bound_fails_naming_its_exit_and_is_ended()
 {
    let (child, held_by_the_test) =
        shell_reading_a_held_input(CLOSE_OUTPUT_THEN_READ_INPUT).unwrap();
    let child_id = child.id();

    let failure = wait_with_output_within(child, EXIT_BOUND).unwrap_err();

    assert_eq!(
        failure.to_string(),
        format!("process {child_id} had not exited within {EXIT_BOUND:?}")
    );
    require_ended_by_the_failure(held_by_the_test);
}

/// Runs the test that calls it again as the only test of a child test binary, the variable set so that its body runs and the environment as handed in, failing unless exactly one test ran and passed.
fn rerun_of_this_test(variable: &str, environment: &[(&str, &str)]) -> io::Result<Output> {
    let this_test = std::thread::current()
        .name()
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("the thread of this test has no name"))?;
    let rerun = Command::new(std::env::current_exe()?)
        .args(["--exact", &this_test])
        .env(variable, "1")
        .envs(environment.iter().copied())
        .output_within(COMMAND_ENDS_WITHIN)?;
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&rerun.stdout),
        String::from_utf8_lossy(&rerun.stderr)
    );
    if !rerun.status.success() {
        return Err(io::Error::other(report));
    }
    if !(report.contains("running 1 test") && report.contains("1 passed")) {
        return Err(io::Error::other(format!(
            "the rerun did not run exactly the one test: {report}"
        )));
    }
    Ok(rerun)
}

#[test]
fn harness_a_child_that_has_exited_is_never_a_failure_whatever_budget_the_wait_has_left() {
    for budget in 0..BUDGETS {
        let mut child = Command::new(SHELL)
            .args(["-c", WRITES_ONE_LINE_THEN_EXITS_WITH_THREE])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_end(&mut Vec::new())
            .unwrap();

        let ended = reaped_within(child, Duration::from_nanos(budget)).unwrap();

        assert_eq!(
            ended.and_then(|status| status.code()),
            Some(THREE),
            "wait with {budget} ns"
        );
    }
}

#[test]
fn harness_a_wait_that_runs_out_ends_the_child_with_no_signal_command_on_the_path() {
    if std::env::var_os(RUNS_WITH_NO_SIGNAL_COMMAND_ON_THE_PATH).is_some() {
        let child = Command::new(COPIES_INPUT)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();

        let ended = reaped_within(child, RUNS_OUT_AT_ONCE);

        assert!(matches!(ended, Ok(None)), "{ended:?}");
        return;
    }

    rerun_of_this_test(
        RUNS_WITH_NO_SIGNAL_COMMAND_ON_THE_PATH,
        &[("PATH", EMPTY_SEARCH_PATH)],
    )
    .unwrap();
}

#[test]
fn harness_a_signal_that_cannot_be_sent_to_a_running_child_fails_naming_the_process_and_the_bound_at_once()
 {
    let (child, held_by_the_test) = shell_reading_a_held_input(READ_INPUT).unwrap();
    let child_id = child.id();
    let asked = Instant::now();

    let failure = reaped_within_ending_by(child, RUNS_OUT_AT_ONCE, |_process_id| {
        Err(io::Error::other(PLANTED_REFUSAL))
    })
    .unwrap_err();

    assert!(
        asked.elapsed() < SIGNAL_REFUSED_WITHIN,
        "the wait took {:?}",
        asked.elapsed()
    );
    assert_eq!(
        failure.to_string(),
        format!(
            "process {child_id} had not exited within {RUNS_OUT_AT_ONCE:?}, and it could not be ended: {PLANTED_REFUSAL}"
        )
    );
    drop(held_by_the_test);
}

#[test]
fn harness_a_wait_holds_the_childs_standard_input_open_until_the_bound_runs_out() {
    let child = Command::new(SHELL)
        .args(["-c", READ_INPUT])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();

    let ended = reaped_within(child, INPUT_HELD_BOUND).unwrap();

    assert_eq!(ended, None);
}

#[test]
fn harness_a_signal_the_system_refuses_writes_nothing_to_the_callers_standard_error() {
    if std::env::var_os(RUNS_WITH_THE_STANDARD_ERROR_OF_A_REFUSED_SIGNAL).is_some() {
        let mut ended_child = Command::new(SHELL_BY_PATH)
            .args(["-c", WRITES_ONE_LINE_THEN_EXITS_WITH_THREE])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let ended_child_id = ended_child.id();
        ended_child.wait().unwrap();

        let refused = sent_kill_signal(ended_child_id);

        assert!(refused.is_err());
        return;
    }

    let rerun = rerun_of_this_test(RUNS_WITH_THE_STANDARD_ERROR_OF_A_REFUSED_SIGNAL, &[]).unwrap();

    assert_eq!(String::from_utf8_lossy(&rerun.stderr), "");
}

/// A home for the shell whose lines a test reads.
fn home_of_a_shell() -> io::Result<TestHome> {
    fresh_directory_of_this_process_in(&std::env::temp_dir(), "estafette-first-lines")
        .map(TestHome::at)
}

/// A shell running the script in the home, its standard input held open and its standard output to be read by the test.
fn shell_that_writes_lines(home: &TestHome, script: &str) -> io::Result<StartedProgram> {
    StartedProgram::spawned(
        Command::new(SHELL)
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped()),
        "the shell",
        &home.programs,
    )
}

#[test]
fn harness_the_first_lines_of_a_pipe_come_back_with_their_line_ends_at_most_the_count() {
    let home = home_of_a_shell().unwrap();
    let mut shell = shell_that_writes_lines(&home, WRITES_TWO_LINES).unwrap();

    let output = shell.standard_output.take().unwrap();
    let first = first_lines_within(output, 1, COMMAND_ENDS_WITHIN).unwrap();

    assert_eq!(first, ["one\n"]);
}

#[test]
fn harness_a_pipe_that_closes_short_of_the_count_gives_the_lines_it_wrote() {
    let home = home_of_a_shell().unwrap();
    let mut shell = shell_that_writes_lines(&home, WRITES_TWO_LINES).unwrap();

    let output = shell.standard_output.take().unwrap();
    let all = first_lines_within(output, 5, COMMAND_ENDS_WITHIN).unwrap();

    assert_eq!(all, ["one\n", "two\n"]);
}

#[test]
fn harness_a_pipe_that_stays_open_short_of_the_count_fails_naming_the_count_and_the_bound() {
    let home = home_of_a_shell().unwrap();
    let mut shell = shell_that_writes_lines(&home, WRITES_ONE_LINE_THEN_READS_INPUT).unwrap();

    let output = shell.standard_output.take().unwrap();
    let failure = first_lines_within(output, 2, LINE_BOUND).unwrap_err();

    assert_eq!(
        failure.to_string(),
        format!("the pipe had not written 2 lines nor closed within {LINE_BOUND:?}")
    );
}
