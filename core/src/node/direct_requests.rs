//! No dial holds the loop: direct requests run in one task in their order, a stopping node sends no Introduce or Probe, and each answer goes back through the requester; under test the file also names the exchanges a test of the node reads.

use std::sync::Arc;

use super::addresses::endpoint_id;
use crate::event::{DirectEvent, Event};
use crate::net::direct::{DirectClient, DirectError};
use crate::net::endpoint::DialPauses;
use crate::peers::WordsTaken;
use crate::wire::{self, Introduce, IntroduceAck, Nonce};

/// A direct request the loop queued, which a stopping node skips before sending it, or the answer to one that it applied, as a test of the node reads them.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectExchange {
    Made {
        card: wire::WirePublicKey,
        kind: DirectContact,
    },
    Answered {
        card: wire::WirePublicKey,
        kind: DirectContact,
        outcome: DirectOutcome,
    },
}

/// The kind of a direct request the presence loop makes: an Introduce or a Probe, never a Message.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectContact {
    Introduce,
    Probe,
}

/// Whether a direct request was acknowledged or failed.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectOutcome {
    Acknowledged,
    Failed,
}

#[cfg(test)]
impl DirectOutcome {
    /// Acknowledged for an answer that holds a valid acknowledgement, failed otherwise.
    fn of<Acknowledgement>(answer: &Result<Acknowledgement, DirectError>) -> Self {
        match answer {
            Ok(_acknowledgement) => Self::Acknowledged,
            Err(_failure) => Self::Failed,
        }
    }
}

/// A direct request a loop hands to a task, so no dial holds the loop.
pub enum DirectRequest {
    DropHeldConnection(wire::WirePublicKey),
    SendIntroduce(wire::WirePublicKey),
    SendProbe(wire::WirePublicKey, Nonce),
}

#[cfg(test)]
impl DirectRequest {
    /// The request made as a test reads it, or none for a request that sends nothing.
    pub(crate) fn made(&self) -> Option<DirectExchange> {
        match self {
            Self::DropHeldConnection(_) => None,
            Self::SendIntroduce(card) => Some(DirectExchange::Made {
                card: *card,
                kind: DirectContact::Introduce,
            }),
            Self::SendProbe(card, _nonce) => Some(DirectExchange::Made {
                card: *card,
                kind: DirectContact::Probe,
            }),
        }
    }
}

/// The answer to a direct request a node sent, for the loop that sent it to apply; each holds how many words of its cards the node had taken at the send of its request, and that of an Introduce what it told of this node, none where it never left.
pub enum DirectAnswer {
    Introduce {
        card: wire::WirePublicKey,
        words_taken_at_send: WordsTaken,
        told: Option<Box<Introduce>>,
        answer: Result<IntroduceAck, DirectError>,
    },
    Probe {
        card: wire::WirePublicKey,
        words_taken_at_send: WordsTaken,
        answer: Result<(), DirectError>,
    },
}

impl DirectAnswer {
    /// The answer to a request as a test reads it once applied: the card, the kind of request and whether it was acknowledged.
    #[cfg(test)]
    pub(crate) fn answered(&self) -> DirectExchange {
        match self {
            Self::Introduce { card, answer, .. } => DirectExchange::Answered {
                card: *card,
                kind: DirectContact::Introduce,
                outcome: DirectOutcome::of(answer),
            },
            Self::Probe { card, answer, .. } => DirectExchange::Answered {
                card: *card,
                kind: DirectContact::Probe,
                outcome: DirectOutcome::of(answer),
            },
        }
    }

    /// The card the request was asked of.
    pub(super) const fn card(&self) -> &wire::WirePublicKey {
        let (Self::Introduce { card, .. } | Self::Probe { card, .. }) = self;
        card
    }

    /// Why the request got no valid acknowledgement, none when it got one.
    pub(super) fn failure(&self) -> Option<&DirectError> {
        match self {
            Self::Introduce { answer, .. } => answer.as_ref().err(),
            Self::Probe { answer, .. } => answer.as_ref().err(),
        }
    }

    /// The event of a request that got no valid acknowledgement, naming the node it went to and why.
    pub(super) fn failure_record(&self) -> Option<Event> {
        let reason = self.failure()?.clone();
        endpoint_id(self.card()).map(|peer| DirectEvent::ContactFailed { peer, reason }.into())
    }
}

/// What sending direct requests needs from a node of any kind: whether it is stopping, its introduction, and where each answer goes.
pub trait DirectRequester: Send + Sync + 'static {
    /// Whether this node is stopping, so it sends no Introduce or Probe.
    fn is_stopping(&self) -> bool;

    /// The introduction this node sends, and answers an Introduce with.
    fn introduction(&self) -> Introduce;

    /// How many words of its cards this node has taken, which tells whether one of a card was taken while a request to it awaited its answer.
    fn words_taken(&self) -> WordsTaken;

    /// Whether this node holds the word of a later session of the card beside an earlier one it met, which may be leaving and refuse what is asked of the card.
    fn holds_a_later_session(&self, card: wire::WirePublicKey) -> bool;

    /// Hands the answer of a direct request this node sent to the loop that applies it.
    fn hand_answer(&self, answer: DirectAnswer);
}

/// Sends the direct requests in one task in their order, unless there are none, so no dial holds the loop.
pub fn send_in_background<R: DirectRequester>(
    requester: R,
    client: &Arc<DirectClient>,
    requests: Vec<DirectRequest>,
) {
    if !requests.is_empty() {
        tokio::spawn(run_requests(requester, Arc::clone(client), requests));
    }
}

/// Runs the requests in their order, handing each answer back to the loop, and sends no Introduce or Probe once the node is stopping.
async fn run_requests<R: DirectRequester>(
    requester: R,
    client: Arc<DirectClient>,
    requests: Vec<DirectRequest>,
) {
    for request in requests {
        match request {
            DirectRequest::DropHeldConnection(card) => {
                if let Some(id) = endpoint_id(&card) {
                    client.drop_connection_held_or_dialed(id).await;
                }
            }
            DirectRequest::SendIntroduce(_) | DirectRequest::SendProbe(..)
                if requester.is_stopping() => {}
            DirectRequest::SendIntroduce(card) => {
                if let Some(answer) =
                    answer_that_tells_of(card, &client, || introduced(&requester, &client, card))
                        .await
                {
                    requester.hand_answer(answer);
                }
            }
            DirectRequest::SendProbe(card, nonce) => {
                if let Some(answer) =
                    answer_that_tells_of(card, &client, || probed(&requester, &client, card, nonce))
                        .await
                {
                    requester.hand_answer(answer);
                }
            }
        }
    }
}

/// What the request asked of the card's session ends with, asked again after a growing pause as long as its failure tells of a rebind and not of that session, none once the client winds down before such an answer.
async fn answer_that_tells_of<Asked: Future<Output = DirectAnswer>>(
    card: wire::WirePublicKey,
    client: &DirectClient,
    ask: impl Fn() -> Asked,
) -> Option<DirectAnswer> {
    let mut pauses = DialPauses::default();
    while let Some(endpoint) = client.watched_endpoint_once_bound().await {
        let answer = ask().await;
        if answer.failure().is_none() || client.tells_of(card, &endpoint) {
            return Some(answer);
        }
        client.paused_for(pauses.next()).await;
    }
    None
}

/// What the requester's Introduce to the card ends with.
async fn introduced(
    requester: &impl DirectRequester,
    client: &DirectClient,
    card: wire::WirePublicKey,
) -> DirectAnswer {
    let words_taken_at_send = requester.words_taken();
    let mut told = None;
    let answer = match endpoint_id(&card) {
        Some(id) => {
            client
                .introduce_once_connected(
                    id,
                    || requester.holds_a_later_session(card),
                    || {
                        told.insert(Box::new(requester.introduction()))
                            .as_ref()
                            .clone()
                    },
                )
                .await
        }
        None => Err(DirectError::Unreachable),
    };
    DirectAnswer::Introduce {
        card,
        words_taken_at_send,
        told,
        answer,
    }
}

/// What a Probe of the card with the nonce ends with.
async fn probed(
    requester: &impl DirectRequester,
    client: &DirectClient,
    card: wire::WirePublicKey,
    nonce: Nonce,
) -> DirectAnswer {
    let words_taken_at_send = requester.words_taken();
    let answer = match endpoint_id(&card) {
        Some(id) => client
            .probe_past_a_leaving_session(id, nonce, || requester.holds_a_later_session(card))
            .await
            .map(|_acknowledged| ()),
        None => Err(DirectError::Unreachable),
    };
    DirectAnswer::Probe {
        card,
        words_taken_at_send,
        answer,
    }
}
