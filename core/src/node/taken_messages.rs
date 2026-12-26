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

#[cfg(test)]
mod tests {
    use iroh::SecretKey;

    use super::TakenMessages;
    use crate::crypto::KEY_LEN;
    use crate::wire::{MessageId, WirePublicKey};

    const SENDER_SEED: u8 = 11;
    const MESSAGE: MessageId = [0x5A; 16];
    const TAKEN_MS: u64 = 1_700_000_000_000;
    /// The 5 s of a dial and the 10 s of an acknowledgement (spec 3.14).
    const SPEC_UNDER_WAY_MS: u64 = 15_000;

    #[test]
    fn spec_3_10_a_message_is_known_as_taken_for_as_long_as_its_sender_may_send_it_and_no_longer() {
        let sender = WirePublicKey::from(SecretKey::from_bytes(&[SENDER_SEED; KEY_LEN]).public());
        let last_instant = TAKEN_MS + SPEC_UNDER_WAY_MS;

        let taken_first_again_at = [last_instant, last_instant + 1].map(|again_ms| {
            let taken = TakenMessages::default();
            assert!(taken.is_taken_first(sender, MESSAGE, TAKEN_MS));
            taken.is_taken_first(sender, MESSAGE, again_ms)
        });

        assert_eq!(taken_first_again_at, [false, true]);
    }
}
