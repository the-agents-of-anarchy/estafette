//! What keeps a file from being read or made, by what is closed on the way to it and by what a person does about it.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use estafette::dirs::OperatingSystemFilesystem;
use estafette_private_entry::ITSELF_FROM_INSIDE;

/// The reads of a path, supplied by the composition root.
pub trait FileTextReader {
    /// Returns the text of a file.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read as UTF-8 text.
    fn read_text(&self, path: &Path) -> io::Result<String>;

    /// Tells whether a file or directory exists at the path.
    ///
    /// # Errors
    ///
    /// Fails when existence cannot be determined.
    fn path_exists(&self, path: &Path) -> io::Result<bool>;

    /// Whether a link stands at the path, which takes its name also where it leads to nothing.
    fn is_a_link(&self, path: &Path) -> bool;
}

impl FileTextReader for OperatingSystemFilesystem {
    /// Reads the file with `fs::read_to_string`.
    fn read_text(&self, path: &Path) -> io::Result<String> {
        fs::read_to_string(path)
    }

    /// Asks the operating system whether the path exists.
    fn path_exists(&self, path: &Path) -> io::Result<bool> {
        path.try_exists()
    }

    /// Looks at the link itself with `Path::is_symlink`.
    fn is_a_link(&self, path: &Path) -> bool {
        path.is_symlink()
    }
}

/// A link whose file is not there, by which its name is taken and nothing can be read under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkToNothing {
    path: PathBuf,
}

impl LinkToNothing {
    /// The one at the path, none where a file, a link to one or nothing at all stands there.
    pub fn at(path: &Path, filesystem: &(impl FileTextReader + ?Sized)) -> Option<Self> {
        Self::found_by(
            path,
            |path| filesystem.is_a_link(path),
            |path| filesystem.path_exists(path),
        )
    }

    /// The one at the path on the disk of this process.
    pub fn on_this_disk(path: &Path) -> Option<Self> {
        Self::found_by(path, Path::is_symlink, Path::try_exists)
    }

    /// The one at the path where a link stands that is known to lead to no file.
    fn found_by(
        path: &Path,
        is_a_link: impl FnOnce(&Path) -> bool,
        path_exists: impl FnOnce(&Path) -> io::Result<bool>,
    ) -> Option<Self> {
        let leads_nowhere = is_a_link(path) && path_exists(path).is_ok_and(|exists| !exists);
        leads_nowhere.then(|| Self {
            path: path.to_owned(),
        })
    }
}

impl fmt::Display for LinkToNothing {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} is a link to a file that is not there: put that file back, or move the link to another place",
            self.path.display()
        )
    }
}

/// Whether the user may not enter a directory on the way to the path, and so cannot learn what stands there.
pub fn is_out_of_reach(path: &Path, filesystem: &(impl FileTextReader + ?Sized)) -> bool {
    filesystem
        .path_exists(path)
        .is_err_and(|failure| tells_of_a_closed_directory(&failure))
}

/// What keeps the user from a file or a directory: a directory above it, or that one itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InTheWay {
    /// One above it that the user may not enter.
    Closed(PathBuf),
    /// The nearest one above it that stands, which the user may enter and not write in.
    Unwritable(PathBuf),
    /// The nearest one that stands, itself or above it, on a disk that is mounted read-only.
    OnReadOnlyDisk(PathBuf),
    /// Itself, which stands and withholds what the user asks of it.
    ClosedItself(PathBuf),
}

impl InTheWay {
    /// What is in the way where the system failed so to read or to make what belongs at the path or what that holds, none where the failure is of no mode and no read-only disk, or where a link at the path leads out of reach.
    pub fn of(
        path: &Path,
        failure: &io::Error,
        filesystem: &(impl FileTextReader + ?Sized),
    ) -> Option<Self> {
        let nearest_standing = || {
            path.ancestors()
                .find(|above| filesystem.path_exists(above).is_ok_and(|stands| stands))
                .map(Path::to_path_buf)
        };
        if failure.kind() == io::ErrorKind::ReadOnlyFilesystem {
            return nearest_standing().map(Self::OnReadOnlyDisk);
        }
        if !tells_of_a_closed_directory(failure) {
            return None;
        }
        if let Some(closed) = closed_directory_above(path, filesystem) {
            return Some(Self::Closed(closed));
        }
        if filesystem.is_a_link(path) && is_out_of_reach(path, filesystem) {
            return None;
        }
        let standing = nearest_standing()?;
        Some(if standing == path {
            Self::ClosedItself(standing)
        } else {
            Self::Unwritable(standing)
        })
    }
}

impl fmt::Display for InTheWay {
    /// What a person does to end it, or, for a disk that takes nothing, that it does not.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed(closed) => write!(
                formatter,
                "open {} to the user of this session",
                closed.display()
            ),
            Self::Unwritable(unwritable) => write!(
                formatter,
                "let the user of this session write in {}",
                unwritable.display()
            ),
            Self::OnReadOnlyDisk(standing) => write!(
                formatter,
                "{} is on a disk that is mounted read-only",
                standing.display()
            ),
            Self::ClosedItself(closed) => write!(
                formatter,
                "open {} to the user of this session alone",
                closed.display()
            ),
        }
    }
}

/// The refusal with what a person does to end it where something is in the way of the path the system failed at, and as it stands where nothing is.
pub fn told_with_its_act(
    told: &impl fmt::Display,
    path: &Path,
    failure: &io::Error,
    filesystem: &impl FileTextReader,
) -> String {
    InTheWay::of(path, failure, filesystem).map_or_else(
        || told.to_string(),
        |in_the_way| format!("{told}; {in_the_way}"),
    )
}

/// The first directory above the path, from the root down, that the user may not enter, none where nothing above it is closed.
pub fn closed_directory_above(
    path: &Path,
    filesystem: &(impl FileTextReader + ?Sized),
) -> Option<PathBuf> {
    path.ancestors()
        .skip(1)
        .filter(|above| is_out_of_reach(&above.join(ITSELF_FROM_INSIDE), filesystem))
        .last()
        .map(Path::to_path_buf)
}

/// Whether the failure to read is that of a directory the user may not list or enter.
pub fn tells_of_a_closed_directory(unread: &io::Error) -> bool {
    unread.kind() == io::ErrorKind::PermissionDenied
}
