//! The commands that ask a keeper for what they need, how their command line tells them of one, and the one way in which a network is handed to them.

use std::ffi::OsString;

use clap::builder::{OsStringValueParser, PathBufValueParser, TypedValueParser};
use clap::error::ErrorKind;
use clap::{Arg, ArgMatches, Args, Command, FromArgMatches};
use estafette_trace::require_path_without_a_secret_line;

use super::handed::INVITATION_VARIABLE;
use super::infra::RUN_INFRASTRUCTURE_COMMAND;
use super::lines::add_host_command;
use super::network::{
    HandedInvitation, InvitationRefused, NameGiven, NetworkToServeError, ServingCommand,
};
use super::observer::TAIL_COMMAND;
use crate::clock::MonotonicTime;
use crate::config::{Host, InvitedHostsNotMoved, NetworkConfig, StandingHosts};
use crate::event::{Event, ProcessEvent, RunRecord};
use crate::handle::Handle;
use crate::keeper::{KEEPER_FLAG, Keeper, KeeperRefusal, KeeperVerb};
use crate::program::Program;
use crate::session_start::{NetworkKeeping, SessionNetwork};

/// The name by which the command line knows the network a command is told of.
const NETWORK_ARGUMENT: &str = "network";
/// The name by which the command line knows the keeper a command is told of.
const KEEPER_ARGUMENT: &str = "keeper";
/// The name by which the command line knows the directory of the cards of this machine.
const CARDS_DIRECTORY_ARGUMENT: &str = "cards_dir";
/// What ends the options of a command line.
const OPTIONS_END: &str = "--";

/// What the help says, wherever it tells of a network without a file here, of a command that is told of a keeper.
pub(super) const WHICH_NETWORK_WITH_A_KEEPER: &str = "with `--keeper` the network is the one that the invitation in `ESTAFETTE_INVITATION` names, else the keeper's, who makes `local` where it keeps none";

/// What a network's name beside a keeper is refused with.
const NAME_BESIDE_A_KEEPER: &str = "beside a keeper the network is the one that the invitation in ESTAFETTE_INVITATION names, else the keeper's, so its name is left out of the call";
/// What is said beside that where the word too many may be one of a message.
const MESSAGE_OF_SEVERAL_WORDS: &str = ", and a message of several words stands in quotes";

/// A command that asks a keeper for what it needs where it is told of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOfAKeeper {
    Serving(ServingCommand),
    Tail,
    /// It runs a host, which the build with the feature `relay` alone does.
    Host,
}

impl CommandOfAKeeper {
    /// Every such command, the one list for estafette and for the keeper that runs it.
    pub const ALL: [Self; 6] = [
        Self::Serving(ServingCommand::Mcp),
        Self::Serving(ServingCommand::Doctor),
        Self::Serving(ServingCommand::ShowPeers),
        Self::Serving(ServingCommand::TestSend),
        Self::Tail,
        Self::Host,
    ];

    /// The name the command line parses the command by.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Serving(command) => command.name(),
            Self::Tail => TAIL_COMMAND,
            Self::Host => RUN_INFRASTRUCTURE_COMMAND,
        }
    }
}

/// How a command line names a network of this machine: by a name, or, where the command finds one without, by a name or none.
pub trait NetworkNamed: Sized {
    /// Whether the command line needs the name.
    const IS_NEEDED: bool;

    /// What the command line named, none where it lacks a name that it needs.
    fn of(name: Option<Handle>) -> Option<Self>;
}

impl NetworkNamed for Handle {
    const IS_NEEDED: bool = true;

    fn of(name: Option<Handle>) -> Option<Self> {
        name
    }
}

impl NetworkNamed for Option<Handle> {
    const IS_NEEDED: bool = false;

    fn of(name: Option<Handle>) -> Option<Self> {
        Some(name)
    }
}

/// Where a command has its network from, beside an invitation that its environment may hold.
#[derive(Debug, Clone)]
pub enum NetworkFrom<Named> {
    /// The files of this machine, by what the command line named.
    FilesHere(Named),
    AKeeper(Keeper),
}

impl<Named> NetworkFrom<Named> {
    /// The keeper the command was told of.
    pub const fn keeper(&self) -> Option<&Keeper> {
        match self {
            Self::FilesHere(_) => None,
            Self::AKeeper(keeper) => Some(keeper),
        }
    }
}

/// The network and the keeper as the command line spells them.
#[derive(Args)]
struct NetworkFromArguments {
    network: Option<Handle>,
    /// The program that keeps the network, the members' keys and the members met, run with one verb whenever one of them is needed, so that no file of a network, or of a member's card or key, is read here, and no network is named; beside `ESTAFETTE_INVITATION`, which says which network, it adds the hosts it keeps of that one, and the key that `ESTAFETTE_KEY` hands to `mcp` is not asked of it
    #[arg(long, value_name = "PATH", value_parser = keeper_parser(), conflicts_with = NETWORK_ARGUMENT)]
    keeper: Option<Keeper>,
}

impl<Named: NetworkNamed> Args for NetworkFrom<Named> {
    fn augment_args(command: Command) -> Command {
        NetworkFromArguments::augment_args(command)
            .mut_args(on_the_network(|network| network.required(Named::IS_NEEDED)))
            .defer(|command| {
                let command = with_no_cards_directory_beside_a_keeper(command);
                if Named::IS_NEEDED {
                    typed_with_a_name_or_a_keeper(command)
                } else {
                    command
                }
            })
    }

    fn augment_args_for_update(command: Command) -> Command {
        NetworkFromArguments::augment_args_for_update(command)
    }
}

impl<Named: NetworkNamed> FromArgMatches for NetworkFrom<Named> {
    fn from_arg_matches(matches: &ArgMatches) -> Result<Self, clap::Error> {
        let NetworkFromArguments { network, keeper } =
            NetworkFromArguments::from_arg_matches(matches)?;
        keeper
            .map(Self::AKeeper)
            .or_else(|| Named::of(network).map(Self::FilesHere))
            .ok_or_else(|| clap::Error::new(ErrorKind::MissingRequiredArgument))
    }

    fn update_from_arg_matches(&mut self, matches: &ArgMatches) -> Result<(), clap::Error> {
        *self = Self::from_arg_matches(matches)?;
        Ok(())
    }
}

/// The change made to the argument that names the network, every other staying as it is.
fn on_the_network(mut change: impl FnMut(Arg) -> Arg) -> impl FnMut(Arg) -> Arg {
    move |argument| {
        if argument.get_id() == NETWORK_ARGUMENT {
            change(argument)
        } else {
            argument
        }
    }
}

/// The change that gives the network of a command its help, which ends with whose network it is beside a keeper.
pub fn network_described(help: &str) -> impl FnMut(Arg) -> Arg {
    let help = format!("{help}; {WHICH_NETWORK_WITH_A_KEEPER}, and is not named");
    on_the_network(move |network| network.help(help.clone()))
}

/// The command, which refuses a directory of cards beside a keeper where it takes one at all.
fn with_no_cards_directory_beside_a_keeper(command: Command) -> Command {
    if command
        .get_arguments()
        .any(|argument| argument.get_id() == CARDS_DIRECTORY_ARGUMENT)
    {
        command.mut_arg(KEEPER_ARGUMENT, |keeper| {
            keeper.conflicts_with(CARDS_DIRECTORY_ARGUMENT)
        })
    } else {
        command
    }
}

/// The command with a usage of two lines, by its network's name or by a keeper, each spelled from the arguments that the command holds once it is whole.
fn typed_with_a_name_or_a_keeper(command: Command) -> Command {
    let mut whole = command.clone();
    whole.build();
    let whole = whole.mut_args(on_the_network(|network| network.required(true)));
    let typed = format!("{} {} [OPTIONS]", Program::Estafette, whole.get_name());
    let network = usage_of(&whole, |argument| argument.get_id() == NETWORK_ARGUMENT);
    let keeper = usage_of(&whole, |argument| argument.get_id() == KEEPER_ARGUMENT);
    let words = usage_of(&whole, |argument| {
        argument.get_id() != NETWORK_ARGUMENT
            && (argument.is_positional() || argument.is_required_set())
    });
    command.override_usage(format!(
        "{typed}{network}{words}\n       {typed}{keeper}{words}"
    ))
}

/// The chosen arguments of a command as a usage spells them, each after a space.
fn usage_of(command: &Command, is_chosen: impl Fn(&Arg) -> bool) -> String {
    let spelled = command
        .get_arguments()
        .filter(|argument| is_chosen(argument))
        .map(ToString::to_string);
    std::iter::once(String::new())
        .chain(spelled)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The command line that reads the arguments: where they name a keeper, the words of a command that takes one begin after the network's name, which such a command does without.
#[must_use]
pub fn command_line_for(arguments: &[OsString], command_line: Command) -> Command {
    if !name_a_keeper(arguments) {
        return command_line;
    }
    command_line.mut_subcommands(|command| {
        if CommandOfAKeeper::ALL
            .iter()
            .any(|asking| asking.name() == command.get_name())
        {
            with_the_networks_name_after_every_word(command)
        } else {
            command
        }
    })
}

/// The refusal of the command line, or, where it holds one word more than its command takes beside a keeper, that of a network's name, whichever word was refused first, which tells of a message's words too where the command takes a message.
#[must_use]
pub fn refusal_beside_a_keeper(
    refusal: clap::Error,
    arguments: &[OsString],
    command_line: Command,
) -> clap::Error {
    let read_whatever_the_words = command_line_for(arguments, command_line)
        .ignore_errors(true)
        .mut_subcommands(|command| {
            command.mut_args(|argument| match argument.get_index() {
                Some(_) => argument.value_parser(OsStringValueParser::new()),
                None => argument,
            })
        })
        .try_get_matches_from(arguments);
    let holds_both = |typed: &ArgMatches| {
        [KEEPER_ARGUMENT, NETWORK_ARGUMENT]
            .iter()
            .all(|argument| typed.try_contains_id(argument).unwrap_or(false))
    };
    match read_whatever_the_words.as_ref().map(ArgMatches::subcommand) {
        Ok(Some((command, typed))) if holds_both(typed) => {
            let of_a_message = if command == ServingCommand::TestSend.name() {
                MESSAGE_OF_SEVERAL_WORDS
            } else {
                ""
            };
            clap::Error::raw(
                ErrorKind::ArgumentConflict,
                format!("{NAME_BESIDE_A_KEEPER}{of_a_message}\n"),
            )
        }
        _ => refusal,
    }
}

/// Whether the arguments hold the option that names a keeper.
fn name_a_keeper(arguments: &[OsString]) -> bool {
    arguments
        .iter()
        .map(|argument| argument.to_string_lossy())
        .take_while(|argument| argument != OPTIONS_END)
        .any(|argument| {
            argument
                .strip_prefix(KEEPER_FLAG)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
        })
}

/// The command with the network's name moved behind its other words, where no word of a whole call is taken for it and one too many is refused as a name beside a keeper.
fn with_the_networks_name_after_every_word(command: Command) -> Command {
    let words = command.get_positionals().count();
    let mut places = 1..words;
    command.mut_args(move |argument| {
        if !argument.is_positional() {
            argument
        } else if argument.get_id() == NETWORK_ARGUMENT {
            argument.index(words).required(false).hide(true)
        } else {
            argument.index(places.next())
        }
    })
}

/// Reads the keeper's path of the command line, from the directory the command runs in where it is not whole, refusing a line with a secret in it.
fn keeper_parser() -> impl TypedValueParser<Value = Keeper> {
    PathBufValueParser::new()
        .try_map(|path| {
            require_path_without_a_secret_line(KEEPER_FLAG, &path.to_string_lossy()).map(|()| path)
        })
        .try_map(|path| std::path::absolute(path).map(Keeper::at))
}

/// A network that was handed to a command which names a keeper.
pub struct NetworkHandedOver {
    pub(crate) config: NetworkConfig,
    pub(crate) by: HandedBy,
}

/// What handed a command its network, and the name it told.
pub(crate) enum HandedBy {
    /// The environment's invitation, for this process alone.
    TheInvitation(Handle),
    /// The keeper, which goes on keeping it and may tell no name.
    TheKeeper {
        keeper: Keeper,
        name: Option<Handle>,
    },
    /// The invitation, which names it, and the keeper, which has it and goes on keeping it.
    Both {
        keeper: Keeper,
        name: Handle,
        invited: InvitedBesideTheKept,
    },
}

/// What an invitation tells of the hosts of a network beside what the keeper has of them.
pub(crate) struct InvitedBesideTheKept {
    /// Those of the network handed over that the keeper lacks.
    pub(crate) alone_in_the_invitation: Vec<Host>,
    /// Those that both name, each at a relay of its own, none where there is no such host.
    pub(crate) hosts_not_moved: Option<InvitedHostsNotMoved>,
}

impl NetworkHandedOver {
    /// Records the hosts that the invitation names at other relays than the keeper, whose are used.
    pub fn record_hosts_not_moved(&self, record: &dyn Fn(Event)) {
        if let HandedBy::Both { invited, .. } = &self.by
            && let Some(not_moved) = &invited.hosts_not_moved
        {
            record(ProcessEvent::InvitedHostsNotMoved(not_moved.clone()).into());
        }
    }
}

impl From<NetworkHandedOver> for SessionNetwork {
    fn from(handed_over: NetworkHandedOver) -> Self {
        Self {
            config: handed_over.config,
            keeping: match handed_over.by {
                HandedBy::TheInvitation(_) => NetworkKeeping::InThisProcessAlone,
                HandedBy::TheKeeper { keeper, .. } | HandedBy::Both { keeper, .. } => {
                    NetworkKeeping::AtAKeeper(keeper)
                }
            },
        }
    }
}

/// Why no network was handed over.
pub enum NoNetworkHandedOver {
    /// The invitation is not taken.
    Invitation(InvitationRefused),
    /// The keeper gives none.
    Keeper(KeeperRefusal),
}

impl From<NoNetworkHandedOver> for NetworkToServeError {
    fn from(refused: NoNetworkHandedOver) -> Self {
        match refused {
            NoNetworkHandedOver::Invitation(refusal) => Self::Invitation(refusal),
            NoNetworkHandedOver::Keeper(refusal) => Self::Keeper(refusal),
        }
    }
}

/// The network handed to a command that names a keeper: the invitation's, with the hosts that the keeper has of it, a keeper that does not tell it being recorded, else the keeper's.
///
/// # Errors
///
/// Returns [`NoNetworkHandedOver`] where the invitation is not taken or, where no invitation is handed over, the keeper gives no network.
pub async fn network_handed_over(
    invitation: Option<HandedInvitation>,
    keeper: &Keeper,
    clock: &dyn MonotonicTime,
    record: &RunRecord,
) -> Result<NetworkHandedOver, NoNetworkHandedOver> {
    let invited = invitation
        .map(|invitation| InvitedBesideAKeeper::by(&invitation, keeper))
        .transpose()
        .map_err(NoNetworkHandedOver::Invitation)?;
    network_asked_of(keeper, invited.as_ref(), clock, record)
        .await
        .map_err(NoNetworkHandedOver::Keeper)
}

/// The network that an invitation invites to beside a keeper, judged once for however often the keeper is asked.
pub struct InvitedBesideAKeeper {
    name: Handle,
    config: NetworkConfig,
}

impl InvitedBesideAKeeper {
    /// The network of the invitation handed over, about which the keeper is asked from here on.
    ///
    /// # Errors
    ///
    /// Returns [`InvitationRefused`] where nobody can join by the invitation.
    pub fn by(invitation: &HandedInvitation, keeper: &Keeper) -> Result<Self, InvitationRefused> {
        let invited = invitation.network(None, NameGiven::InTheVariable)?;
        Ok(Self {
            name: invited.network.clone(),
            config: keeper.configuration_to_stay_in(invitation.told_to_a_keeper(invited)),
        })
    }
}

/// The network that the keeper is asked for now: the invitation's, with the hosts that the keeper has of it, a keeper that does not tell it being recorded, else the keeper's.
///
/// # Errors
///
/// Returns [`KeeperRefusal`] where no invitation is handed over and the keeper gives no network.
pub async fn network_asked_of(
    keeper: &Keeper,
    invited: Option<&InvitedBesideAKeeper>,
    clock: &dyn MonotonicTime,
    record: &RunRecord,
) -> Result<NetworkHandedOver, KeeperRefusal> {
    let Some(InvitedBesideAKeeper { name, config }) = invited else {
        let kept = keeper.network(clock).await?;
        return Ok(NetworkHandedOver {
            config: keeper.configuration_to_stay_in(kept),
            by: HandedBy::TheKeeper {
                keeper: keeper.clone(),
                name: keeper.network_asked_about().cloned(),
            },
        });
    };
    match keeper.network(clock).await {
        Ok(kept) if kept.config.is_of_the_same_network_as(config) => {
            return Ok(handed_over_by_both(
                keeper.configuration_to_stay_in(kept),
                config,
                keeper,
                name.clone(),
            ));
        }
        Ok(_of_another) => {}
        Err(refusal) => {
            let verb = KeeperVerb::Network;
            record(ProcessEvent::KeeperFailed { verb, refusal }.into());
        }
    }
    Ok(NetworkHandedOver {
        config: config.clone(),
        by: HandedBy::TheInvitation(name.clone()),
    })
}

/// The network that the keeper has, with the hosts added that the invitation to it names and the keeper lacks.
fn handed_over_by_both(
    kept: NetworkConfig,
    invited: &NetworkConfig,
    keeper: &Keeper,
    name: Handle,
) -> NetworkHandedOver {
    let (grown, at_two_relays) = kept.with_hosts_added_from(invited);
    let alone_in_the_invitation = grown
        .iter()
        .flat_map(|grown| &grown.hosts)
        .filter(|host| kept.hosts.iter().all(|held| held.id != host.id))
        .cloned()
        .collect();
    let hosts_not_moved = (!at_two_relays.is_empty()).then(|| InvitedHostsNotMoved {
        variable: INVITATION_VARIABLE,
        network: name.clone(),
        standing: StandingHosts::AtTheKeeper,
        hosts: at_two_relays,
        moving_command: add_host_command(Program::Keeper, &name),
    });
    NetworkHandedOver {
        config: grown.unwrap_or(kept),
        by: HandedBy::Both {
            keeper: keeper.clone(),
            name,
            invited: InvitedBesideTheKept {
                alone_in_the_invitation,
                hosts_not_moved,
            },
        },
    }
}
