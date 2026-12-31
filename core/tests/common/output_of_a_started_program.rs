//! What a started program writes, read whole once its end was waited for.

use std::io;
use std::process::Output;
use std::time::{Duration, Instant};

use super::bounded_command::{closed_by, read_on_a_thread};
use super::started_program::StartedProgram;

/// Every byte that the program wrote to its piped streams and its exit, all within the bound, once every program that it had started has ended too; failing where the program outlives the bound and is killed, or a stream stays open.
pub fn output_of_a_started_program(
    mut program: StartedProgram,
    within: Duration,
) -> io::Result<Output> {
    let asked = Instant::now();
    let process_id = program.id();
    let standard_output = read_on_a_thread(program.standard_output.take());
    let standard_error = read_on_a_thread(program.standard_error.take());
    let status = program.exit_within(within)?.ok_or_else(|| {
        io::Error::other(format!(
            "process {process_id} had not exited within {within:?}"
        ))
    })?;
    let written = |stream, named| {
        closed_by(stream, named, process_id, asked, within)
            .map_err(|outlived| io::Error::other(format!("process {process_id} {outlived}")))?
    };
    Ok(Output {
        status,
        stdout: written(&standard_output, "standard output")?,
        stderr: written(&standard_error, "standard error")?,
    })
}
