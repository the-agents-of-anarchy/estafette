use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

use estafette::keeper::KEEPER_FLAG;

use crate::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use crate::real_keeper::real_keeper;

/// Where the configuration lies under a test's root.
pub const CONFIG_HOME: &str = "config";
/// Where the data lies under a test's root.
pub const DATA_HOME: &str = "data";
/// Where the runtime directory lies under a test's root.
pub const RUNTIME_DIRECTORY: &str = "runtime";

/// The program with its directories under the root and nothing else in its environment.
pub fn program_under(root: &Path, program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .env("XDG_CONFIG_HOME", root.join(CONFIG_HOME))
        .env("XDG_DATA_HOME", root.join(DATA_HOME))
        .env("XDG_RUNTIME_DIR", root.join(RUNTIME_DIRECTORY));
    command
}

/// The estafette under test with its directories under the root.
pub fn binary(root: &Path) -> Command {
    program_under(root, env!("CARGO_BIN_EXE_estafette"))
}

/// Has the keeper of the files under the root do what a person types to it, requiring success, and gives what it printed.
#[track_caller]
pub fn type_to_the_keeper(root: &Path, words: &[&str]) -> String {
    let ended = program_under(root, real_keeper())
        .args(words)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();
    assert!(ended.status.success(), "{words:?}: {ended:?}");
    String::from_utf8(ended.stdout).unwrap()
}

/// Makes the network under the root as a person types it to the keeper.
#[track_caller]
pub fn create_network(root: &Path, network: &str) {
    type_to_the_keeper(root, &["network", "create", network]);
}

/// The arguments by which estafette runs the command beside the keeper that is built with it, the words given last.
pub fn beside_the_keeper(command: &str, words: &[&str]) -> Vec<String> {
    let keeper = real_keeper();
    [command, KEEPER_FLAG, keeper.to_str().unwrap()]
        .iter()
        .chain(words)
        .map(|&word| word.to_owned())
        .collect()
}
