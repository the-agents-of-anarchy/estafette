//! Whose a server is, as a client of its inbox socket is told that asks: as whom it has joined, for which session it runs, and in which network.

use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::pin::Pin;

use serde::{Serialize, Serializer};

use crate::errors::ErrorCode;
use crate::handle::Handle;
use estafette_trace::{SESSION_MARK_VARIABLE, Variable};

/// The most characters of a mark: chosen, above every id and digest by which a harness knows a session.
const MARK_MAX_CHARACTERS: usize = 128;

/// The mark by which whoever started a server knows it again, which has no meaning here and is shown to the clients of the server's inbox socket alone.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct SessionMark(String);

impl SessionMark {
    /// The mark that the environment hands over, none where its variable is unset or empty.
    ///
    /// # Errors
    /// `SessionMarkInvalid` where the variable holds anything else.
    pub fn in_environment(
        environment: impl Fn(Variable) -> Option<OsString>,
    ) -> Result<Option<Self>, SessionMarkInvalid> {
        environment(SESSION_MARK_VARIABLE)
            .filter(|handed| !handed.is_empty())
            .map(|handed| {
                handed
                    .into_string()
                    .ok()
                    .filter(|text| is_a_mark(text))
                    .map(Self)
                    .ok_or(SessionMarkInvalid)
            })
            .transpose()
    }
}

/// Whether the text is one that a mark may be.
fn is_a_mark(text: &str) -> bool {
    text.len() <= MARK_MAX_CHARACTERS && text.bytes().all(|byte| byte.is_ascii_graphic())
}

/// The variable of a session's mark holds something that is none, which is not shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionMarkInvalid;

impl fmt::Display for SessionMarkInvalid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{SESSION_MARK_VARIABLE} holds no mark of a session, which is 1 to {MARK_MAX_CHARACTERS} characters from `!` to `~`, so it is not shown; start this server with another one, or without the variable"
        )
    }
}

impl std::error::Error for SessionMarkInvalid {}

/// Whether a server is in the network, and as whom.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Membership {
    /// It has joined under the name, by which the others know it but where another name stands beside it.
    Joined {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        known_as: Option<String>,
    },
    /// The join at its start still asks for the name.
    Joining { joining: String },
    /// It is in no network, for what a tool that needs one answers now or, of a name in use at the start, has answered once.
    NotJoined { not_joined: String },
}

impl Membership {
    /// That of a server whose join at the start asks for the name.
    pub(crate) fn joining(name: &Handle) -> Self {
        Self::Joining {
            joining: name.as_str().to_owned(),
        }
    }

    /// That of a server which the failure keeps from the network, in the words of its tools.
    pub(crate) fn refused_with(failure: &ErrorCode) -> Self {
        Self::NotJoined {
            not_joined: failure.to_string(),
        }
    }
}

/// Whose a server is.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct Whose {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mark: Option<SessionMark>,
    #[serde(flatten)]
    pub membership: Membership,
    /// The name under which this machine knows the network that the server serves, none where it knows it by none or the server serves none yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
}

/// The wait for a server to be somebody else's than it was told to be.
pub type ToldAnew<'server> = Pin<Box<dyn Future<Output = Whose> + Send + 'server>>;

/// A server that tells whose it is.
pub trait TellsWhose: Send + Sync {
    /// Whose the server is once that is not what was told, at once where it is something else now or nothing was told.
    fn whose_other_than<'server>(&'server self, told: Option<&'server Whose>) -> ToldAnew<'server>;
}

/// That no client takes up a server's messages, told as `false` where one that does leaves nothing to tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotAttached;

impl Serialize for NotAttached {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(false)
    }
}
