//! What a session of `estafette mcp` starts from: its keys, the way to its network, its name and its card, handed over in one value that the edge of the program makes, and what keeps a session out of every network.

use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use iroh::{PublicKey, RelayUrl, SecretKey};

use crate::clock::{MonotonicClock, MonotonicTime};
use crate::config::{ConfigError, NetworkConfig};
use crate::crypto::GateKey;
use crate::handle::Handle;
use crate::inbox::whose::SessionMark;
use crate::keeper::{Keeper, KeeperFailure, KeeperRefusal};
use crate::net::endpoint::EndpointBinding;
use crate::node::ReadRegistryKeys;
use crate::session_keys::{HandedKeyInvalid, SessionKeys};

/// What is told where neither the environment nor a keeper hands a network over.
pub(crate) const NO_NETWORK_HANDED_OVER: &str = "No network was handed to estafette. Set `ESTAFETTE_INVITATION`, or start it through your harness's estafette plugin.";
/// The code of a keeper that gave neither what it was asked for nor a refusal of a member.
pub(crate) const KEEPER_FAILED: &str = "keeper_failed";
/// A session that was handed its key and knows no member of its machine, as its reach is told.
const ONE_HANDED_ITS_KEY: &str = "a session that was handed its key";
/// A session that made its key for its own run, as its reach is told.
const ONE_THAT_NOBODY_KEEPS: &str = "a session whose member nobody keeps";

/// All that makes a session somebody, handed to the server whole.
pub struct SessionStart {
    /// Where the session gets its member's key, which also says where it reads those of the others here.
    pub keys: SessionKeys,
    /// Asks for the network the session joins, once for each join.
    pub ask_for_the_network: AskForTheNetwork,
    /// The mark by which whoever started the server knows the session again.
    pub mark: Option<SessionMark>,
    /// The name the session joins under at its start, none where its agent chooses one.
    pub name: Option<Handle>,
    /// The path of the text of the session's card, none where it is handed none.
    pub card: Option<PathBuf>,
}

impl SessionStart {
    /// What the session's agent is told of whom it can meet in a network that names no host.
    pub(crate) fn reach_without_a_host(&self) -> String {
        match &self.keys {
            SessionKeys::OfThisRunAlone(_) => reach_through_a_host_alone(ONE_THAT_NOBODY_KEEPS),
            SessionKeys::Handed { .. } | SessionKeys::AtAKeeper(_) => {
                self.keys.member_key_source().map_or_else(
                    || reach_through_a_host_alone(ONE_HANDED_ITS_KEY),
                    |_keeper| MemberKeySource::reach_without_a_host().to_owned(),
                )
            }
        }
    }
}

#[cfg(test)]
/// What an agent handed its key alone is told of a network without a host.
pub(crate) fn reach_of_a_handed_key_without_a_host() -> String {
    reach_through_a_host_alone(ONE_HANDED_ITS_KEY)
}

/// That a network without a host leaves the session so described to meet others through a host alone, and what a person does about it.
fn reach_through_a_host_alone(session: &str) -> String {
    format!(
        "this network names no host, and {session} meets others through a host. To meet them, a person joins their network by its invitation, or gives this one a host; once a host is added, every session of this network must be started again"
    )
}

/// The keeper of whom the public keys of the members kept on this machine are asked, by which the sessions of a network without a host meet.
#[derive(Clone)]
pub struct MemberKeySource(Keeper);

impl MemberKeySource {
    /// The keeper as the source of the keys.
    #[must_use]
    pub const fn of(keeper: Keeper) -> Self {
        Self(keeper)
    }

    /// The key of every member kept here, read afresh.
    ///
    /// # Errors
    /// `KeeperRefusal` where the keeper gives no answer.
    pub async fn read(&self, clock: &dyn MonotonicTime) -> Result<Vec<PublicKey>, KeeperRefusal> {
        self.0.members(clock).await
    }

    /// What reads the key of every member kept here, afresh at each call.
    #[must_use]
    pub fn reader(self, clock: MonotonicClock) -> ReadRegistryKeys {
        Arc::new(move || {
            let source = self.clone();
            let clock = Arc::clone(&clock);
            Box::pin(async move { source.read(&*clock).await })
        })
    }

    /// Whom a session that reads the members here can meet in a network that names no host.
    const fn reach_without_a_host() -> &'static str {
        "this network names no host: only sessions that ask the same keeper here can meet you. To meet others, a person joins their network by its invitation, or gives this one a host; once a host is added, every session of this network must be started again"
    }
}

/// Asks whoever hands a session its network for it, afresh at each call.
pub type AskForTheNetwork = Arc<dyn Fn() -> NetworkAskedFor + Send + Sync>;
/// The asking for a network under way.
pub type NetworkAskedFor = Pin<Box<dyn Future<Output = Result<NetworkToJoin, KeptOut>> + Send>>;
/// Binds the node's endpoint under the card key, the gate key and the relays of the known hosts, as the composition root binds it.
pub type BindEndpoint =
    Arc<dyn Fn(SecretKey, GateKey, Vec<RelayUrl>, MonotonicClock) -> EndpointBinding + Send + Sync>;

/// A network that a session was handed for a join, with what its hosts decide.
#[derive(Clone)]
pub struct NetworkToJoin {
    pub network: SessionNetwork,
    /// Binds the node's endpoint where a member of this network belongs.
    pub bind_endpoint: BindEndpoint,
    /// Reads the keys of this machine's members, none where a member of this network looks for none.
    pub read_registry_keys: Option<ReadRegistryKeys>,
}

/// What ends the refusal of a join.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndedBy {
    /// A later `join`, at which this server looks anew.
    ALaterJoin,
    /// A server started anew once the cause is put right, since this one looked at it once.
    AServerStartedAnew,
    /// A server started with another variable, since this one has read its own.
    AnotherVariable,
    /// A later `join` once the cause is put right, or a server started with another variable.
    ALaterJoinOrAnotherVariable,
    /// What the refusal itself tells whole.
    WhatItSaysItself,
}

impl EndedBy {
    /// Whether a later `join` of the same server may end the refusal.
    pub(crate) const fn may_be_a_later_join(self) -> bool {
        match self {
            Self::ALaterJoin | Self::ALaterJoinOrAnotherVariable | Self::WhatItSaysItself => true,
            Self::AServerStartedAnew | Self::AnotherVariable => false,
        }
    }

    /// The sentence that tells it after the refusal, none where nothing is left to tell.
    pub(crate) const fn last_sentence(self) -> Option<&'static str> {
        match self {
            Self::AServerStartedAnew => Some(
                "Once that is put right, this server has to be started again, since it does not look a second time.",
            ),
            Self::AnotherVariable => Some(
                "This server reads its variables once, as it starts: a changed one counts only when it is started again.",
            ),
            Self::ALaterJoinOrAnotherVariable => Some(
                "Once that is put right, call `join` again, without `new`; a changed variable counts only when this server is started again.",
            ),
            Self::ALaterJoin | Self::WhatItSaysItself => None,
        }
    }
}

/// What keeps a session out of every network, whatever name its agent asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptOut {
    /// The variable for a member's key holds something else.
    KeyInvalid(HandedKeyInvalid),
    /// Neither the environment nor a keeper handed a network over.
    NothingHandedOver,
    /// The invitation handed over gives no network that a session can join, for the cause.
    NoNetwork { cause: String },
    /// The keeper refused the network, in its own sentence.
    NetworkRefused { told: String },
    /// The keeper says that a living session holds the network, in its own sentence.
    NetworkHeld { told: String },
    /// The keeper gave neither what it was asked for nor a refusal.
    KeeperFailed(KeeperFailure),
    /// This process lacks what every join needs, for the cause, with what ends it.
    CannotJoin { cause: String, ended_by: EndedBy },
}

impl KeptOut {
    /// The stable code that names this cause to an agent.
    pub(crate) const fn code(&self) -> &'static str {
        match self {
            Self::KeyInvalid(_) => "key_invalid",
            Self::NothingHandedOver | Self::NoNetwork { .. } => "no_network",
            Self::NetworkRefused { .. } | Self::NetworkHeld { .. } | Self::KeeperFailed(_) => {
                KEEPER_FAILED
            }
            Self::CannotJoin { .. } => "unreachable",
        }
    }
}

impl fmt::Display for KeptOut {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KeyInvalid(refused) => refused.fmt(formatter),
            Self::NothingHandedOver => formatter.write_str(NO_NETWORK_HANDED_OVER),
            Self::NetworkRefused { told } | Self::NetworkHeld { told } => formatter.write_str(told),
            Self::KeeperFailed(failure) => failure.fmt(formatter),
            Self::NoNetwork { cause } | Self::CannotJoin { cause, .. } => {
                formatter.write_str(&did_not_join_message(cause))
            }
        }
    }
}

/// What begins the refusal of a join by a cause that is no sentence of its own.
pub(crate) const DID_NOT_JOIN: &str = "This session did not join: ";

/// What a session is told that did not join for the cause, which is no sentence of its own.
pub(crate) fn did_not_join_message(cause: &dyn fmt::Display) -> String {
    format!("{DID_NOT_JOIN}{cause}.")
}

impl From<KeeperRefusal> for KeptOut {
    /// What a keeper that did not hand the network over keeps a session out by.
    fn from(refusal: KeeperRefusal) -> Self {
        match refusal {
            KeeperRefusal::Refused(told) => Self::NetworkRefused { told },
            KeeperRefusal::Held(told) => Self::NetworkHeld { told },
            KeeperRefusal::Failed(failure) => Self::KeeperFailed(failure),
        }
    }
}

/// The network of a session, with where the hosts it learns are kept.
#[derive(Clone)]
pub struct SessionNetwork {
    pub config: NetworkConfig,
    pub keeping: NetworkKeeping,
}

/// Where a network is kept with the hosts that a session learns.
#[derive(Debug, Clone)]
pub enum NetworkKeeping {
    /// By the keeper that handed the network over.
    AtAKeeper(Keeper),
    /// In this process alone, which runs a host from its setup line, or was handed an invitation and has no keeper that keeps that network.
    InThisProcessAlone,
}

impl NetworkKeeping {
    /// The name by which the keeper tells the network, none where it tells none or keeps none.
    pub(crate) fn name_at_the_keeper(&self) -> Option<&Handle> {
        match self {
            Self::AtAKeeper(keeper) => keeper.network_asked_about(),
            Self::InThisProcessAlone => None,
        }
    }
}

/// Why the hosts that a session learned were not kept.
#[derive(Debug)]
pub enum HostsNotKept {
    /// They make no text of a network.
    NotWritten(ConfigError),
    AtTheKeeper(KeeperRefusal),
}

impl fmt::Display for HostsNotKept {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotWritten(refusal) => write!(formatter, "{refusal}"),
            Self::AtTheKeeper(refusal) => refusal.fmt(formatter),
        }
    }
}
