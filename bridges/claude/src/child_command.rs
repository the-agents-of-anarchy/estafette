use std::ffi::OsStr;
use std::process::Command;

use estafette_trace::WITHHELD_FROM_STARTED_PROGRAMS;

/// Builds the command of a program the bridge starts, whose process gets nothing that was handed to the session for itself.
pub fn command_without_what_is_withheld(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    for variable in WITHHELD_FROM_STARTED_PROGRAMS {
        command.env_remove(variable.name());
    }
    command
}
