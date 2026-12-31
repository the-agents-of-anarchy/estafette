//! The end of a started program's standard input, by which many of the programs are asked to end.

use super::started_program::StartedProgram;

/// Closes the program's standard input, nothing where it is closed already.
pub fn close_standard_input(program: &mut StartedProgram) {
    program.asked_to_end_by(|_process_id, input| drop(input.take()));
}
