//! Why a join is refused past the words of its call: how a refusal is told, whether it may pass and what ends it all follow from its variant.

use std::fmt;

use crate::errors::{
    CardsKeptAway, DoctorCommand, NetworkServed, PortNotLetGo, kept_from_a_member_message,
};
use crate::handle::Handle;
use crate::keeper::KeeperFailure;
use crate::net::placement::HeldPort;
use crate::node::PORT_LET_GO_WITHIN;
use crate::session_keys::{KeyLockNotMade, KeySource};
use crate::session_start::{KEEPER_FAILED, KeptOut, did_not_join_message};
use estafette_trace::KEY_VARIABLE;

/// The code of a join that did not come about for want of something of this machine or of its network.
const UNREACHABLE: &str = "unreachable";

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
    /// It holds the key that stands under the name without a member, as one that makes the member does.
    WithoutAMember { name: Handle },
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
    /// No member kept has the name, which the near ones resemble.
    NameUnknown {
        name: Handle,
        near: Vec<Handle>,
    },
    /// Neither a card of the name nor the making of one can be had from the disk.
    CardsOutOfReach {
        name: Handle,
        kept_away: CardsKeptAway,
    },
    /// The keeper refused the key of a member, in its own sentence.
    RefusedByTheKeeper {
        told: String,
    },
    CardInvalid {
        doctor: DoctorCommand,
    },
    NotMade {
        reason: String,
    },
    SidecarInvalid {
        doctor: DoctorCommand,
    },
}

/// Who has the UDP port that this server was started with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortNotHad {
    /// Another process.
    HeldByAnother {
        network: NetworkServed,
        held: HeldPort,
    },
    /// This server's own earlier join, whose endpoint has not ended yet.
    NotLetGo {
        network: NetworkServed,
        port: PortNotLetGo,
    },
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
            Self::NameUnknown { .. }
            | Self::CardsOutOfReach { .. }
            | Self::RefusedByTheKeeper { .. } => "name_unknown",
            Self::CardInvalid { .. } => "card_invalid",
            Self::NotMade { .. } => "card_not_created",
            Self::SidecarInvalid { .. } => "sidecar_invalid",
        }
    }
}

impl fmt::Display for RefusedJoin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameInUse(in_use) => in_use.fmt(formatter),
            Self::ForLackOf(lack) => lack.fmt(formatter),
        }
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
            Self::WithoutAMember { name } => write!(
                formatter,
                "No member named {} was made, since another running session holds its key. Try again shortly.",
                name.as_str()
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
                "This session could not join {}. Tell your user: {doctor} tells why.",
                doctor.network()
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
            Self::NameUnknown { name, near } => {
                formatter.write_str(&name_unknown_message(name, near))
            }
            Self::CardsOutOfReach { name, kept_away } => {
                formatter.write_str(&kept_from_a_member_message(name, kept_away))
            }
            Self::RefusedByTheKeeper { told } | Self::NotMade { reason: told } => {
                formatter.write_str(told)
            }
            Self::CardInvalid { doctor } | Self::SidecarInvalid { doctor } => write!(
                formatter,
                "What is kept under that name cannot be used. Tell your user: {doctor} names the fault."
            ),
        }
    }
}

impl fmt::Display for PortNotHad {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HeldByAnother { network, held } => write!(
                formatter,
                "This session did not join {network}: {held}. If your own session on it just ended, call `join` again, without `new`, in {} seconds. Else do not end that process yourself: tell your user, who can end it or start this server with another `--udp-port`.",
                PORT_LET_GO_WITHIN.as_secs()
            ),
            Self::NotLetGo { network, port } => {
                write!(formatter, "This session did not join {network}: {port}.")
            }
        }
    }
}

/// What is told of a name that no member kept has, with the names near it, what to do where the name was a member's before, and how a new name gets its member.
fn name_unknown_message(name: &Handle, near: &[Handle]) -> String {
    let name = name.as_str();
    let near = match near {
        [] => String::new(),
        [one] => format!(" Near it is: {}.", one.as_str()),
        several => format!(
            " Near it are: {}.",
            several
                .iter()
                .map(Handle::as_str)
                .collect::<Vec<&str>>()
                .join(", ")
        ),
    };
    format!(
        "No member named `{name}` is kept.{near} If {name} was a member before, tell your user, and do not join as {name}. If the name is new, call `join` again with `new: true`."
    )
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
