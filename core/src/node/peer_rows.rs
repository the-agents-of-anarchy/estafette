//! The peer table changes under one lock, each change recorded once the lock is released, an admission is recorded from the locked table that made it, and a taken Presence closes the held connections of its card after the lock is released.

use std::sync::{Mutex, MutexGuard, PoisonError};
#[cfg(test)]
use std::time::Duration;

use iroh::EndpointId;

use super::direct_requests::DirectAnswer;
#[cfg(test)]
use super::direct_requests::{DirectContact, DirectExchange, DirectOutcome};
use super::payload_records::admission_record;
#[cfg(test)]
use crate::event::ShortId;
use crate::event::{PeerTableEvent, RunRecord};
#[cfg(test)]
use crate::net::direct::ClientTimeouts;
use crate::net::direct::HeldConnections;
use crate::payload::{DescribedPayload, PayloadDropRule};
use crate::peers::{
    ContactSucceeded, Effect, FailedContactKind, Operated, PeerTable, SeqHeld, TableChange,
};
#[cfg(test)]
use crate::test_waits::found_within;
use crate::wire::{self, Departure, Presence, Unreachable};

/// The peer table of a node of any kind and the register of every connection its endpoint holds, changed together by the rows of spec 3.8 every such node applies, recording what each row decided.
pub struct PeerRows {
    table: Mutex<PeerTable>,
    held_connections: HeldConnections,
    report: RunRecord,
    #[cfg(test)]
    direct_exchanges: Mutex<Vec<DirectExchange>>,
}

/// A received payload the peer table admits by the operation of its own kind.
trait AdmittedByTheTable: DescribedPayload {
    /// What the table gives when it takes the payload.
    type Taken;

    /// Admits this payload to `table` at `now_ms`, or names the rule that drops it.
    fn admit_to(
        &self,
        table: &mut PeerTable,
        now_ms: u64,
    ) -> Operated<Result<Self::Taken, PayloadDropRule>>;
}

impl AdmittedByTheTable for Presence {
    type Taken = Vec<Effect>;

    fn admit_to(
        &self,
        table: &mut PeerTable,
        now_ms: u64,
    ) -> Operated<Result<Vec<Effect>, PayloadDropRule>> {
        table.admit_presence(self, now_ms)
    }
}

impl AdmittedByTheTable for Departure {
    type Taken = Vec<Effect>;

    fn admit_to(
        &self,
        table: &mut PeerTable,
        now_ms: u64,
    ) -> Operated<Result<Vec<Effect>, PayloadDropRule>> {
        table.admit_departure(self, now_ms)
    }
}

impl AdmittedByTheTable for Unreachable {
    type Taken = ();

    fn admit_to(
        &self,
        table: &mut PeerTable,
        now_ms: u64,
    ) -> Operated<Result<(), PayloadDropRule>> {
        table.admit_unreachable(self, now_ms)
    }
}

impl PeerRows {
    /// An empty table for the node of `own_card`, closing connections through the register of the endpoint it runs on and recording each row's decision to `report`.
    pub(crate) fn new(
        own_card: wire::WirePublicKey,
        held_connections: HeldConnections,
        report: RunRecord,
    ) -> Self {
        Self {
            table: Mutex::new(PeerTable::new(own_card)),
            held_connections,
            report,
            #[cfg(test)]
            direct_exchanges: Mutex::new(Vec::new()),
        }
    }

    /// Notes the direct requests made and the answers applied, after every earlier one.
    #[cfg(test)]
    pub(crate) fn note_direct_exchanges(
        &self,
        exchanges: impl IntoIterator<Item = DirectExchange>,
    ) {
        self.direct_exchanges
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(exchanges);
    }

    /// The peer table, locked for one operation.
    fn table(&self) -> MutexGuard<'_, PeerTable> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs one query on the locked table, returning what it gave once the lock is released.
    pub(crate) fn read<Given>(&self, query: impl FnOnce(&PeerTable) -> Given) -> Given {
        query(&self.table())
    }

    /// The highest seq the table holds for the card.
    pub(crate) fn seq_held(&self, card: wire::WirePublicKey, now_ms: u64) -> SeqHeld {
        self.table().seq_held(card, now_ms)
    }

    /// Runs one operation on the locked table, returning what it gave once the lock is released.
    fn operate_on_locked_table<Given>(
        &self,
        operation: impl FnOnce(&mut PeerTable) -> Given,
    ) -> Given {
        operation(&mut self.table())
    }

    /// Records each change of the table.
    fn record_changes(&self, changes: Vec<TableChange>) {
        for change in changes {
            (self.report)(PeerTableEvent::of_change(change).into());
        }
    }

    /// Runs one operation on the locked table, records each change it made, and returns what it gave.
    pub(crate) fn change<Given>(
        &self,
        operation: impl FnOnce(&mut PeerTable) -> Operated<Given>,
    ) -> Given {
        let operated = self.operate_on_locked_table(operation);
        self.record_changes(operated.changes);
        operated.value
    }

    /// Runs the admission of a received payload on the locked table, records whether it was taken under its signer's handle, then each change it made, and returns what it gave.
    fn admit<Received: AdmittedByTheTable>(
        &self,
        payload: &Received,
        now_ms: u64,
    ) -> Result<Received::Taken, PayloadDropRule> {
        let (
            Operated {
                value: admitted,
                changes,
            },
            record,
        ) = self.operate_on_locked_table(|table| {
            let admitted = payload.admit_to(table, now_ms);
            let facts = payload.facts();
            let signer_handle = table.handle_of(facts.signer, now_ms);
            let record =
                admission_record(facts, signer_handle, admitted.value.as_ref().err().copied());
            (admitted, record)
        });
        (self.report)(record);
        self.record_changes(changes);
        admitted
    }

    /// Applies a Presence to the table, recording whether it was taken, and when it is taken closes every connection to or from its card, of any protocol, whose process no longer runs, and every other while iroh stays on that process's path (spec 3.8, address lookup).
    pub(crate) fn take_presence(&self, presence: &Presence, now_ms: u64) -> Vec<Effect> {
        let admitted = self.admit(presence, now_ms);
        let Ok(effects) = admitted else {
            return Vec::new();
        };
        if effects.contains(&Effect::DropHeldConnection(presence.card)) {
            self.held_connections.close_silent_of(presence.card);
        }
        effects
    }

    /// Applies a Departure to the table, returning the drop of the held connection it calls for once it is taken (spec 3.8).
    #[must_use]
    pub(crate) fn take_departure(&self, departure: &Departure, now_ms: u64) -> Vec<Effect> {
        self.admit(departure, now_ms).unwrap_or_default()
    }

    /// Applies an Unreachable report about another card to the table, recording whether it was taken (spec 3.8).
    pub(crate) fn take_unreachable(&self, report: &Unreachable, now_ms: u64) {
        let _admission = self.admit(report, now_ms);
    }

    /// Applies a gossip report of a new neighbor, returning the Introduce it calls for (spec 3.8).
    #[must_use]
    pub(crate) fn take_neighbor_up(&self, node: EndpointId, now_ms: u64) -> Vec<Effect> {
        self.table()
            .neighbor_up(wire::WirePublicKey::from(node), now_ms)
    }

    /// Applies a gossip report of a lost neighbor, returning the Probe it calls for (spec 3.8).
    #[must_use]
    pub(crate) fn take_neighbor_down(&self, node: EndpointId, now_ms: u64) -> Vec<Effect> {
        self.change(|table| table.neighbor_down(wire::WirePublicKey::from(node), now_ms))
    }

    /// Whether the answer to a direct request this node sent calls for asking every member to announce itself, since a card that stands departed gave it.
    pub(crate) fn take_presence_ask(&self, answer: &DirectAnswer, now_ms: u64) -> bool {
        match answer {
            DirectAnswer::Introduce {
                card,
                answer: Ok(ack),
                ..
            } => self.operate_on_locked_table(|table| table.take_presence_ask(*card, ack, now_ms)),
            DirectAnswer::Introduce { answer: Err(_), .. } | DirectAnswer::Probe { .. } => false,
        }
    }

    /// Applies the answer to a direct request this node sent: an `IntroduceAck` as an introduction that spares the connection it came on, a failure as a failed contact, an acknowledged Probe as a contact that succeeded (spec 3.8).
    pub(crate) fn take_direct_answer(&self, answer: DirectAnswer, now_ms: u64) -> Vec<Effect> {
        match answer {
            DirectAnswer::Introduce {
                card,
                seq_held_at_send,
                answer: Ok(ack),
            } => {
                sparing_the_answering_connection(self.change(|table| {
                    table.receive_introduce_ack(card, &ack, seq_held_at_send, now_ms)
                }))
            }
            DirectAnswer::Introduce {
                card,
                answer: Err(_),
                ..
            } => self.change(|table| {
                table.direct_contact_failed(card, now_ms, FailedContactKind::Introduce)
            }),
            DirectAnswer::Probe {
                card,
                answer: Err(_),
            } => self.change(|table| {
                table.direct_contact_failed(card, now_ms, FailedContactKind::Probe)
            }),
            DirectAnswer::Probe {
                card,
                answer: Ok(()),
            } => {
                self.change(|table| {
                    table.direct_contact_succeeded(card, now_ms, ContactSucceeded::Probe)
                });
                Vec::new()
            }
        }
    }
}

/// The longest a direct request waits for its answer: a connection, then the acknowledgement.
#[cfg(test)]
pub(super) const ANY_DIRECT_ANSWER_WITHIN: Duration = ClientTimeouts::SPEC
    .connect
    .saturating_add(ClientTimeouts::SPEC.ack);
/// The longest the requests to one card take to settle: one answered, then one its answer called for, no shorter than the two ten-second event waits the settle replaced.
#[cfg(test)]
const DIRECT_ANSWERS_SETTLED_WITHIN: Duration =
    ANY_DIRECT_ANSWER_WITHIN.saturating_add(ANY_DIRECT_ANSWER_WITHIN);

#[cfg(test)]
impl PeerRows {
    /// How many requests of the kind the node made to the card, and the outcome of each answer to them it applied, in order.
    pub(crate) fn exchanges_with(
        &self,
        card: wire::WirePublicKey,
        kind: DirectContact,
    ) -> (usize, Vec<DirectOutcome>) {
        let exchanges = self
            .direct_exchanges
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let made = exchanges
            .iter()
            .filter(|exchange| match **exchange {
                DirectExchange::Made {
                    card: to,
                    kind: made_kind,
                } => to == card && made_kind == kind,
                DirectExchange::Answered { .. } => false,
            })
            .count();
        let answered = exchanges
            .iter()
            .filter_map(|exchange| match *exchange {
                DirectExchange::Answered {
                    card: from,
                    kind: answered_kind,
                    outcome,
                } if from == card && answered_kind == kind => Some(outcome),
                DirectExchange::Made { .. } | DirectExchange::Answered { .. } => None,
            })
            .collect();
        (made, answered)
    }

    /// How many answers to its requests of the kind to the card the node has applied, read once none of those requests awaits its answer, failing when one still does after the longest those requests take to settle.
    pub(crate) async fn settled_direct_answers(
        &self,
        card: wire::WirePublicKey,
        kind: DirectContact,
    ) -> usize {
        let awaited = format!(
            "{kind:?} to the card {} answered",
            ShortId::from(&card).text()
        );
        found_within(DIRECT_ANSWERS_SETTLED_WITHIN, &awaited, async || {
            let (made, answered) = self.exchanges_with(card, kind);
            (answered.len() == made).then_some(made)
        })
        .await
        .unwrap_or_else(|missed| {
            panic!(
                "{missed}; made and answered: {:?}",
                self.exchanges_with(card, kind)
            )
        })
    }
}

/// The effects of an `IntroduceAck` less the drop of the held connection, since the ack came on that connection (spec 3.8).
fn sparing_the_answering_connection(effects: Vec<Effect>) -> Vec<Effect> {
    effects
        .into_iter()
        .filter(|effect| !matches!(effect, Effect::DropHeldConnection(_)))
        .collect()
}
