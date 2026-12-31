use std::io::{self, Read};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How long a command a test runs may take to end: chosen, not measured, far above any command of the binary that serves nothing.
pub const COMMAND_ENDS_WITHIN: Duration = Duration::from_secs(60);

/// The system command that sends a signal to a process.
pub const SIGNAL_COMMAND: &str = "kill";
/// The system shell by its absolute path, whose own signal command needs no search path.
const KILL_SHELL: &str = "/bin/sh";
/// The flag of the signal command that names the signal no handler can refuse.
const KILL_SIGNAL_FLAG: &str = "-KILL";
/// The number of the signal no handler can refuse.
const KILL_SIGNAL_NUMBER: i32 = 9;
/// How long the thread that owns a child may take to report its end once the kill signal was sent or refused: chosen, not measured, far above the instant a killed or already ended child reports in.
const REPORT_AFTER_THE_SIGNAL_WITHIN: Duration = Duration::from_secs(1);
/// What an exit wait fails with when the thread waiting for the child ended without reporting.
const WAITER_ENDED_UNANSWERED: &str = "the thread waiting for the child ended without an answer";

/// What a stream's reader thread sends once its pipe closes: every byte it read, or why it could not read.
pub type StreamRead = io::Result<Vec<u8>>;

/// A command whose output a test reads once it ends, with the end held to a bound.
pub trait OutputWithinBound {
    /// Runs the command with no standard input and both output streams captured, failing naming the process and the bound, and ending the process, when it outlives the bound.
    fn output_within(&mut self, within: Duration) -> io::Result<Output>;

    /// Runs the command on the streams it was given, whose bytes are in the output where they are piped, with the end of `output_within`.
    fn ended_within(&mut self, within: Duration) -> io::Result<Output>;
}

impl OutputWithinBound for Command {
    fn output_within(&mut self, within: Duration) -> io::Result<Output> {
        self.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .ended_within(within)
    }

    fn ended_within(&mut self, within: Duration) -> io::Result<Output> {
        wait_with_output_within(self.spawn()?, within)
    }
}

/// Every byte the child wrote to its piped streams and its exit, all within the bound, failing naming the process, the stream or the exit and the bound, and ending the child, when one outlives it.
pub fn wait_with_output_within(mut child: Child, within: Duration) -> io::Result<Output> {
    let asked = Instant::now();
    let process_id = child.id();
    let standard_output = read_on_a_thread(child.stdout.take());
    let standard_error = read_on_a_thread(child.stderr.take());
    let stdout = match closed_by(
        &standard_output,
        "standard output",
        process_id,
        asked,
        within,
    ) {
        Ok(read) => read?,
        Err(outlived) => return Err(ended_after_outliving_the_bound(child, &outlived)),
    };
    let stderr = match closed_by(&standard_error, "standard error", process_id, asked, within) {
        Ok(read) => read?,
        Err(outlived) => return Err(ended_after_outliving_the_bound(child, &outlived)),
    };
    let status = exited_by(child, asked, within)?;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// The child's exit once it reaps within the bound counted from the start of the wait, failing naming the process and the bound, and ending the child, when it outlives it.
fn exited_by(child: Child, asked: Instant, within: Duration) -> io::Result<ExitStatus> {
    let process_id = child.id();
    reaped_within(child, within.saturating_sub(asked.elapsed()))?.ok_or_else(|| {
        io::Error::other(format!(
            "process {process_id} had not exited within {within:?}"
        ))
    })
}

/// The child's exit once the thread that owns the child reaps it within the bound, a child that has exited never failing the wait, none when the bound runs out first and the kill signal ended the child, failing naming the process and the bound when the signal cannot be sent to a child that runs on, its standard input held open meanwhile.
pub fn reaped_within(child: Child, within: Duration) -> io::Result<Option<ExitStatus>> {
    reaped_within_ending_by(child, within, sent_kill_signal)
}

/// The wait of `reaped_within`, the child that outlives the bound ended by the signal handed in, which is given the child's process id.
pub fn reaped_within_ending_by(
    mut child: Child,
    within: Duration,
    end_child: impl FnOnce(u32) -> io::Result<()>,
) -> io::Result<Option<ExitStatus>> {
    if let Some(exited) = child.try_wait()? {
        return Ok(Some(exited));
    }
    let process_id = child.id();
    let held_standard_input = child.stdin.take();
    let (reaped, reaping) = mpsc::channel();
    std::thread::spawn(move || drop(reaped.send(child.wait())));
    let exit = match reaping.recv_timeout(within) {
        Ok(exit) => exit.map(Some),
        Err(RecvTimeoutError::Timeout) => {
            ended_after_the_bound(process_id, within, &reaping, end_child)
        }
        Err(RecvTimeoutError::Disconnected) => Err(io::Error::other(WAITER_ENDED_UNANSWERED)),
    };
    drop(held_standard_input);
    exit
}

/// The exit of a child the bound ran out on, none when the kill signal ended it and its own exit when it ended before the signal reached it, failing naming the process and the bound when it runs on.
fn ended_after_the_bound(
    process_id: u32,
    within: Duration,
    reaping: &Receiver<io::Result<ExitStatus>>,
    end_child: impl FnOnce(u32) -> io::Result<()>,
) -> io::Result<Option<ExitStatus>> {
    if let Ok(exit) = reaping.try_recv() {
        return exit.map(Some);
    }
    let signal_sent = end_child(process_id);
    match reaping.recv_timeout(REPORT_AFTER_THE_SIGNAL_WITHIN) {
        Ok(exit) => {
            let exit = exit?;
            let killed = signal_sent.is_ok() && exit.signal() == Some(KILL_SIGNAL_NUMBER);
            Ok((!killed).then_some(exit))
        }
        Err(RecvTimeoutError::Timeout) => Err(io::Error::other(match signal_sent {
            Err(unsent) => format!(
                "process {process_id} had not exited within {within:?}, and it could not be ended: {unsent}"
            ),
            Ok(()) => format!(
                "process {process_id} had not exited within {within:?}, and it had not ended {REPORT_AFTER_THE_SIGNAL_WITHIN:?} after the kill signal"
            ),
        })),
        Err(RecvTimeoutError::Disconnected) => Err(io::Error::other(WAITER_ENDED_UNANSWERED)),
    }
}

/// Sends SIGKILL to the process through the system shell's own signal command, so no search path decides whether it can be sent, its standard error discarded and its outcome judged by its exit status, or why it could not be sent.
pub fn sent_kill_signal(process_id: u32) -> io::Result<()> {
    let script = format!("{SIGNAL_COMMAND} {KILL_SIGNAL_FLAG} \"$0\"");
    let status = Command::new(KILL_SHELL)
        .args(["-c", &script, &process_id.to_string()])
        .stderr(Stdio::null())
        .status()?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| io::Error::other(format!("{KILL_SHELL} -c {script} {process_id}: {status}")))
}

/// A thread that reads the pipe to its close, none standing for a stream the child was not given a pipe for.
pub fn read_on_a_thread(pipe: Option<impl Read + Send + 'static>) -> Receiver<StreamRead> {
    let (closed, close_seen) = mpsc::channel();
    std::thread::spawn(move || {
        let mut written = Vec::new();
        let read = pipe.map_or(Ok(0), |mut open| open.read_to_end(&mut written));
        drop(closed.send(read.map(|_bytes_read| written)));
    });
    close_seen
}

/// Every byte the stream held once its pipe closed within the bound counted from the start of the wait, or what the stream had not done by the bound when it stays open.
pub fn closed_by(
    stream: &Receiver<StreamRead>,
    named: &str,
    process_id: u32,
    asked: Instant,
    within: Duration,
) -> Result<StreamRead, String> {
    match stream.recv_timeout(within.saturating_sub(asked.elapsed())) {
        Ok(read) => Ok(read),
        Err(RecvTimeoutError::Timeout) => {
            Err(format!("had not closed its {named} within {within:?}"))
        }
        Err(RecvTimeoutError::Disconnected) => Ok(Err(io::Error::other(format!(
            "the thread reading the {named} of process {process_id} ended without an answer"
        )))),
    }
}

/// The failure naming the process and what it had not done by the bound, after the child is killed and reaped, saying so too when it cannot be ended.
fn ended_after_outliving_the_bound(child: Child, outlived: &str) -> io::Error {
    let failure = format!("process {} {outlived}", child.id());
    match reaped_within(child, Duration::ZERO) {
        Ok(_ended) => io::Error::other(failure),
        Err(unended) => io::Error::other(format!("{failure}; {unended}")),
    }
}
