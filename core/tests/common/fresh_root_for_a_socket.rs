use std::io;
use std::path::{Path, PathBuf};

use super::this_process_directory::fresh_directory_of_this_process_in;

/// The parent of every such root, four characters long where the temporary directory that macOS gives a user is 49, of the 103 that a socket's path may have there.
const SHORT_PARENT: &str = "/tmp";

/// Creates a scratch root of this process beneath which the path of an inbox socket fits the limit of every system.
pub fn fresh_root_for_a_socket(name: &str) -> io::Result<PathBuf> {
    fresh_directory_of_this_process_in(Path::new(SHORT_PARENT), name)
}
