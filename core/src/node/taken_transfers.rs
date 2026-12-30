//! Which messages and files a member took so lately that their senders may be sending them again, so that each is taken once.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::OnceCell;

use crate::net::direct::{AckRefusal, ClientTimeouts};
use crate::wire::{MessageId, WirePublicKey};

/// The longest a sender keeps a transfer under way: until it has a connection, then until the acknowledgement is due.
const UNDER_WAY_AT_MOST: Duration = ClientTimeouts::SPEC
    .connect
    .saturating_add(ClientTimeouts::SPEC.ack);

/// How the taking of one transfer ended, not told until it has, which every arrival of that transfer shares.
pub(super) type Taking = Arc<OnceCell<Result<(), AckRefusal>>>;

/// The transfers that arrived from each sender for at least as long as they may be under way.
#[derive(Default)]
pub(super) struct TakenTransfers(Mutex<Spans>);

/// The transfers that arrived in the span that began last, which lasts as long as one may be under way, and those of the span before it.
#[derive(Default)]
struct Spans {
    began_ms: u64,
    current: BTreeMap<(WirePublicKey, MessageId), Taking>,
    previous: BTreeMap<(WirePublicKey, MessageId), Taking>,
}

impl Spans {
    /// The taking of the transfer that began at an earlier arrival, none where there was none.
    fn begun(&self, transfer: &(WirePublicKey, MessageId)) -> Option<&Taking> {
        self.previous
            .get(transfer)
            .or_else(|| self.current.get(transfer))
    }

    /// The taking of the transfer, which begins with its first arrival, in a new span once the last one is over.
    fn taking_of(&mut self, transfer: (WirePublicKey, MessageId), now_ms: u64) -> Taking {
        if Duration::from_millis(now_ms.saturating_sub(self.began_ms)) > UNDER_WAY_AT_MOST {
            self.previous = std::mem::take(&mut self.current);
            self.began_ms = now_ms;
        }
        match self.begun(&transfer) {
            Some(begun) => Arc::clone(begun),
            None => Arc::clone(self.current.entry(transfer).or_default()),
        }
    }
}

impl TakenTransfers {
    /// The taking of the sender's transfer, the one of its first arrival where that is still held.
    pub(super) fn taking_of(
        &self,
        sender: WirePublicKey,
        transfer: MessageId,
        now_ms: u64,
    ) -> Taking {
        self.spans().taking_of((sender, transfer), now_ms)
    }

    /// Whether the sender's transfer has arrived before.
    pub(super) fn has(&self, sender: WirePublicKey, transfer: MessageId) -> bool {
        self.spans().begun(&(sender, transfer)).is_some()
    }

    /// The spans, locked for one operation in memory.
    fn spans(&self) -> MutexGuard<'_, Spans> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use iroh::SecretKey;

    use super::*;

    /// The longest a sender keeps a transfer under way: the 5 s of a dial and the 10 s of an acknowledgement (spec 3.14).
    const SPEC_UNDER_WAY_MS: u64 = 15_000;
    /// The first arrival, long after a member's spans began at no time.
    const FIRST_ARRIVAL_MS: u64 = 1_700_000_000_000;

    #[test]
    fn a_file_goes_to_a_member_point_9_a_span_of_transfers_ends_a_millisecond_after_a_sender_may_send_its_first_again()
     {
        let taken = TakenTransfers::default();
        let sender = WirePublicKey::from(SecretKey::from_bytes(&[1; 32]).public());
        let arrives = |transfer: u8, after_ms: u64| {
            drop(taken.taking_of(sender, [transfer; 16], FIRST_ARRIVAL_MS + after_ms));
        };

        arrives(1, 0);
        arrives(2, SPEC_UNDER_WAY_MS);
        arrives(3, 2 * SPEC_UNDER_WAY_MS);
        let held_in_the_span_before = taken.has(sender, [1; 16]);
        arrives(4, 3 * SPEC_UNDER_WAY_MS + 1);

        assert!(
            held_in_the_span_before,
            "the first span ended at its last millisecond"
        );
        assert!(
            !taken.has(sender, [1; 16]),
            "the second span outlasted its last millisecond"
        );
    }
}
