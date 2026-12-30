use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

pub use estafette_trace::OWNER_KEY_VARIABLE;
use estafette_trace::Variable;
pub(super) use estafette_trace::{INVITATION_VARIABLE, OWNER_LINE_PREFIX};
use iroh::SecretKey;

use super::network::{
    Failure, GUIDE_ADDRESS, HandedInvitation, InvitationRefused, NameGiven, NetworkFilesystem,
    load_configured_network, owner_key,
};
use crate::config::NetworkConfig;
use crate::dirs::Directories;
use crate::event::ExitStatus;
use crate::handle::Handle;
use crate::invite::digits_in_line;
use crate::keys::{parse_secret_key, render_key_bytes};
use crate::program::{Program, ToldByAProgram};

/// The guide's section that brings the owner key to a machine that lacks it.
const GUIDE_SECTION_ON_ANOTHER_MACHINES_HOST: &str = "#prepare-a-host-on-another-machine";
/// The guide's section that brings the invitation to a machine that lacks it.
const GUIDE_SECTION_ON_A_SECOND_MACHINE: &str = "#add-a-second-machine";

/// How a refusal that wants the owner key ends: with what hands it over unseen.
fn owner_key_from_a_file() -> String {
    secret_from_a_file(OWNER_KEY_VARIABLE, GUIDE_SECTION_ON_ANOTHER_MACHINES_HOST)
}

/// How a refusal that wants an invitation ends: with what hands it over unseen.
pub(super) fn invitation_from_a_file() -> String {
    secret_from_a_file(INVITATION_VARIABLE, GUIDE_SECTION_ON_A_SECOND_MACHINE)
}

/// What sets the variable for one command with the secret in no command line, and where the guide shows how the file comes to stand.
fn secret_from_a_file(variable: Variable, guide_section: &str) -> String {
    format!(
        ". `{variable}=\"$(cat <file>)\"` before the command puts it there from a file that only you can read; {GUIDE_ADDRESS}{guide_section} shows how to bring one here"
    )
}

/// The text the environment hands over in the variable, none where that is unset or holds blanks alone.
pub fn handed_text(
    environment: impl Fn(Variable) -> Option<OsString>,
    variable: Variable,
) -> Option<String> {
    environment(variable)
        .map(|text| text.to_string_lossy().into_owned())
        .filter(|text| !text.chars().all(char::is_whitespace))
}

/// What the environment hands a machine that may hold neither the owner key's file nor the network's.
pub(super) struct HandedValues {
    pub(super) owner_key: Option<String>,
    pub(super) invitation: Option<HandedInvitation>,
}

impl HandedValues {
    /// What the environment hands over.
    pub(super) fn in_environment(environment: impl Fn(Variable) -> Option<OsString>) -> Self {
        Self {
            owner_key: handed_text(&environment, OWNER_KEY_VARIABLE),
            invitation: HandedInvitation::in_environment(&environment),
        }
    }
}

/// What a network command works with beside its own words: the program it is typed to, the files of this machine and what the environment hands it.
pub(super) struct NetworkSources<'machine> {
    pub(super) typed_to: Program,
    pub(super) directories: &'machine Directories,
    pub(super) handed: HandedValues,
}

/// Why a new host cannot be prepared from the files of this machine and what the environment hands it.
#[derive(Debug)]
pub(super) enum HandedRefused {
    NoOwnerKey { network: Handle },
    NoNetwork { network: Handle },
    NotAnOwnerLine { network: Handle },
    Invitation(InvitationRefused),
    OwnerKeyDiffers { path: PathBuf },
}

impl ToldByAProgram for HandedRefused {
    fn tell(&self, program: Program, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoOwnerKey { network } => write!(
                formatter,
                "network {name} has no owner key file here: put in {OWNER_KEY_VARIABLE} the line that {show_it} prints where the network was made, or wherever else that file is kept{from_a_file}",
                name = network.as_str(),
                show_it = show_owner_key_command(program, network),
                from_a_file = owner_key_from_a_file()
            ),
            Self::NoNetwork { network } => write!(
                formatter,
                "network {name} has no configuration file here: put in {INVITATION_VARIABLE} the invitation that {show_it} prints where the network is, or join it here with {join_it}, or make a new one with {make_it}{from_a_file}",
                name = network.as_str(),
                show_it = show_invitation_command(program, network.as_str()),
                join_it = program.join_network_command(),
                make_it = program.create_network_command(network.as_str()),
                from_a_file = invitation_from_a_file()
            ),
            Self::NotAnOwnerLine { network } => write!(
                formatter,
                "{OWNER_KEY_VARIABLE} holds no owner key: copy the whole line again that {} prints, `{OWNER_LINE_PREFIX}` and 64 lowercase hexadecimal characters{}",
                show_owner_key_command(program, network),
                owner_key_from_a_file()
            ),
            Self::Invitation(refusal) => refusal.tell(program, formatter),
            Self::OwnerKeyDiffers { path } => write!(
                formatter,
                "{OWNER_KEY_VARIABLE} holds another key than {}: unset {OWNER_KEY_VARIABLE}, since the file wins; nothing was written",
                path.display()
            ),
        }
    }
}

impl HandedRefused {
    /// How a process ends that this stops: as a usage error when a value handed over is not what its variable takes.
    pub(super) const fn exit_status(&self) -> ExitStatus {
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

impl From<InvitationRefused> for Failure {
    fn from(refusal: InvitationRefused) -> Self {
        HandedRefused::Invitation(refusal).into()
    }
}

/// The command that prints the owner key of the network, as it is typed.
fn show_owner_key_command(program: Program, network: &Handle) -> String {
    program.network_command(&format!("show-owner-key {}", network.as_str()))
}

/// The command that prints the invitation of the network, as it is typed.
pub(super) fn show_invitation_command(program: Program, network: &str) -> String {
    program.network_command(&format!("show-invitation {network}"))
}

/// The owner key as the one line it is handed in.
pub(super) fn owner_line_of(key: &SecretKey) -> String {
    format!("{OWNER_LINE_PREFIX}{}", render_key_bytes(&key.to_bytes()))
}

/// Reads the owner key from its line, none when the value is no such line.
fn owner_key_in_line(value: &str) -> Option<SecretKey> {
    let digits = digits_in_line(OWNER_LINE_PREFIX, value)?;
    let key = parse_secret_key(digits).ok()?;
    (render_key_bytes(&key.to_bytes()) == digits).then_some(key)
}

/// The owner key a new host is certified with, and the file or variable it was read from: the file where one stands, else the variable.
pub(super) fn handed_owner_key(
    network: &Handle,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    handed: Option<&str>,
) -> Result<(SecretKey, String), Failure> {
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
        (Ok(stored), _) => Ok((stored, path.display().to_string())),
        (Err(Failure::NoOwnerKey { .. }), Some(handed)) => {
            Ok((handed, OWNER_KEY_VARIABLE.to_string()))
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
    handed: Option<&HandedInvitation>,
) -> Result<HandedNetwork, Failure> {
    let invited = handed
        .map(|handed| handed.network(Some(network), NameGiven::AfterTheCommand))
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
                config: invited.config,
                stands: false,
            })
        }
        Err(failure) => Err(failure),
    }
}
