//! Where a file that arrived is kept, and that it stands there whole or not at all.

#![expect(
    clippy::disallowed_methods,
    reason = "here the files that arrived are kept"
)]

use std::io;
use std::path::{Path, PathBuf};

use estafette_private_entry::{
    Leftover, OWNER_ONLY_FILE_MODE, remove_file_if_present, write_new_file_by_way_of,
};

use crate::dirs::{Directories, DirectoryFilesystem, OperatingSystemFilesystem};
use crate::file_name::FileName;
use crate::wire::MessageId;

/// The files that arrived at this process, each in a directory of its own, open to the process's user alone.
#[derive(Debug, Clone)]
pub struct ReceivedFiles {
    directories: Directories,
    filesystem: OperatingSystemFilesystem,
    remove_temporary: fn(&Path) -> io::Result<()>,
}

/// A file that stands whole under its name, and the temporary file beside it that could not be removed, none where nothing is left.
pub(crate) struct KeptFile {
    pub(crate) path: PathBuf,
    pub(crate) leftover: Option<Leftover>,
}

impl ReceivedFiles {
    /// The files kept in the runtime directory.
    #[must_use]
    pub const fn in_runtime_directory(
        directories: Directories,
        filesystem: OperatingSystemFilesystem,
    ) -> Self {
        Self {
            directories,
            filesystem,
            remove_temporary: remove_file_if_present,
        }
    }

    /// The same files, whose temporary names are taken away as told.
    #[cfg(test)]
    pub(crate) fn removing_temporaries_by(
        self,
        remove_temporary: fn(&Path) -> io::Result<()>,
    ) -> Self {
        Self {
            remove_temporary,
            ..self
        }
    }

    /// Writes the file of the transfer whole beside the directory that is its own, only then gives it its name there, over none that stands.
    pub(crate) fn keep(
        &self,
        transfer: MessageId,
        name: &FileName,
        contents: &[u8],
    ) -> io::Result<KeptFile> {
        let every_files_directory = self.directories.received_files_directory();
        let directory = self.directories.received_file_directory(transfer);
        for private in [
            self.directories.runtime_directory(),
            every_files_directory.as_path(),
            directory.as_path(),
        ] {
            self.filesystem.create_private_directory(private)?;
        }
        let path = directory.join(name.as_str());
        let leftover = write_new_file_by_way_of(
            &directory,
            &path,
            contents,
            OWNER_ONLY_FILE_MODE,
            self.remove_temporary,
        )?;
        Ok(KeptFile { path, leftover })
    }
}
