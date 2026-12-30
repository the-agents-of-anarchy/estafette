//! A file as its sender reads it: opened once, judged by what was opened, and refused with what to do.

#![expect(
    clippy::disallowed_methods,
    reason = "here the file that a member sends is read, by the path it was handed"
)]

use std::ffi::OsStr;
use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use estafette_private_entry::open_without_waiting;

use crate::argument_shown::path_shown_in_a_refusal;
use crate::errors::NOTHING_WAS_SENT;
use crate::file_name::{FileName, NoNameOfAFile};
use crate::wire::MESSAGE_BODY_LIMIT_BYTES;

/// A file read whole, no larger than one that goes to a member, and the name it goes under.
#[derive(Debug)]
pub struct FileToSend {
    name: FileName,
    contents: Vec<u8>,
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
    NameRefused(NoNameOfAFile),
}

impl From<NoNameOfAFile> for FileFault {
    fn from(refusal: NoNameOfAFile) -> Self {
        Self::NameRefused(refusal)
    }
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

    /// The name and the contents, given away.
    pub(crate) fn into_name_and_contents(self) -> (FileName, Vec<u8>) {
        (self.name, self.contents)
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
        .and_then(OsStr::to_str)
        .ok_or(NoNameOfAFile::LeavesItsDirectory)
        .and_then(FileName::try_from)?;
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
            FileFault::NameRefused(refusal) => write!(
                formatter,
                "no file goes under the name of {path}, which {refusal}. Give the file another name."
            ),
        }
    }
}

impl std::error::Error for FileNotSent {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::each_arm::assert_each_arm;

    #[test]
    fn a_file_goes_to_a_member_point_6_each_name_that_is_refused_is_told_by_its_own_cause() {
        let too_long = "é".repeat(128);
        let cases = [
            (
                "two\nlines",
                "holds a control character, or one that breaks a line or turns its direction",
            ),
            (
                too_long.as_str(),
                "ends in a name of 256 bytes, over the limit of 255",
            ),
            ("", "ends in the name of no file"),
        ];

        let told = |name: &&str| {
            FileNotSent {
                path: "/home/amy/a file".into(),
                fault: FileName::try_from(*name).unwrap_err().into(),
            }
            .to_string()
        };
        assert_each_arm(
            &cases.map(|(name, why)| {
                (
                    name,
                    format!("Nothing was sent: no file goes under the name of /home/amy/a file, which {why}. Give the file another name."),
                )
            }),
            told,
            cases.len(),
        );
    }

    /// Why the file at the path is not sent, none where it is.
    #[cfg(target_os = "linux")]
    fn fault_of(path: &str) -> Option<FileFault> {
        FileToSend::at(path.into())
            .err()
            .map(|refused| refused.fault)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_goes_to_a_member_point_5_a_file_that_holds_more_than_its_told_size_is_refused_by_what_it_holds()
     {
        assert_eq!(std::fs::metadata("/proc/kallsyms").unwrap().len(), 0);
        assert_eq!(
            fault_of("/proc/kallsyms"),
            Some(FileFault::TooLarge { bytes: 1_048_577 })
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_goes_to_a_member_point_4_a_file_whose_reading_fails_is_refused_and_not_sent_as_far_as_it_was_read()
     {
        assert!(std::fs::metadata("/proc/self/mem").unwrap().is_file());
        assert!(matches!(
            fault_of("/proc/self/mem"),
            Some(FileFault::Unreadable { .. })
        ));
    }
}
