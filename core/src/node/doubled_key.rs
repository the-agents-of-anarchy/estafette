//! When a session leaves the network to another one that holds its key: the later joined of the two stays, and the earlier one goes once it has heard the later one for longer than the last word of a dead session is on its way.

use std::collections::VecDeque;
use std::time::Duration;

use tokio::time::Instant;

use crate::clock::later_by;
use crate::payload::{DescribedPayload, OpenedPayload, PayloadFacts, ToldPublicFacts};
use crate::wire::{Addr, Introduce, Presence, WirePublicKey};

/// How long after the first word of another session a further one shows that it lives, since the last word of a dead one is on its way for moments.
const FURTHER_WORD_SHOWS_LIFE_AFTER: Duration = Duration::from_millis(2000);
/// How long after the first word of another session its further ones count with it, so that the last words of two sessions that died apart never add up to one that lives.
const WORDS_COUNT_TOGETHER_FOR: Duration = Duration::from_secs(10);
/// How long a payload is known again, no shorter than others take it for a word of now.
const PAYLOAD_KNOWN_AGAIN_FOR: Duration = Duration::from_secs(300);

/// What two sessions of one key are told apart by, the greater of which stays: when each joined, as it tells the others, and where it is reached.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Standing {
    joined_ms: Option<u64>,
    address: Addr,
}

impl Standing {
    /// The standing the public facts and the address give.
    fn told_by(public: &[u8], address: &Addr) -> Self {
        Self {
            joined_ms: ToldPublicFacts::of(public).joined_ms,
            address: address.clone(),
        }
    }
}

/// What a Presence of another session of the key makes of it beside this one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Told {
    GivesWayToThisOne,
    Successor { joined_ms: u64 },
}

/// What this session has heard of others that hold its key: no word, one that gives way to it, or words that may come of a successor, since the first of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OtherSessions {
    Unheard,
    GivingWay,
    Suspected {
        since: Instant,
        last_presence: Option<Told>,
        has_asked: bool,
    },
}

impl OtherSessions {
    /// What is known after one more word, which tells what the session is when it is a Presence.
    fn after(self, told: Option<Told>, now: Instant) -> Self {
        let suspected = Self::Suspected {
            since: now,
            last_presence: told,
            has_asked: false,
        };
        match (self, told) {
            (Self::Suspected { since, .. }, _)
                if now > later_by(since, WORDS_COUNT_TOGETHER_FOR) =>
            {
                Self::Unheard.after(told, now)
            }
            (
                Self::Suspected {
                    since,
                    last_presence: Some(_),
                    has_asked,
                },
                Some(_),
            )
            | (
                Self::Suspected {
                    since,
                    last_presence: None,
                    has_asked,
                },
                Some(Told::Successor { .. }),
            ) => Self::Suspected {
                since,
                last_presence: told,
                has_asked,
            },
            (Self::Suspected { .. } | Self::GivingWay, None) => self,
            (Self::Unheard | Self::GivingWay, Some(Told::Successor { .. }))
            | (Self::Unheard, None) => suspected,
            (_, Some(Told::GivesWayToThisOne)) => Self::GivingWay,
        }
    }

    /// The successor that lives by the word just heard: one whose Presence was the last, when that word came the span after the first or later.
    fn living_successor(self, now: Instant) -> Option<LivingSuccessor> {
        match self {
            Self::Suspected {
                since,
                last_presence: Some(Told::Successor { joined_ms }),
                ..
            } if now >= later_by(since, FURTHER_WORD_SHOWS_LIFE_AFTER) => Some(LivingSuccessor {
                joined_ms,
                heard_over: now.saturating_duration_since(since),
            }),
            Self::Unheard | Self::GivingWay | Self::Suspected { .. } => None,
        }
    }
}

/// A session of the same key that this one leaves the network to: when it joined, and over what span this one heard it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LivingSuccessor {
    pub(super) joined_ms: u64,
    pub(super) heard_over: Duration,
}

/// What one payload told of a session this one gives way to: nothing, its word, or that it lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HeardOfASuccessor {
    Nothing,
    ItsWord,
    ThatItLives(LivingSuccessor),
}

/// What a session knows of the others that hold its key, whose payloads it tells from its own by remembering its own.
pub(super) struct DoubledKey {
    own_card: WirePublicKey,
    own: Standing,
    known: VecDeque<(Instant, PayloadFacts)>,
    others: OtherSessions,
}

impl DoubledKey {
    /// What a session knows that introduces itself so and has announced and heard nothing yet.
    pub(super) fn unheard_of(own_card: WirePublicKey, introduction: &Introduce) -> Self {
        Self {
            own_card,
            own: Standing::told_by(&introduction.public, &introduction.addr),
            known: VecDeque::new(),
            others: OtherSessions::Unheard,
        }
    }

    /// Takes the Presence this session announces for what others judge it by.
    pub(super) fn announces(&mut self, presence: &Presence) {
        self.own = Standing::told_by(&presence.public, &presence.addr);
    }

    /// Remembers a payload of this key, one this session sends included, since gossip on the fresh endpoint of a rebind can bring it again.
    pub(super) fn remembers(&mut self, payload: PayloadFacts, now: Instant) {
        self.known
            .retain(|(since, _payload)| now < later_by(*since, PAYLOAD_KNOWN_AGAIN_FOR));
        self.known.push_back((now, payload));
    }

    /// Takes a payload the topic brought and tells what it says of a session this one gives way to, nothing when another key signed it or this session knows it already.
    pub(super) fn hears(&mut self, payload: &OpenedPayload, now: Instant) -> HeardOfASuccessor {
        let facts = payload.facts();
        if facts.signer != self.own_card || self.known.iter().any(|(_, known)| *known == facts) {
            return HeardOfASuccessor::Nothing;
        }
        self.remembers(facts, now);
        let told = match payload {
            OpenedPayload::Departure(_) => {
                self.others = OtherSessions::Unheard;
                return HeardOfASuccessor::Nothing;
            }
            OpenedPayload::Presence(presence) => Some(self.told_by(presence)),
            OpenedPayload::Unreachable(_)
            | OpenedPayload::Infrastructure(_)
            | OpenedPayload::PresenceRequest(_) => None,
        };
        self.others = self.others.after(told, now);
        match (self.others.living_successor(now), told) {
            (Some(successor), _) => HeardOfASuccessor::ThatItLives(successor),
            (None, Some(Told::Successor { .. })) => HeardOfASuccessor::ItsWord,
            (None, Some(Told::GivesWayToThisOne) | None) => HeardOfASuccessor::Nothing,
        }
    }

    /// What the Presence of another session makes of it beside this one: a successor when it stands above this one and tells when it joined.
    fn told_by(&self, presence: &Presence) -> Told {
        let other = Standing::told_by(&presence.public, &presence.addr);
        match other.joined_ms {
            Some(joined_ms) if other > self.own => Told::Successor { joined_ms },
            Some(_) | None => Told::GivesWayToThisOne,
        }
    }

    /// When every member is due to be asked for a Presence, once, because no further word showed yet that the session heard lives.
    pub(super) fn ask_due(&self) -> Option<Instant> {
        match self.others {
            OtherSessions::Suspected {
                since,
                has_asked: false,
                ..
            } => Some(later_by(since, FURTHER_WORD_SHOWS_LIFE_AFTER)),
            OtherSessions::Suspected {
                has_asked: true, ..
            }
            | OtherSessions::Unheard
            | OtherSessions::GivingWay => None,
        }
    }

    /// Notes that every member was asked.
    pub(super) const fn asked(&mut self) {
        if let OtherSessions::Suspected { has_asked, .. } = &mut self.others {
            *has_asked = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use tokio::sync::mpsc::UnboundedReceiver;

    use crate::card::tests::SPEC_PUBLIC_CAP_BYTES;
    use crate::clock::MonotonicTime as _;
    use crate::net::direct::tests::PAYLOAD_ACCEPTED;
    use crate::node::presence::tests::{
        DEPARTURE_KIND, FIRST_HANDLE, FIRST_PUBLIC, FIRST_SEED, FROZEN_CLOCK_MS, HOST_RELAY, KIND,
        MARKER_HANDLE, MARKER_PUBLIC, MARKER_SEED, Member, MemberPlan, PAYLOAD_BROADCAST,
        PAYLOAD_DROPPED, PAYLOAD_WAIT, PRESENCE_KIND, PRESENCE_REQUEST_KIND, SPEC_OBSERVER_WAIT,
        Scratch, WITNESS_SEED, Witness, broadcasts_of, card, client_asking_for_every_frame,
        departure_of, frozen_clock, joined_and_asked_for_presence, listed_within, names_payload,
        presence_from, presence_request_from, settable_clock, spawn_member, start_witnessed,
    };
    use crate::node::{DEPARTURE_WAIT, Exit, Node, Session};
    use crate::payload::{ZERO_MAC, ZERO_SIGNATURE, public_facts_of_a_session};
    use crate::test_clocks::StandingClock;
    use crate::test_waits::{
        OrFailTheTest, RecordedEvent, answered_within, next_recorded, next_recorded_meeting,
        recorded_events, recorded_until,
    };
    use crate::wire::{Addr, Payload, Presence, Version};

    const HOUR_MS: u64 = 3_600_000;
    const SUPERSEDED: &str = "process.superseded";
    const DEPARTURE_WAIT_OVER: &str = "process.departure_wait_over";
    /// The span over which a member hears the later joined session before it leaves (`one key live twice`, point 9).
    const SPEC_HEARD_OVER: Duration = Duration::from_millis(2000);
    const JUST_UNDER: Duration = Duration::from_millis(1);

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

    /// A member on clocks the test holds, joined and announced, beside a witness that speaks for another session of its key.
    struct BesideAnotherSession {
        member: Member,
        witness: Witness,
        clock: StandingClock,
        events: UnboundedReceiver<RecordedEvent>,
        next_seq: u64,
    }

    impl BesideAnotherSession {
        async fn started(scratch: &Scratch) -> Self {
            let clock = StandingClock::standing_an_hour_ahead();
            let (record, mut events) = recorded_events();
            let (endpoint, starting) = spawn_member(
                scratch,
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_clock(frozen_clock(FROZEN_CLOCK_MS))
                    .with_monotonic(clock.monotonic())
                    .with_report(record),
            )
            .await;
            let mut witness = Witness::joined_through(WITNESS_SEED, None, &endpoint).await;
            joined_and_asked_for_presence(&mut events).await;
            clock
                .moved_by_the_span_a_waiter_waits("the observer wait", SPEC_OBSERVER_WAIT)
                .await;
            let member = starting.await.unwrap();
            next_presence_of(&mut witness, FIRST_SEED, PAYLOAD_WAIT).await;
            Self {
                member,
                witness,
                clock,
                events,
                next_seq: FROZEN_CLOCK_MS + 1,
            }
        }

        /// Has the other session say the payload its next seq gives, and returns what the member recorded until it dropped or took it.
        async fn hears(&mut self, payload_of: impl FnOnce(u64) -> Payload) -> Vec<RecordedEvent> {
            let seq = self.next_seq;
            self.next_seq = seq.checked_add(1).unwrap();
            self.hears_again(payload_of(seq), seq).await
        }

        /// Has the other session say the payload of the seq, and returns what the member recorded until it dropped or took it.
        async fn hears_again(&mut self, payload: Payload, seq: u64) -> Vec<RecordedEvent> {
            let (judged, kind) = match &payload {
                Payload::Presence(_) => (PAYLOAD_DROPPED, PRESENCE_KIND),
                Payload::Departure(_) => (PAYLOAD_DROPPED, DEPARTURE_KIND),
                Payload::PresenceRequest(_) => (PAYLOAD_ACCEPTED, PRESENCE_REQUEST_KIND),
                other @ (Payload::Unreachable(_) | Payload::Infrastructure(_)) => {
                    panic!("no test has the other session say {other:?}")
                }
            };
            self.witness.broadcast_as(FIRST_SEED, payload).await;
            recorded_until(
                &mut self.events,
                judged,
                |fields| names_payload(fields, kind, FIRST_SEED, seq),
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test()
            .0
        }

        /// Moves the clock through the span after which the member asks everyone, and returns once it has asked.
        async fn asks_everyone_after_the_span(&mut self) {
            self.clock
                .moved_by_the_span_a_waiter_waits(
                    "the ask that follows the first word of another session",
                    SPEC_HEARD_OVER,
                )
                .await;
            next_recorded_meeting(
                &mut self.events,
                PAYLOAD_BROADCAST,
                |fields| fields.contains(&(KIND, serde_json::Value::from(PRESENCE_REQUEST_KIND))),
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test();
        }

        /// Whether the member still takes what others say, asked by a marker card it lists.
        async fn still_listens(&self, marker_seed: u8) -> bool {
            self.witness
                .broadcast_as(marker_seed, marker_presence(marker_seed))
                .await;
            listed_within(&self.member, marker_seed, PAYLOAD_WAIT)
                .await
                .is_ok()
                && !self.member.node.is_superseded()
        }
    }

    /// Returns once the member dropped the Presence of its own card with the seq.
    async fn presence_dropped(events: &mut UnboundedReceiver<RecordedEvent>, seq: u64) {
        next_recorded_meeting(
            events,
            PAYLOAD_DROPPED,
            |fields| names_payload(fields, PRESENCE_KIND, FIRST_SEED, seq),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
    }

    /// The Presence of a marker card, which no member has met, within the max age of the frozen clock.
    fn marker_presence(marker_seed: u8) -> Payload {
        Payload::Presence(Presence {
            v: Version::CURRENT,
            card: card(marker_seed),
            handle: MARKER_HANDLE.to_owned(),
            public: MARKER_PUBLIC.to_vec(),
            attached: false,
            addr: Addr::from_endpoint_report([], [OTHER_ADDRESS.parse().unwrap()]),
            seq: FROZEN_CLOCK_MS,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    /// The Presence with the seq of a session of the member's key that joined then, none for one of a version that does not tell, at the address.
    fn presence_of_a_session(joined_ms: Option<u64>, address: &str, seq: u64) -> Payload {
        Payload::Presence(Presence {
            v: Version::CURRENT,
            card: card(FIRST_SEED),
            handle: FIRST_HANDLE.to_owned(),
            public: joined_ms.map_or_else(
                || FIRST_PUBLIC.to_vec(),
                |joined_ms| public_facts_of_a_session(FIRST_PUBLIC, joined_ms),
            ),
            attached: false,
            addr: Addr::from_endpoint_report([], [address.parse().unwrap()]),
            seq,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    /// The next seq of a request for presence of another session of the member's key.
    fn request_of_a_session(seq: u64) -> Payload {
        presence_request_from(FIRST_SEED, seq)
    }

    /// The Presence with its address in place of the one it carries.
    fn moved_to(presence: Payload, addr: Addr) -> Payload {
        match presence {
            Payload::Presence(presence) => Payload::Presence(Presence { addr, ..presence }),
            other => panic!("{other:?} is no Presence"),
        }
    }

    /// An address above every one that lists no relay.
    fn above_every_direct_address() -> Addr {
        Addr::from_endpoint_report([HOST_RELAY.to_owned()], [])
    }

    /// An address below every other.
    fn below_every_address() -> Addr {
        Addr::from_endpoint_report([], [])
    }

    const OTHER_ADDRESS: &str = "203.0.113.20:4433";
    const JOINED_AN_HOUR_AHEAD: Option<u64> = Some(FROZEN_CLOCK_MS + HOUR_MS);
    const JOINED_LATER: Option<u64> = Some(FROZEN_CLOCK_MS + 1);

    #[tokio::test]
    async fn doubled_key_decision_9_a_member_leaves_at_the_first_word_2000_ms_after_it_first_heard_a_later_joined_session_and_not_before()
     {
        let scratch = Scratch::new("superseded").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;
        let later = |seq| presence_of_a_session(JOINED_LATER, OTHER_ADDRESS, seq);

        doubled.hears(later).await;
        doubled
            .clock
            .move_forward(SPEC_HEARD_OVER.saturating_sub(JUST_UNDER));
        doubled.hears(later).await;
        assert!(doubled.still_listens(MARKER_SEED).await);

        doubled.clock.move_forward(JUST_UNDER);
        doubled.hears(later).await;
        let left = next_recorded(&mut doubled.events, SUPERSEDED)
            .await
            .or_fail_the_test();

        assert!(doubled.member.node.is_superseded());
        assert_eq!(
            left,
            vec![
                ("joined", serde_json::Value::from(FROZEN_CLOCK_MS)),
                (
                    "successor_joined",
                    serde_json::Value::from(FROZEN_CLOCK_MS + 1)
                ),
                ("heard_ms", serde_json::Value::from(2000)),
            ]
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_10_the_last_word_of_a_dead_session_ends_nobody_nor_do_those_of_two_an_hour_apart()
     {
        let scratch = Scratch::new("late-word").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;
        let late_word = |seq| presence_of_a_session(JOINED_AN_HOUR_AHEAD, OTHER_ADDRESS, seq);

        doubled.hears(late_word).await;
        doubled.asks_everyone_after_the_span().await;
        doubled
            .clock
            .move_forward(Duration::from_millis(HOUR_MS).saturating_sub(SPEC_HEARD_OVER));
        let until_the_next = doubled.hears(late_word).await;

        assert_eq!(
            broadcasts_of(&until_the_next, PRESENCE_REQUEST_KIND),
            Vec::<crate::event::EventFields>::new(),
            "the member asked again though it had asked once"
        );
        assert!(doubled.still_listens(MARKER_SEED).await);
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_10_an_earlier_joined_session_or_one_that_does_not_tell_ends_nobody_and_nobody_is_asked()
     {
        let scratch = Scratch::new("earlier").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;

        for earlier in [Some(FROZEN_CLOCK_MS - 1), None] {
            for _word in 0..2 {
                let before = doubled
                    .hears(|seq| presence_of_a_session(earlier, OTHER_ADDRESS, seq))
                    .await;
                assert_eq!(
                    broadcasts_of(&before, PRESENCE_REQUEST_KIND),
                    Vec::<crate::event::EventFields>::new(),
                    "{earlier:?}"
                );
                doubled.clock.move_forward(SPEC_HEARD_OVER);
            }
        }
        doubled.hears(request_of_a_session).await;
        doubled.clock.move_forward(SPEC_HEARD_OVER);

        assert!(doubled.still_listens(MARKER_SEED).await);
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_10_the_word_of_an_earlier_session_adds_nothing_to_the_last_one_of_a_dead_later_one()
     {
        let scratch = Scratch::new("earlier-and-late").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;

        doubled.hears(request_of_a_session).await;
        doubled
            .hears(|seq| presence_of_a_session(Some(FROZEN_CLOCK_MS - 1), OTHER_ADDRESS, seq))
            .await;
        doubled.clock.move_forward(SPEC_HEARD_OVER);
        doubled
            .hears(|seq| presence_of_a_session(JOINED_LATER, OTHER_ADDRESS, seq))
            .await;

        assert!(doubled.still_listens(MARKER_SEED).await);
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_9_a_member_leaves_at_the_first_presence_of_a_session_whose_request_it_heard_2000_ms_before()
     {
        let scratch = Scratch::new("request-first").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;

        doubled.hears(request_of_a_session).await;
        doubled.asks_everyone_after_the_span().await;
        doubled
            .hears(|seq| presence_of_a_session(JOINED_LATER, OTHER_ADDRESS, seq))
            .await;

        next_recorded(&mut doubled.events, SUPERSEDED)
            .await
            .or_fail_the_test();
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_9_of_two_sessions_that_joined_at_once_the_one_at_the_larger_address_stays()
     {
        let same_join = Some(FROZEN_CLOCK_MS);
        for (address, stays) in [
            (below_every_address(), true),
            (above_every_direct_address(), false),
        ] {
            let scratch = Scratch::new("same-join").await;
            let mut doubled = BesideAnotherSession::started(&scratch).await;
            let of_the_other = |seq| {
                moved_to(
                    presence_of_a_session(same_join, OTHER_ADDRESS, seq),
                    address.clone(),
                )
            };

            doubled.hears(of_the_other).await;
            doubled.clock.move_forward(SPEC_HEARD_OVER);
            doubled.hears(of_the_other).await;

            if stays {
                assert!(doubled.still_listens(MARKER_SEED).await);
            } else {
                next_recorded(&mut doubled.events, SUPERSEDED)
                    .await
                    .or_fail_the_test();
            }
            drop(scratch);
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_9_a_payload_a_member_sent_itself_is_no_word_of_another_session() {
        let scratch = Scratch::new("own-again").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;
        let own_seq = FROZEN_CLOCK_MS;
        let own_again = |address| {
            moved_to(
                presence_of_a_session(Some(FROZEN_CLOCK_MS), OTHER_ADDRESS, own_seq),
                address,
            )
        };

        doubled
            .hears_again(own_again(above_every_direct_address()), own_seq)
            .await;
        doubled.clock.move_forward(SPEC_HEARD_OVER);
        let until_the_next = doubled
            .hears_again(
                own_again(Addr::from_endpoint_report(
                    [HOST_RELAY.to_owned()],
                    [OTHER_ADDRESS.parse().unwrap()],
                )),
                own_seq,
            )
            .await;

        assert_eq!(
            broadcasts_of(&until_the_next, PRESENCE_REQUEST_KIND),
            Vec::<crate::event::EventFields>::new()
        );
        assert!(doubled.still_listens(MARKER_SEED).await);
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_9_a_later_joined_session_that_departed_ends_nobody_and_the_one_that_stays_announces_itself()
     {
        let scratch = Scratch::new("successor-gone").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;
        let later = |seq| presence_of_a_session(JOINED_LATER, OTHER_ADDRESS, seq);

        doubled.hears(later).await;
        doubled.clock.move_forward(SPEC_HEARD_OVER);
        doubled.hears(|seq| departure_of(FIRST_SEED, seq)).await;
        next_recorded_meeting(
            &mut doubled.events,
            PAYLOAD_BROADCAST,
            |fields| fields.contains(&(KIND, serde_json::Value::from(PRESENCE_KIND))),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();

        assert!(doubled.still_listens(MARKER_SEED).await);
        drop(scratch);
    }

    /// A session that claimed the member's card and is asked to stop by the end of its input, timing its farewell on a clock of its own that the test holds.
    struct Stopping {
        clock: StandingClock,
        events: UnboundedReceiver<RecordedEvent>,
        exit: tokio::task::JoinHandle<Exit>,
    }

    impl Stopping {
        /// Claims the card for the member and ends its input.
        async fn begun(scratch: &Scratch, node: Node) -> Self {
            let clock = StandingClock::standing_an_hour_ahead();
            let (record, events) = recorded_events();
            let session = Session::new(record, clock.monotonic());
            let (_sidecar, lock) = scratch.locked_card(FIRST_SEED).await;
            session.claim("card".parse().unwrap(), node, lock).unwrap();
            let (input_ended, end_of_input) = tokio::sync::oneshot::channel();
            input_ended.send(()).unwrap();
            let exit = tokio::spawn(async move {
                let (_signals, no_signal) = tokio::sync::mpsc::unbounded_channel();
                session
                    .run_until_exit(end_of_input, no_signal, DEPARTURE_WAIT)
                    .await
            });
            Self {
                clock,
                events,
                exit,
            }
        }

        /// Returns once the session waits for the end of its farewell.
        async fn waits_out_its_farewell(&self) {
            self.clock
                .asked_to_wake(
                    "the end of the farewell",
                    self.clock.now().checked_add(DEPARTURE_WAIT).unwrap(),
                )
                .await;
        }

        /// Returns what the session recorded until its exit, which comes without a move of its clock.
        async fn exits_at_once(mut self) -> Vec<RecordedEvent> {
            let exit = answered_within(PAYLOAD_WAIT, "exit of the session", self.exit)
                .await
                .or_fail_the_test()
                .unwrap();
            assert_eq!(exit, Exit::Stopped);
            std::iter::from_fn(|| self.events.try_recv().ok()).collect()
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11a_a_stopping_session_ends_its_farewell_at_the_first_word_of_a_later_joined_one_and_at_none_of_an_earlier()
     {
        let scratch = Scratch::new("farewell").await;
        let BesideAnotherSession {
            member,
            witness,
            mut events,
            ..
        } = BesideAnotherSession::started(&scratch).await;
        let mut stopping = Stopping::begun(&scratch, member.node).await;
        stopping.waits_out_its_farewell().await;

        for (nth, earlier) in (1..).zip([Some(FROZEN_CLOCK_MS - 1), None]) {
            let seq = FROZEN_CLOCK_MS + nth;
            witness
                .broadcast_as(
                    FIRST_SEED,
                    presence_of_a_session(earlier, OTHER_ADDRESS, seq),
                )
                .await;
            presence_dropped(&mut events, seq).await;
        }
        witness
            .broadcast_as(FIRST_SEED, request_of_a_session(FROZEN_CLOCK_MS + 3))
            .await;
        next_recorded_meeting(
            &mut events,
            PAYLOAD_ACCEPTED,
            |fields| {
                names_payload(
                    fields,
                    PRESENCE_REQUEST_KIND,
                    FIRST_SEED,
                    FROZEN_CLOCK_MS + 3,
                )
            },
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        assert!(!stopping.exit.is_finished());
        assert!(
            std::iter::from_fn(|| stopping.events.try_recv().ok())
                .all(|(name, _fields)| name != DEPARTURE_WAIT_OVER)
        );

        witness
            .broadcast_as(
                FIRST_SEED,
                presence_of_a_session(JOINED_LATER, OTHER_ADDRESS, FROZEN_CLOCK_MS + 4),
            )
            .await;
        let last_events = stopping.exits_at_once().await;

        assert_eq!(
            last_events,
            vec![(
                DEPARTURE_WAIT_OVER,
                vec![("wait_ms", serde_json::Value::from(0))]
            )]
        );
        drop(scratch);
    }
}
