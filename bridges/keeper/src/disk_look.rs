//! A look beforehand at whether the disk takes a directory or a file, which makes neither.

use std::io;
use std::path::Path;

use estafette::dirs::{DirectoryFilesystem, OperatingSystemFilesystem};
use nix::unistd::{AccessFlags, access};

use crate::card_trial::TrialFilesystem;

/// The filesystem on which each making of a directory is a look alone: what the making would refuse is refused, and nothing is made.
#[derive(Clone, Copy)]
pub struct LookingAlone(pub OperatingSystemFilesystem);

impl DirectoryFilesystem for LookingAlone {
    /// Passes a private directory of the user that stands, and a missing one where the nearest directory above it that stands takes an entry.
    fn create_private_directory(&self, path: &Path) -> io::Result<()> {
        let nearest_standing = path
            .ancestors()
            .find(|above| !self.0.nothing_stands_at(above));
        match nearest_standing {
            Some(standing) if standing == path => self.0.create_private_directory(path),
            Some(standing) => require_takes_an_entry(standing),
            None => Ok(()),
        }
    }

    fn user_id(&self) -> u32 {
        self.0.user_id()
    }
}

impl LookingAlone {
    /// Refuses a standing directory that takes no entry, a missing one being told of by the look at its making.
    ///
    /// # Errors
    ///
    /// Fails with what the system says of a directory in which the user may make no entry.
    pub fn require_an_entry_is_taken_in(self, directory: &Path) -> io::Result<()> {
        if self.0.nothing_stands_at(directory) {
            Ok(())
        } else {
            require_takes_an_entry(directory)
        }
    }
}

/// Refuses a directory in which the user may make no entry.
fn require_takes_an_entry(directory: &Path) -> io::Result<()> {
    Ok(access(directory, AccessFlags::W_OK | AccessFlags::X_OK)?)
}
