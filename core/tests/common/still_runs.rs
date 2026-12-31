//! Whether a started program still runs, asked without a word to it, so that its end stays to be waited for.

use std::io;

use super::started_program::StartedProgram;
use super::started_program::listed_processes::{PROCESS_STATUS_PROGRAM, listed_processes};

/// Whether the program is listed and has not ended.
pub fn still_runs(program: &StartedProgram) -> io::Result<bool> {
    Ok(listed_processes(PROCESS_STATUS_PROGRAM)?
        .iter()
        .any(|process| process.process_id == program.id() && !process.has_ended()))
}
