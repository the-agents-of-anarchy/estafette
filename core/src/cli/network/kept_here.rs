//! Which network the keeper works on: named by the variable, by an invitation or by nobody, and found by whether its file stands here.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::PathBuf;

use super::handed_invitation::{InvitedNetwork, NameGiven, standing_configuration};
use super::{
    HandedInvitation, InvitationRefused, NetworkFilesystem, NetworkToServeError, ServingCommand,
    SettledNetwork, network_of_this_machine,
};
use crate::cli::cards::CardRegistryReader;
use crate::cli::handed::INVITATION_VARIABLE;
use crate::config::ConfigError;
use crate::dirs::{Directories, closed_directory_above};
use crate::handle::Handle;
use crate::program::Program;
use estafette_trace::Variable;

/// Who names the network, judged whole before any file is looked at.
pub struct NetworkNamed(Namer);

/// The one who names the network.
enum Namer {
    Variable(Handle),
    Invitation(InvitedNetwork),
    Nobody,
}

impl NetworkNamed {
    /// Who names the network: the invitation of the environment, which the network that the variable names must agree with, else the variable, else nobody.
    ///
    /// # Errors
    ///
    /// Returns [`InvitationRefused`] for a text that nobody can join by, and for an invitation to another network than the variable names.
    pub fn in_environment(
        variable: Option<Handle>,
        environment: impl Fn(Variable) -> Option<OsString>,
    ) -> Result<Self, InvitationRefused> {
        Ok(Self(
            match (HandedInvitation::in_environment(environment), variable) {
                (Some(handed), variable) => {
                    Namer::Invitation(handed.network(variable.as_ref(), NameGiven::InTheVariable)?)
                }
                (None, Some(network)) => Namer::Variable(network),
                (None, None) => Namer::Nobody,
            },
        ))
    }

    /// What a person sets to have the keeper work on another network than this one.
    pub(crate) fn setting_that_names_another(&self) -> String {
        let variable = Variable::Network;
        match self.0 {
            Namer::Invitation(_) => format!("unset {INVITATION_VARIABLE} and set {variable}"),
            Namer::Variable(_) | Namer::Nobody => format!("set {variable}"),
        }
    }
}

/// The network a verb works on.
#[derive(Debug)]
pub enum WorkedOn {
    /// Its file stands here.
    Standing(Handle),
    /// An invitation names it and its file is not seen here, where no verb makes it.
    InvitedOnly(InvitedAndNotHere),
    /// None is here, and nobody named one.
    NoneYet,
}

impl WorkedOn {
    /// The network whose members and members met the verb reads, `local` where none is here.
    #[must_use]
    pub fn network(&self) -> Handle {
        match self {
            Self::Standing(network) => network.clone(),
            Self::InvitedOnly(invited) => invited.network.clone(),
            Self::NoneYet => Handle::local_network(),
        }
    }
}

/// A network that an invitation names and whose file is not seen here, told by the keeper with what a person does to have it here.
#[derive(Debug)]
pub struct InvitedAndNotHere {
    pub network: Handle,
    /// The directory that keeps the file from being looked for, none where there is no file.
    pub(crate) closed: Option<PathBuf>,
}

impl fmt::Display for InvitedAndNotHere {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let network = self.network.as_str();
        match &self.closed {
            None => write!(
                formatter,
                "network {network} has no file here, only the invitation to it in {INVITATION_VARIABLE}: {} keeps it here",
                Program::Keeper.network_command(&format!("join \"${INVITATION_VARIABLE}\""))
            ),
            Some(closed) => write!(
                formatter,
                "the invitation in {INVITATION_VARIABLE} names network {network}, and its file cannot be looked for: {} is closed to your user, so open it",
                closed.display()
            ),
        }
    }
}

/// What came of looking for the network.
#[derive(Debug)]
pub enum NetworkFound {
    ToWorkOn(WorkedOn),
    /// The variable names it and it is not here, of which the doctor tells and which every other verb refuses.
    NamedAndMissing {
        network: Handle,
        refusal: ConfigError,
    },
}

impl NetworkFound {
    /// The network to work on, one that is named and not here being refused.
    ///
    /// # Errors
    ///
    /// Returns the `ConfigError` of the file that is not here.
    pub fn required(self) -> Result<WorkedOn, ConfigError> {
        match self {
            Self::ToWorkOn(worked_on) => Ok(worked_on),
            Self::NamedAndMissing { refusal, .. } => Err(refusal),
        }
    }

    /// The name of the network, whether or not it is here.
    #[must_use]
    pub fn network(&self) -> Handle {
        match self {
            Self::ToWorkOn(worked_on) => worked_on.network(),
            Self::NamedAndMissing { network, .. } => network.clone(),
        }
    }
}

/// Looks for the network that is named, else for the one that `estafette mcp` serves without a name, and makes nothing.
///
/// # Errors
///
/// Returns [`NetworkToServeError`] where several networks stand and none is named, where the one of the invited name has another secret or owner, and where the networks here cannot be listed.
pub fn network_found(
    named: &NetworkNamed,
    directories: &Directories,
    filesystem: &(impl NetworkFilesystem + CardRegistryReader),
) -> Result<NetworkFound, NetworkToServeError> {
    match &named.0 {
        Namer::Invitation(invited) => {
            let worked_on = invited_network_found(invited, directories, filesystem)?;
            Ok(NetworkFound::ToWorkOn(worked_on))
        }
        Namer::Variable(network) => Ok(named_network_found(network, directories, filesystem)),
        Namer::Nobody => Ok(NetworkFound::ToWorkOn(
            network_that_came(directories, filesystem)?
                .map_or(WorkedOn::NoneYet, WorkedOn::Standing),
        )),
    }
}

/// The network here that a verb works on where nobody named one, none where none is here.
///
/// # Errors
///
/// Returns [`NetworkToServeError`] where several networks stand and none is `local`, and where the networks here cannot be listed.
pub fn network_that_came(
    directories: &Directories,
    filesystem: &(impl NetworkFilesystem + CardRegistryReader),
) -> Result<Option<Handle>, NetworkToServeError> {
    let settled = network_of_this_machine(ServingCommand::Mcp, directories, filesystem)?;
    Ok(match settled {
        SettledNetwork::Existing(standing) => Some(standing.network().clone()),
        SettledNetwork::New(_) => None,
    })
}

/// The invited network, refused where a file of its name holds another; a file that holds no network stands all the same.
fn invited_network_found(
    invited: &InvitedNetwork,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
) -> Result<WorkedOn, InvitationRefused> {
    let network = invited.network.clone();
    let file = directories.network_config_file(&network);
    match standing_configuration(&file, filesystem) {
        Ok(None) => Ok(WorkedOn::InvitedOnly(InvitedAndNotHere {
            network,
            closed: closed_directory_above(&file, filesystem),
        })),
        Ok(Some(standing)) => {
            invited.require_same_network(&standing, directories)?;
            Ok(WorkedOn::Standing(network))
        }
        Err(_no_network_in_it) => Ok(WorkedOn::Standing(network)),
    }
}

/// The network of the variable, missing where its file is not seen, which is told of the directory that is closed where one is.
fn named_network_found(
    network: &Handle,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
) -> NetworkFound {
    let network = network.clone();
    let file = directories.network_config_file(&network);
    let source = match filesystem.path_exists(&file) {
        Ok(true) => return NetworkFound::ToWorkOn(WorkedOn::Standing(network)),
        Ok(false) => io::ErrorKind::NotFound.into(),
        Err(unseen) => unseen,
    };
    let refusal = match closed_directory_above(&file, filesystem) {
        Some(closed) => ConfigError::OutOfReach {
            path: file,
            closed,
            source,
        },
        None => ConfigError::Read { path: file, source },
    };
    NetworkFound::NamedAndMissing { network, refusal }
}
