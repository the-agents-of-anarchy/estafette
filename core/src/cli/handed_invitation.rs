//! The network of the invitation that the environment hands over, read without a word of its content.

use std::ffi::OsString;
use std::fmt;
use std::path::Path;

use estafette_trace::{INVITATION_VARIABLE, Variable, network_named_by_the_variable};
use iroh::PublicKey;

use super::guide::{GUIDE_ADDRESS, GUIDE_SECTION_ON_A_SECOND_MACHINE};
use super::infra::NETWORK_PLACEHOLDER;
use crate::config::{ConfigError, Host, NetworkConfig};
use crate::crypto::NetworkMark;
use crate::event::ExitStatus;
use crate::handle::{Handle, HandleError};
use crate::invite::{
    INVITATION_PREFIX, InviteError, USE_THE_VERSION_THAT_PRINTED_IT, parse_invitation,
};
use crate::keys::{render_network_secret, render_public_key};
use crate::program::network_command;
use crate::wire::{self, HostAddr, Invitation};

/// What to do about a text that is no whole invitation.
fn put_the_whole_line() -> String {
    format!(
        "put the whole line there that {} prints where the network was made",
        show_invitation_command(NETWORK_PLACEHOLDER)
    )
}

/// What to hand over where the invitation gives a network nobody can join.
fn hand_over_another() -> String {
    format!(
        "hand over an invitation that {} prints where the network was made",
        show_invitation_command(NETWORK_PLACEHOLDER)
    )
}

/// The invitation handed to a process in its environment, whose text nothing prints.
pub struct HandedInvitation {
    text: String,
    /// What the variable for the name of a keeper's network holds beside it, none where that is unset or empty.
    named_to_a_keeper: Option<OsString>,
}

impl HandedInvitation {
    /// The text the environment hands over, none where the variable is unset or holds blanks alone.
    pub fn in_environment(environment: impl Fn(Variable) -> Option<OsString>) -> Option<Self> {
        let named_to_a_keeper = network_named_by_the_variable(&environment);
        handed_text(environment, INVITATION_VARIABLE).map(|text| Self {
            text,
            named_to_a_keeper,
        })
    }

    /// The network that the text invites to where a keeper is asked too, whose network the environment may name.
    ///
    /// # Errors
    /// `InvitationRefused` for a text that nobody can join by, and where the environment names another network than it.
    pub fn network_beside_a_keeper(&self) -> Result<InvitedNetwork, InvitationRefused> {
        let invited = self.network()?;
        match &self.named_to_a_keeper {
            Some(named) if named != invited.network.as_str() => {
                Err(InvitationRefused::OfAnotherNetwork {
                    named: named.to_str().and_then(|named| named.parse().ok()),
                    invited: invited.network,
                })
            }
            Some(_) | None => Ok(invited),
        }
    }

    /// The network the text invites to.
    ///
    /// # Errors
    /// `InvitationRefused` for a text that nobody can join by.
    pub fn network(&self) -> Result<InvitedNetwork, InvitationRefused> {
        self.read().map(|(_, invited)| invited)
    }

    /// The mark of the network the text invites to.
    ///
    /// # Errors
    /// `InvitationRefused` for a text that nobody can join by.
    pub(crate) fn network_mark(&self) -> Result<NetworkMark, InvitationRefused> {
        self.read()
            .map(|(invitation, _)| NetworkMark::derive(&invitation.secret))
    }

    /// The invitation that the text holds, beside the network it invites to.
    fn read(&self) -> Result<(Invitation, InvitedNetwork), InvitationRefused> {
        let invitation = parse_invitation(&self.text).map_err(InvitationRefused::from)?;
        let network = invited_network(&invitation).map_err(InvitationRefused::Unusable)?;
        let config =
            configuration_of_invitation(&invitation).map_err(InvitationRefused::Unusable)?;
        config
            .validate(Path::new(INVITATION_VARIABLE.name()))
            .map_err(InvitationRefused::UnusableConfiguration)?;
        Ok((invitation, InvitedNetwork { network, config }))
    }
}

/// The network an invitation names and the configuration it gives.
pub struct InvitedNetwork {
    pub network: Handle,
    pub config: NetworkConfig,
}

/// Why the invitation handed over is not taken.
#[derive(Debug)]
pub enum InvitationRefused {
    /// The text is no invitation to join by.
    Unreadable(InvitationUnreadable),
    /// The invitation gives a network nobody can join.
    Unusable(InvitationUnusable),
    /// The invitation gives a configuration that is no network's.
    UnusableConfiguration(ConfigError),
    /// The environment names another network to the keeper, none where what it holds is no network's name.
    OfAnotherNetwork {
        named: Option<Handle>,
        invited: Handle,
    },
}

impl InvitationRefused {
    /// How a process ends that this stops: as a usage error.
    #[must_use]
    pub const fn exit_status(&self) -> ExitStatus {
        ExitStatus::UsageError
    }
}

impl From<InviteError> for InvitationRefused {
    fn from(refusal: InviteError) -> Self {
        Self::Unreadable(refusal.into())
    }
}

impl fmt::Display for InvitationRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(refusal) => {
                write!(formatter, "{}{}", refusal, invitation_from_a_file())
            }
            Self::Unusable(refusal) => write!(
                formatter,
                "{INVITATION_VARIABLE}: {}; {}{}",
                refusal,
                hand_over_another(),
                invitation_from_a_file()
            ),
            Self::UnusableConfiguration(refusal) => write!(
                formatter,
                "{}; {}{}",
                refusal,
                hand_over_another(),
                invitation_from_a_file()
            ),
            Self::OfAnotherNetwork { named, invited } => {
                let network = Variable::Network;
                let invited = invited.as_str();
                let to_be_invited = format!("set {network} to {invited}, or leave it out");
                write!(
                    formatter,
                    "the invitation in {INVITATION_VARIABLE} is to the network {invited}, and {network} "
                )?;
                match named.as_ref().map(Handle::as_str) {
                    Some(named) => write!(
                        formatter,
                        "names {named}: to be in {invited}, {to_be_invited}; to be in {named}, leave out {INVITATION_VARIABLE}"
                    ),
                    None => write!(formatter, "holds no network's name: {to_be_invited}"),
                }
            }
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

impl fmt::Display for InvitationUnreadable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongPrefix => write!(
                formatter,
                "{INVITATION_VARIABLE} holds no invitation: the text must start with `{INVITATION_PREFIX}`; {}",
                put_the_whole_line()
            ),
            Self::CutOrDamaged => write!(
                formatter,
                "{INVITATION_VARIABLE} holds no invitation: the text is cut short or damaged; {}",
                put_the_whole_line()
            ),
            Self::OfAnotherVersion => write!(
                formatter,
                "{INVITATION_VARIABLE} holds an invitation of another version of estafette: {USE_THE_VERSION_THAT_PRINTED_IT}, {OR_AN_INVITATION_OF_THIS_VERSION}"
            ),
            Self::NoHost => write!(
                formatter,
                "the invitation in {INVITATION_VARIABLE} names no host, and sessions that share no machine meet through a host alone: where the network was made, make one with {}, and hand over the invitation it has then",
                prepare_host_command(NETWORK_PLACEHOLDER)
            ),
        }
    }
}

/// Why an invitation that was read gives a network nobody can join.
#[derive(Debug)]
pub enum InvitationUnusable {
    NetworkName(HandleError),
    OwnerNotAKey,
    HostNodeIdNotAKey,
}

impl fmt::Display for InvitationUnusable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NetworkName(source) => {
                write!(
                    formatter,
                    "the invitation's network name is not usable: {source}"
                )
            }
            Self::HostNodeIdNotAKey => {
                write!(formatter, "the host's node id is not an Ed25519 public key")
            }
            Self::OwnerNotAKey => write!(
                formatter,
                "the invitation's owner is not an Ed25519 public key"
            ),
        }
    }
}

/// What serves in place of an invitation that another version of estafette printed.
pub const OR_AN_INVITATION_OF_THIS_VERSION: &str = "or an invitation that this one prints";

/// The command that makes a new host of the network, as it is typed.
#[must_use]
pub fn prepare_host_command(network: &str) -> String {
    network_command(&format!("prepare-host {network} '<domain>'"))
}

/// The network the invitation names.
///
/// # Errors
///
/// `InvitationUnusable::NetworkName` when the name is no network's.
pub fn invited_network(invitation: &Invitation) -> Result<Handle, InvitationUnusable> {
    invitation
        .network
        .parse()
        .map_err(InvitationUnusable::NetworkName)
}

/// The configuration the invitation's network has, refusing an owner or a host node id that is no key.
///
/// # Errors
///
/// `InvitationUnusable` when the owner or the node id of a host is no key.
pub fn configuration_of_invitation(
    invitation: &Invitation,
) -> Result<NetworkConfig, InvitationUnusable> {
    let owner = public_key_of(&invitation.owner).ok_or(InvitationUnusable::OwnerNotAKey)?;
    let hosts = invitation
        .hosts
        .iter()
        .map(configured_host)
        .collect::<Result<_, _>>()?;
    Ok(NetworkConfig {
        secret: render_network_secret(&invitation.secret),
        owner: render_public_key(&owner),
        hosts,
    })
}

/// The host a host address line names, as configured by the operator.
///
/// # Errors
///
/// `InvitationUnusable::HostNodeIdNotAKey` when the node id is no key.
pub fn configured_host(address: &HostAddr) -> Result<Host, InvitationUnusable> {
    let id = wire::WirePublicKey::from(host_public_key(address)?);
    Ok(Host::configured(id, &address.relay))
}

/// The public key of the host a host address line names.
///
/// # Errors
///
/// `InvitationUnusable::HostNodeIdNotAKey` when the node id is no key.
pub fn host_public_key(address: &HostAddr) -> Result<PublicKey, InvitationUnusable> {
    public_key_of(&address.id).ok_or(InvitationUnusable::HostNodeIdNotAKey)
}

/// The key as an Ed25519 public key, none when its bytes are not one.
#[must_use]
pub fn public_key_of(key: &wire::WirePublicKey) -> Option<PublicKey> {
    PublicKey::from_bytes(key.as_bytes()).ok()
}

/// How a refusal that wants an invitation ends: with what hands it over unseen.
#[must_use]
pub fn invitation_from_a_file() -> String {
    secret_from_a_file(INVITATION_VARIABLE, GUIDE_SECTION_ON_A_SECOND_MACHINE)
}

/// What sets the variable for one command with the secret in no command line, and where the guide shows how the file comes to stand.
#[must_use]
pub fn secret_from_a_file(variable: Variable, guide_section: &str) -> String {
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

/// The command that prints the invitation of the network, as it is typed.
#[must_use]
pub fn show_invitation_command(network: &str) -> String {
    network_command(&format!("show-invitation {network}"))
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
        .network()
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
                format!("{refusal} {refusal:?}")
            })
        };
        let of_the_first_secret = refusals_of(0);

        for case in 1..SECRET_DEBUG_CASES {
            assert_eq!(refusals_of(case), of_the_first_secret, "case {case}");
        }
    }
}
