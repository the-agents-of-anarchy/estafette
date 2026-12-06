#[path = "common/bounded_command.rs"]
mod bounded_command;
#[path = "common/bounded_lines.rs"]
mod bounded_lines;

use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use bounded_command::{
    COMMAND_ENDS_WITHIN, OutputWithinBound, reaped_within, wait_with_output_within,
};
use bounded_lines::first_lines_within;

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

        let ended = reaped_within(&mut child, Duration::from_nanos(budget)).unwrap();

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
        let mut child = Command::new(COPIES_INPUT)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();

        let ended = reaped_within(&mut child, RUNS_OUT_AT_ONCE);

        assert!(matches!(ended, Ok(None)), "{ended:?}");
        return;
    }

    let this_test = std::thread::current().name().unwrap().to_owned();
    let rerun = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &this_test])
        .env(RUNS_WITH_NO_SIGNAL_COMMAND_ON_THE_PATH, "1")
        .env("PATH", EMPTY_SEARCH_PATH)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert!(
        rerun.status.success(),
        "{}{}",
        String::from_utf8_lossy(&rerun.stdout),
        String::from_utf8_lossy(&rerun.stderr)
    );
}

#[test]
fn harness_the_first_lines_of_a_pipe_come_back_with_their_line_ends_at_most_the_count() {
    let (mut child, held_by_the_test) = shell_reading_a_held_input(WRITES_TWO_LINES).unwrap();

    let first = first_lines_within(child.stdout.take().unwrap(), 1, COMMAND_ENDS_WITHIN).unwrap();

    assert_eq!(first, ["one\n"]);
    drop(held_by_the_test);
}

#[test]
fn harness_a_pipe_that_closes_short_of_the_count_gives_the_lines_it_wrote() {
    let (mut child, held_by_the_test) = shell_reading_a_held_input(WRITES_TWO_LINES).unwrap();

    let all = first_lines_within(child.stdout.take().unwrap(), 5, COMMAND_ENDS_WITHIN).unwrap();

    assert_eq!(all, ["one\n", "two\n"]);
    drop(held_by_the_test);
}

#[test]
fn harness_a_pipe_that_stays_open_short_of_the_count_fails_naming_the_count_and_the_bound() {
    let (mut child, held_by_the_test) =
        shell_reading_a_held_input(WRITES_ONE_LINE_THEN_READS_INPUT).unwrap();

    let failure = first_lines_within(child.stdout.take().unwrap(), 2, LINE_BOUND).unwrap_err();

    assert_eq!(
        failure.to_string(),
        format!("the pipe had not written 2 lines nor closed within {LINE_BOUND:?}")
    );
    drop(held_by_the_test);
}
