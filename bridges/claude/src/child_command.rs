use std::ffi::OsStr;
use std::process::Command;

use estafette_trace::KEY_VARIABLE;

/// Builds the command of a program the bridge starts, whose process gets no member key.
pub fn command_without_the_member_key(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command.env_remove(KEY_VARIABLE.name());
    command
}
