use std::process::Command;

use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};

/// The arguments the process was last started with and then its environment, each a word, as the process listing of the system shows them.
pub fn arguments_and_environment_of(process_id: u32) -> Vec<String> {
    let listed = Command::new("ps")
        .args(["eww", "-o", "args=", "-p", &process_id.to_string()])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();
    assert!(listed.status.success(), "{listed:?}");
    String::from_utf8_lossy(&listed.stdout)
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}
