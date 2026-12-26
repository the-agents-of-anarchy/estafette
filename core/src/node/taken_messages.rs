//! Which messages a member took so lately that their senders may be sending them again, so that each is queued once.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use crate::net::direct::ClientTimeouts;
use crate::wire::{MessageId, WirePublicKey};

/// The longest a sender keeps a message under way: until it has a connection, then until the acknowledgement is due.
const UNDER_WAY_AT_MOST: Duration = ClientTimeouts::SPEC
    .connect
    .saturating_add(ClientTimeouts::SPEC.ack);

/// The messages taken from each sender while they may be under way still, with when each was taken.
#[derive(Default)]
pub(super) struct TakenMessages(Mutex<BTreeMap<(WirePublicKey, MessageId), u64>>);

impl TakenMessages {
    /// Notes the sender's message as taken and tells whether it had not been, forgetting every message no longer under way.
    pub(super) fn is_taken_first(
        &self,
        sender: WirePublicKey,
        message: MessageId,
        now_ms: u64,
    ) -> bool {
        let mut taken = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        taken.retain(|_message, taken_ms| {
            Duration::from_millis(now_ms.saturating_sub(*taken_ms)) <= UNDER_WAY_AT_MOST
        });
        taken.insert((sender, message), now_ms).is_none()
    }
}
