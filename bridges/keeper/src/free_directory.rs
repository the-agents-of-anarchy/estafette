//! A directory that the keeper writes in: what it needs of the disk is asked once and before anything is made, and from then on no other keeper writes there.

use std::fs::File;
use std::io;
use std::path::Path;

use estafette::dirs::{DirectoriesError, DirectoryFilesystem, OperatingSystemFilesystem};

use crate::disk_look::LookingAlone;
use crate::refusal::Refusal;

/// How a directory is locked, made at the edge of the program.
#[derive(Clone, Copy)]
pub struct Locking {
    pub open: fn(&Path) -> io::Result<File>,
    /// Waits until nobody else holds the lock, or tells that the file system gives none.
    pub lock: fn(&File) -> io::Result<()>,
}

/// A directory that no other keeper writes in while the value lives.
pub struct LockedDirectory {
    _locked: File,
}

impl LockedDirectory {
    /// Waits for the lock on the directory, which stands and is refused where it is not private to the user.
    pub fn of_a_private_one(
        directory: &Path,
        filesystem: OperatingSystemFilesystem,
        locking: Locking,
    ) -> Result<Self, Refusal> {
        make_private_directory(directory, &LookingAlone(filesystem))?;
        Self::of(directory, locking)
    }

    /// Waits for the lock on the directory, which stands.
    fn of(directory: &Path, locking: Locking) -> Result<Self, Refusal> {
        Self::once_opened(directory, (locking.open)(directory), locking)
    }

    /// Waits for the lock on the directory, none where it does not stand, and makes nothing.
    pub fn if_it_stands(directory: &Path, locking: Locking) -> Result<Option<Self>, Refusal> {
        match (locking.open)(directory) {
            Err(absent) if absent.kind() == io::ErrorKind::NotFound => Ok(None),
            opened => Self::once_opened(directory, opened, locking).map(Some),
        }
    }

    /// Waits for the lock on the directory that was opened, or says why it was not.
    fn once_opened(
        directory: &Path,
        opened: io::Result<File>,
        locking: Locking,
    ) -> Result<Self, Refusal> {
        let path = directory.to_owned();
        let opened = match opened {
            Ok(opened) => opened,
            Err(source) => return Err(Refusal::DirectoryUnopened { path, source }),
        };
        match (locking.lock)(&opened) {
            Ok(()) => Ok(Self { _locked: opened }),
            Err(source) => Err(Refusal::DirectoryUnlocked { path, source }),
        }
    }
}

/// A directory that the keeper is to write a new file in, with every one that is made before it.
pub trait DirectoryWanted {
    fn path(&self) -> &Path;

    /// Has the filesystem make each directory that is missing, or refuse one that is not private to the user.
    ///
    /// # Errors
    ///
    /// Refuses with the directory that the filesystem does not make.
    fn make(&self, filesystem: &impl DirectoryFilesystem) -> Result<(), Refusal>;

    /// The refusal of the new file by the directory, for what the system says of it.
    fn takes_no_file(&self, source: io::Error) -> Refusal;
}

/// A directory that one look found to take the new file, the only way to its making.
pub struct FreeDirectory<'look, Wanted, Names> {
    wanted: Wanted,
    look_at_the_names: Box<dyn Fn() -> Result<Names, Refusal> + 'look>,
    /// The lock and what was found under it, where the directory stood at the look.
    standing: Option<(LockedDirectory, Names)>,
    filesystem: OperatingSystemFilesystem,
    locking: Locking,
}

impl<'look, Wanted: DirectoryWanted, Names> FreeDirectory<'look, Wanted, Names> {
    /// Refuses the directories that the disk does not take, what the look at the names refuses and the file, and makes nothing.
    pub fn looked_for(
        wanted: Wanted,
        filesystem: OperatingSystemFilesystem,
        locking: Locking,
        look_at_the_names: impl Fn() -> Result<Names, Refusal> + 'look,
    ) -> Result<Self, Refusal> {
        let look = LookingAlone(filesystem);
        wanted.make(&look)?;
        let locked = LockedDirectory::if_it_stands(wanted.path(), locking)?;
        let names = look_at_the_names()?;
        look.require_an_entry_is_taken_in(wanted.path())
            .map_err(|source| wanted.takes_no_file(source))?;
        Ok(Self {
            wanted,
            look_at_the_names: Box::new(look_at_the_names),
            standing: locked.map(|locked| (locked, names)),
            filesystem,
            locking,
        })
    }

    /// Refuses what `looked_for` refuses but a lock that is not given, waits for none, and leaves nothing to make the directory by.
    pub fn require_one_can_be_made(
        wanted: Wanted,
        filesystem: OperatingSystemFilesystem,
        locking: Locking,
        look_at_the_names: impl Fn() -> Result<Names, Refusal> + 'look,
    ) -> Result<(), Refusal> {
        let waiting_for_nobody = Locking {
            lock: |_opened| Ok(()),
            ..locking
        };
        Self::looked_for(wanted, filesystem, waiting_for_nobody, look_at_the_names).map(drop)
    }

    /// Makes the directories that are missing, and gives the lock on the last with what the look at the names finds under it.
    pub fn made(self) -> Result<(LockedDirectory, Names), Refusal> {
        self.wanted.make(&self.filesystem)?;
        if let Some(standing) = self.standing {
            return Ok(standing);
        }
        let locked = LockedDirectory::of(self.wanted.path(), self.locking)?;
        let names = (self.look_at_the_names)()?;
        Ok((locked, names))
    }
}

/// Has the filesystem make the directory private to the user where it is missing, or refuse one that is not.
pub fn make_private_directory(
    directory: &Path,
    filesystem: &impl DirectoryFilesystem,
) -> Result<(), Refusal> {
    Ok(filesystem
        .create_private_directory(directory)
        .map_err(|source| DirectoriesError::CreationFailed {
            path: directory.to_owned(),
            source,
        })?)
}
