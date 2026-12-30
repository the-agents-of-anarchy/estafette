//! The network that a file of the keeper holds, as a test looks at it.

use std::fs;
use std::path::Path;

use estafette::config::NetworkConfig;

/// The network in the file, which holds one.
#[track_caller]
pub fn network_in_file(file: &Path) -> NetworkConfig {
    NetworkConfig::of_text(file, &fs::read_to_string(file).unwrap())
        .unwrap_or_else(|refusal| panic!("{refusal}"))
}
