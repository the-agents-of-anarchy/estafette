//! Which network the keeper works on: named by the variable, by an invitation or by nobody, and found by whether its file stands here.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::PathBuf;

use estafette::cli::handed_invitation::HandedInvitation;
use estafette::handle::Handle;
use estafette::program::network_command;
use estafette_trace::{INVITATION_VARIABLE, Variable};

use crate::cards::CardRegistryReader;
use crate::in_the_way::closed_directory_above;
use crate::invited::{InvitationNotTaken, InvitedHere, NameGiven, standing_configuration};
use crate::kept_directories::KeptDirectories;
use crate::network_commands::{
    Failure, NetworkFilesystem, NetworkToServeError, network_of_this_machine,
};
use crate::network_file::{NetworkFileError, StoredKey, why_unread};

/// Who names the network, judged whole before any file is looked at.
pub struct NetworkNamed(Namer);

/// The one who names the network.
enum Namer {
    Variable(Handle),
    Invitation(InvitedHere),
    Nobody,
}

impl NetworkNamed {
    /// Who names the network: the invitation of the environment, which the network that the variable names must agree with, else the variable, else nobody.
    ///
    /// # Errors
    ///
    /// Returns [`InvitationNotTaken`] for a text that nobody can join by, and for an invitation to another network than the variable names.
    pub fn in_environment(
        variable: Option<Handle>,
        environment: impl Fn(Variable) -> Option<OsString>,
    ) -> Result<Self, InvitationNotTaken> {
        Ok(Self(
            match (HandedInvitation::in_environment(environment), variable) {
                (Some(handed), variable) => Namer::Invitation(InvitedHere::by(
                    &handed,
                    variable.as_ref(),
                    NameGiven::InTheVariable,
                )?),
                (None, Some(network)) => Namer::Variable(network),
                (None, None) => Namer::Nobody,
            },
        ))
    }

    /// What a person sets to have the keeper work on another network than this one.
    pub fn setting_that_names_another(&self) -> String {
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
    pub closed: Option<PathBuf>,
}

impl fmt::Display for InvitedAndNotHere {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let network = self.network.as_str();
        match &self.closed {
            None => write!(
                formatter,
                "network {network} has no file here, only the invitation to it in {INVITATION_VARIABLE}: {} keeps it here",
                network_command(&format!("join \"${INVITATION_VARIABLE}\""))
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
        refusal: NetworkFileError,
    },
}

impl NetworkFound {
    /// The network to work on, one that is named and not here being refused.
    ///
    /// # Errors
    ///
    /// Returns the `NetworkFileError` of the file that is not here.
    pub fn required(self) -> Result<WorkedOn, NetworkFileError> {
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

/// Looks for the network that is named, else for the one of this machine, and makes nothing.
///
/// # Errors
///
/// Returns [`NetworkToServeError`] where several networks stand and none is named, where the one of the invited name has another secret or owner, and where the networks here cannot be listed.
pub fn network_found(
    named: &NetworkNamed,
    directories: &KeptDirectories,
    filesystem: &(impl NetworkFilesystem + CardRegistryReader),
) -> Result<NetworkFound, NetworkToServeError> {
    match &named.0 {
        Namer::Invitation(invited) => {
            let worked_on = invited_network_found(invited, directories, filesystem)?;
            Ok(NetworkFound::ToWorkOn(worked_on))
        }
        Namer::Variable(network) => Ok(named_network_found(network, directories, filesystem)),
        Namer::Nobody => Ok(NetworkFound::ToWorkOn(
            network_of_this_machine(directories, filesystem)?
                .map_or(WorkedOn::NoneYet, WorkedOn::Standing),
        )),
    }
}

/// The invited network, refused where a file of its name holds another or one whose owner is no key, which no invitation has; a file that holds no network for another cause stands all the same.
fn invited_network_found(
    invited: &InvitedHere,
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
) -> Result<WorkedOn, NetworkToServeError> {
    let network = invited.network.network.clone();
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
        Err(
            refusal @ NetworkFileError::KeyOfNoUse {
                key: StoredKey::Owner,
                ..
            },
        ) => Err(Failure::from(refusal).into()),
        Err(_no_network_in_it) => Ok(WorkedOn::Standing(network)),
    }
}

/// The network of the variable, missing where its file is not seen, which is told of the directory that is closed or the link that leads to nothing where one is.
fn named_network_found(
    network: &Handle,
    directories: &KeptDirectories,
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
        Some(closed) => NetworkFileError::OutOfReach {
            path: file,
            closed,
            source,
        },
        None => why_unread(&file, source, filesystem),
    };
    NetworkFound::NamedAndMissing { network, refusal }
}
