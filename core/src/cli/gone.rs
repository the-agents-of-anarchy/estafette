use std::ffi::OsString;
use std::fmt;

use crate::program::{ESTAFETTE, KEEPER};

/// Each command that this program once took, by its words, with the words of the keeper's that took its place, one of two words before the one word that begins it.
const TAKEN_BY_THE_KEEPER: [(&str, &str); 10] = [
    ("create-card", "create <name>"),
    ("list-cards", "list"),
    ("network create", "network create <network>"),
    ("network join", "network join '<invitation>'"),
    (
        "network add-host",
        "network add-host <network> '<host address line>'",
    ),
    (
        "network show-invitation",
        "network show-invitation <network>",
    ),
    ("network show-owner-key", "network show-owner-key <network>"),
    (
        "network prepare-host",
        "network prepare-host <network> '<domain>'",
    ),
    (
        "network certify",
        "network certify <network> '<host address line>'",
    ),
    ("network", "network --help"),
];

/// A command typed to this program that the keeper has taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakenByTheKeeper {
    typed: &'static str,
    of_the_keeper: &'static str,
}

impl TakenByTheKeeper {
    /// The command that the arguments after the program's name begin with, none where the keeper took none of that name.
    #[must_use]
    pub fn typed_in(arguments: &[OsString]) -> Option<Self> {
        TAKEN_BY_THE_KEEPER
            .into_iter()
            .find(|(typed, _of_the_keeper)| {
                let words: Vec<&str> = typed.split(' ').collect();
                arguments.len() >= words.len()
                    && arguments
                        .iter()
                        .zip(&words)
                        .all(|(argument, word)| argument == word)
            })
            .map(|(typed, of_the_keeper)| Self {
                typed,
                of_the_keeper,
            })
    }
}

impl fmt::Display for TakenByTheKeeper {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "`{ESTAFETTE} {}` is a command of the keeper now: `{KEEPER} {}`",
            self.typed, self.of_the_keeper
        )
    }
}

impl std::error::Error for TakenByTheKeeper {}
