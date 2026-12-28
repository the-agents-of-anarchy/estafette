//! How the join stands that a server makes at its start, under the name it was given, as the calls of its agent learn of it.

use std::time::Duration;

use tokio::sync::watch;

use crate::clock::{MonotonicTime, before_deadline, later_by};
use crate::errors::ErrorCode;
use crate::handle::Handle;
use crate::net::direct::ACK_TIMEOUT;
use crate::session_keys::KeySource;

/// How long from its start a server asks for the name it was given while another session here has it, since a session is often started again before its old server has ended.
pub const ASKS_FOR_A_NAME_FOR: Duration = Duration::from_secs(30);
/// How long a call that needs a name waits for the join at the start, as long as a send waits for its acknowledgement.
const CALL_WAITS_FOR: Duration = ACK_TIMEOUT;

/// The agent called for a join under another name while the one at the start was under way.
pub struct Overruled;

/// The standing of the join at the start, none under way and none refused for a server that was given no name.
pub struct JoinAtStart {
    standing: watch::Sender<Standing>,
}

/// Where the join at the start stands for the agent.
enum Standing {
    /// The join goes on, and a look at the key, which came from the source, may have found it in use.
    UnderWay {
        name: Handle,
        found_in_use: Option<KeySource>,
    },
    /// The join was refused, which the agent has been told or not yet.
    Refused {
        name: Handle,
        refusal: ErrorCode,
        is_told: bool,
    },
    /// The join succeeded, and the agent does not know yet what a join notes.
    Joined,
    /// The agent called for another name while the join went on, which ends for it.
    Overruled,
    /// Nothing is left to tell of it.
    Settled,
}

impl Standing {
    /// Ends the join for one under another name: what goes on is overruled, a refusal is told no more, and what succeeded stands.
    fn overrule(&mut self) {
        *self = match self {
            Self::UnderWay { .. } | Self::Overruled => Self::Overruled,
            Self::Joined => Self::Joined,
            Self::Refused { .. } | Self::Settled => Self::Settled,
        };
    }
}

impl JoinAtStart {
    /// The join under the name, under way from now on where one is given.
    pub fn under(name: Option<Handle>) -> Self {
        Self {
            standing: watch::Sender::new(name.map_or(Standing::Settled, |name| {
                Standing::UnderWay {
                    name,
                    found_in_use: None,
                }
            })),
        }
    }

    /// Notes that another session here had the key, which came from the source, at a look.
    pub fn key_was_in_use(&self, key: KeySource) {
        self.standing.send_modify(|standing| {
            if let Standing::UnderWay { found_in_use, .. } = standing {
                *found_in_use = Some(key);
            }
        });
    }

    /// Keeps that the join succeeded until the agent is told what a join notes.
    pub fn joined(&self) {
        self.standing.send_replace(Standing::Joined);
    }

    /// Whether the join succeeded and the agent is still to be told what a join notes, which it is then.
    pub fn is_to_tell_its_notes(&self) -> bool {
        self.standing.send_if_modified(|standing| {
            let is_untold = matches!(standing, Standing::Joined);
            if is_untold {
                *standing = Standing::Settled;
            }
            is_untold
        })
    }

    /// Leaves nothing to tell of the join at the start.
    pub fn settle(&self) {
        self.standing.send_replace(Standing::Settled);
    }

    /// Keeps the refusal of the join under way until the agent is told, and returns the name it was under; none, and nothing kept, where the agent called for another name meanwhile.
    pub fn refused(&self, refusal: ErrorCode) -> Option<Handle> {
        let mut refused_under = None;
        self.standing.send_modify(|standing| {
            *standing = match standing {
                Standing::UnderWay { name, .. } => {
                    refused_under = Some(name.clone());
                    Standing::Refused {
                        name: name.clone(),
                        refusal,
                        is_told: false,
                    }
                }
                Standing::Refused { .. }
                | Standing::Joined
                | Standing::Overruled
                | Standing::Settled => Standing::Settled,
            };
        });
        refused_under
    }

    /// Waits for the end of the join as long as a call may, and tells a refusal that the agent does not know yet, once.
    ///
    /// # Errors
    /// `ErrorCode::StillJoining` or `ErrorCode::NameStillInUse` where the join goes on past the wait, `ErrorCode::NotJoinedAtStart` for the first call that learns of its refusal.
    pub async fn awaited(&self, clock: &dyn MonotonicTime) -> Result<(), ErrorCode> {
        let waits_until = later_by(clock.now(), CALL_WAITS_FOR);
        before_deadline(clock, Some(waits_until), self.ended()).await;
        let mut told = Ok(());
        self.standing.send_if_modified(|standing| match standing {
            Standing::UnderWay { name, found_in_use } => {
                let name = name.clone();
                told = Err(match *found_in_use {
                    Some(key) => ErrorCode::NameStillInUse { name, key },
                    None => ErrorCode::StillJoining { name },
                });
                false
            }
            Standing::Refused {
                name,
                refusal,
                is_told,
            } if !*is_told => {
                told = Err(ErrorCode::NotJoinedAtStart {
                    name: name.clone(),
                    reason: refusal.to_string(),
                });
                *is_told = true;
                true
            }
            Standing::Refused { .. }
            | Standing::Joined
            | Standing::Overruled
            | Standing::Settled => false,
        });
        told
    }

    /// Waits for the end of the join as a call of `join` under its name does, however long that takes.
    ///
    /// # Errors
    /// The refusal that the join ended with, which the agent then knows.
    pub async fn shared_end(&self) -> Result<(), ErrorCode> {
        self.ended().await;
        let mut shared = Ok(());
        self.standing.send_if_modified(|standing| {
            if let Standing::Refused {
                refusal, is_told, ..
            } = standing
            {
                shared = Err(refusal.clone());
                *is_told = true;
            }
            shared.is_err()
        });
        shared
    }

    /// Has the join ended for one that the agent calls for and that can be made, and returns once nothing of it goes on.
    pub async fn make_way(&self) {
        self.standing.send_modify(Standing::overrule);
        self.stands_so(|standing| !matches!(standing, Standing::Overruled))
            .await;
    }

    /// Waits until the agent calls for a join under another name while this one is under way.
    pub async fn overruled(&self) -> Overruled {
        self.stands_so(|standing| matches!(standing, Standing::Overruled))
            .await;
        Overruled
    }

    /// Whether the agent has called for a join under another name, which waits for the end of this one.
    pub fn is_overruled(&self) -> bool {
        matches!(&*self.standing.borrow(), Standing::Overruled)
    }

    /// Whether the join goes on, and under the name.
    pub fn is_under_way_under(&self, asked: &Handle) -> bool {
        matches!(&*self.standing.borrow(), Standing::UnderWay { name, .. } if name == asked)
    }

    /// Waits until the join is under way no more.
    async fn ended(&self) {
        self.stands_so(|standing| !matches!(standing, Standing::UnderWay { .. }))
            .await;
    }

    /// Waits until the standing meets the condition.
    async fn stands_so(&self, condition: impl FnMut(&Standing) -> bool) {
        drop(self.standing.subscribe().wait_for(condition).await);
    }
}
