//! The end of a program that a test kills together with every program it had started, which a kill of it alone leaves running.

use std::io;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound, SIGNAL_COMMAND};

/// How long a program may take to stop, and those that a killed one left to end: chosen, not measured, far above both.
const SEEN_WITHIN: Duration = Duration::from_secs(20);
/// The flag of the signal command that names the signal which stops a process where it stands.
const STOP_SIGNAL_FLAG: &str = "-STOP";
/// The program that lists the processes of this machine.
const PROCESS_STATUS_PROGRAM: &str = "ps";
/// What has it print each process on a line of its own: its id, that of the process that started it, and its state.
const EVERY_PROCESS_ON_A_LINE: [&str; 3] = ["-A", "-o", "pid=,ppid=,stat="];
/// The state in which it shows a process that is stopped.
const STOPPED_STATE: char = 'T';
/// The states in which it shows a process that has ended: waiting to be reaped, or exiting.
const ENDED_STATES: [char; 2] = ['Z', 'E'];

/// The programs that a killed one had started and that a kill of it alone leaves running, by their process ids.
#[derive(Debug, Default)]
pub struct LeftByAKill {
    process_ids: Vec<u32>,
}

/// A process as the list of them shows it.
struct ListedProcess {
    process_id: u32,
    started_by: u32,
    state: String,
}

impl LeftByAKill {
    /// Kills the child as a crash does and notes the programs that it had started, for which it is stopped first, so that it starts none after the look; notes none where it had ended already.
    pub fn kill(&mut self, child: &mut Child) -> io::Result<()> {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        let started = stopped_to_see_what_it_started(child.id());
        child.kill()?;
        self.process_ids.extend(started?);
        Ok(())
    }

    /// Waits until each of the programs has ended, so that nothing of them writes any more, failing naming them when one runs on.
    pub fn ended_in_time(&self) -> io::Result<()> {
        self.ended_within(SEEN_WITHIN)
    }

    /// Waits as `ended_in_time` does, for as long as is given.
    pub fn ended_within(&self, within: Duration) -> io::Result<()> {
        if self.process_ids.is_empty() {
            return Ok(());
        }
        until(
            within,
            &format!(
                "end of what a killed program had started, processes {:?}",
                self.process_ids
            ),
            || {
                Ok(!listed_processes()?.iter().any(|process| {
                    self.process_ids.contains(&process.process_id) && !process.has_ended()
                }))
            },
        )
    }
}

impl ListedProcess {
    /// The process on a line of the list, none where the line holds none.
    fn on(line: &str) -> Option<Self> {
        let mut fields = line.split_whitespace();
        Some(Self {
            process_id: fields.next()?.parse().ok()?,
            started_by: fields.next()?.parse().ok()?,
            state: fields.next()?.to_owned(),
        })
    }

    fn has_ended(&self) -> bool {
        self.state.contains(ENDED_STATES)
    }

    fn starts_nothing_more(&self) -> bool {
        self.state.contains(STOPPED_STATE) || self.has_ended()
    }
}

/// The process ids of the programs that the process has started, once it is stopped and starts no more.
fn stopped_to_see_what_it_started(process_id: u32) -> io::Result<Vec<u32>> {
    stop(process_id)?;
    Ok(listed_processes()?
        .into_iter()
        .filter(|process| process.started_by == process_id)
        .map(|process| process.process_id)
        .collect())
}

/// Stops the process where it stands and waits until it is seen to be stopped, or to have ended meanwhile.
fn stop(process_id: u32) -> io::Result<()> {
    let sent = Command::new(SIGNAL_COMMAND)
        .args([STOP_SIGNAL_FLAG, &process_id.to_string()])
        .output_within(COMMAND_ENDS_WITHIN)?;
    if !sent.status.success() {
        return Err(io::Error::other(format!(
            "{SIGNAL_COMMAND} {STOP_SIGNAL_FLAG} {process_id}: {}",
            sent.status
        )));
    }
    until(
        SEEN_WITHIN,
        &format!("stop of process {process_id}"),
        || {
            Ok(listed_processes()?
                .iter()
                .filter(|process| process.process_id == process_id)
                .all(ListedProcess::starts_nothing_more))
        },
    )
}

/// Every process of this machine, as one listing tells them.
fn listed_processes() -> io::Result<Vec<ListedProcess>> {
    let listed = Command::new(PROCESS_STATUS_PROGRAM)
        .args(EVERY_PROCESS_ON_A_LINE)
        .output_within(COMMAND_ENDS_WITHIN)?;
    if !listed.status.success() {
        return Err(io::Error::other(format!(
            "{PROCESS_STATUS_PROGRAM} listed no processes: {}",
            listed.status
        )));
    }
    Ok(String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(ListedProcess::on)
        .collect())
}

/// Looks again and again until it is so, failing naming what was awaited when the bound runs out.
fn until(within: Duration, awaited: &str, is_so: impl Fn() -> io::Result<bool>) -> io::Result<()> {
    let looked_first = Instant::now();
    while !is_so()? {
        if looked_first.elapsed() >= within {
            return Err(io::Error::other(format!("no {awaited} within {within:?}")));
        }
        std::thread::yield_now();
    }
    Ok(())
}
