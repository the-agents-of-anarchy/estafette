//! How a doctor tells of its checks: a line for each the moment it is decided, and an exit status of them all.

use std::fmt;
use std::io::{self, Write};

use super::lines::tab_separated_line;
use crate::event::ExitStatus;

pub const ITEM_SEPARATOR: &str = "; ";
const PASSED_WORD: &str = "pass";
const FAILED_WORD: &str = "fail";
/// A doctor run that could not report, stated for whoever ran it.
#[derive(Debug)]
pub struct DoctorError(io::Error);

impl fmt::Display for DoctorError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "cannot write the result: {}", self.0)
    }
}

impl std::error::Error for DoctorError {}

/// What a check decided, with the detail printed beside it.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Passed(String),
    Failed(String),
}

impl Verdict {
    /// Passes with the detail when no item failed, else fails listing every failed item.
    #[must_use]
    pub fn of_failures(passed_detail: String, failures: &[String]) -> Self {
        if failures.is_empty() {
            Self::Passed(passed_detail)
        } else {
            Self::Failed(failures.join(ITEM_SEPARATOR))
        }
    }
}

/// Prints each check as one line the moment it is decided, and remembers whether any failed.
pub struct Report<'stream, Stream: Write> {
    stdout: &'stream mut Stream,
    any_failed: bool,
}

impl<'stream, Stream: Write> Report<'stream, Stream> {
    /// A report that has printed nothing and failed nothing.
    pub const fn new(stdout: &'stream mut Stream) -> Self {
        Self {
            stdout,
            any_failed: false,
        }
    }

    /// Prints the check's line and flushes it, remembering a failed verdict.
    ///
    /// # Errors
    /// `DoctorError` when the result stream refuses.
    pub fn record(&mut self, check: impl NamedCheck, verdict: &Verdict) -> Result<(), DoctorError> {
        let (word, detail) = match verdict {
            Verdict::Passed(detail) => (PASSED_WORD, detail),
            Verdict::Failed(detail) => {
                self.any_failed = true;
                (FAILED_WORD, detail)
            }
        };
        let line = tab_separated_line(&[check.name(), word, detail]);
        self.stdout
            .write_all(line.as_bytes())
            .and_then(|()| self.stdout.flush())
            .map_err(DoctorError)
    }

    /// The exit status of the whole report: failure when any check failed.
    #[must_use]
    pub const fn exit_status(&self) -> ExitStatus {
        if self.any_failed {
            ExitStatus::DoctorFoundFailedCheck
        } else {
            ExitStatus::Success
        }
    }
}

/// A check that opens its line with its own word.
pub trait NamedCheck {
    /// The word that opens the check's line.
    fn name(self) -> &'static str;
}
