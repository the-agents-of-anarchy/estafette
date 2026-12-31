#[cfg(test)]
#[path = "common/bounded_command.rs"]
mod bounded_command;
#[cfg(test)]
#[path = "common/fresh_directory.rs"]
mod fresh_directory;
#[cfg(test)]
#[path = "common/started_program.rs"]
mod started_program;
#[cfg(test)]
#[path = "common/this_process_directory.rs"]
mod this_process_directory;

use std::process::{Command, Stdio};

use bounded_command::COMMAND_ENDS_WITHIN;
use estafette::inbox::socket::{OperatingSystemProcessTable, ProcessTable};
use started_program::StartedProgram;
use started_program::test_home::TestHome;
use this_process_directory::fresh_directory_of_this_process_in;

#[test]
fn spec_3_3_operating_system_process_table_sees_this_process_and_not_a_reaped_child() {
    let home = TestHome::at(
        fresh_directory_of_this_process_in(&std::env::temp_dir(), "estafette-process-table")
            .unwrap(),
    );
    let mut child = StartedProgram::spawned(
        Command::new("cat").stdin(Stdio::piped()),
        "cat",
        &home.programs,
    )
    .unwrap();
    assert!(OperatingSystemProcessTable.is_known_to_run(child.id()));
    child.kill();
    child.exit_within(COMMAND_ENDS_WITHIN).unwrap();
    assert!(OperatingSystemProcessTable.is_known_to_run(std::process::id()));
    assert!(!OperatingSystemProcessTable.is_known_to_run(child.id()));
}
