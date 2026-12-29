//! A file as its sender reads it: opened once, judged by what was opened, and refused with what to do.

use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use estafette_private_entry::open_without_waiting;

use crate::argument_shown::path_shown_in_a_refusal;
use crate::errors::NOTHING_WAS_SENT;
use crate::file_name::FileName;
use crate::wire::MESSAGE_BODY_LIMIT_BYTES;

/// A file read whole, which goes to a member under its name.
#[derive(Debug)]
pub struct FileToSend {
    pub(crate) name: FileName,
    pub(crate) contents: Vec<u8>,
}

/// A file that is not sent, and why; its text is the sentence an agent is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileNotSent {
    pub path: PathBuf,
    pub fault: FileFault,
}

/// Why a file is not sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileFault {
    /// The path does not start at the root, and nobody can tell where this process stands.
    NotAWholePath,
    NoRegularFile,
    Unreadable {
        cause: String,
    },
    TooLarge {
        bytes: u64,
    },
    /// No member takes a file under the last part of its path.
    NameRefused,
}

impl From<io::Error> for FileFault {
    fn from(failure: io::Error) -> Self {
        Self::Unreadable {
            cause: failure.to_string(),
        }
    }
}

impl FileToSend {
    /// Reads the file at the whole path, a link to one too, waiting for no writer.
    ///
    /// # Errors
    /// `FileNotSent` where a member takes no such file or it cannot be read.
    pub(crate) fn at(path: PathBuf) -> Result<Self, FileNotSent> {
        read_whole(&path).map_err(|fault| FileNotSent { path, fault })
    }
}

/// What is opened at the path, judged and read, or why it is no file to send.
fn read_whole(path: &Path) -> Result<FileToSend, FileFault> {
    if !path.is_absolute() {
        return Err(FileFault::NotAWholePath);
    }
    let file = open_without_waiting(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(FileFault::NoRegularFile);
    }
    let name = path
        .file_name()
        .and_then(|name| FileName::try_from(name.to_str()?).ok())
        .ok_or(FileFault::NameRefused)?;
    let limit = bytes_of(MESSAGE_BODY_LIMIT_BYTES);
    let mut contents = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut contents)?;
    let bytes = opened.len().max(bytes_of(contents.len()));
    if bytes > limit {
        return Err(FileFault::TooLarge { bytes });
    }
    Ok(FileToSend { name, contents })
}

/// The length as a file's size is counted.
fn bytes_of(length: usize) -> u64 {
    u64::try_from(length).unwrap_or(u64::MAX)
}

impl fmt::Display for FileNotSent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = path_shown_in_a_refusal(&self.path);
        write!(formatter, "{NOTHING_WAS_SENT}: ")?;
        match &self.fault {
            FileFault::NotAWholePath => write!(
                formatter,
                "{path} is no whole path. Give the path from the root."
            ),
            FileFault::NoRegularFile => write!(
                formatter,
                "{path} is no regular file. Give the path of one file."
            ),
            FileFault::Unreadable { cause } => write!(
                formatter,
                "{path} cannot be read: {cause}. Give the path of a file that you can read."
            ),
            FileFault::TooLarge { bytes } => write!(
                formatter,
                "{path} holds {bytes} bytes, over the limit of {MESSAGE_BODY_LIMIT_BYTES}. Send it in parts."
            ),
            FileFault::NameRefused => write!(
                formatter,
                "no file goes under the name of {path}, which holds a line break or another control character. Give the file another name."
            ),
        }
    }
}

impl std::error::Error for FileNotSent {}
