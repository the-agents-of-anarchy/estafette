//! What a person types who knew this program before the keeper took its files: each command and argument that went, and the keeper's command that does the same with every word that was typed.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::Path;

use clap::builder::ValueParser;
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::parser::ValueSource;
use clap::{Arg, ArgAction, ArgMatches, Command, Subcommand};
use estafette_private_entry::{breaks_or_turns_a_line, shell_word};
use estafette_trace::Variable;

use crate::argument_shown::may_be_repeated;
use crate::cli::guide::as_the_guide_shows;
use crate::cli::infra::InfrastructureCommand;
use crate::cli::keeper::CommandOfAKeeper;
use crate::handle::Handle;
use crate::program::{ESTAFETTE, KEEPER};

/// The word before a command, and the flag after one, that asks for its help.
const HELP: &str = "help";
const HELP_LETTER: char = 'h';
/// The argument that a variable takes the place of: the name of the network that a command worked on.
const NETWORK: &str = "network";
/// The flag that a variable takes the place of: the directory of the cards that a command worked with.
const CARDS_DIRECTORY: &str = "cards-dir";
/// The option of a command that asks for what the command does by default.
const DEBUG: &str = "debug";
/// The flag that `estafette-keeper run` gives a command by itself.
const KEEPER_NAMED: &str = "keeper";
/// What stands for a network's name where none was typed.
const A_NETWORK: &str = "'<network>'";
/// What stands for a line that a host prints where none was typed.
const A_HOST_LINE: &str = "'<host address line>'";
/// What a word of a shell command holds beside letters and digits without quotes around it.
const PLAIN_IN_A_SHELL: &str = "-_./:=@%+,";

/// What a command that went took after its own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Taken {
    /// The name of a network, and beside it the flag for the cards, both told to the keeper by a variable.
    NetworkAndCards,
    /// An argument that the keeper's command takes at the same place, by what stands for it where none was typed.
    Argument(&'static str),
}

/// A command that this program once took, with the words of the keeper's that took its place.
struct CommandGone {
    typed: &'static str,
    of_the_keeper: &'static str,
    took: &'static [Taken],
}

/// Each command that went, one of two words before the one word that begins it.
const TAKEN_BY_THE_KEEPER: [CommandGone; 10] = [
    CommandGone {
        typed: "create-card",
        of_the_keeper: "create",
        took: &[Taken::NetworkAndCards, Taken::Argument("'<name>'")],
    },
    CommandGone {
        typed: "list-cards",
        of_the_keeper: "list",
        took: &[Taken::NetworkAndCards],
    },
    CommandGone {
        typed: "network create",
        of_the_keeper: "network create",
        took: &[Taken::Argument(A_NETWORK)],
    },
    CommandGone {
        typed: "network join",
        of_the_keeper: "network join",
        took: &[Taken::Argument("'<invitation>'")],
    },
    CommandGone {
        typed: "network add-host",
        of_the_keeper: "network add-host",
        took: &[Taken::Argument(A_NETWORK), Taken::Argument(A_HOST_LINE)],
    },
    CommandGone {
        typed: "network show-invitation",
        of_the_keeper: "network show-invitation",
        took: &[Taken::Argument(A_NETWORK)],
    },
    CommandGone {
        typed: "network show-owner-key",
        of_the_keeper: "network show-owner-key",
        took: &[Taken::Argument(A_NETWORK)],
    },
    CommandGone {
        typed: "network prepare-host",
        of_the_keeper: "network prepare-host",
        took: &[Taken::Argument(A_NETWORK), Taken::Argument("'<domain>'")],
    },
    CommandGone {
        typed: "network certify",
        of_the_keeper: "network certify",
        took: &[Taken::Argument(A_NETWORK), Taken::Argument(A_HOST_LINE)],
    },
    CommandGone {
        typed: "network",
        of_the_keeper: "network --help",
        took: &[],
    },
];

/// What a person typed to this program that it once took and takes no more, told with the command of the keeper that takes its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gone(String);

impl fmt::Display for Gone {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Gone {}

impl Gone {
    /// The command that the arguments after the program's name begin with, or that they ask the help of, none where the keeper took none of that name.
    #[must_use]
    pub fn command_in(arguments: &[OsString]) -> Option<Self> {
        let arguments = match arguments {
            [help, asked @ ..] if help == HELP => asked,
            _ => arguments,
        };
        TAKEN_BY_THE_KEEPER.iter().find_map(|gone| {
            let after = arguments_after(gone.typed, arguments)?;
            let form = gone.form();
            let line = TypedLine {
                typed: form.clone().try_get_matches_from(after).ok(),
                form,
            };
            Some(Self(format!(
                "`{ESTAFETTE} {}` is a command of the keeper now: `{}`",
                gone.typed,
                line.for_the_keeper(gone.of_the_keeper, line.options_typed())
            )))
        })
    }

    /// The network's name or the flag for the cards that stands among the arguments after the program's name beside what the command takes today, in this build or in the one that runs a host, none where neither does.
    #[must_use]
    pub fn argument_in(
        arguments: &[OsString],
        today: &Command,
        refusal: &clap::Error,
    ) -> Option<Self> {
        let (command, after) = CommandOfAKeeper::ALL.into_iter().find_map(|command| {
            arguments_after(command.name(), arguments).map(|after| (command, after))
        })?;
        let that_runs_a_host = InfrastructureCommand::augment_subcommands(Command::new(ESTAFETTE));
        let in_this_build = today.find_subcommand(command.name());
        let line = TypedLine::with_what_went(
            in_this_build.or_else(|| that_runs_a_host.find_subcommand(command.name()))?,
            after,
            refusal,
        )?;
        let went = match (line.has(NETWORK), line.has(CARDS_DIRECTORY)) {
            (true, false) => "a network's name",
            (true, true) => "a network's name or `--cards-dir`",
            (false, _) => "`--cards-dir`",
        };
        let answer = format!(
            "no command of `{ESTAFETTE}` takes {went} any more, the keeper is told by a variable: `{}`",
            line.for_the_keeper_in_place_of(command)
        );
        Some(Self(if in_this_build.is_some() {
            answer
        } else {
            format!(
                "this `{ESTAFETTE}` runs no host: take the one of the `infrastructure` archive, {}; {answer}",
                as_the_guide_shows()
            )
        }))
    }
}

impl CommandGone {
    /// The arguments that the command took, none of them required, so that what is missing is told by what stands for it.
    fn form(&self) -> Command {
        let took = self.took.iter().flat_map(|taken| match taken {
            Taken::NetworkAndCards => vec![network_argument(), cards_flag()],
            Taken::Argument(placeholder) => vec![argument(placeholder, placeholder)],
        });
        let asks_for_help = (!self.took.is_empty()).then(help_flag);
        form_of(took.chain(asks_for_help))
    }
}

/// A command line of arguments alone, without what the parser adds by itself.
fn form_of(arguments: impl IntoIterator<Item = Arg>) -> Command {
    Command::new(ESTAFETTE)
        .no_binary_name(true)
        .disable_help_flag(true)
        .args(arguments)
}

/// An argument that takes any value, told by the placeholder where it was not typed.
fn argument(name: &'static str, placeholder: &'static str) -> Arg {
    Arg::new(name)
        .value_name(placeholder)
        .value_parser(ValueParser::os_string())
}

/// The name of the network that a command worked on.
fn network_argument() -> Arg {
    argument(NETWORK, A_NETWORK)
}

/// The flag that named the directory of the cards.
fn cards_flag() -> Arg {
    argument(CARDS_DIRECTORY, "'<directory>'").long(CARDS_DIRECTORY)
}

/// The flag that asks for the help of a command.
fn help_flag() -> Arg {
    Arg::new(HELP)
        .short(HELP_LETTER)
        .long(HELP)
        .action(ArgAction::SetTrue)
}

/// The argument of today as a line of before is read by: with any value, which today's own parser judges once it is typed to the keeper, and not asked for where help is.
fn of_any_value(today: &Arg) -> Arg {
    let required = today.is_required_set();
    let taken = if today.get_action().takes_values() {
        today.clone().value_parser(ValueParser::os_string())
    } else {
        today.clone()
    };
    if required {
        taken.required(false).required_unless_present(HELP)
    } else {
        taken
    }
}

/// The arguments after the words that begin the line, none where others begin it.
fn arguments_after<'typed>(
    words: &str,
    arguments: &'typed [OsString],
) -> Option<&'typed [OsString]> {
    words.split(' ').try_fold(arguments, |left, word| {
        left.split_first()
            .filter(|(first, _after)| *first == word)
            .map(|(_first, after)| after)
    })
}

/// Whether the parser refused the flag for the cards, which no slip of today's flags is.
fn is_of_the_cards_flag(refusal: &clap::Error) -> bool {
    refusal.kind() == ErrorKind::UnknownArgument
        && matches!(
            refusal.get(ContextKind::InvalidArg),
            Some(ContextValue::String(unknown)) if unknown.strip_prefix("--") == Some(CARDS_DIRECTORY)
        )
}

/// A line typed as this program once took it.
struct TypedLine {
    form: Command,
    /// What was typed, none where it is no line of the form.
    typed: Option<ArgMatches>,
}

impl TypedLine {
    /// The arguments as a line of what the command takes today beside a network's name, the flag for the cards or both, none where they are no such line and the refusal is of no such flag.
    fn with_what_went(today: &Command, after: &[OsString], refusal: &clap::Error) -> Option<Self> {
        let beside = |went: Vec<Arg>| {
            form_of(
                went.into_iter()
                    .chain(today.get_arguments().map(of_any_value))
                    .chain([help_flag()]),
            )
            .groups(today.get_groups().cloned())
        };
        let named_network = network_argument()
            .required(true)
            .value_parser(|name: &str| name.parse::<Handle>());
        let with_cards = beside(vec![cards_flag().required(true)]);
        [
            beside(vec![named_network, cards_flag()]),
            with_cards.clone(),
        ]
        .into_iter()
        .find_map(|form| {
            let typed = form.clone().try_get_matches_from(after).ok()?;
            Some(Self {
                form,
                typed: Some(typed),
            })
        })
        .or_else(|| {
            is_of_the_cards_flag(refusal).then_some(Self {
                form: with_cards,
                typed: None,
            })
        })
    }

    /// Whether the argument was typed.
    fn has(&self, name: &str) -> bool {
        self.typed.as_ref().is_some_and(|typed| {
            typed.ids().any(|known| known == name)
                && typed.value_source(name) == Some(ValueSource::CommandLine)
        })
    }

    /// The words of the argument as they are typed again, or what stands for it where the line wants one and has none.
    fn words_of(&self, argument: &Arg) -> Vec<String> {
        let name = argument.get_id().as_str();
        let is_wanted = argument.is_positional() || argument.is_required_set();
        if self.has(name) {
            let typed = self.typed.as_ref().and_then(|typed| typed.get_raw(name));
            typed
                .into_iter()
                .flatten()
                .map(|value| typed_again(argument, value))
                .collect()
        } else if is_wanted && !self.has(HELP) {
            vec![placeholder_of(argument)]
        } else {
            Vec::new()
        }
    }

    /// The setting of the variable that takes the argument's place, none where the line wants no such argument.
    fn setting(&self, variable: Variable, name: &str) -> Option<String> {
        self.form
            .get_arguments()
            .filter(|argument| argument.get_id() == name)
            .flat_map(|argument| self.words_of(argument))
            .map(|word| format!("{variable}={word}"))
            .next()
    }

    /// The arguments of the form that are told again after the keeper's words, and not by a variable or by those words.
    fn arguments_told_again(&self) -> impl Iterator<Item = &Arg> {
        self.form.get_arguments().filter(|argument| {
            ![NETWORK, CARDS_DIRECTORY, KEEPER_NAMED, HELP].contains(&argument.get_id().as_str())
        })
    }

    /// The options typed that the keeper's words and the variables do not stand for.
    fn options_typed(&self) -> impl Iterator<Item = &Arg> {
        self.arguments_told_again().filter(move |argument| {
            !argument.is_positional() && self.has(argument.get_id().as_str())
        })
    }

    /// The keeper's command that does what this program's did: its own doctor, which checks the files too and takes no option, where none but the default was typed, or this program's command run by it.
    fn for_the_keeper_in_place_of(&self, command: CommandOfAKeeper) -> String {
        let name = command.name();
        let asks_for_the_default = self.options_typed().all(|option| option.get_id() == DEBUG);
        if command == CommandOfAKeeper::Doctor && asks_for_the_default {
            self.for_the_keeper(name, [])
        } else {
            self.for_the_keeper(&format!("run {name}"), self.options_typed())
        }
    }

    /// The keeper's command of these words with these options, and with every other word of the line that the keeper needs.
    fn for_the_keeper<'line>(
        &self,
        words: &str,
        options: impl IntoIterator<Item = &'line Arg>,
    ) -> String {
        let options = options.into_iter().flat_map(|option| {
            let flag = format!("--{}", option.get_long().unwrap_or_default());
            if option.get_action().takes_values() {
                self.words_of(option)
                    .into_iter()
                    .map(|value| format!("{flag} {value}"))
                    .collect()
            } else {
                vec![flag]
            }
        });
        let places: Vec<String> = self
            .arguments_told_again()
            .filter(|argument| argument.is_positional())
            .flat_map(|place| self.words_of(place))
            .collect();
        let before_a_dash = places
            .iter()
            .any(|word| word.starts_with('-'))
            .then(|| "--".to_owned());
        let help = self.has(HELP).then(|| format!("--{HELP}"));
        let settings = [
            self.setting(Variable::Network, NETWORK),
            self.setting(Variable::CardsDirectory, CARDS_DIRECTORY),
        ];
        settings
            .into_iter()
            .flatten()
            .chain([KEEPER.to_owned(), words.to_owned()])
            .chain(options)
            .chain(before_a_dash)
            .chain(places)
            .chain(help)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// What stands for the argument where it is not typed again: the placeholder of an argument that went, or the name that today's help has for its value.
fn placeholder_of(argument: &Arg) -> String {
    let named = argument
        .get_value_names()
        .and_then(<[_]>::first)
        .map(ToString::to_string)
        .unwrap_or_default();
    if named.contains('<') {
        named
    } else {
        format!("'<{}>'", named.to_lowercase().replace('_', " "))
    }
}

/// The value as one word of a shell command, or what stands for it where it is not to be repeated or would not stay in its line.
fn typed_again(argument: &Arg, value: &OsStr) -> String {
    let text = value.to_string_lossy();
    let is_plain = !text.is_empty()
        && text.chars().all(|character| {
            character.is_ascii_alphanumeric() || PLAIN_IN_A_SHELL.contains(character)
        });
    let leaves_its_line = text
        .chars()
        .any(|character| character.is_control() || breaks_or_turns_a_line(character));
    if leaves_its_line || !may_be_repeated(&text) {
        placeholder_of(argument)
    } else if is_plain {
        text.into_owned()
    } else {
        shell_word(Path::new(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::infra::RUN_INFRASTRUCTURE_COMMAND;
    use crate::old_lines_of_the_guide::{OldLine, old_lines_of_the_guide};

    #[test]
    fn a_host_is_given_up_decision_5_the_program_that_runs_no_host_says_so_and_gives_the_guides_command_with_the_network()
     {
        let that_runs_no_host =
            Command::new(ESTAFETTE).subcommand(Command::new(CommandOfAKeeper::Mcp.name()));
        let beginning = format!("{ESTAFETTE} {RUN_INFRASTRUCTURE_COMMAND} ");
        let of_a_host: Vec<OldLine> = old_lines_of_the_guide()
            .into_iter()
            .filter(|line| line.before.starts_with(&beginning))
            .collect();
        assert!(!of_a_host.is_empty(), "no row begins with {beginning}");
        for line in of_a_host {
            let typed: Vec<OsString> = line.before.split(' ').map(OsString::from).collect();
            let refusal = that_runs_no_host
                .clone()
                .try_get_matches_from(&typed)
                .unwrap_err();

            let gone = Gone::argument_in(&typed[1..], &that_runs_no_host, &refusal).unwrap();

            assert_eq!(
                gone.to_string(),
                format!(
                    "this `estafette` runs no host: take the one of the `infrastructure` archive, as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host shows; no command of `estafette` takes a network's name any more, the keeper is told by a variable: `ESTAFETTE_NETWORK=local {}`",
                    line.now
                )
            );
        }
    }
}
