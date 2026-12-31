//! A keeper in a directory of its own, beside an estafette that does what a test writes.

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use super::fresh_root_for_a_socket::fresh_root_for_a_socket;
use super::home::{
    ESTAFETTE_BESIDE_THE_KEEPER, Home, KEEPER, assert_names_commands_of_the_keeper_alone,
};
use super::started_program::test_home::remove_scratch::remove_scratch;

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
        let directory = fresh_root_for_a_socket("ek-programs").unwrap();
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

impl Home {
    /// What the keeper's doctor prints beside an estafette that says nothing and finds no fault, its standard error being empty, and how it ends.
    pub fn keepers_doctor(&self) -> (Option<i32>, String) {
        let programs = KeeperBesideAScript::that_finds_no_fault();
        let ended = self
            .command(&programs.keeper, &["doctor"])
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert_names_commands_of_the_keeper_alone(&ended);
        assert_eq!(String::from_utf8(ended.stderr).unwrap(), "");
        (
            ended.status.code(),
            String::from_utf8(ended.stdout).unwrap(),
        )
    }
}
