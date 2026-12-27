//! Which messages a member took so lately that their senders may be sending them again, so that each is queued once.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use crate::net::direct::ClientTimeouts;
use crate::wire::{MessageId, WirePublicKey};

/// The longest a sender keeps a message under way: until it has a connection, then until the acknowledgement is due.
const UNDER_WAY_AT_MOST: Duration = ClientTimeouts::SPEC
    .connect
    .saturating_add(ClientTimeouts::SPEC.ack);

/// The messages taken from each sender for at least as long as they may be under way.
#[derive(Default)]
pub(super) struct TakenMessages(Mutex<Spans>);

/// The messages taken in the span that began last, which lasts as long as one may be under way, and those taken in the span before it.
#[derive(Default)]
struct Spans {
    began_ms: u64,
    current: BTreeSet<(WirePublicKey, MessageId)>,
    previous: BTreeSet<(WirePublicKey, MessageId)>,
}

impl TakenMessages {
    /// Records the sender's message and returns whether it was not already held, beginning a new span once the last one is over.
    pub(super) fn note_if_new(
        &self,
        sender: WirePublicKey,
        message: MessageId,
        now_ms: u64,
    ) -> bool {
        let mut spans = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if Duration::from_millis(now_ms.saturating_sub(spans.began_ms)) > UNDER_WAY_AT_MOST {
            spans.previous = std::mem::take(&mut spans.current);
            spans.began_ms = now_ms;
        }
        !spans.previous.contains(&(sender, message)) && spans.current.insert((sender, message))
    }
}
