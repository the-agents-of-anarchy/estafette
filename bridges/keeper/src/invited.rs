//! The network of the invitation that the environment hands over, judged beside the name that a person gives and beside the file that stands here.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use estafette::cli::handed_invitation::{
    HandedInvitation, InvitationRefused, InvitedNetwork, invitation_from_a_file,
    show_invitation_command,
};
use estafette::config::NetworkConfig;
use estafette::event::ExitStatus;
use estafette::handle::Handle;
use estafette_trace::{INVITATION_VARIABLE, Variable};

use crate::in_the_way::is_out_of_reach;
use crate::kept_directories::KeptDirectories;
use crate::network_commands::{NetworkFilesystem, giving_a_network_up};
use crate::network_file::{NetworkFileError, network_read};
use crate::refusal::A_RUNNING_SERVER_TOO;

/// Where a person gives the name of the network beside the invitation.
#[derive(Debug, Clone, Copy)]
pub enum NameGiven {
    AfterTheCommand,
    InTheVariable,
}

impl NameGiven {
    /// What a person does to give this name.
    fn giving(self, network: &Handle) -> String {
        let name = network.as_str();
        match self {
            Self::AfterTheCommand => format!("give the command the name {name}"),
            Self::InTheVariable => format!("set {} to {name}", Variable::Network),
        }
    }
}

/// The configuration the network's file holds, none where no file stands or the user may not enter its directory.
pub fn standing_configuration(
    config_file: &Path,
    filesystem: &impl NetworkFilesystem,
) -> Result<Option<NetworkConfig>, NetworkFileError> {
    match network_read(config_file, filesystem) {
        Ok(standing) => Ok(Some(standing)),
        Err(NetworkFileError::Read { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            Ok(None)
        }
        Err(NetworkFileError::Read { .. }) if is_out_of_reach(config_file, filesystem) => Ok(None),
        Err(refusal) => Err(refusal),
    }
}

/// The invited network, as it is taken here under the name that a person gave.
pub struct InvitedHere {
    pub network: InvitedNetwork,
    name_given: NameGiven,
}

impl InvitedHere {
    /// The network that the invitation handed over invites to, refused where another network is named.
    pub fn by(
        handed: &HandedInvitation,
        named: Option<&Handle>,
        name_given: NameGiven,
    ) -> Result<Self, InvitationNotTaken> {
        let network = handed.network().map_err(InvitationNotTaken::Refused)?;
        match named.filter(|named| **named != network.network) {
            None => Ok(Self {
                network,
                name_given,
            }),
            Some(named) => Err(InvitationNotTaken::OfAnotherName {
                named: named.clone(),
                invited: network.network,
                name_given,
            }),
        }
    }

    /// Refuses the configuration that stands here under the network's name when its secret or owner is another.
    pub fn require_same_network(
        &self,
        standing: &NetworkConfig,
        directories: &KeptDirectories,
    ) -> Result<(), InvitationNotTaken> {
        if standing.is_of_the_same_network_as(&self.network.config) {
            return Ok(());
        }
        Err(InvitationNotTaken::AnotherNetworkStands {
            network: self.network.network.clone(),
            config_file: directories.network_config_file(&self.network.network),
            name_given: self.name_given,
        })
    }
}

/// Why the invitation handed over is not taken here.
#[derive(Debug)]
pub enum InvitationNotTaken {
    /// Nobody can join by it.
    Refused(InvitationRefused),
    /// Another network is named than the invitation's.
    OfAnotherName {
        named: Handle,
        invited: Handle,
        name_given: NameGiven,
    },
    /// Another network of the invitation's name stands here.
    AnotherNetworkStands {
        network: Handle,
        config_file: PathBuf,
        name_given: NameGiven,
    },
}

impl InvitationNotTaken {
    /// How a process ends that this stops: as a usage error when the invitation or the name beside it is at fault.
    pub const fn exit_status(&self) -> ExitStatus {
        match self {
            Self::Refused(_) | Self::OfAnotherName { .. } => ExitStatus::UsageError,
            Self::AnotherNetworkStands { .. } => ExitStatus::Failure,
        }
    }
}

impl fmt::Display for InvitationNotTaken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(refusal) => write!(formatter, "{refusal}. {A_RUNNING_SERVER_TOO}"),
            Self::OfAnotherName {
                named,
                invited,
                name_given,
            } => write!(
                formatter,
                "the invitation in {INVITATION_VARIABLE} is of another network than {named}: {}, or put into {INVITATION_VARIABLE} the one that {} prints, or unset {INVITATION_VARIABLE}{from_a_file}. {A_RUNNING_SERVER_TOO}",
                name_given.giving(invited),
                show_invitation_command(named.as_str()),
                named = named.as_str(),
                from_a_file = invitation_from_a_file()
            ),
            Self::AnotherNetworkStands {
                network,
                config_file,
                name_given,
            } => write!(
                formatter,
                "network {network} already stands here with another secret or owner than the invitation in {INVITATION_VARIABLE}, so nothing was written. To use it as it is, unset {INVITATION_VARIABLE} and {}. To put the invited one in its place, {}. {A_RUNNING_SERVER_TOO}",
                name_given.giving(network),
                giving_a_network_up(network, config_file.parent().unwrap_or(config_file)),
                network = network.as_str()
            ),
        }
    }
}
