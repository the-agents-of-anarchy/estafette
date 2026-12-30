//! What the environment hands a machine that may hold neither the owner key's file nor the network's, beside the files that stand there.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

use estafette::cli::handed_invitation::{
    HandedInvitation, handed_text, invitation_from_a_file, secret_from_a_file,
    show_invitation_command,
};
use estafette::config::NetworkConfig;
use estafette::event::ExitStatus;
use estafette::handle::Handle;
use estafette::invite::digits_in_line;
use estafette::keys::{parse_secret_key, render_key_bytes};
use estafette::program::{join_network_command, network_command};
use estafette_trace::Variable;
use iroh::SecretKey;

use crate::invited::{InvitationNotTaken, InvitedHere, NameGiven};
use crate::kept_directories::KeptDirectories;
use crate::network_commands::{
    Failure, NetworkFilesystem, OwnerKeyOrigin, load_configured_network, owner_key,
};
use crate::network_file::create_network_command;
use crate::refusal::A_RUNNING_SERVER_TOO;

pub use estafette_trace::OWNER_KEY_VARIABLE;
pub use estafette_trace::{INVITATION_VARIABLE, OWNER_LINE_PREFIX};

/// The guide's section that brings the owner key to a machine that lacks it.
const GUIDE_SECTION_ON_ANOTHER_MACHINES_HOST: &str = "#prepare-a-host-on-another-machine";
/// How a refusal that wants the owner key ends: with what hands it over unseen.
fn owner_key_from_a_file() -> String {
    secret_from_a_file(OWNER_KEY_VARIABLE, GUIDE_SECTION_ON_ANOTHER_MACHINES_HOST)
}

/// What the environment hands a machine that may hold neither the owner key's file nor the network's.
pub struct HandedValues {
    pub owner_key: Option<String>,
    pub invitation: Option<HandedInvitation>,
}

impl HandedValues {
    /// What the environment hands over.
    pub fn in_environment(environment: impl Fn(Variable) -> Option<OsString>) -> Self {
        Self {
            owner_key: handed_text(&environment, OWNER_KEY_VARIABLE),
            invitation: HandedInvitation::in_environment(&environment),
        }
    }
}

/// What a network command works with beside its own words: the files of this machine and what the environment hands it.
pub struct NetworkSources<'machine> {
    pub directories: &'machine KeptDirectories,
    pub handed: HandedValues,
}

/// Why a new host cannot be prepared from the files of this machine and what the environment hands it.
#[derive(Debug)]
pub enum HandedRefused {
    NoOwnerKey { network: Handle },
    NoNetwork { network: Handle },
    NotAnOwnerLine { network: Handle },
    Invitation(InvitationNotTaken),
    OwnerKeyDiffers { path: PathBuf },
}

impl fmt::Display for HandedRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoOwnerKey { network } => write!(
                formatter,
                "network {name} has no owner key file here: put in {OWNER_KEY_VARIABLE} the line that {show_it} prints where the network was made, or wherever else that file is kept{from_a_file}. {A_RUNNING_SERVER_TOO}",
                name = network.as_str(),
                show_it = show_owner_key_command(network),
                from_a_file = owner_key_from_a_file()
            ),
            Self::NoNetwork { network } => write!(
                formatter,
                "network {name} has no configuration file here: put in {INVITATION_VARIABLE} the invitation that {show_it} prints where the network is, or join it here with {join_it}, or make a new one with {make_it}{from_a_file}. {A_RUNNING_SERVER_TOO}",
                name = network.as_str(),
                show_it = show_invitation_command(network.as_str()),
                join_it = join_network_command(),
                make_it = create_network_command(network.as_str()),
                from_a_file = invitation_from_a_file()
            ),
            Self::NotAnOwnerLine { network } => write!(
                formatter,
                "{OWNER_KEY_VARIABLE} holds no owner key: copy the whole line again that {} prints, `{OWNER_LINE_PREFIX}` and 64 lowercase hexadecimal characters{}. {A_RUNNING_SERVER_TOO}",
                show_owner_key_command(network),
                owner_key_from_a_file()
            ),
            Self::Invitation(refusal) => write!(formatter, "{refusal}"),
            Self::OwnerKeyDiffers { path } => write!(
                formatter,
                "{OWNER_KEY_VARIABLE} holds another key than {}: unset {OWNER_KEY_VARIABLE}, since the file wins; nothing was written. {A_RUNNING_SERVER_TOO}",
                path.display()
            ),
        }
    }
}

impl HandedRefused {
    /// How a process ends that this stops: as a usage error when a value handed over is not what its variable takes.
    pub const fn exit_status(&self) -> ExitStatus {
        match self {
            Self::NotAnOwnerLine { .. } => ExitStatus::UsageError,
            Self::Invitation(refusal) => refusal.exit_status(),
            Self::NoOwnerKey { .. } | Self::NoNetwork { .. } | Self::OwnerKeyDiffers { .. } => {
                ExitStatus::Failure
            }
        }
    }
}

impl From<HandedRefused> for Failure {
    fn from(refusal: HandedRefused) -> Self {
        Self::Handed(refusal)
    }
}

impl From<InvitationNotTaken> for Failure {
    fn from(refusal: InvitationNotTaken) -> Self {
        HandedRefused::Invitation(refusal).into()
    }
}

/// The command that prints the owner key of the network, as it is typed.
fn show_owner_key_command(network: &Handle) -> String {
    network_command(&format!("show-owner-key {}", network.as_str()))
}

/// The owner key as the one line it is handed in.
pub fn owner_line_of(key: &SecretKey) -> String {
    format!("{OWNER_LINE_PREFIX}{}", render_key_bytes(&key.to_bytes()))
}

/// Reads the owner key from its line, none when the value is no such line.
fn owner_key_in_line(value: &str) -> Option<SecretKey> {
    let digits = digits_in_line(OWNER_LINE_PREFIX, value)?;
    let key = parse_secret_key(digits).ok()?;
    (render_key_bytes(&key.to_bytes()) == digits).then_some(key)
}

/// The owner key a new host is certified with, and where it was read: the file where one stands, else the variable.
pub fn handed_owner_key(
    network: &Handle,
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
    handed: Option<&str>,
) -> Result<(SecretKey, OwnerKeyOrigin), Failure> {
    let handed = handed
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
        (Ok(stored), _) => Ok((stored, OwnerKeyOrigin::File(path))),
        (Err(Failure::NoOwnerKey { .. }), Some(handed)) => Ok((handed, OwnerKeyOrigin::Variable)),
        (Err(Failure::NoOwnerKey { network }), None) => {
            Err(HandedRefused::NoOwnerKey { network }.into())
        }
        (Err(failure), _) => Err(failure),
    }
}

/// The network a new host is prepared for, and whether a file of this machine holds it.
pub struct HandedNetwork {
    pub config_file: PathBuf,
    pub config: NetworkConfig,
    pub stands: bool,
}

/// The network from its file where one stands, else from the invitation in the variable, writing nothing.
pub fn handed_network(
    network: &Handle,
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
    handed: Option<&HandedInvitation>,
) -> Result<HandedNetwork, Failure> {
    let invited = handed
        .map(|handed| InvitedHere::by(handed, Some(network), NameGiven::AfterTheCommand))
        .transpose()?;
    match load_configured_network(network, directories, filesystem) {
        Ok((config_file, config)) => {
            if let Some(invited) = invited {
                invited.require_same_network(&config, directories)?;
            }
            Ok(HandedNetwork {
                config_file,
                config,
                stands: true,
            })
        }
        Err(Failure::NetworkNotConfigured { network }) => {
            let Some(invited) = invited else {
                return Err(HandedRefused::NoNetwork { network }.into());
            };
            Ok(HandedNetwork {
                config_file: directories.network_config_file(&network),
                config: invited.network.config,
                stands: false,
            })
        }
        Err(failure) => Err(failure),
    }
}
