use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};

use iroh::SecretKey;

use super::network::{
    Failure, NetworkFilesystem, configuration_of_invitation, load_configured_network, owner_key,
};
use crate::config::NetworkConfig;
use crate::dirs::Directories;
use crate::handle::Handle;
use crate::invite::{InviteError, parse_invitation};
use crate::keys::{parse_secret_key, render_key_bytes};

/// The environment variable that stands for the owner key's file where none stands.
pub const OWNER_KEY_VARIABLE: &str = "ESTAFETTE_OWNER_KEY";
/// The environment variable that stands for the network's file where none stands.
pub const INVITATION_VARIABLE: &str = "ESTAFETTE_INVITATION";
/// The text an owner key's line starts with.
pub(super) const OWNER_LINE_PREFIX: &str = "estafette-owner-1:";

/// What the environment hands a machine that may hold neither the owner key's file nor the network's.
#[derive(Default)]
pub struct HandedValues {
    pub owner_key: Option<OsString>,
    pub invitation: Option<OsString>,
}

/// Where a network command reads its network from: the files of this machine and what the environment hands it.
pub struct NetworkSources<'machine> {
    pub directories: &'machine Directories,
    pub handed: HandedValues,
}

/// Why a new host cannot be prepared from the files of this machine and what the environment hands it.
#[derive(Debug)]
pub(super) enum HandedRefused {
    NoOwnerKey { network: Handle },
    NoNetwork { network: Handle },
    NotAnOwnerLine { network: Handle },
    NotAnInvitation(InviteError),
    UnjoinableInvitation(String),
    InvitationOfAnotherNetwork { network: Handle },
    OwnerKeyDiffers { path: PathBuf },
    InvitationDiffers { path: PathBuf },
}

impl fmt::Display for HandedRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoOwnerKey { network } => write!(
                formatter,
                "network {name} has no owner key file here: put in {OWNER_KEY_VARIABLE} the line `estafette network show-owner-key {name}` prints on a machine that holds the file, as the one that created the network does",
                name = network.as_str()
            ),
            Self::NoNetwork { network } => write!(
                formatter,
                "network {name} has no configuration file here: put its invitation, as `estafette network show-invitation {name}` prints it, in {INVITATION_VARIABLE}, or create or join the network",
                name = network.as_str()
            ),
            Self::NotAnOwnerLine { network } => write!(
                formatter,
                "{OWNER_KEY_VARIABLE} holds no owner key: it takes `{OWNER_LINE_PREFIX}` followed by 64 lowercase hexadecimal characters, as `estafette network show-owner-key {}` prints it",
                network.as_str()
            ),
            Self::NotAnInvitation(source) => {
                write!(
                    formatter,
                    "{INVITATION_VARIABLE} holds no invitation: {source}"
                )
            }
            Self::UnjoinableInvitation(reason) => {
                write!(formatter, "{INVITATION_VARIABLE}: {reason}")
            }
            Self::InvitationOfAnotherNetwork { network } => write!(
                formatter,
                "{INVITATION_VARIABLE} is the invitation of another network than {}",
                network.as_str()
            ),
            Self::OwnerKeyDiffers { path } => write!(
                formatter,
                "{OWNER_KEY_VARIABLE} holds another key than {}: unset the variable, since the file wins; nothing was written",
                path.display()
            ),
            Self::InvitationDiffers { path } => write!(
                formatter,
                "{INVITATION_VARIABLE} holds another network, secret or owner than {}: unset the variable, since the file wins; nothing was written",
                path.display()
            ),
        }
    }
}

impl From<HandedRefused> for Failure {
    fn from(refusal: HandedRefused) -> Self {
        Self::Handed(refusal)
    }
}

/// The owner key as the one line it is handed in.
pub(super) fn owner_line_of(key: &SecretKey) -> String {
    format!("{OWNER_LINE_PREFIX}{}", render_key_bytes(&key.to_bytes()))
}

/// Reads the owner key from its line, none when the value is no such line.
fn owner_key_in_line(value: &OsStr) -> Option<SecretKey> {
    let digits = value.to_str()?.strip_prefix(OWNER_LINE_PREFIX)?;
    let key = parse_secret_key(digits).ok()?;
    (render_key_bytes(&key.to_bytes()) == digits).then_some(key)
}

/// The owner key a new host is certified with, and the file or variable it was read from: the file where one stands, else the variable.
pub(super) fn handed_owner_key(
    network: &Handle,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    variable: Option<&OsStr>,
) -> Result<(SecretKey, String), Failure> {
    let handed = variable
        .map(|value| {
            owner_key_in_line(value).ok_or_else(|| HandedRefused::NotAnOwnerLine {
                network: network.clone(),
            })
        })
        .transpose()?;
    let path = directories.owner_key_file(network);
    match (owner_key(network, directories, filesystem), handed) {
        (Ok(stored), Some(handed)) if stored.to_bytes() != handed.to_bytes() => {
            Err(HandedRefused::OwnerKeyDiffers { path }.into())
        }
        (Ok(stored), _) => Ok((stored, path.display().to_string())),
        (Err(Failure::NoOwnerKey { .. }), Some(handed)) => {
            Ok((handed, OWNER_KEY_VARIABLE.to_owned()))
        }
        (Err(Failure::NoOwnerKey { network }), None) => {
            Err(HandedRefused::NoOwnerKey { network }.into())
        }
        (Err(failure), _) => Err(failure),
    }
}

/// The network a new host is prepared for, and whether a file of this machine holds it.
pub(super) struct HandedNetwork {
    pub(super) config_file: PathBuf,
    pub(super) config: NetworkConfig,
    pub(super) stands: bool,
}

/// The network from its file where one stands, else from the invitation in the variable, writing nothing.
pub(super) fn handed_network(
    network: &Handle,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    variable: Option<&OsStr>,
) -> Result<HandedNetwork, Failure> {
    let invitation = variable.map(invitation_in).transpose()?;
    match load_configured_network(network, directories, filesystem) {
        Ok((config_file, config)) => {
            if let Some(invitation) = invitation {
                require_same_network(network, &config, &invitation, &config_file)?;
            }
            Ok(HandedNetwork {
                config_file,
                config,
                stands: true,
            })
        }
        Err(Failure::NetworkNotConfigured { network }) => {
            let Some(invitation) = invitation else {
                return Err(HandedRefused::NoNetwork { network }.into());
            };
            if invitation.network != network.as_str() {
                return Err(HandedRefused::InvitationOfAnotherNetwork { network }.into());
            }
            let config_file = directories.network_config_file(&network);
            Ok(HandedNetwork {
                config_file,
                config: invitation.config,
                stands: false,
            })
        }
        Err(failure) => Err(failure),
    }
}

/// What the invitation in the variable says of its network.
struct InvitedNetwork {
    network: String,
    config: NetworkConfig,
}

/// Reads the invitation the variable holds, refusing one that `network join` would refuse.
fn invitation_in(value: &OsStr) -> Result<InvitedNetwork, Failure> {
    let invitation = value
        .to_str()
        .ok_or(InviteError::NotHexadecimal)
        .and_then(parse_invitation)
        .map_err(HandedRefused::NotAnInvitation)?;
    let config = configuration_of_invitation(&invitation)
        .map_err(|refusal| HandedRefused::UnjoinableInvitation(refusal.to_string()))?;
    config.validated_text(Path::new(INVITATION_VARIABLE))?;
    Ok(InvitedNetwork {
        network: invitation.network,
        config,
    })
}

/// Refuses an invitation of another network name, secret or owner than the file's.
fn require_same_network(
    network: &Handle,
    config: &NetworkConfig,
    invited: &InvitedNetwork,
    config_file: &Path,
) -> Result<(), Failure> {
    let is_same = invited.network == network.as_str()
        && invited.config.secret.eq_ignore_ascii_case(&config.secret)
        && invited.config.owner.eq_ignore_ascii_case(&config.owner);
    if is_same {
        Ok(())
    } else {
        Err(HandedRefused::InvitationDiffers {
            path: config_file.to_owned(),
        }
        .into())
    }
}
