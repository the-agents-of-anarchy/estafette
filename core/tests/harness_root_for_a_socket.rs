#[cfg(test)]
#[path = "common/rust_sources.rs"]
mod rust_sources;

/// The rule by which the path of a socket that a test binds is as short on macOS as on Linux, searched for in every source.
#[cfg(test)]
mod a_root_for_a_socket {
    use std::fs;
    use std::path::Path;

    use super::rust_sources::rust_sources_beneath;

    /// The directories, from this package's, beneath which every Rust source is searched.
    const SEARCHED_DIRECTORIES: [&str; 3] = [".", "../bridges/claude", "../bridges/keeper"];
    /// The home of the rule, whose roots are short enough on every system.
    const HOME_OF_THE_RULE: &str = "tests/common/fresh_root_for_a_socket.rs";
    /// What binds a socket at a path, each cut in two so that this source holds none.
    const BINDS_AT_A_PATH: [&str; 3] = [
        concat!("UnixListener::", "bind("),
        concat!("InboxSocket::", "start("),
        concat!("InboxSocket::", "serving("),
    ];
    /// What names the system's temporary directory, whose path macOS makes 49 characters long.
    const TEMPORARY_DIRECTORY_OF_THE_SYSTEM: &str = "temp_dir()";

    #[test]
    fn no_source_that_binds_a_socket_makes_a_root_in_the_systems_temporary_directory() {
        let package = Path::new(env!("CARGO_MANIFEST_DIR"));
        let binding: Vec<(String, String)> = SEARCHED_DIRECTORIES
            .iter()
            .flat_map(|searched| rust_sources_beneath(&package.join(searched)).unwrap())
            .map(|source| {
                (
                    source.display().to_string(),
                    fs::read_to_string(&source).unwrap(),
                )
            })
            .filter(|(_, text)| BINDS_AT_A_PATH.iter().any(|binds| text.contains(binds)))
            .collect();

        let refused: Vec<&str> = binding
            .iter()
            .filter(|(_, text)| text.contains(TEMPORARY_DIRECTORY_OF_THE_SYSTEM))
            .map(|(source, _)| source.as_str())
            .collect();

        assert!(!binding.is_empty(), "the search found nothing that binds");
        assert!(
            refused.is_empty(),
            "beneath a root there a socket's path can pass the limit of macOS; a root comes from fresh_root_for_a_socket of {HOME_OF_THE_RULE}:\n{}",
            refused.join("\n")
        );
    }
}
