use std::ffi::OsString;
use std::fmt;
use std::net::IpAddr;

use clap::error::{ContextKind, ContextValue, ErrorKind};
use estafette_trace::Variable;

use crate::cli::keeper::CommandOfAKeeper;
use crate::handle::Handle;
use crate::program::{ESTAFETTE, KEEPER};

/// The word before a command that asks for its help.
const HELP: &str = "help";
/// The flag that once named the directory of the cards.
const CARDS_FLAG: &str = "--cards-dir";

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

/// An argument that the commands of a keeper once took, with what stands in its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ArgumentGone {
    /// What a message calls the argument.
    called: &'static str,
    /// What the keeper's command of the same name works on.
    kept: &'static str,
    /// The variable that the keeper reads in the argument's place.
    variable: Variable,
    /// What the variable tells of what is kept.
    told: &'static str,
}

/// The name of the network that a command was to work on.
const NETWORK_NAME: ArgumentGone = ArgumentGone {
    called: "a network's name",
    kept: "on a network that is kept here",
    variable: Variable::Network,
    told: "its name",
};
/// The directory of the cards that a command was to work with.
const CARDS_DIRECTORY: ArgumentGone = ArgumentGone {
    called: "`--cards-dir`",
    kept: "with the cards that are kept here",
    variable: Variable::CardsDirectory,
    told: "their directory",
};

/// What a person typed to this program that it once took and takes no more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gone(Typed);

/// The kinds of what was typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Typed {
    Command {
        typed: &'static str,
        of_the_keeper: &'static str,
    },
    Argument {
        command: CommandOfAKeeper,
        argument: ArgumentGone,
    },
}

impl Gone {
    /// The command that the arguments after the program's name begin with, or that they ask the help of, none where the keeper took none of that name.
    #[must_use]
    pub fn command_in(arguments: &[OsString]) -> Option<Self> {
        let arguments = match arguments {
            [help, asked @ ..] if help == HELP => asked,
            _ => arguments,
        };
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
            .map(|(typed, of_the_keeper)| {
                Self(Typed::Command {
                    typed,
                    of_the_keeper,
                })
            })
    }

    /// The argument that the parser refused of those after the program's name, none where no command ever took such a one.
    #[must_use]
    pub fn argument_in(arguments: &[OsString], refusal: &clap::Error) -> Option<Self> {
        let command = CommandOfAKeeper::ALL.into_iter().find(|command| {
            arguments
                .first()
                .is_some_and(|typed| typed == command.name())
        })?;
        let argument = match refusal.kind() {
            ErrorKind::UnknownArgument => {
                argument_gone(command, text_in(refusal, ContextKind::InvalidArg)?)
            }
            ErrorKind::ValueValidation => {
                let refused = text_in(refusal, ContextKind::InvalidValue)?;
                (is_a_name(refused) && stands_before_an_address(refused, arguments))
                    .then_some(NETWORK_NAME)
            }
            _ => None,
        }?;
        Some(Self(Typed::Argument { command, argument }))
    }
}

/// Which argument the one that a command does not know once was, a message's text being the last where the name of a network came first.
fn argument_gone(command: CommandOfAKeeper, unknown: &str) -> Option<ArgumentGone> {
    if unknown == CARDS_FLAG {
        Some(CARDS_DIRECTORY)
    } else if is_a_name(unknown)
        || (command == CommandOfAKeeper::TestSend && !unknown.starts_with('-'))
    {
        Some(NETWORK_NAME)
    } else {
        None
    }
}

/// Whether a network can have the name.
fn is_a_name(text: &str) -> bool {
    text.parse::<Handle>().is_ok()
}

/// Whether the argument stands right before an IP address, as a network's name stood before the one that a host binds.
fn stands_before_an_address(refused: &str, arguments: &[OsString]) -> bool {
    arguments
        .iter()
        .zip(arguments.iter().skip(1))
        .any(|(argument, next)| {
            argument == refused
                && next
                    .to_str()
                    .is_some_and(|text| text.parse::<IpAddr>().is_ok())
        })
}

/// The text that the parser's refusal holds of the kind.
fn text_in(refusal: &clap::Error, kind: ContextKind) -> Option<&str> {
    match refusal.get(kind)? {
        ContextValue::String(text) => Some(text),
        _ => None,
    }
}

impl fmt::Display for Gone {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Typed::Command {
                typed,
                of_the_keeper,
            } => write!(
                formatter,
                "`{ESTAFETTE} {typed}` is a command of the keeper now: `{KEEPER} {of_the_keeper}`"
            ),
            Typed::Argument { command, argument } => write!(
                formatter,
                "no command of `{ESTAFETTE}` takes {} any more: `{KEEPER} run {}` is the command {}, and {} tells the keeper {}",
                argument.called,
                command.name(),
                argument.kept,
                argument.variable,
                argument.told
            ),
        }
    }
}

impl std::error::Error for Gone {}
