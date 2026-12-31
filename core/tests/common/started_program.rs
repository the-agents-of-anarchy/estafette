//! The one way to end a program that a test started: with every program that it had started, each waited for and named where it runs on.

use std::io::{self, Write};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus};
use std::time::{Duration, Instant};

use super::bounded_command::{
    COMMAND_ENDS_WITHIN, OutputWithinBound, SIGNAL_COMMAND, reaped_within_ending_by,
    sent_kill_signal,
};
use listed_processes::{ListedProcess, PROCESS_STATUS_PROGRAM, listed_processes};
use test_home::{PlaceInAHome, ProgramsOfAHome};

#[path = "listed_processes.rs"]
pub mod listed_processes;
#[path = "test_home.rs"]
pub mod test_home;

/// How long a program may take to stop, to be gone once it was killed, and what it had started to end by itself after it: chosen, not measured, far above each.
const SEEN_WITHIN: Duration = Duration::from_secs(20);
/// The flag of the signal command that names the signal which stops a process where it stands.
const STOP_SIGNAL_FLAG: &str = "-STOP";
/// What a test is failed with when it asks a program to end whose end it has seen already.
const ENDED_ALREADY: &str = "the program has ended already";

/// A program that a test started in a home, ended when dropped with every program that it had started, which fails the test where one runs on or the look for it failed; nothing here kills it, reaps it or tells its exit but by that whole order.
pub struct StartedProgram {
    label: String,
    process_id: u32,
    /// Its standard output, none where it is not piped or was taken.
    pub standard_output: Option<ChildStdout>,
    /// Its standard error, none where it is not piped or was taken.
    pub standard_error: Option<ChildStderr>,
    running: Option<RunningProgram>,
}

/// What is held of a program until its end was seen.
struct RunningProgram {
    child: Child,
    /// Its standard input where it is piped and was not closed, held until the program is gone and no longer, since what it had started may read there.
    input: Option<ChildStdin>,
    left: LeftBehind,
    _in_its_home: PlaceInAHome,
}

/// The programs that one had started, by their process ids, and each failure on the way to see and to end them.
#[derive(Default)]
struct LeftBehind {
    process_ids: Vec<u32>,
    failures: Vec<String>,
}

impl LeftBehind {
    /// Notes what a look saw, or that it failed.
    fn note(&mut self, seen: io::Result<Vec<u32>>) {
        match seen {
            Ok(process_ids) => self.process_ids.extend(process_ids),
            Err(failure) => self.failures.push(failure.to_string()),
        }
    }

    /// Waits until each of the programs has ended, a failure noted beside those before it.
    fn wait_for_their_end(&mut self, within: Duration) {
        if self.process_ids.is_empty() {
            return;
        }
        let ended = until_nothing_is_wanting(within, || {
            let running: Vec<String> = listed_processes(PROCESS_STATUS_PROGRAM)?
                .iter()
                .filter(|process| {
                    self.process_ids.contains(&process.process_id) && !process.has_ended()
                })
                .map(ListedProcess::named)
                .collect();
            Ok((!running.is_empty()).then(|| format!("{} still ran", running.join(", "))))
        });
        self.note(ended.map(|()| Vec::new()));
    }
}

impl StartedProgram {
    /// Starts the command in the home, the label being what a failure calls the program.
    pub fn spawned(command: &mut Command, label: &str, home: &ProgramsOfAHome) -> io::Result<Self> {
        let mut child = command.spawn()?;
        Ok(Self {
            label: label.to_owned(),
            process_id: child.id(),
            standard_output: child.stdout.take(),
            standard_error: child.stderr.take(),
            running: Some(RunningProgram {
                input: child.stdin.take(),
                child,
                left: LeftBehind::default(),
                _in_its_home: home.enter(label),
            }),
        })
    }

    /// The program's process id.
    pub const fn id(&self) -> u32 {
        self.process_id
    }

    /// The program's standard input, failing where it is closed or was never piped.
    fn standard_input(&mut self) -> io::Result<&mut ChildStdin> {
        self.running
            .as_mut()
            .and_then(|running| running.input.as_mut())
            .ok_or_else(|| io::Error::other(format!("{} has no standard input", self.label)))
    }

    /// Whether the end of the program and of all that it had started was seen, or told as failed.
    pub const fn is_over(&self) -> bool {
        self.running.is_none()
    }

    /// Asks the program to end by the act handed in, which is given its process id and its standard input and whose word this gives, what it has started by then seen first, since it may be gone at once.
    #[track_caller]
    pub fn asked_to_end_by<Told>(
        &mut self,
        ask: impl FnOnce(u32, &mut Option<ChildStdin>) -> Told,
    ) -> Told {
        self.asked_to_end_looking_by(started_by, ask)
    }

    /// The asking of `asked_to_end_by`, what the program has started seen by the look handed in, which is given its process id.
    #[track_caller]
    pub fn asked_to_end_looking_by<Told>(
        &mut self,
        look: impl FnOnce(u32) -> io::Result<Vec<u32>>,
        ask: impl FnOnce(u32, &mut Option<ChildStdin>) -> Told,
    ) -> Told {
        let process_id = self.id();
        let RunningProgram { input, left, .. } = self.running.as_mut().expect(ENDED_ALREADY);
        left.note(look(process_id));
        ask(process_id, input)
    }

    /// Kills the program as a crash does, what it had started running on until the end of this, which tells each failure of the kill; nothing where it has ended already.
    pub fn kill(&mut self) {
        self.kill_looking_by(started_by);
    }

    /// The kill of `kill`, what the program had started seen by the look handed in, which is given its process id once it is stopped.
    pub fn kill_looking_by(&mut self, look: impl FnOnce(u32) -> io::Result<Vec<u32>>) {
        let Some(RunningProgram { child, left, .. }) = self.running.as_mut() else {
            return;
        };
        match child.try_wait() {
            Ok(Some(_ended)) => return,
            Ok(None) => {}
            Err(failure) => left.note(Err(failure)),
        }
        left.note(seen_once_stopped(self.process_id, look));
        left.note(child.kill().map(|()| Vec::new()));
    }

    /// The program's exit, none where it had not ended by itself within the bound and was killed, once every program that it had started has ended too; failing with each failure on the way and the name of what runs on.
    pub fn exit_within(&mut self, within: Duration) -> io::Result<Option<ExitStatus>> {
        self.exit_within_by(within, started_by, sent_kill_signal)
    }

    /// The wait of `exit_within`, what the program has started seen first by the look handed in, and a program that outlives the bound ended by the signal handed in, each given its process id, the signal once it is stopped.
    pub fn exit_within_by(
        &mut self,
        within: Duration,
        look: impl FnOnce(u32) -> io::Result<Vec<u32>>,
        end_program: impl FnOnce(u32) -> io::Result<()>,
    ) -> io::Result<Option<ExitStatus>> {
        self.asked_to_end_looking_by(look, |_asked_already, _input| ());
        self.over_within(within, SEEN_WITHIN, end_program)
    }

    /// Kills the program where it still runs and waits until it and every program that it had started have ended, failing with each failure on the way and the name of what runs on; nothing where that is over.
    pub fn end(&mut self) -> io::Result<()> {
        self.end_giving_what_it_started(SEEN_WITHIN)
    }

    /// The end of `end`, what the program had started given as long as is handed in.
    pub fn end_giving_what_it_started(&mut self, within: Duration) -> io::Result<()> {
        if self.is_over() {
            return Ok(());
        }
        self.kill();
        self.asked_to_end_by(|_killed_already, _input| ());
        self.over_within(SEEN_WITHIN, within, sent_kill_signal)
            .map(drop)
    }

    /// The order after the look: the exit within the bound or the end by the signal, and the end of what the program had started within the bound of its own.
    fn over_within(
        &mut self,
        within: Duration,
        left_ends_within: Duration,
        end_program: impl FnOnce(u32) -> io::Result<()>,
    ) -> io::Result<Option<ExitStatus>> {
        let RunningProgram {
            child,
            input,
            mut left,
            _in_its_home,
        } = self.running.take().expect(ENDED_ALREADY);
        let exit = reaped_within_ending_by(child, within, |process_id| {
            left.note(seen_once_stopped(process_id, started_by));
            end_program(process_id)
        });
        drop((
            input,
            self.standard_output.take(),
            self.standard_error.take(),
        ));
        left.wait_for_their_end(left_ends_within);
        let exit = exit.unwrap_or_else(|failure| {
            left.note(Err(failure));
            None
        });
        if left.failures.is_empty() {
            Ok(exit)
        } else {
            Err(io::Error::other(format!(
                "the end of {}: {}",
                self.label,
                left.failures.join("; ")
            )))
        }
    }
}

impl Write for StartedProgram {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.standard_input()?.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.standard_input()?.flush()
    }
}

impl Drop for StartedProgram {
    fn drop(&mut self) {
        if let Err(failure) = self.end() {
            fail_unless_already_failing(&failure.to_string());
        }
    }
}

/// Fails the test with the failure, or writes it to standard error where the test is failing already, so that the first failure stands.
pub fn fail_unless_already_failing(failure: &str) {
    assert!(std::thread::panicking(), "{failure}");
    drop(writeln!(io::stderr(), "{failure}"));
}

/// The process ids of the programs that the process has started and that have not ended.
pub fn started_by(process_id: u32) -> io::Result<Vec<u32>> {
    Ok(listed_processes(PROCESS_STATUS_PROGRAM)?
        .into_iter()
        .filter(|process| process.started_by == process_id && !process.has_ended())
        .map(|process| process.process_id)
        .collect())
}

/// What the look tells of the process, which is stopped first and left so, so that it starts nothing after the look.
fn seen_once_stopped(
    process_id: u32,
    look: impl FnOnce(u32) -> io::Result<Vec<u32>>,
) -> io::Result<Vec<u32>> {
    stop(process_id)?;
    look(process_id)
}

/// Stops the process where it stands, and waits until it is seen stopped or ended.
pub fn stop(process_id: u32) -> io::Result<()> {
    let sent = Command::new(SIGNAL_COMMAND)
        .args([STOP_SIGNAL_FLAG, &process_id.to_string()])
        .output_within(COMMAND_ENDS_WITHIN)?;
    if !sent.status.success() {
        return Err(io::Error::other(format!(
            "{SIGNAL_COMMAND} {STOP_SIGNAL_FLAG} {process_id}: {}",
            sent.status
        )));
    }
    until_nothing_is_wanting(SEEN_WITHIN, || {
        Ok(listed_processes(PROCESS_STATUS_PROGRAM)?
            .iter()
            .find(|process| process.process_id == process_id)
            .filter(|process| !process.is_stopped() && !process.has_ended())
            .map(|process| format!("{} had not stopped", process.named())))
    })
}

/// Looks again and again until the look tells of nothing that is wanting, failing with what still is when the bound runs out.
pub fn until_nothing_is_wanting(
    within: Duration,
    mut look: impl FnMut() -> io::Result<Option<String>>,
) -> io::Result<()> {
    let looked_first = Instant::now();
    while let Some(wanting) = look()? {
        if looked_first.elapsed() >= within {
            return Err(io::Error::other(format!("{wanting} after {within:?}")));
        }
        std::thread::yield_now();
    }
    Ok(())
}
