//! Under which names a file goes from one member to another.

use std::fmt;

use estafette_private_entry::breaks_or_turns_a_line;

/// The most bytes a file's name holds, as file systems have it.
const MOST_NAME_BYTES: usize = 255;
/// What parts the names of a path.
const PATH_SEPARATOR: char = '/';
/// The names by which a directory reaches itself and the one above it.
const NAMES_OF_DIRECTORIES: [&str; 2] = [".", ".."];

/// The name of a file that stands in the directory it is put in, whatever that is, and neither breaks a line nor turns its direction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileName(String);

/// Why no file goes to a member under a text; its text is what a sentence says of the path that ends in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoNameOfAFile {
    /// It names no file that stands in the directory it is put in.
    LeavesItsDirectory,
    TooLong {
        bytes: usize,
    },
    DisturbsItsLine,
}

impl FileName {
    /// The name as text.
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<FileName> for String {
    fn from(name: FileName) -> Self {
        name.0
    }
}

impl TryFrom<&str> for FileName {
    type Error = NoNameOfAFile;

    fn try_from(name: &str) -> Result<Self, NoNameOfAFile> {
        let leaves_its_directory =
            NAMES_OF_DIRECTORIES.contains(&name) || name.contains(PATH_SEPARATOR);
        if name.is_empty() || leaves_its_directory {
            Err(NoNameOfAFile::LeavesItsDirectory)
        } else if name.len() > MOST_NAME_BYTES {
            Err(NoNameOfAFile::TooLong { bytes: name.len() })
        } else if name
            .contains(|character: char| character.is_control() || breaks_or_turns_a_line(character))
        {
            Err(NoNameOfAFile::DisturbsItsLine)
        } else {
            Ok(Self(name.to_owned()))
        }
    }
}

impl fmt::Display for NoNameOfAFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LeavesItsDirectory => formatter.write_str("ends in the name of no file"),
            Self::TooLong { bytes } => write!(
                formatter,
                "ends in a name of {bytes} bytes, over the limit of {MOST_NAME_BYTES}"
            ),
            Self::DisturbsItsLine => formatter.write_str(
                "holds a control character, or one that breaks a line or turns its direction",
            ),
        }
    }
}
