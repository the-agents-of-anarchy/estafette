use std::path::{Path, PathBuf};
use std::{fs, io};

/// How the name of a Rust source file ends.
const RUST_EXTENSION: &str = "rs";

/// Every Rust source beneath the directory, at any depth.
pub fn rust_sources_beneath(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let mut sources = Vec::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            sources.extend(rust_sources_beneath(&path)?);
        } else if path
            .extension()
            .is_some_and(|extension| extension == RUST_EXTENSION)
        {
            sources.push(path);
        }
    }
    Ok(sources)
}
