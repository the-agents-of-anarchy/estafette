//! A keeper in a directory of its own, beside an estafette that does what a test writes.

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::home::{ESTAFETTE_BESIDE_THE_KEEPER, KEEPER, SHORT_SCRATCH_PARENT};
use super::remove_scratch::remove_scratch;
use super::this_process_directory::fresh_directory_of_this_process_in;

const EXECUTABLE_BY_ITS_OWNER: u32 = 0o700;

/// The keeper beside an estafette that is a shell script, both gone when dropped.
pub struct KeeperBesideAScript {
    pub directory: PathBuf,
    pub keeper: PathBuf,
}

impl Drop for KeeperBesideAScript {
    fn drop(&mut self) {
        let removed = remove_scratch(&self.directory);
        assert!(removed.is_ok() || std::thread::panicking(), "{removed:?}");
    }
}

impl KeeperBesideAScript {
    /// The keeper beside an estafette that says nothing and finds no fault, so that the keeper's doctor tells of the files alone.
    pub fn that_finds_no_fault() -> Self {
        Self::that_does("exit 0")
    }

    /// The keeper beside an estafette that runs the lines.
    pub fn that_does(lines: &str) -> Self {
        let directory =
            fresh_directory_of_this_process_in(Path::new(SHORT_SCRATCH_PARENT), "ek-programs")
                .unwrap();
        let keeper = directory.join("estafette-keeper");
        fs::hard_link(KEEPER, &keeper)
            .or_else(|_on_another_disk| fs::copy(KEEPER, &keeper).map(drop))
            .unwrap();
        let estafette = directory.join(ESTAFETTE_BESIDE_THE_KEEPER);
        fs::write(&estafette, format!("#!/bin/sh\n{lines}\n")).unwrap();
        fs::set_permissions(estafette, Permissions::from_mode(EXECUTABLE_BY_ITS_OWNER)).unwrap();
        Self { directory, keeper }
    }
}
