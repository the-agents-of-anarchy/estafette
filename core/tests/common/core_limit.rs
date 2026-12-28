use std::process::Command;

/// The soft and the hard core limit of one byte, under which no core file is written and no collector behind a pipe is started.
pub const CORE_LIMIT_WITHOUT_A_DUMP: &str = "1 1";
/// The core limit that lets a crash write all of a process's memory.
pub const RAISED_CORE_LIMIT: &str = "unlimited";
/// A core limit of nothing, hard as well as soft, which a process without privilege may not raise.
pub const UNRAISABLE_CORE_LIMIT: &str = "0";

/// The system shell, whose own command sets the limits of the program it becomes.
const SHELL: &str = "sh";
/// The flag of the shell that takes its script from the next argument.
const SHELL_SCRIPT_FLAG: &str = "-c";
/// A shell that sets both core limits to the text after its script, then becomes the program the rest names, under the same process id.
const RUN_UNDER_CORE_LIMIT: &str = "ulimit -c \"$0\" && exec \"$@\"";

/// The command that runs the given one, its arguments, variables and directory kept, under a soft and a hard core limit of `limit`.
pub fn under_core_limit(limit: &str, program: &Command) -> Command {
    let mut command = Command::new(SHELL);
    command
        .args([SHELL_SCRIPT_FLAG, RUN_UNDER_CORE_LIMIT, limit])
        .arg(program.get_program())
        .args(program.get_args())
        .env_clear()
        .envs(
            program
                .get_envs()
                .filter_map(|(name, value)| Some((name, value?))),
        );
    if let Some(directory) = program.get_current_dir() {
        command.current_dir(directory);
    }
    command
}
