use serde_json::Value;

use super::short_id::ShortId;
use super::{AreaEvent, CAUSE_FIELD, EventFields, HANDLE_FIELD, STATUS_FIELD, TO_FIELD};
use crate::handle::{AnnouncedHandle, LocalHandle};
use crate::peers::{ContactSucceeded, FailedContactKind, Status, TableCause, TableChange};
use crate::wire;

const REQUESTED_FIELD: &str = "requested";
const FROM_FIELD: &str = "from";
const DIRECT_ADDRESSES_FIELD: &str = "direct_addresses";
const RELAY_FIELD: &str = "relay";
const EXPIRY_CAUSE_WORD: &str = "expiry";

super::event_names! {
    /// The names of the peer table events.
    PeerTableEventName {
        EntryCreated => "peers.entry_created",
        EntryChanged => "peers.entry_changed",
        EntryRemoved => "peers.entry_removed",
        OwnHandleAssigned => "peers.own_handle_assigned",
        LookupReplaced => "peers.lookup_replaced",
    }
}

/// An entry of the table as the events file names it: its card's five-byte id and the handle this node names it by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedEntry {
    card: ShortId,
    handle: LocalHandle,
}

impl NamedEntry {
    /// The entry's fields in the events file: its peer and its handle.
    fn fields(&self) -> EventFields {
        vec![
            self.card.field(),
            (HANDLE_FIELD, Value::from(self.handle.as_str())),
        ]
    }
}

/// The word the events file gives a peer's status, which only a status can make.
pub struct StatusWord(&'static str);

impl StatusWord {
    /// The word of this status.
    const fn of(status: Status) -> Self {
        Self(status.wire_word())
    }
}

/// The word the events file gives a table cause, which only a cause can make.
pub struct CauseWord(&'static str);

impl CauseWord {
    /// The word of this cause.
    const fn of(cause: TableCause) -> Self {
        Self(cause_name(cause))
    }
}

/// What a node records of its peer table's entries, its own handle, and the lookup entries the table's effects replace.
pub enum PeerTableEvent {
    /// An entry was created under the handle assigned for the one its card requested.
    EntryCreated {
        entry: NamedEntry,
        requested: AnnouncedHandle,
        status: StatusWord,
        cause: CauseWord,
    },
    /// An entry's status moved.
    EntryChanged {
        entry: NamedEntry,
        from: StatusWord,
        to: StatusWord,
        cause: CauseWord,
    },
    /// An entry was removed once its time ran out.
    EntryRemoved {
        entry: NamedEntry,
        status: StatusWord,
    },
    /// This node's own handle was assigned for the one it requested.
    OwnHandleAssigned {
        requested: AnnouncedHandle,
        handle: LocalHandle,
    },
    /// A card's lookup entry was replaced and now holds this many direct addresses and a relay or none.
    LookupReplaced {
        card: ShortId,
        handle: Option<LocalHandle>,
        direct_addresses: usize,
        relay: bool,
    },
}

impl PeerTableEvent {
    /// The event of one change the table made.
    #[must_use]
    pub(crate) fn of_change(change: TableChange) -> Self {
        match change {
            TableChange::Created {
                card,
                requested,
                handle,
                status,
                cause,
            } => Self::EntryCreated {
                entry: named(&card, handle),
                requested,
                status: StatusWord::of(status),
                cause: CauseWord::of(cause),
            },
            TableChange::Moved {
                card,
                handle,
                from,
                to,
                cause,
            } => Self::EntryChanged {
                entry: named(&card, handle),
                from: StatusWord::of(from),
                to: StatusWord::of(to),
                cause: CauseWord::of(cause),
            },
            TableChange::Removed {
                card,
                handle,
                status,
            } => Self::EntryRemoved {
                entry: named(&card, handle),
                status: StatusWord::of(status),
            },
            TableChange::OwnHandleAssigned { requested, handle } => {
                Self::OwnHandleAssigned { requested, handle }
            }
        }
    }

    /// The event of a replaced lookup entry, naming the card, the handle the table holds for it, and what the entry now holds.
    #[must_use]
    pub fn lookup_replaced(
        card: &wire::WirePublicKey,
        handle: Option<LocalHandle>,
        direct_addresses: usize,
        relay: bool,
    ) -> Self {
        Self::LookupReplaced {
            card: ShortId::from(card),
            handle,
            direct_addresses,
            relay,
        }
    }
}

/// The entry of `card` named by `handle`.
fn named(card: &wire::WirePublicKey, handle: LocalHandle) -> NamedEntry {
    NamedEntry {
        card: ShortId::from(card),
        handle,
    }
}

/// The name the events file gives a cause.
const fn cause_name(cause: TableCause) -> &'static str {
    match cause {
        TableCause::Presence => "presence",
        TableCause::Departure => "departure",
        TableCause::Unreachable => "unreachable",
        TableCause::Introduce => "introduce",
        TableCause::IntroduceAck => "introduce_ack",
        TableCause::ContactFailed(FailedContactKind::Introduce) => "introduce_failed",
        TableCause::Message => "message",
        TableCause::File => "file",
        TableCause::ContactSucceeded(ContactSucceeded::Probe) => "probe_answered",
        TableCause::ContactFailed(FailedContactKind::Probe) => "probe_failed",
        TableCause::ContactSucceeded(ContactSucceeded::Send) => "send_acknowledged",
        TableCause::ContactFailed(FailedContactKind::Send) => "send_failed",
    }
}

impl AreaEvent for PeerTableEvent {
    type Name = PeerTableEventName;

    fn name(&self) -> PeerTableEventName {
        match self {
            Self::EntryCreated { .. } => PeerTableEventName::EntryCreated,
            Self::EntryChanged { .. } => PeerTableEventName::EntryChanged,
            Self::EntryRemoved { .. } => PeerTableEventName::EntryRemoved,
            Self::OwnHandleAssigned { .. } => PeerTableEventName::OwnHandleAssigned,
            Self::LookupReplaced { .. } => PeerTableEventName::LookupReplaced,
        }
    }

    fn run_record_line(&self) -> Option<String> {
        match self {
            Self::EntryCreated { .. }
            | Self::EntryChanged { .. }
            | Self::EntryRemoved { .. }
            | Self::OwnHandleAssigned { .. }
            | Self::LookupReplaced { .. } => None,
        }
    }

    fn fields(&self) -> EventFields {
        match self {
            Self::EntryCreated {
                entry,
                requested,
                status,
                cause,
            } => {
                let mut fields = entry.fields();
                fields.extend([
                    (REQUESTED_FIELD, Value::from(requested.as_str())),
                    (STATUS_FIELD, Value::from(status.0)),
                    (CAUSE_FIELD, Value::from(cause.0)),
                ]);
                fields
            }
            Self::EntryChanged {
                entry,
                from,
                to,
                cause,
            } => {
                let mut fields = entry.fields();
                fields.extend([
                    (FROM_FIELD, Value::from(from.0)),
                    (TO_FIELD, Value::from(to.0)),
                    (CAUSE_FIELD, Value::from(cause.0)),
                ]);
                fields
            }
            Self::EntryRemoved { entry, status } => {
                let mut fields = entry.fields();
                fields.extend([
                    (STATUS_FIELD, Value::from(status.0)),
                    (CAUSE_FIELD, Value::from(EXPIRY_CAUSE_WORD)),
                ]);
                fields
            }
            Self::OwnHandleAssigned { requested, handle } => vec![
                (REQUESTED_FIELD, Value::from(requested.as_str())),
                (HANDLE_FIELD, Value::from(handle.as_str())),
            ],
            Self::LookupReplaced {
                card,
                handle,
                direct_addresses,
                relay,
            } => {
                let mut fields = vec![card.field()];
                fields.extend(
                    handle
                        .as_ref()
                        .map(|handle| (HANDLE_FIELD, Value::from(handle.as_str()))),
                );
                fields.extend([
                    (DIRECT_ADDRESSES_FIELD, Value::from(*direct_addresses)),
                    (RELAY_FIELD, Value::from(*relay)),
                ]);
                fields
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, EventName, write_run_record};

    const UNREACHABLE: Status = Status::Unreachable { since_ms: 0 };
    const PEER_ID: wire::WirePublicKey = wire::WirePublicKey::from_bytes([
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab,
        0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab,
        0xab, 0xab,
    ]);
    const PEER_ID_TEXT: &str = "0123456789";
    const HANDLE: &str = "bob";
    const HANDLE_ASSIGNED_AFTER_A_CLASH: &str = "bob-2";

    #[test]
    fn observability_decision_6_a_peer_is_written_as_the_lowercase_hexadecimal_of_its_five_byte_id()
    {
        assert_eq!(ShortId::from(&PEER_ID).text(), PEER_ID_TEXT);
    }

    #[test]
    fn observability_decision_3_the_peer_table_events_add_no_line_to_standard_error() {
        let handle: LocalHandle = HANDLE.parse().unwrap();
        let requested: AnnouncedHandle = HANDLE.parse().unwrap();
        let events: [Event; 5] = [
            PeerTableEvent::of_change(TableChange::Created {
                card: PEER_ID,
                requested: requested.clone(),
                handle: handle.clone(),
                status: Status::Online,
                cause: TableCause::Presence,
            })
            .into(),
            PeerTableEvent::of_change(TableChange::Moved {
                card: PEER_ID,
                handle: handle.clone(),
                from: Status::Online,
                to: UNREACHABLE,
                cause: TableCause::ContactFailed(FailedContactKind::Send),
            })
            .into(),
            PeerTableEvent::of_change(TableChange::Removed {
                card: PEER_ID,
                handle: handle.clone(),
                status: UNREACHABLE,
            })
            .into(),
            PeerTableEvent::of_change(TableChange::OwnHandleAssigned {
                requested,
                handle: handle.clone(),
            })
            .into(),
            PeerTableEvent::lookup_replaced(&PEER_ID, Some(handle), 0, true).into(),
        ];

        for event in events {
            let mut standard_error = Vec::new();
            write_run_record(&mut standard_error, &event).unwrap();
            assert_eq!(
                String::from_utf8(standard_error).unwrap(),
                "",
                "{}",
                event.name()
            );
        }
    }

    const OBSERVABILITY_DECISION_9_CAUSE_WORDS: [(TableCause, &str); 12] = [
        (TableCause::Presence, "presence"),
        (TableCause::Departure, "departure"),
        (TableCause::Unreachable, "unreachable"),
        (TableCause::Introduce, "introduce"),
        (TableCause::IntroduceAck, "introduce_ack"),
        (
            TableCause::ContactFailed(FailedContactKind::Introduce),
            "introduce_failed",
        ),
        (TableCause::Message, "message"),
        (TableCause::File, "file"),
        (
            TableCause::ContactSucceeded(ContactSucceeded::Probe),
            "probe_answered",
        ),
        (
            TableCause::ContactFailed(FailedContactKind::Probe),
            "probe_failed",
        ),
        (
            TableCause::ContactSucceeded(ContactSucceeded::Send),
            "send_acknowledged",
        ),
        (
            TableCause::ContactFailed(FailedContactKind::Send),
            "send_failed",
        ),
    ];
    const OBSERVABILITY_DECISION_9_REMOVAL_CAUSE_WORD: &str = "expiry";

    #[test]
    fn observability_decision_9_a_changed_entry_writes_the_word_of_its_own_cause_and_of_no_other() {
        let handle: LocalHandle = HANDLE.parse().unwrap();
        for (cause, word) in OBSERVABILITY_DECISION_9_CAUSE_WORDS {
            let event: Event = PeerTableEvent::of_change(TableChange::Moved {
                card: PEER_ID,
                handle: handle.clone(),
                from: Status::Online,
                to: UNREACHABLE,
                cause,
            })
            .into();

            assert_eq!(
                event.fields().last(),
                Some(&(CAUSE_FIELD, Value::from(word))),
                "{cause:?}"
            );
        }
        let removed: Event = PeerTableEvent::of_change(TableChange::Removed {
            card: PEER_ID,
            handle,
            status: Status::Gone { since_ms: 0 },
        })
        .into();
        assert_eq!(
            removed.fields().last(),
            Some(&(
                CAUSE_FIELD,
                Value::from(OBSERVABILITY_DECISION_9_REMOVAL_CAUSE_WORD)
            ))
        );
        let mut words: Vec<&str> = OBSERVABILITY_DECISION_9_CAUSE_WORDS
            .map(|(_cause, word)| word)
            .into_iter()
            .chain([OBSERVABILITY_DECISION_9_REMOVAL_CAUSE_WORD])
            .collect();
        words.sort_unstable();
        assert!(
            words.windows(2).all(|pair| pair.first() != pair.last()),
            "{words:?}"
        );
    }

    #[test]
    fn observability_decision_9_a_changed_entry_writes_its_peer_handle_from_to_and_cause_in_that_order()
     {
        let event: Event = PeerTableEvent::of_change(TableChange::Moved {
            card: PEER_ID,
            handle: HANDLE.parse().unwrap(),
            from: UNREACHABLE,
            to: Status::Online,
            cause: TableCause::Presence,
        })
        .into();

        assert_eq!(event.name(), PeerTableEventName::EntryChanged.as_str());
        assert_eq!(
            event.fields(),
            vec![
                ShortId::from(&PEER_ID).field(),
                (HANDLE_FIELD, Value::from(HANDLE)),
                (FROM_FIELD, Value::from(UNREACHABLE.wire_word())),
                (TO_FIELD, Value::from(Status::Online.wire_word())),
                (CAUSE_FIELD, Value::from(cause_name(TableCause::Presence))),
            ]
        );
    }

    #[test]
    fn observability_decision_9_a_created_entry_writes_its_peer_handle_requested_status_and_cause_in_that_order()
     {
        let event: Event = PeerTableEvent::of_change(TableChange::Created {
            card: PEER_ID,
            requested: HANDLE.parse().unwrap(),
            handle: HANDLE_ASSIGNED_AFTER_A_CLASH.parse().unwrap(),
            status: Status::Gone { since_ms: 0 },
            cause: TableCause::Message,
        })
        .into();

        assert_eq!(event.name(), PeerTableEventName::EntryCreated.as_str());
        assert_eq!(
            event.fields(),
            vec![
                ShortId::from(&PEER_ID).field(),
                (HANDLE_FIELD, Value::from(HANDLE_ASSIGNED_AFTER_A_CLASH)),
                (REQUESTED_FIELD, Value::from(HANDLE)),
                (
                    STATUS_FIELD,
                    Value::from(Status::Gone { since_ms: 0 }.wire_word())
                ),
                (CAUSE_FIELD, Value::from(cause_name(TableCause::Message))),
            ]
        );
    }
}
