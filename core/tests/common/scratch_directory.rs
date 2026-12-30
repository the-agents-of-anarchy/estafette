//! A directory of one test that goes when the test ends.

use std::ops::Deref;
use std::path::{Path, PathBuf};

pub struct ScratchDirectory(PathBuf);

impl Deref for ScratchDirectory {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for ScratchDirectory {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDirectory {
    fn drop(&mut self) {
        crate::scratch_removal::remove_when_the_test_ends(&self.0);
    }
}

pub fn scratch_directory(module: &str, test_name: &str) -> ScratchDirectory {
    let directory = crate::this_process_directory::fresh_directory_of_this_process_in(
        &std::env::temp_dir(),
        &format!("estafette-{module}-{test_name}"),
    )
    .unwrap();
    ScratchDirectory(directory)
}
