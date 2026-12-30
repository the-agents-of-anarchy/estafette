//! The network of the invitation that the environment hands over, read without a word of its content.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use super::{
    Failure, NetworkCommandError, NetworkFilesystem, OR_AN_INVITATION_OF_THIS_VERSION,
    configuration_of_invitation, giving_a_network_up, invited_network, prepare_host_command,
};
use crate::cli::handed::{
    INVITATION_VARIABLE, handed_text, invitation_from_a_file, show_invitation_command,
};
use crate::cli::infra::NETWORK_PLACEHOLDER;
use crate::config::{ConfigError, NetworkConfig};
use crate::dirs::{Directories, is_out_of_reach};
use crate::event::ExitStatus;
use crate::handle::Handle;
use crate::invite::{
    INVITATION_PREFIX, InviteError, USE_THE_VERSION_THAT_PRINTED_IT, parse_invitation,
};
use crate::network_told::NetworkTold;
use crate::program::{Program, ToldByAProgram};
use estafette_trace::{Variable, network_named_by_the_variable};

/// What to do about a text that is no whole invitation.
fn put_the_whole_line(program: Program) -> String {
    format!(
        "put the whole line there that {} prints where the network was made",
        show_invitation_command(program, NETWORK_PLACEHOLDER)
    )
}

/// What to hand over where the invitation gives a network nobody can join.
fn hand_over_another(program: Program) -> String {
    format!(
        "hand over an invitation that {} prints where the network was made",
        show_invitation_command(program, NETWORK_PLACEHOLDER)
    )
}

/// The invitation handed to a process in its environment, whose text nothing prints.
pub struct HandedInvitation {
    text: String,
    /// Whether the variable for the network's name names one beside it, an empty one naming none; what it names the keeper judges.
    stands_beside_a_name: bool,
}

impl HandedInvitation {
    /// The text the environment hands over, none where the variable is unset or holds blanks alone.
    pub fn in_environment(environment: impl Fn(Variable) -> Option<OsString>) -> Option<Self> {
        let stands_beside_a_name = network_named_by_the_variable(&environment).is_some();
        handed_text(environment, INVITATION_VARIABLE).map(|text| Self {
            text,
            stands_beside_a_name,
        })
    }

    /// The network that the text invites to as a keeper is to be told of it: by its name where the environment names none beside it.
    pub(in crate::cli) fn told_to_a_keeper(&self, invited: InvitedNetwork) -> NetworkTold {
        NetworkTold {
            name: (!self.stands_beside_a_name).then_some(invited.network),
            config: invited.config,
        }
    }

    /// The network the text invites to, refusing a text that nobody can join by and an invitation to another network than the one named, in words that tell where the name is given.
    pub(in crate::cli) fn network(
        &self,
        named: Option<&Handle>,
        name_given: NameGiven,
    ) -> Result<InvitedNetwork, InvitationRefused> {
        let invitation = parse_invitation(&self.text).map_err(InvitationRefused::from)?;
        let network = invited_network(&invitation).map_err(unusable)?;
        if let Some(named) = named.filter(|named| **named != network) {
            return Err(InvitationRefused::OfAnotherName {
                named: named.clone(),
                invited: network,
                name_given,
            });
        }
        let config = configuration_of_invitation(&invitation).map_err(unusable)?;
        config
            .validate(Path::new(INVITATION_VARIABLE.name()))
            .map_err(InvitationRefused::UnusableConfiguration)?;
        Ok(InvitedNetwork {
            network,
            config,
            name_given,
        })
    }
}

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

/// The refusal of an invitation that was read and that `network join` refuses.
fn unusable(refusal: Failure) -> InvitationRefused {
    InvitationRefused::Unusable(Box::new(NetworkCommandError(refusal)))
}

/// The network an invitation names and the configuration it gives.
pub(in crate::cli) struct InvitedNetwork {
    pub(in crate::cli) network: Handle,
    pub(in crate::cli) config: NetworkConfig,
    name_given: NameGiven,
}

impl InvitedNetwork {
    /// Refuses the configuration that stands here under the network's name when its secret or owner is another.
    pub(in crate::cli) fn require_same_network(
        &self,
        standing: &NetworkConfig,
        directories: &Directories,
    ) -> Result<(), InvitationRefused> {
        if standing.is_of_the_same_network_as(&self.config) {
            return Ok(());
        }
        Err(InvitationRefused::AnotherNetworkStands {
            network: self.network.clone(),
            config_file: directories.network_config_file(&self.network),
            name_given: self.name_given,
        })
    }
}

/// Why the invitation handed over is not taken.
#[derive(Debug)]
pub enum InvitationRefused {
    /// The text is no invitation to join by.
    Unreadable(InvitationUnreadable),
    /// The invitation gives a network nobody can join, as `network join` says of it.
    Unusable(Box<NetworkCommandError>),
    /// The invitation gives a configuration that is no network's.
    UnusableConfiguration(ConfigError),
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

impl InvitationRefused {
    /// How a process ends that this stops: as a usage error when the invitation or the name beside it is at fault.
    pub(in crate::cli) const fn exit_status(&self) -> ExitStatus {
        match self {
            Self::Unreadable(_)
            | Self::Unusable(_)
            | Self::UnusableConfiguration(_)
            | Self::OfAnotherName { .. } => ExitStatus::UsageError,
            Self::AnotherNetworkStands { .. } => ExitStatus::Failure,
        }
    }
}

impl From<InviteError> for InvitationRefused {
    fn from(refusal: InviteError) -> Self {
        Self::Unreadable(refusal.into())
    }
}

impl ToldByAProgram for InvitationRefused {
    fn tell(&self, program: Program, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(refusal) => write!(
                formatter,
                "{}{}",
                refusal.told_by(program),
                invitation_from_a_file()
            ),
            Self::Unusable(refusal) => write!(
                formatter,
                "{INVITATION_VARIABLE}: {}; {}{}",
                refusal.told_by(program),
                hand_over_another(program),
                invitation_from_a_file()
            ),
            Self::UnusableConfiguration(refusal) => write!(
                formatter,
                "{}; {}{}",
                refusal.told_by(program),
                hand_over_another(program),
                invitation_from_a_file()
            ),
            Self::OfAnotherName {
                named,
                invited,
                name_given,
            } => write!(
                formatter,
                "the invitation in {INVITATION_VARIABLE} is of another network than {named}: {}, or put into {INVITATION_VARIABLE} the one that {} prints, or unset {INVITATION_VARIABLE}{from_a_file}",
                name_given.giving(invited),
                show_invitation_command(program, named.as_str()),
                named = named.as_str(),
                from_a_file = invitation_from_a_file()
            ),
            Self::AnotherNetworkStands {
                network,
                config_file,
                name_given,
            } => write!(
                formatter,
                "network {network} already stands here with another secret or owner than the invitation in {INVITATION_VARIABLE}, so nothing was written. To use it as it is, unset {INVITATION_VARIABLE} and {}. To put the invited one in its place, {}",
                name_given.giving(network),
                giving_a_network_up(network, config_file.parent().unwrap_or(config_file)),
                network = network.as_str()
            ),
        }
    }
}

/// Why the text handed over is no invitation to join by, in words that hold nothing of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvitationUnreadable {
    /// It does not start as an invitation does.
    WrongPrefix,
    /// What follows the prefix is not one whole invitation.
    CutOrDamaged,
    /// Another version of estafette printed it.
    OfAnotherVersion,
    /// It names no host.
    NoHost,
}

impl From<InviteError> for InvitationUnreadable {
    fn from(refusal: InviteError) -> Self {
        match refusal {
            InviteError::WrongPrefix { .. } => Self::WrongPrefix,
            InviteError::NoHost => Self::NoHost,
            InviteError::OfAnotherVersion => Self::OfAnotherVersion,
            InviteError::CutOrDamaged | InviteError::Encode(_) => Self::CutOrDamaged,
        }
    }
}

impl ToldByAProgram for InvitationUnreadable {
    fn tell(&self, program: Program, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongPrefix => write!(
                formatter,
                "{INVITATION_VARIABLE} holds no invitation: the text must start with `{INVITATION_PREFIX}`; {}",
                put_the_whole_line(program)
            ),
            Self::CutOrDamaged => write!(
                formatter,
                "{INVITATION_VARIABLE} holds no invitation: the text is cut short or damaged; {}",
                put_the_whole_line(program)
            ),
            Self::OfAnotherVersion => write!(
                formatter,
                "{INVITATION_VARIABLE} holds an invitation of another version of estafette: {USE_THE_VERSION_THAT_PRINTED_IT}, {OR_AN_INVITATION_OF_THIS_VERSION}"
            ),
            Self::NoHost => write!(
                formatter,
                "the invitation in {INVITATION_VARIABLE} names no host, and sessions that share no machine meet through a host alone: where the network was made, make one with {}, and hand over the invitation it has then",
                prepare_host_command(program, NETWORK_PLACEHOLDER)
            ),
        }
    }
}

/// The configuration the network's file holds, none where no file stands or the user may not enter its directory.
pub(super) fn standing_configuration(
    config_file: &Path,
    filesystem: &impl NetworkFilesystem,
) -> Result<Option<NetworkConfig>, Failure> {
    match super::read_network_config(filesystem, config_file) {
        Ok(standing) => Ok(Some(standing)),
        Err(ConfigError::Read { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            Ok(None)
        }
        Err(ConfigError::Read { .. }) if is_out_of_reach(config_file, filesystem) => Ok(None),
        Err(refusal) => Err(refusal.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{KEY_LEN, NetworkSecret};
    use crate::invite::render_invitation;
    use crate::secret_leak_forms::{SECRET_DEBUG_CASES, text_forms_of};
    use crate::seeded_draws::Draws;
    use crate::wire::{HostAddr, Invitation, Version, WirePublicKey, WireRelayUrl};

    const INVITED: &str = "handed";
    const RELAY: &str = "https://relay-one.example/";

    fn invitation_with(secret: [u8; KEY_LEN]) -> Invitation {
        let key =
            |seed| WirePublicKey::from(iroh::SecretKey::from_bytes(&[seed; KEY_LEN]).public());
        Invitation {
            v: Version::CURRENT,
            network: INVITED.to_owned(),
            secret: NetworkSecret::from_bytes(secret),
            owner: key(1),
            hosts: vec![HostAddr {
                v: Version::CURRENT,
                id: key(2),
                relay: WireRelayUrl::try_from(RELAY.to_owned()).unwrap(),
            }],
        }
    }

    fn drawn_secret(case: u64) -> [u8; KEY_LEN] {
        let mut draws = Draws::seeded(case);
        std::array::from_fn(|_| draws.byte())
    }

    /// Why the text is not taken where the environment hands it over.
    fn refused(text: &str) -> InvitationRefused {
        HandedInvitation::in_environment(|variable| {
            (variable == INVITATION_VARIABLE).then(|| text.into())
        })
        .unwrap()
        .network(None, NameGiven::InTheVariable)
        .err()
        .unwrap()
    }

    #[test]
    fn session_from_what_it_is_handed_decision_6_a_text_that_cannot_be_read_is_refused_in_the_same_words_whatever_secret_it_holds()
     {
        let refusals_of = |case| {
            let secret = drawn_secret(case);
            let line = render_invitation(&invitation_with(secret)).unwrap();
            let [uppercase, _, lowercase, ..] = text_forms_of(&secret);
            [
                line.get(..line.len() - 2).unwrap().to_owned(),
                line.get(..line.len() - 1).unwrap().to_owned(),
                format!("{INVITATION_PREFIX}{lowercase}"),
                format!("{INVITATION_PREFIX}{uppercase}"),
                lowercase,
            ]
            .map(|text| {
                let refusal = refused(&text);
                format!("{} {refusal:?}", refusal.told_by(Program::Estafette))
            })
        };
        let of_the_first_secret = refusals_of(0);

        for case in 1..SECRET_DEBUG_CASES {
            assert_eq!(refusals_of(case), of_the_first_secret, "case {case}");
        }
    }
}
