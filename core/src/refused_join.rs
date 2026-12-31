//! Why a join is refused past the words of its call: how a refusal is told, whether it may pass and what ends it all follow from its variant.

use std::fmt;

use crate::errors::{DoctorCommand, PortNotLetGo};
use crate::keeper::KeeperFailure;
use crate::net::placement::HeldPort;
use crate::node::PORT_LET_GO_WITHIN;
use crate::session_keys::{KeyLockNotMade, KeySource};
use crate::session_start::{EndedBy, KEEPER_FAILED, KeptOut};
use estafette_trace::KEY_VARIABLE;

/// The code of a join that did not come about for want of something of this machine or of its network.
const UNREACHABLE: &str = "unreachable";
/// How a sentence names the call of `join` to an agent.
const JOIN_TOLD_TO_AN_AGENT: &str = "`join`";
/// What an agent is told last where a later `join` may end the refusal and nothing more is to be said of it.
const JOIN_IS_OPEN: &str = "`join` is open to you.";

/// How a refusal begins, before its cause.
struct Opening {
    /// To a call of `join`, which has to be told that the session did not join.
    at_a_join: &'static str,
    /// Where that was said already.
    after_did_not_join: &'static str,
}

/// The opening of a cause that is a sentence of its own.
const NO_OPENING: Opening = Opening {
    at_a_join: "",
    after_did_not_join: "",
};
/// The opening of a cause that is no sentence of its own.
const DID_NOT_JOIN: Opening = Opening {
    at_a_join: "This session did not join: ",
    after_did_not_join: "",
};
/// The opening of a join that got no port.
const DID_NOT_JOIN_ITS_NETWORK: Opening = Opening {
    at_a_join: "This session did not join its network: ",
    after_did_not_join: "",
};
/// The opening of a join whose network did not open.
const COULD_NOT_JOIN_ITS_NETWORK: Opening = Opening {
    at_a_join: "This session could not join its network. ",
    after_did_not_join: "its network did not open. ",
};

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

    /// The refusal as it goes on after the words that the session did not join at its start: its cause, ended as a sentence, which a keeper may leave open, and what ends it.
    pub(crate) fn told_after_did_not_join(&self) -> String {
        let opening = self.opening().after_did_not_join;
        let cause = self.cause().to_string();
        let cause = cause.trim_end_matches('.');
        let last_sentence = self
            .last_sentence_after_did_not_join()
            .map_or_else(String::new, |last_sentence| format!(" {last_sentence}"));
        format!("{opening}{cause}.{last_sentence}")
    }

    /// What tells last what ends the refusal of the join at the start, none where a keeper told an agent itself how the next one goes.
    fn last_sentence_after_did_not_join(&self) -> Option<&'static str> {
        match self.refused_by_the_keeper() {
            Some(told) if told.contains(JOIN_TOLD_TO_AN_AGENT) => None,
            Some(_) => EndedBy::ALaterJoinOrAnotherVariable.last_sentence(),
            None => self.ended_by().last_sentence().or(Some(JOIN_IS_OPEN)),
        }
    }

    /// The sentence in which the keeper refused what it was asked for, none where something else refused the join.
    fn refused_by_the_keeper(&self) -> Option<&str> {
        match self {
            Self::ForLackOf(
                Lack::Network(KeptOut::NetworkRefused { told })
                | Lack::Member(
                    NoMember::RefusedByTheKeeper { told } | NoMember::NotMade { reason: told },
                ),
            ) => Some(told),
            Self::NameInUse(_)
            | Self::ForLackOf(
                Lack::Network(
                    KeptOut::KeyInvalid(_)
                    | KeptOut::NothingHandedOver
                    | KeptOut::NoNetwork { .. }
                    | KeptOut::NetworkHeld { .. }
                    | KeptOut::KeeperFailed(_)
                    | KeptOut::CannotJoin { .. },
                )
                | Lack::Key(_)
                | Lack::Port(_)
                | Lack::OpenNetwork { .. },
            ) => None,
        }
    }

    /// How the refusal begins.
    const fn opening(&self) -> Opening {
        match self {
            Self::NameInUse(NameInUse::Here(_) | NameInUse::AtTheKeeper { .. })
            | Self::ForLackOf(
                Lack::Network(
                    KeptOut::KeyInvalid(_)
                    | KeptOut::NothingHandedOver
                    | KeptOut::NetworkRefused { .. }
                    | KeptOut::NetworkHeld { .. }
                    | KeptOut::KeeperFailed(_),
                )
                | Lack::Key(KeyNotHad::KeeperFailed(_))
                | Lack::Member(NoMember::RefusedByTheKeeper { .. } | NoMember::NotMade { .. }),
            ) => NO_OPENING,
            Self::ForLackOf(
                Lack::Network(KeptOut::NoNetwork { .. } | KeptOut::CannotJoin { .. })
                | Lack::Key(KeyNotHad::LockNotMade(_)),
            ) => DID_NOT_JOIN,
            Self::ForLackOf(Lack::Port(PortNotHad::HeldByAnother(_) | PortNotHad::NotLetGo(_))) => {
                DID_NOT_JOIN_ITS_NETWORK
            }
            Self::ForLackOf(Lack::OpenNetwork { .. }) => COULD_NOT_JOIN_ITS_NETWORK,
        }
    }

    /// The cause of the refusal, without its opening and what ends it.
    const fn cause(&self) -> &dyn fmt::Display {
        match self {
            Self::NameInUse(in_use) => in_use,
            Self::ForLackOf(lack) => lack,
        }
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
        formatter.write_str(self.opening().at_a_join)?;
        self.cause().fmt(formatter)?;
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
            Self::OpenNetwork { doctor } => {
                write!(formatter, "Tell your user: {doctor} tells why.")
            }
        }
    }
}

impl fmt::Display for KeyNotHad {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KeeperFailed(failure) => failure.fmt(formatter),
            Self::LockNotMade(cause) => write!(formatter, "{cause}."),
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
                "{held}. If your own session on it just ended, call `join` again, without `new`, in {} seconds. Else do not end that process yourself: tell your user, who can end it or start this server with another `--udp-port`.",
                PORT_LET_GO_WITHIN.as_secs()
            ),
            Self::NotLetGo(port) => write!(formatter, "{port}."),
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
