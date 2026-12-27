//! When a session leaves the network to another one that holds its key.

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use crate::card::tests::SPEC_PUBLIC_CAP_BYTES;
    use crate::node::presence::tests::{
        FIRST_HANDLE, FIRST_PUBLIC, FIRST_SEED, FROZEN_CLOCK_MS, MemberPlan, PAYLOAD_WAIT, Scratch,
        Witness, client_asking_for_every_frame, presence_from, settable_clock, start_witnessed,
    };
    use crate::test_waits::OrFailTheTest;
    use crate::wire::{Payload, Presence};

    const HOUR_MS: u64 = 3_600_000;

    /// The next Presence of the seed's card on the witness's topic.
    async fn next_presence_of(witness: &mut Witness, seed: u8, within: Duration) -> Presence {
        match witness
            .payload_where(within, presence_from(seed))
            .await
            .or_fail_the_test()
        {
            Payload::Presence(presence) => presence,
            other => panic!("the pick took {other:?} for a Presence"),
        }
    }

    /// The public facts as text.
    fn public_text(presence: &Presence) -> &str {
        std::str::from_utf8(&presence.public).unwrap()
    }

    #[tokio::test]
    async fn doubled_key_decision_8_each_presence_carries_the_time_of_the_join_beside_what_the_card_says()
     {
        let scratch = Scratch::new("joined").await;
        let (clock, reading) = settable_clock(FROZEN_CLOCK_MS);
        let (member, mut witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_clock(clock),
            None,
        )
        .await;
        let first = next_presence_of(&mut witness, FIRST_SEED, PAYLOAD_WAIT).await;

        reading.store(FROZEN_CLOCK_MS + HOUR_MS, Ordering::SeqCst);
        let _client = client_asking_for_every_frame(&member.inbox_path).await;
        let an_hour_later = next_presence_of(&mut witness, FIRST_SEED, PAYLOAD_WAIT).await;

        let expected = format!(r#"{{"joined":{FROZEN_CLOCK_MS},"role":"first"}}"#);
        assert_eq!(public_text(&first), expected);
        assert_eq!(an_hour_later.seq, FROZEN_CLOCK_MS + HOUR_MS);
        assert_eq!(public_text(&an_hour_later), expected);
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_8_a_member_whose_card_fills_the_public_facts_goes_on_without_the_time_of_its_join()
     {
        let scratch = Scratch::new("joined-full").await;
        let filler = "x".repeat(SPEC_PUBLIC_CAP_BYTES - br#"{"description":""}"#.len());
        let full: &'static str = format!(r#"{{"description":"{filler}"}}"#).leak();

        let (_member, mut witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, full.as_bytes()),
            None,
        )
        .await;
        let announced = next_presence_of(&mut witness, FIRST_SEED, PAYLOAD_WAIT).await;

        assert_eq!(public_text(&announced), full);
        drop(scratch);
    }
}
