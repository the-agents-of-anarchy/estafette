//! The commands that work on a network handed to them, how their command line tells them of a keeper, and the one way in which the network is handed over.

use std::fmt;

use clap::Args;
use clap::builder::{PathBufValueParser, TypedValueParser};
use estafette_trace::require_path_without_a_secret_line;

use super::handed_invitation::{HandedInvitation, InvitationRefused};
use super::infra::RUN_INFRASTRUCTURE_COMMAND;
use super::lines::add_host_command;
use crate::clock::MonotonicTime;
use crate::config::{Host, InvitedHostsNotMoved, NetworkConfig};
use crate::event::{Event, ExitStatus, ProcessEvent, RunRecord};
use crate::handle::Handle;
use crate::keeper::{KEEPER_FLAG, Keeper, KeeperRefusal, KeeperVerb};
use crate::network_told::NetworkTold;
use crate::program::KEEPER;
use crate::session_start::{NO_NETWORK_HANDED_OVER, NetworkKeeping, SessionNetwork};
use estafette_trace::INVITATION_VARIABLE;

/// Whose network a command works on, as its help says it.
#[must_use]
pub fn which_network() -> String {
    format!(
        "the network is the one that the invitation in `{INVITATION_VARIABLE}` names, else, with `{KEEPER_FLAG}`, the keeper's, who makes `{}` where it keeps none",
        Handle::local_network().as_str()
    )
}

/// A command that works on a network handed over, and asks a keeper for what it needs where it is told of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOfAKeeper {
    Mcp,
    Doctor,
    ShowPeers,
    TestSend,
    Tail,
    /// It runs a host, which the build with the feature `relay` alone does.
    Host,
}

impl CommandOfAKeeper {
    /// Every such command, the one list for estafette and for the keeper that runs it.
    pub const ALL: [Self; 6] = [
        Self::Mcp,
        Self::Doctor,
        Self::ShowPeers,
        Self::TestSend,
        Self::Tail,
        Self::Host,
    ];

    /// The name the command line parses the command by.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Doctor => "doctor",
            Self::ShowPeers => "show-peers",
            Self::TestSend => "test-send",
            Self::Tail => "tail",
            Self::Host => RUN_INFRASTRUCTURE_COMMAND,
        }
    }
}

/// The keeper that a command line names, beside an invitation that the environment may hold.
#[derive(Debug, Clone, Args)]
pub struct KeeperArg {
    /// The program that keeps the network, the members' keys and the members met, run with one verb whenever one of them is needed; beside `ESTAFETTE_INVITATION`, which says which network and is refused where `ESTAFETTE_NETWORK` names another, it adds the hosts it keeps of that one, and the key that `ESTAFETTE_KEY` hands to `mcp` is not asked of it
    #[arg(long, value_name = "PATH", value_parser = keeper_parser())]
    pub keeper: Option<Keeper>,
}

/// Reads the keeper's path of the command line, from the directory the command runs in where it is not whole, refusing a line with a secret in it.
fn keeper_parser() -> impl TypedValueParser<Value = Keeper> {
    PathBufValueParser::new()
        .try_map(|path| {
            require_path_without_a_secret_line(KEEPER_FLAG, &path.to_string_lossy()).map(|()| path)
        })
        .try_map(|path| std::path::absolute(path).map(Keeper::at))
}

/// A network that was handed to a command.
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

#[cfg(test)]
impl NetworkHandedOver {
    /// The network of the configuration as an invitation that names it so hands it over.
    pub(crate) fn by_an_invitation(name: &str, config: NetworkConfig) -> Self {
        Self {
            config,
            by: HandedBy::TheInvitation(name.parse().unwrap()),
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
#[derive(Debug)]
pub enum NoNetworkHandedOver {
    /// Neither the environment nor a keeper hands one over to the command.
    ByNobody(CommandOfAKeeper),
    /// The invitation is not taken.
    Invitation(InvitationRefused),
    /// The keeper gives none.
    Keeper(KeeperRefusal),
}

impl fmt::Display for NoNetworkHandedOver {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ByNobody(command) => write!(
                formatter,
                "{NO_NETWORK_HANDED_OVER} In a shell, `{KEEPER} run {}` asks the keeper of this machine for it.",
                command.name()
            ),
            Self::Invitation(refusal) => write!(formatter, "{refusal}"),
            Self::Keeper(refusal) => refusal.fmt(formatter),
        }
    }
}

impl NoNetworkHandedOver {
    /// How a process ends that this stops: as a usage error when what the command was told of its network is at fault.
    #[must_use]
    pub const fn exit_status(&self) -> ExitStatus {
        match self {
            Self::Invitation(refusal) => refusal.exit_status(),
            Self::ByNobody(_) | Self::Keeper(_) => ExitStatus::Failure,
        }
    }
}

/// The network handed to the command: the invitation's, with the hosts that a keeper has of it, one that does not tell it being recorded, else the keeper's.
///
/// # Errors
///
/// Returns [`NoNetworkHandedOver`] where the invitation is not taken or, where no invitation is handed over, no keeper is named or it gives no network.
pub async fn network_handed_over(
    command: CommandOfAKeeper,
    invitation: Option<&HandedInvitation>,
    keeper: Option<&Keeper>,
    clock: &dyn MonotonicTime,
    record: &RunRecord,
) -> Result<NetworkHandedOver, NoNetworkHandedOver> {
    match (keeper, invitation) {
        (None, None) => Err(NoNetworkHandedOver::ByNobody(command)),
        (None, Some(invitation)) => invitation
            .network_handed_over()
            .map_err(NoNetworkHandedOver::Invitation),
        (Some(keeper), invitation) => {
            let invited = invitation
                .map(|invitation| InvitedBesideAKeeper::by(invitation, keeper))
                .transpose()
                .map_err(NoNetworkHandedOver::Invitation)?;
            network_asked_of(keeper, invited.as_ref(), clock, record)
                .await
                .map_err(NoNetworkHandedOver::Keeper)
        }
    }
}

impl HandedInvitation {
    /// The network of the invitation alone, where no keeper is named.
    ///
    /// # Errors
    ///
    /// Returns [`InvitationRefused`] where nobody can join by the invitation.
    pub fn network_handed_over(&self) -> Result<NetworkHandedOver, InvitationRefused> {
        let invited = self.network()?;
        Ok(NetworkHandedOver {
            config: invited.config,
            by: HandedBy::TheInvitation(invited.network),
        })
    }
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
    /// Returns [`InvitationRefused`] where nobody can join by the invitation, or the environment names another network to the keeper.
    pub fn by(invitation: &HandedInvitation, keeper: &Keeper) -> Result<Self, InvitationRefused> {
        let invited = invitation.network_beside_a_keeper()?;
        Ok(Self {
            name: invited.network.clone(),
            config: keeper.configuration_to_stay_in(NetworkTold {
                name: Some(invited.network),
                config: invited.config,
            }),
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
        hosts: at_two_relays,
        moving_command: add_host_command(&name),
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
