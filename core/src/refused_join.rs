//! Why a join is refused past the words of its call: how a refusal is told, whether it may pass and what ends it all follow from its variant.

use std::fmt;

use crate::errors::{DoctorCommand, PortNotLetGo};
use crate::keeper::KeeperFailure;
use crate::net::placement::HeldPort;
use crate::node::PORT_LET_GO_WITHIN;
use crate::session_keys::{KeyLockNotMade, KeySource};
use crate::session_start::{DID_NOT_JOIN, EndedBy, KEEPER_FAILED, KeptOut, did_not_join_message};
use estafette_trace::KEY_VARIABLE;

/// The code of a join that did not come about for want of something of this machine or of its network.
const UNREACHABLE: &str = "unreachable";
/// What begins the refusal of a join that got no port.
const DID_NOT_JOIN_ITS_NETWORK: &str = "This session did not join its network: ";
/// What begins the refusal of a join whose network did not open.
const COULD_NOT_JOIN_ITS_NETWORK: &str = "This session could not join its network. ";

/// Why a join is refused past the words of its call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefusedJoin {
    /// Another session lives by the key of the name.
    NameInUse(NameInUse),
    /// The join did not have what it needs, which stands until a later one has it.
    ForLackOf(Lack),
}

/// How another session is seen to live by the key of a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameInUse {
    /// It is one of this machine, and the key came to this session from the source.
    Here(KeySource),
    /// The keeper told so in its own sentence.
    AtTheKeeper { told: String },
}

/// What a join needs and did not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lack {
    /// A network, which the cause keeps from this session whatever its name.
    Network(KeptOut),
    /// The key of any member, whatever its name.
    Key(KeyNotHad),
    /// A member under the name whose key can be had.
    Member(NoMember),
    /// The UDP port that this server was started with.
    Port(PortNotHad),
    /// The network opened, as the command tells more of.
    OpenNetwork { doctor: DoctorCommand },
}

/// Why no key is had, whatever the member's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyNotHad {
    /// The keeper gave neither the key nor a refusal.
    KeeperFailed(KeeperFailure),
    /// The lock by which a key has one session on this machine cannot be made.
    LockNotMade(KeyLockNotMade),
}

/// Why no member is had under a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoMember {
    /// The keeper refused the key of a member, in its own sentence.
    RefusedByTheKeeper { told: String },
    /// The keeper made no member of the name, in its own sentence.
    NotMade { reason: String },
}

/// Who has the UDP port that this server was started with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortNotHad {
    /// Another process.
    HeldByAnother(HeldPort),
    /// This server's own earlier join, whose endpoint has not ended yet.
    NotLetGo(PortNotLetGo),
}

/// What a join under way has had of what it needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Got {
    Network,
    /// The key of its member.
    Key,
    /// Its endpoint, at the port where one was chosen.
    Endpoint,
}

impl RefusedJoin {
    /// The stable code that names this refusal to an agent.
    pub(crate) const fn code(&self) -> &'static str {
        match self {
            Self::NameInUse(_) => "name_in_use",
            Self::ForLackOf(lack) => lack.code(),
        }
    }

    /// The refusal as it goes on after the words that the session did not join at its start: it does not say that again, ends as a sentence, which a keeper may leave open, and offers `join` where a later one may end it.
    pub(crate) fn told_after_did_not_join(&self) -> String {
        let refused = self.to_string();
        let cause = [
            DID_NOT_JOIN,
            DID_NOT_JOIN_ITS_NETWORK,
            COULD_NOT_JOIN_ITS_NETWORK,
        ]
        .into_iter()
        .find_map(|said_again| refused.strip_prefix(said_again))
        .unwrap_or(&refused)
        .trim_end_matches('.');
        let offer = if self.ended_by().may_be_a_later_join() {
            " `join` is open to you."
        } else {
            ""
        };
        format!("{cause}.{offer}")
    }

    /// What ends this refusal.
    const fn ended_by(&self) -> EndedBy {
        match self {
            Self::NameInUse(
                NameInUse::Here(KeySource::NotHanded) | NameInUse::AtTheKeeper { .. },
            )
            | Self::ForLackOf(
                Lack::Network(
                    KeptOut::NetworkRefused { .. }
                    | KeptOut::NetworkHeld { .. }
                    | KeptOut::KeeperFailed(_),
                )
                | Lack::Key(KeyNotHad::KeeperFailed(_))
                | Lack::Member(NoMember::RefusedByTheKeeper { .. } | NoMember::NotMade { .. })
                | Lack::Port(PortNotHad::NotLetGo(_))
                | Lack::OpenNetwork { .. },
            ) => EndedBy::ALaterJoin,
            Self::ForLackOf(Lack::Network(
                KeptOut::KeyInvalid(_) | KeptOut::NothingHandedOver | KeptOut::NoNetwork { .. },
            )) => EndedBy::AnotherVariable,
            Self::ForLackOf(Lack::Key(KeyNotHad::LockNotMade(_))) => {
                EndedBy::ALaterJoinOrAnotherVariable
            }
            Self::NameInUse(NameInUse::Here(KeySource::Handed))
            | Self::ForLackOf(Lack::Port(PortNotHad::HeldByAnother(_))) => {
                EndedBy::WhatItSaysItself
            }
            Self::ForLackOf(Lack::Network(KeptOut::CannotJoin { ended_by, .. })) => *ended_by,
        }
    }
}

impl Lack {
    /// The stable code that names this lack to an agent.
    pub(crate) const fn code(&self) -> &'static str {
        match self {
            Self::Network(cause) => cause.code(),
            Self::Key(KeyNotHad::KeeperFailed(_)) => KEEPER_FAILED,
            Self::Member(none) => none.code(),
            Self::Key(KeyNotHad::LockNotMade(_)) | Self::Port(_) | Self::OpenNetwork { .. } => {
                UNREACHABLE
            }
        }
    }

    /// Whether a join that has had this lacks it no more; a network counts as open only once the join has succeeded.
    pub(crate) const fn is_over_with(&self, got: Got) -> bool {
        match self {
            Self::Network(_) => matches!(got, Got::Network),
            Self::Key(_) | Self::Member(_) => matches!(got, Got::Key),
            Self::Port(_) => matches!(got, Got::Endpoint),
            Self::OpenNetwork { .. } => false,
        }
    }
}

impl NoMember {
    /// The stable code that names this cause to an agent.
    const fn code(&self) -> &'static str {
        match self {
            Self::RefusedByTheKeeper { .. } => "name_unknown",
            Self::NotMade { .. } => "card_not_created",
        }
    }
}

impl fmt::Display for RefusedJoin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameInUse(in_use) => in_use.fmt(formatter),
            Self::ForLackOf(lack) => lack.fmt(formatter),
        }?;
        self.ended_by()
            .last_sentence()
            .map_or(Ok(()), |last_sentence| {
                write!(formatter, " {last_sentence}")
            })
    }
}

impl fmt::Display for NameInUse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Here(KeySource::NotHanded) => formatter.write_str(
                "Another running session has that name. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its name.",
            ),
            Self::Here(KeySource::Handed) => write!(
                formatter,
                "Another running session here has the key that this one was handed, so another name does not help. Do not end it yourself: tell your user, and if you are to be somebody else, ask to be started with `env -u {KEY_VARIABLE}` before the command. A session that died has already freed its key."
            ),
            Self::AtTheKeeper { told } => formatter.write_str(told),
        }
    }
}

impl fmt::Display for Lack {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(cause) => cause.fmt(formatter),
            Self::Key(not_had) => not_had.fmt(formatter),
            Self::Member(none) => none.fmt(formatter),
            Self::Port(not_had) => not_had.fmt(formatter),
            Self::OpenNetwork { doctor } => write!(
                formatter,
                "{COULD_NOT_JOIN_ITS_NETWORK}Tell your user: {doctor} tells why."
            ),
        }
    }
}

impl fmt::Display for KeyNotHad {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KeeperFailed(failure) => failure.fmt(formatter),
            Self::LockNotMade(cause) => formatter.write_str(&did_not_join_message(cause)),
        }
    }
}

impl fmt::Display for NoMember {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RefusedByTheKeeper { told } | Self::NotMade { reason: told } => {
                formatter.write_str(told)
            }
        }
    }
}

impl fmt::Display for PortNotHad {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HeldByAnother(held) => write!(
                formatter,
                "{DID_NOT_JOIN_ITS_NETWORK}{held}. If your own session on it just ended, call `join` again, without `new`, in {} seconds. Else do not end that process yourself: tell your user, who can end it or start this server with another `--udp-port`.",
                PORT_LET_GO_WITHIN.as_secs()
            ),
            Self::NotLetGo(port) => {
                write!(formatter, "{DID_NOT_JOIN_ITS_NETWORK}{port}.")
            }
        }
    }
}

impl From<NameInUse> for RefusedJoin {
    fn from(in_use: NameInUse) -> Self {
        Self::NameInUse(in_use)
    }
}

impl From<Lack> for RefusedJoin {
    fn from(lack: Lack) -> Self {
        Self::ForLackOf(lack)
    }
}

impl From<KeptOut> for RefusedJoin {
    fn from(cause: KeptOut) -> Self {
        Lack::Network(cause).into()
    }
}

impl From<KeyNotHad> for RefusedJoin {
    fn from(not_had: KeyNotHad) -> Self {
        Lack::Key(not_had).into()
    }
}

impl From<NoMember> for RefusedJoin {
    fn from(none: NoMember) -> Self {
        Lack::Member(none).into()
    }
}
