//! What a refusal shows of an argument that may hold a secret put there by a slip.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use estafette_trace::holds_a_secret_line;

use crate::invite::parse_host_line;

/// What a refusal shows in place of an argument which may hold a secret.
pub const ARGUMENT_NOT_SHOWN: &str = "<an argument which may hold a secret, not shown>";
/// How many hexadecimal digits in a row make an argument one that may hold a part of a secret, as a line cut or wrapped on its way leaves one.
const SECRET_PART_HEXADECIMAL_DIGITS: usize = 12;

/// Whether the text holds enough hexadecimal digits in a row to be a part of a key or a network secret.
#[must_use]
pub fn may_hold_a_secret(text: &str) -> bool {
    text.split(|character: char| !character.is_ascii_hexdigit())
        .any(|digits| digits.len() >= SECRET_PART_HEXADECIMAL_DIGITS)
}

/// Whether a sentence may repeat a word of the command line: a whole host line, and any other that neither holds the start of a line with a secret nor may hold a part of one.
pub(crate) fn may_be_repeated(word: &str) -> bool {
    parse_host_line(word).is_ok() || !(holds_a_secret_line(word) || may_hold_a_secret(word))
}

/// What a sentence shows of a word of the command line: the word, or that it is not shown where it is not to be repeated.
#[must_use]
pub fn typed_word_shown(word: &str) -> &str {
    if may_be_repeated(word) {
        word
    } else {
        ARGUMENT_NOT_SHOWN
    }
}

/// What a refusal shows of a value that a tool or a variable was given: its text, or that it is not shown where it may hold a secret.
#[must_use]
pub fn shown_in_a_refusal(argument: &str) -> &str {
    if may_hold_a_secret(argument) {
        ARGUMENT_NOT_SHOWN
    } else {
        argument
    }
}

/// The path that a refusal is of, as far as its sentence may name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathInARefusal {
    Shown(PathBuf),
    NotShown,
}

impl PathInARefusal {
    /// The path as a word of the command line, not shown where that word is not to be repeated.
    pub(crate) fn typed(path: &Path) -> Self {
        Self::shown_if(may_be_repeated(&path.to_string_lossy()), path)
    }

    /// The path that an agent gave a tool, shown with a long run of digits in it too, and not where it holds the start of a line with a secret.
    pub(crate) fn given_to_a_tool(path: &Path) -> Self {
        Self::shown_if(!holds_a_secret_line(&path.to_string_lossy()), path)
    }

    /// The path where it may be shown.
    fn shown_if(may_be_shown: bool, path: &Path) -> Self {
        if may_be_shown {
            Self::Shown(path.to_owned())
        } else {
            Self::NotShown
        }
    }
}

impl fmt::Display for PathInARefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Shown(path) => path.display().fmt(formatter),
            Self::NotShown => formatter.write_str(ARGUMENT_NOT_SHOWN),
        }
    }
}

/// The parser's refusal of a command line with every word left out of it that is not to be repeated, none when there is no such word.
#[must_use]
pub fn refusal_without_secrets(refusal: &str, arguments: &[OsString]) -> Option<String> {
    let arguments: Vec<_> = arguments
        .iter()
        .map(|argument| argument.to_string_lossy())
        .collect();
    let mut hidden: Vec<&str> = arguments
        .iter()
        .flat_map(|argument| {
            let parts = argument.split_once('=').map(<[&str; 2]>::from);
            std::iter::once(&**argument).chain(parts.into_iter().flatten())
        })
        .filter(|text| !may_be_repeated(text))
        .collect();
    if hidden.is_empty() {
        return None;
    }
    hidden.sort_by_key(|text| std::cmp::Reverse(text.len()));
    let shown = hidden.iter().fold(refusal.to_owned(), |shown, text| {
        shown.replace(text, ARGUMENT_NOT_SHOWN)
    });
    if !may_be_repeated(&shown) {
        return Some(format!("error: {ARGUMENT_NOT_SHOWN}\n"));
    }
    Some(shown)
}
