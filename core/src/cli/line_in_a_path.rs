//! The refusal of a path that holds a line with a secret in it, before any path is built from it and so before any message can carry it.

use std::ffi::OsString;
use std::fmt;

use clap::builder::{PathBufValueParser, TypedValueParser};

use super::handed::{INVITATION_VARIABLE, OWNER_KEY_VARIABLE, OWNER_LINE_PREFIX};
use super::host_setup::{HOST_SETUP_VARIABLE, SETUP_LINE_PREFIX};
use crate::dirs::PATH_VARIABLES;
use crate::invite::INVITATION_PREFIX;

/// What the lines that hold a secret start with.
const SECRET_LINE_PREFIXES: [&str; 3] = [INVITATION_PREFIX, SETUP_LINE_PREFIX, OWNER_LINE_PREFIX];
/// What stands between a line's kind with its version and its digits.
const VERSION_END: char = ':';
/// How many hexadecimal digits a key or a network secret is written with.
const SECRET_HEXADECIMAL_DIGITS: usize = 64;
/// The flag that names the cards directory.
const CARDS_DIRECTORY_FLAG: &str = "--cards-dir";

/// A line with a secret in it stands where a path belongs, told by its place alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecretLineInAPath {
    place: &'static str,
}

impl fmt::Display for SecretLineInAPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} holds an invitation, a setup line or an owner key line where a path belongs, so it is not shown and nothing was done; take the line out, and hand it over through {INVITATION_VARIABLE}, {HOST_SETUP_VARIABLE} or {OWNER_KEY_VARIABLE}",
            self.place
        )
    }
}

impl std::error::Error for SecretLineInAPath {}

/// Refuses an environment where a variable that a path is built from holds a line with a secret in it.
///
/// # Errors
///
/// Returns the first such variable.
pub fn require_paths_without_a_secret_line(
    environment: impl Fn(&str) -> Option<OsString>,
) -> Result<(), SecretLineInAPath> {
    PATH_VARIABLES
        .into_iter()
        .find(|variable| {
            environment(variable).is_some_and(|path| holds_a_secret_line(&path.to_string_lossy()))
        })
        .map_or(Ok(()), |place| Err(SecretLineInAPath { place }))
}

/// Reads the cards directory of the command line, refusing a line with a secret in it.
pub(super) fn cards_directory_parser() -> impl TypedValueParser<Value = std::path::PathBuf> {
    PathBufValueParser::new().try_map(|path| {
        if holds_a_secret_line(&path.to_string_lossy()) {
            return Err(SecretLineInAPath {
                place: CARDS_DIRECTORY_FLAG,
            });
        }
        Ok(path)
    })
}

/// Whether the text holds at least so many hexadecimal digits in a row.
#[must_use]
pub fn holds_hexadecimal_digits_in_a_row(text: &str, digits: usize) -> bool {
    text.split(|character: char| !character.is_ascii_hexdigit())
        .any(|row| row.len() >= digits)
}

/// Whether the text holds the start of a line with a secret in it, of any version and in any case, or as many digits in a row as a secret has.
fn holds_a_secret_line(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    holds_hexadecimal_digits_in_a_row(&text, SECRET_HEXADECIMAL_DIGITS)
        || SECRET_LINE_PREFIXES
            .into_iter()
            .any(|prefix| holds_the_prefix_of_any_version(&text, prefix))
}

/// Whether the text holds the prefix of a line, whatever version number stands in it.
fn holds_the_prefix_of_any_version(text: &str, prefix: &str) -> bool {
    let kind = prefix
        .trim_end_matches(VERSION_END)
        .trim_end_matches(|character: char| character.is_ascii_digit());
    text.split(kind).skip(1).any(|after_kind| {
        after_kind
            .split_once(VERSION_END)
            .is_some_and(|(version, _digits)| {
                !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit())
            })
    })
}
