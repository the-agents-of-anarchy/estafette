//! What a host tells whoever runs it of the way to its own relay, which it goes through its own domain as any member does.

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use iroh::endpoint::RelayStatus;
use iroh::{RelayUrl, TransportAddr, Watcher};
use tokio::sync::Mutex;

use crate::clock::{MonotonicClock, before_deadline, later_by};
use crate::event::TransportEvent;
use crate::net::endpoint::{Location, NodeEndpoint};
use crate::net::relay_check::{RELAY_ANSWER_DEADLINE, RelayAnswer, RelayCheck};
use crate::net::way_to_relays::WebProxy;
use crate::stream_items::{Stream, StreamExt};

/// How long a host goes without its own relay before it says so.
const UNREACHED_BEFORE_TOLD: Duration = Duration::from_secs(30);

/// What answered at the host's own relay once the host had gone without it long enough to say so, none when nothing answered in time, in a mutex nobody locks, since the host's loop is shared between threads and a question under way may not be.
type AnswerOnceDue = Mutex<Pin<Box<dyn Future<Output = Option<RelayAnswer>> + Send>>>;

/// The question of what answers at the host's own relay, asked the way the host's endpoint goes there.
#[derive(Clone)]
struct Question {
    relay: RelayUrl,
    web_proxy: Option<WebProxy>,
    check_relay: RelayCheck,
    clock: MonotonicClock,
}

impl Question {
    /// What answers at the relay once the clock reads the wait past its reading now.
    fn answered_once_due(&self) -> AnswerOnceDue {
        let due = later_by(self.clock.now(), UNREACHED_BEFORE_TOLD);
        let question = self.clone();
        Mutex::new(Box::pin(async move {
            question.clock.reached(due).await;
            question.answered_in_time().await
        }))
    }

    /// What answers at the relay now, none when nothing does in the time a relay may take.
    async fn answered_in_time(self) -> Option<RelayAnswer> {
        let deadline = later_by(self.clock.now(), RELAY_ANSWER_DEADLINE);
        let answer = (self.check_relay)(self.relay, self.web_proxy.as_ref());
        before_deadline(&*self.clock, Some(deadline), answer).await
    }
}

/// Whether the host is connected to its own relay, and whether it has said that it is not.
enum Reach {
    Reached,
    Unreached(AnswerOnceDue),
    ToldUnreached,
}

impl Reach {
    /// What answered at the host's own relay once the host is due to say that it goes without it, never while it is not.
    async fn answer_once_due(&mut self) -> Option<RelayAnswer> {
        match self {
            Self::Unreached(answer) => answer.get_mut().await,
            Self::Reached | Self::ToldUnreached => std::future::pending().await,
        }
    }
}

/// The host's watch on its own relay.
pub(super) struct OwnRelay {
    question: Question,
    location: Location,
    statuses: Pin<Box<dyn Stream<Item = Vec<RelayStatus>> + Send + Sync>>,
    reach: Reach,
}

impl OwnRelay {
    /// Watches the relay, the only one the endpoint has, as one not reached from now on.
    pub(super) fn watched_through(
        endpoint: &NodeEndpoint,
        relay: RelayUrl,
        check_relay: RelayCheck,
        clock: MonotonicClock,
    ) -> Self {
        let question = Question {
            web_proxy: endpoint.web_proxy_to(&BTreeSet::from([relay.clone()])),
            relay,
            check_relay,
            clock,
        };
        Self {
            reach: Reach::Unreached(question.answered_once_due()),
            location: endpoint
                .held_connections()
                .locate(&TransportAddr::Relay(question.relay.clone())),
            question,
            statuses: Box::pin(endpoint.endpoint().home_relay_status().stream()),
        }
    }

    /// Waits until there is something to tell: that the host has gone without its own relay for too long, or that such a time has ended.
    pub(super) async fn next_told(&mut self) -> TransportEvent {
        loop {
            tokio::select! {
                biased;
                Some(statuses) = self.statuses.next() => {
                    if let Some(told) = self.take(statuses.iter().any(RelayStatus::is_connected)) {
                        return told;
                    }
                }
                answer = self.reach.answer_once_due() => {
                    self.reach = Reach::ToldUnreached;
                    return TransportEvent::OwnRelayUnreached {
                        relay: self.question.relay.clone(),
                        location: self.location,
                        answer,
                    };
                }
            }
        }
    }

    /// Takes whether the endpoint is connected to the relay, a loss beginning a wait of its own, and returns what this tells: the end of a time the host has told of.
    fn take(&mut self, connected: bool) -> Option<TransportEvent> {
        match (&self.reach, connected) {
            (Reach::ToldUnreached, true) => {
                self.reach = Reach::Reached;
                Some(TransportEvent::OwnRelayReached {
                    relay: self.question.relay.clone(),
                    location: self.location,
                })
            }
            (Reach::Reached | Reach::Unreached(_), true) => {
                self.reach = Reach::Reached;
                None
            }
            (Reach::Reached, false) => {
                self.reach = Reach::Unreached(self.question.answered_once_due());
                None
            }
            (Reach::Unreached(_) | Reach::ToldUnreached, false) => None,
        }
    }
}
