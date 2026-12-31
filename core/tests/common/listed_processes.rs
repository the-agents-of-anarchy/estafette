//! The processes of this machine, as `ps` lists them.

use std::io;
use std::process::Command;

use super::super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};

/// The program that lists the processes of this machine.
pub const PROCESS_STATUS_PROGRAM: &str = "ps";
/// What has it print each process on a line of its own: its id, that of the process that started it, its state, and its whole command line.
const EVERY_PROCESS_ON_A_LINE: [&str; 4] = ["-A", "-ww", "-o", "pid=,ppid=,stat=,command="];
/// The state in which it shows a process that is stopped.
const STOPPED_STATE: char = 'T';
/// The states in which it shows a process that has ended: waiting to be reaped, or exiting.
const ENDED_STATES: [char; 2] = ['Z', 'E'];

/// A process as the list of them shows it.
pub struct ListedProcess {
    pub process_id: u32,
    pub started_by: u32,
    state: String,
    /// The words of its command line, a space between two, which a message never shows, since one may be a secret.
    pub command_line: String,
}

impl ListedProcess {
    /// The process on a line of the list, none where the line holds none.
    fn on(line: &str) -> Option<Self> {
        let mut fields = line.split_whitespace();
        Some(Self {
            process_id: fields.next()?.parse().ok()?,
            started_by: fields.next()?.parse().ok()?,
            state: fields.next()?.to_owned(),
            command_line: fields.collect::<Vec<_>>().join(" "),
        })
    }

    pub fn has_ended(&self) -> bool {
        self.state.contains(ENDED_STATES)
    }

    pub fn is_stopped(&self) -> bool {
        self.state.contains(STOPPED_STATE)
    }

    /// The name of its program with its process id, and nothing of what it was started with.
    pub fn named(&self) -> String {
        let program = self.command_line.split(' ').next().unwrap_or_default();
        let name = program.rsplit('/').next().unwrap_or_default();
        format!("{name} (process {})", self.process_id)
    }
}

/// Every process of this machine, as one listing by the program tells them.
pub fn listed_processes(process_status_program: &str) -> io::Result<Vec<ListedProcess>> {
    let listed = Command::new(process_status_program)
        .args(EVERY_PROCESS_ON_A_LINE)
        .output_within(COMMAND_ENDS_WITHIN)?;
    if !listed.status.success() {
        return Err(io::Error::other(format!(
            "{process_status_program} listed no processes: {}",
            listed.status
        )));
    }
    Ok(String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(ListedProcess::on)
        .collect())
}
