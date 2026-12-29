//! Under which names a file goes from one member to another.

/// The most bytes a file's name holds, as file systems have it.
const MOST_NAME_BYTES: usize = 255;
/// What parts the names of a path.
const PATH_SEPARATOR: char = '/';
/// The names by which a directory reaches itself and the one above it.
const NAMES_OF_DIRECTORIES: [&str; 2] = [".", ".."];

/// The name of a file that stands in the directory it is put in, whatever that is, and breaks no line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileName(String);

/// A text under which no file goes to a member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoNameOfAFile;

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
        if name.is_empty()
            || name.len() > MOST_NAME_BYTES
            || leaves_its_directory
            || name.contains(char::is_control)
        {
            Err(NoNameOfAFile)
        } else {
            Ok(Self(name.to_owned()))
        }
    }
}
