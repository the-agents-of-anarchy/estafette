//! When a session leaves the network to another one that holds its key: the later joined of the two stays, and the earlier one goes once it has heard the later one for longer than the last word of a dead session is on its way. `word_of` ranks a payload by `Standing`, `OtherSessions::after` adds it to what was heard, and `living_successor` says when this session ends.

use std::collections::VecDeque;
use std::time::Duration;

use tokio::time::Instant;

use crate::clock::later_by;
use crate::node::lifecycle::PORT_LET_GO_WITHIN;
use crate::payload::{
    DescribedPayload, OpenedPayload, PayloadFacts, PayloadStamp, ToldPublicFacts,
};
use crate::peers::ANNOUNCEMENT_MAX_AGE_MS;
use crate::wire::{Addr, Payload, Presence, WirePublicKey};

/// How long after the first word of another session a further one shows that it lives, since the last word of a dead one is on its way for moments.
const FURTHER_WORD_SHOWS_LIFE_AFTER: Duration = Duration::from_millis(2000);
/// How long after its last Presence a session shows an earlier one of its key another.
pub(super) const SHOWS_LIFE_AGAIN_AFTER: Duration =
    FURTHER_WORD_SHOWS_LIFE_AFTER.saturating_add(UNEVEN_TRAVEL_ALLOWED);
/// How much shorter than the time between their sending the time between the arrivals of two Presences may be.
const UNEVEN_TRAVEL_ALLOWED: Duration = Duration::from_millis(500);
/// How long an earlier session may go on refusing dials once it was last heard beside a later one, where it hears the later one no later than this node did: the time in which it hears the later one again, then the longer of its two endings, a departure wait with the close behind it where it was told to stop meanwhile, or else the close alone.
pub(super) const EARLIER_SESSION_MAY_REFUSE_FOR: Duration =
    SHOWS_LIFE_AGAIN_AFTER.saturating_add(PORT_LET_GO_WITHIN);
/// How long a payload is known again, as long as others take it for a word of now.
const PAYLOAD_KNOWN_AGAIN_FOR: Duration = Duration::from_millis(ANNOUNCEMENT_MAX_AGE_MS);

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

    /// The standing a Presence gives the session that sent it.
    fn told_by_presence(presence: &Presence) -> Self {
        Self::told_by(&presence.public, &presence.addr)
    }
}

/// What a payload of the key is known again by: its kind and stamp, and for a Presence the standing of the session that sent it, since two sessions may answer one request in the same millisecond.
#[derive(Debug, PartialEq, Eq)]
struct SaidUnderTheKey {
    facts: PayloadFacts,
    standing: Option<Standing>,
}

/// What a payload of another session of the key tells this one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Word {
    /// A Presence of a session that gives way to this one.
    GivingWay,
    /// A Presence, by its stamp, of a session this one gives way to, by when that one joined.
    Successor { joined_ms: u64, stamp: u64 },
    /// A request for presence, by its stamp, which does not tell when its session joined.
    Request { stamp: u64 },
    /// A Departure.
    Departed,
    /// A payload taken to tell nothing of a later session: a report, a host record, or a request stamped before this session joined.
    TellsNothing,
}

/// What this session has heard of others that hold its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OtherSessions {
    Unheard,
    GivingWay,
    /// A request for presence, by its stamp, which does not tell when its session joined.
    Request {
        since: Instant,
        stamp: u64,
        has_asked: bool,
    },
    /// The words of one successor, known by when it joined, since the first of them.
    Successor {
        joined_ms: u64,
        since: Instant,
        has_asked: bool,
    },
}

impl OtherSessions {
    /// What is known after one more word: a successor's words count together however far apart they come, those of another begin anew, and a word that does not tell its session is a successor's own when its stamp lies between that one's join and Presence.
    fn after(self, word: Word, now: Instant) -> Self {
        match (self, word) {
            (
                Self::Successor {
                    joined_ms: known, ..
                },
                Word::Successor { joined_ms, .. },
            ) if joined_ms == known => self,
            (
                Self::Request {
                    since,
                    stamp: earlier,
                    ..
                },
                Word::Successor { joined_ms, stamp },
            ) if (joined_ms..=stamp).contains(&earlier) => Self::Successor {
                joined_ms,
                since,
                has_asked: false,
            },
            (
                Self::Unheard | Self::GivingWay | Self::Request { .. } | Self::Successor { .. },
                Word::Successor { joined_ms, .. },
            ) => Self::Successor {
                joined_ms,
                since: now,
                has_asked: false,
            },
            (Self::Unheard | Self::GivingWay | Self::Request { .. }, Word::GivingWay) => {
                Self::GivingWay
            }
            (Self::Unheard, Word::Request { stamp }) => Self::Request {
                since: now,
                stamp,
                has_asked: false,
            },
            (
                Self::Request {
                    has_asked: true, ..
                },
                Word::Request { stamp },
            ) => Self::Request {
                since: now,
                stamp,
                has_asked: true,
            },
            (
                Self::Unheard | Self::GivingWay | Self::Request { .. } | Self::Successor { .. },
                Word::Departed,
            ) => Self::Unheard,
            (Self::Successor { .. }, Word::GivingWay)
            | (
                Self::Unheard | Self::GivingWay | Self::Request { .. } | Self::Successor { .. },
                Word::TellsNothing,
            )
            | (
                Self::GivingWay
                | Self::Request {
                    has_asked: false, ..
                }
                | Self::Successor { .. },
                Word::Request { .. },
            ) => self,
        }
    }

    /// The successor whose Presence was just heard, when that came the span after its first word or later, which shows that it lives.
    fn living_successor(self, now: Instant) -> Option<LivingSuccessor> {
        match self {
            Self::Successor {
                joined_ms, since, ..
            } if now >= later_by(since, FURTHER_WORD_SHOWS_LIFE_AFTER) => Some(LivingSuccessor {
                joined_ms,
                heard_over: now.saturating_duration_since(since),
            }),
            Self::Unheard | Self::GivingWay | Self::Request { .. } | Self::Successor { .. } => None,
        }
    }
}

/// A session of the same key that this one leaves the network to: when it joined, and over what span this one heard it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LivingSuccessor {
    pub(super) joined_ms: u64,
    pub(super) heard_over: Duration,
}

/// What one payload told of another session of the key: nothing, a word of one that gives way to this one, a word of a successor, or that a successor lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HeardOfAnother {
    Nothing,
    GivingWay,
    ASuccessorsWord,
    ALivingSuccessor(LivingSuccessor),
}

/// What a session knows of the others that hold its key, whose payloads it tells from its own by remembering its own.
pub(super) struct DoubledKey {
    own_card: WirePublicKey,
    own: Standing,
    known: VecDeque<(Instant, SaidUnderTheKey)>,
    others: OtherSessions,
}

impl DoubledKey {
    /// What a session knows that shows the public facts and the address and has announced and heard nothing yet.
    pub(super) fn unheard_of(own_card: WirePublicKey, public: &[u8], address: &Addr) -> Self {
        Self {
            own_card,
            own: Standing::told_by(public, address),
            known: VecDeque::new(),
            others: OtherSessions::Unheard,
        }
    }

    /// Remembers a payload this session sends, since gossip on the fresh endpoint of a rebind can bring it back, and takes a Presence for what others judge this session by from now on.
    pub(super) fn sends(&mut self, payload: &Payload, now: Instant) {
        let standing = match payload {
            Payload::Presence(presence) => Some(Standing::told_by_presence(presence)),
            Payload::Departure(_)
            | Payload::Unreachable(_)
            | Payload::Infrastructure(_)
            | Payload::PresenceRequest(_) => None,
        };
        if let Some(standing) = &standing {
            self.own = standing.clone();
        }
        self.remembers(
            SaidUnderTheKey {
                facts: payload.facts(),
                standing,
            },
            now,
        );
    }

    /// Remembers what was said under the key for as long as it may come again.
    fn remembers(&mut self, said: SaidUnderTheKey, now: Instant) {
        self.known
            .retain(|(since, _said)| now < later_by(*since, PAYLOAD_KNOWN_AGAIN_FOR));
        self.known.push_back((now, said));
    }

    /// Takes a payload the topic brought and tells what it says of another session of the key, nothing when another key signed it or this session knows it already.
    pub(super) fn hears(&mut self, payload: &OpenedPayload, now: Instant) -> HeardOfAnother {
        let facts = payload.facts();
        if facts.signer != self.own_card {
            return HeardOfAnother::Nothing;
        }
        let (PayloadStamp::Seq(stamp) | PayloadStamp::Ts(stamp)) = facts.stamp;
        let (standing, word) = match payload {
            OpenedPayload::Presence(presence) => {
                let standing = Standing::told_by_presence(presence);
                let word = self.word_of(&standing, stamp);
                (Some(standing), word)
            }
            OpenedPayload::PresenceRequest(_) => (None, self.word_of_a_request(stamp)),
            OpenedPayload::Departure(_) => (None, Word::Departed),
            OpenedPayload::Unreachable(_) | OpenedPayload::Infrastructure(_) => {
                (None, Word::TellsNothing)
            }
        };
        let said = SaidUnderTheKey { facts, standing };
        if self.known.iter().any(|(_, known)| *known == said) {
            return HeardOfAnother::Nothing;
        }
        self.remembers(said, now);
        self.others = self.others.after(word, now);
        match word {
            Word::Successor { .. } => self.others.living_successor(now).map_or(
                HeardOfAnother::ASuccessorsWord,
                HeardOfAnother::ALivingSuccessor,
            ),
            Word::GivingWay => HeardOfAnother::GivingWay,
            Word::Request { .. } | Word::Departed | Word::TellsNothing => HeardOfAnother::Nothing,
        }
    }

    /// The word a Presence with the stamp is beside this session: a successor's when its session stands above this one and tells when it joined.
    fn word_of(&self, other: &Standing, stamp: u64) -> Word {
        match other.joined_ms {
            Some(joined_ms) if *other > self.own => Word::Successor { joined_ms, stamp },
            Some(_) | None => Word::GivingWay,
        }
    }

    /// The word a request for presence with the stamp is, which does not tell its session: of no later one when it was stamped before this session joined.
    fn word_of_a_request(&self, stamp: u64) -> Word {
        if self
            .own
            .joined_ms
            .is_some_and(|joined_ms| stamp < joined_ms)
        {
            Word::TellsNothing
        } else {
            Word::Request { stamp }
        }
    }

    /// When every member is due to be asked for a Presence, once, because no further word showed yet that the session heard lives.
    pub(super) fn ask_due(&self) -> Option<Instant> {
        match self.others {
            OtherSessions::Request {
                since,
                has_asked: false,
                ..
            }
            | OtherSessions::Successor {
                since,
                has_asked: false,
                ..
            } => Some(later_by(since, FURTHER_WORD_SHOWS_LIFE_AFTER)),
            OtherSessions::Request {
                has_asked: true, ..
            }
            | OtherSessions::Successor {
                has_asked: true, ..
            }
            | OtherSessions::Unheard
            | OtherSessions::GivingWay => None,
        }
    }

    /// Whether the card stays in the network without this session, as far as it can tell: a later session was heard and has not departed, or one asked for presence since this one joined and did not show itself as earlier.
    pub(super) const fn has_heard_a_later_one(&self) -> bool {
        match self.others {
            OtherSessions::Successor { .. } | OtherSessions::Request { .. } => true,
            OtherSessions::Unheard | OtherSessions::GivingWay => false,
        }
    }

    /// Notes that every member was asked.
    pub(super) const fn asked(&mut self) {
        match &mut self.others {
            OtherSessions::Request { has_asked, .. }
            | OtherSessions::Successor { has_asked, .. } => {
                *has_asked = true;
            }
            OtherSessions::Unheard | OtherSessions::GivingWay => {}
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::num::NonZeroU64;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::clock::MonotonicTime as _;
    use crate::net::direct::tests::PAYLOAD_ACCEPTED;
    use crate::node::addresses::endpoint_id;
    use crate::node::presence::tests::{
        DEPARTURE_KIND, FIRST_HANDLE, FIRST_PUBLIC, FIRST_SEED, FROZEN_CLOCK_MS, HOST_RELAY,
        HOST_SEED, KIND, MARKER_HANDLE, MARKER_PUBLIC, MARKER_SEED, Member, MemberOnItsOwnRuntime,
        MemberPlan, PAYLOAD_BROADCAST, PAYLOAD_DROPPED, PAYLOAD_WAIT, PRESENCE_DEFERRED,
        PRESENCE_KIND, PRESENCE_REQUEST_KIND, SECOND_HANDLE, SECOND_HOST_SEED, SECOND_PUBLIC,
        SECOND_SEED, SEQ, SPEC_OBSERVER_WAIT, SPEC_REANNOUNCE_INTERVAL, Scratch, TS,
        UNREACHABLE_KIND, WITNESS_SEED, Witness, attached_client, broadcasts_of, card,
        client_asking_for_every_frame, client_of_the_card_reaching, departure_of,
        entry_meeting_within, frozen_clock, inbox_frames, infrastructure_of,
        joined_and_asked_for_presence, listed_within, member_reaching_all, message_to,
        names_payload, next_presence_of, presence_request_from, settable_clock, spawn_member,
        start_witnessed, unreachable_about,
    };
    use crate::node::{DEPARTURE_WAIT, Exit, Node, Session};
    use crate::payload::{ZERO_MAC, ZERO_SIGNATURE};
    use crate::peers::Status;
    use crate::public_mapping::PublicMapping;
    use crate::public_mapping::tests::SPEC_OWN_PUBLIC_CAP_BYTES;
    use crate::seeded_draws::Draws;
    use crate::test_clocks::StandingClock;
    use crate::test_waits::{
        OrFailTheTest, RecordedEvent, answered_within, found_within, next_recorded,
        next_recorded_meeting, recorded_events, recorded_until,
    };
    use crate::trace::Clock;
    use crate::wire::Version;

    const HOUR_MS: u64 = 3_600_000;
    const INFRASTRUCTURE_KIND: &str = "infrastructure";
    const SUPERSEDED: &str = "process.superseded";
    const DEPARTURE_WAIT_OVER: &str = "process.departure_wait_over";
    const BROADCAST_FAILED: &str = "gossip.broadcast_failed";
    const TOPIC_CLOSED: &str = "gossip.topic_closed";
    /// The span over which a member hears the later joined session before it leaves (`one key live twice`, point 9).
    const SPEC_HEARD_OVER: Duration = Duration::from_millis(2000);
    /// The longest a member that leaves takes to close its connections (the wait of a rebind for its old router, as built, and as long again on a machine that runs other tests beside it).
    const LEFT_WITHIN: Duration = Duration::from_millis(6400);
    /// The 2000 ms an earlier session waits for the second word, and what two words may differ on their way.
    pub(in crate::node) const SHOWN_AGAIN_AFTER: Duration = Duration::from_millis(2500);
    const HALF_A_MINUTE: Duration = Duration::from_secs(30);
    const JUST_UNDER: Duration = Duration::from_millis(1);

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
    async fn doubled_key_decision_8_a_member_with_the_longest_description_tells_when_it_joined() {
        let scratch = Scratch::new("joined-full").await;
        let filler = "x".repeat(SPEC_OWN_PUBLIC_CAP_BYTES - br#"{"description":""}"#.len());
        let longest: &'static str = format!(r#"{{"description":"{filler}"}}"#).leak();

        let (_member, mut witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, longest.as_bytes())
                .with_clock(frozen_clock(FROZEN_CLOCK_MS)),
            None,
        )
        .await;
        let announced = next_presence_of(&mut witness, FIRST_SEED, PAYLOAD_WAIT).await;

        assert_eq!(
            public_text(&announced),
            format!(r#"{{"description":"{filler}","joined":{FROZEN_CLOCK_MS}}}"#)
        );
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
            let payload = payload_of(seq);
            let (judged, kind) = match &payload {
                Payload::Presence(_) => (PAYLOAD_DROPPED, PRESENCE_KIND),
                Payload::Departure(_) => (PAYLOAD_DROPPED, DEPARTURE_KIND),
                Payload::PresenceRequest(_) => (PAYLOAD_ACCEPTED, PRESENCE_REQUEST_KIND),
                Payload::Unreachable(_) => (PAYLOAD_DROPPED, UNREACHABLE_KIND),
                Payload::Infrastructure(_) => (PAYLOAD_ACCEPTED, INFRASTRUCTURE_KIND),
            };
            let stamped = match &payload {
                Payload::Unreachable(_) | Payload::Infrastructure(_) => TS,
                Payload::Presence(_) | Payload::Departure(_) | Payload::PresenceRequest(_) => SEQ,
            };
            self.witness.broadcast_as(FIRST_SEED, payload).await;
            recorded_until(
                &mut self.events,
                judged,
                |fields| {
                    fields.contains(&(KIND, serde_json::Value::from(kind)))
                        && fields.contains(&(stamped, serde_json::Value::from(seq)))
                },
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

        /// Returns once the member has sent a Presence.
        async fn announces_itself(&mut self) {
            next_recorded_meeting(
                &mut self.events,
                PAYLOAD_BROADCAST,
                |fields| fields.contains(&(KIND, serde_json::Value::from(PRESENCE_KIND))),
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
                |joined_ms| PublicMapping::of(FIRST_PUBLIC).json_of_a_session(joined_ms),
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

    /// The Presence with the seq of a later session of the member's key.
    fn presence_of_the_later(seq: u64) -> Payload {
        presence_of_a_session(JOINED_LATER, OTHER_ADDRESS, seq)
    }

    /// The Presence with the seq of an earlier session of the member's key.
    fn presence_of_an_earlier(seq: u64) -> Payload {
        presence_of_a_session(Some(FROZEN_CLOCK_MS - 1), OTHER_ADDRESS, seq)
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
    const SEQ_AN_HOUR_AHEAD: u64 = FROZEN_CLOCK_MS + HOUR_MS;
    const JOINED_AN_HOUR_AHEAD: Option<u64> = Some(FROZEN_CLOCK_MS + HOUR_MS);
    const JOINED_LATER: Option<u64> = Some(FROZEN_CLOCK_MS + 1);

    #[tokio::test]
    async fn doubled_key_decision_9_a_member_leaves_at_the_first_word_2000_ms_after_it_first_heard_a_later_joined_session_and_not_before()
     {
        let scratch = Scratch::new("superseded").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;

        doubled.hears(presence_of_the_later).await;
        doubled
            .clock
            .move_forward(SPEC_HEARD_OVER.saturating_sub(JUST_UNDER));
        doubled.hears(presence_of_the_later).await;
        assert!(doubled.still_listens(MARKER_SEED).await);

        doubled.clock.move_forward(JUST_UNDER);
        doubled.hears(presence_of_the_later).await;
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
    async fn doubled_key_decision_9_two_words_of_one_later_session_half_a_minute_apart_end_the_member()
     {
        let scratch = Scratch::new("far-apart").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;

        doubled.hears(presence_of_the_later).await;
        doubled.asks_everyone_after_the_span().await;
        doubled
            .clock
            .move_forward(HALF_A_MINUTE.saturating_sub(SPEC_HEARD_OVER));
        doubled.hears(presence_of_the_later).await;
        let left = next_recorded(&mut doubled.events, SUPERSEDED)
            .await
            .or_fail_the_test();

        assert!(left.contains(&("heard_ms", serde_json::Value::from(30_000))));
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_10_a_request_of_one_dead_session_and_the_last_word_of_another_end_nobody()
     {
        let scratch = Scratch::new("request-and-late").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;

        doubled.hears(request_of_a_session).await;
        doubled.asks_everyone_after_the_span().await;
        doubled.clock.move_forward(HALF_A_MINUTE);
        doubled.next_seq = SEQ_AN_HOUR_AHEAD;
        doubled
            .hears(|seq| presence_of_a_session(JOINED_AN_HOUR_AHEAD, OTHER_ADDRESS, seq))
            .await;

        assert!(doubled.still_listens(MARKER_SEED).await);
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_10_the_last_word_of_a_dead_session_ends_nobody_nor_do_those_of_two_an_hour_apart()
     {
        let scratch = Scratch::new("late-word").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;
        let late_word_of =
            |joined_ms| move |seq| presence_of_a_session(joined_ms, OTHER_ADDRESS, seq);

        doubled.hears(late_word_of(JOINED_LATER)).await;
        doubled.asks_everyone_after_the_span().await;
        doubled
            .clock
            .move_forward(Duration::from_millis(HOUR_MS).saturating_sub(SPEC_HEARD_OVER));
        let until_the_next = doubled.hears(late_word_of(JOINED_AN_HOUR_AHEAD)).await;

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
    async fn doubled_key_decision_9_a_member_that_hears_an_earlier_session_shows_itself_at_once_or_2500_ms_after_its_last_presence()
     {
        let scratch = Scratch::new("shows-life").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;
        doubled.announces_itself().await;

        doubled.hears(presence_of_an_earlier).await;
        let after_the_first_word = doubled.hears(presence_of_an_earlier).await;
        doubled
            .clock
            .moved_by_the_span_a_waiter_waits(
                "the next Presence to an earlier session",
                SHOWN_AGAIN_AFTER,
            )
            .await;
        doubled.announces_itself().await;
        doubled.clock.move_forward(SHOWN_AGAIN_AFTER);
        doubled.hears(presence_of_an_earlier).await;
        doubled.announces_itself().await;

        assert_eq!(
            broadcasts_of(&after_the_first_word, PRESENCE_KIND),
            Vec::<crate::event::EventFields>::new()
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_9_an_earlier_session_heard_puts_no_waiting_announcement_off_further()
     {
        let scratch = Scratch::new("waits-no-longer").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;
        doubled.announces_itself().await;

        doubled.member.owes_a_presence();
        next_recorded(&mut doubled.events, PRESENCE_DEFERRED)
            .await
            .or_fail_the_test();
        doubled.hears(presence_of_an_earlier).await;
        doubled.hears(presence_of_an_earlier).await;
        doubled.clock.move_forward(SPEC_REANNOUNCE_INTERVAL);

        doubled.announces_itself().await;
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_9_an_earlier_session_heard_while_a_changed_address_waits_gets_its_presence_though_the_address_changes_back()
     {
        let scratch = Scratch::new("changes-back").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;
        doubled.announces_itself().await;
        let endpoint = doubled.member.endpoint.clone();
        let announced = endpoint.wire_addr();
        let gained = "203.0.113.30:4433".parse().unwrap();

        endpoint.gain_an_address(gained).await;
        next_recorded(&mut doubled.events, PRESENCE_DEFERRED)
            .await
            .or_fail_the_test();
        doubled.hears(presence_of_an_earlier).await;
        doubled.hears(presence_of_an_earlier).await;
        endpoint.lose_an_address(gained).await;
        found_within(
            PAYLOAD_WAIT,
            "address of the member as it was announced",
            async || (endpoint.wire_addr() == announced).then_some(()),
        )
        .await
        .or_fail_the_test();
        doubled.clock.move_forward(SPEC_REANNOUNCE_INTERVAL);

        doubled.announces_itself().await;
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_10_the_word_of_an_earlier_session_adds_nothing_to_the_last_one_of_a_dead_later_one()
     {
        let scratch = Scratch::new("earlier-and-late").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;

        doubled.hears(request_of_a_session).await;
        doubled.hears(presence_of_an_earlier).await;
        doubled.clock.move_forward(SPEC_HEARD_OVER);
        doubled.hears(presence_of_the_later).await;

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
        doubled.hears(presence_of_the_later).await;

        next_recorded(&mut doubled.events, SUPERSEDED)
            .await
            .or_fail_the_test();
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_9_a_request_heard_after_the_ask_counts_with_the_presence_of_its_session()
     {
        let scratch = Scratch::new("request-after-ask").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;

        doubled.hears(request_of_a_session).await;
        doubled.asks_everyone_after_the_span().await;
        doubled.next_seq = FROZEN_CLOCK_MS + 1001;
        doubled.hears(request_of_a_session).await;
        doubled.clock.move_forward(SPEC_HEARD_OVER);
        doubled
            .hears(|seq| presence_of_a_session(Some(FROZEN_CLOCK_MS + 1000), OTHER_ADDRESS, seq))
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

    /// What the topic hands a session when it brings the payload.
    fn opened(payload: Payload) -> OpenedPayload {
        match payload {
            Payload::Presence(presence) => OpenedPayload::Presence(presence),
            Payload::PresenceRequest(request) => OpenedPayload::PresenceRequest(request),
            other => panic!("no session of this test sends {other:?}"),
        }
    }

    const SESSIONS_DRAWN: u64 = 500;
    const PAYLOADS_SENT: u64 = 12;
    const ADDRESS_ENDS: NonZeroU64 = NonZeroU64::new(250).unwrap();

    #[test]
    fn doubled_key_decision_9_no_payload_a_session_sent_itself_tells_it_of_another_session_however_its_address_moved_since()
     {
        for seed in 0..SESSIONS_DRAWN {
            let mut draws = Draws::seeded(seed);
            let mut now = tokio::time::Instant::now();
            let Payload::Presence(first) =
                presence_of_a_session(Some(FROZEN_CLOCK_MS), OTHER_ADDRESS, FROZEN_CLOCK_MS)
            else {
                panic!("a Presence was built");
            };
            let mut session = DoubledKey::unheard_of(card(FIRST_SEED), &first.public, &first.addr);
            let sent: Vec<Payload> = (0..PAYLOADS_SENT)
                .map(|nth| {
                    let address = format!("203.0.113.{}:4433", draws.below(ADDRESS_ENDS));
                    if draws.byte().is_multiple_of(2) {
                        request_of_a_session(FROZEN_CLOCK_MS + nth)
                    } else {
                        presence_of_a_session(
                            Some(FROZEN_CLOCK_MS),
                            &address,
                            FROZEN_CLOCK_MS + nth,
                        )
                    }
                })
                .collect();
            for payload in &sent {
                session.sends(payload, now);
            }

            for payload in sent {
                now = now.checked_add(SPEC_HEARD_OVER).unwrap();
                assert_eq!(
                    session.hears(&opened(payload), now),
                    HeardOfAnother::Nothing,
                    "{seed}"
                );
                assert_eq!(session.ask_due(), None, "{seed}");
            }
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_9_a_later_joined_session_that_departed_ends_nobody_and_the_one_that_stays_announces_itself_above_that_departure()
     {
        let scratch = Scratch::new("successor-gone").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;

        doubled.hears(presence_of_the_later).await;
        doubled.clock.move_forward(SPEC_HEARD_OVER);
        doubled.next_seq = SEQ_AN_HOUR_AHEAD;
        doubled.hears(|seq| departure_of(FIRST_SEED, seq)).await;
        next_recorded_meeting(
            &mut doubled.events,
            PAYLOAD_BROADCAST,
            |fields| {
                fields.contains(&(KIND, serde_json::Value::from(PRESENCE_KIND)))
                    && fields.contains(&(SEQ, serde_json::Value::from(SEQ_AN_HOUR_AHEAD + 1)))
            },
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
            let lock = scratch.key_locks().taken_here(FIRST_SEED).await;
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
            .broadcast_as(FIRST_SEED, presence_of_the_later(FROZEN_CLOCK_MS + 4))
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

    /// Whether the member, told to stop, broadcasts a Departure, where one that does not exits at once.
    async fn departs_when_told_to_stop(scratch: &Scratch, doubled: BesideAnotherSession) -> bool {
        let BesideAnotherSession {
            member,
            witness: _witness,
            mut events,
            ..
        } = doubled;
        let stopping = Stopping::begun(scratch, member.node).await;
        let departs = next_recorded_meeting(
            &mut events,
            PAYLOAD_BROADCAST,
            |fields| fields.contains(&(KIND, serde_json::Value::from(DEPARTURE_KIND))),
            PAYLOAD_WAIT,
        )
        .await
        .is_ok();
        if !departs {
            stopping.exits_at_once().await;
        }
        departs
    }

    /// Something another session of the member's key says under the stamp.
    type Says = fn(u64) -> Payload;

    /// What a member heard of its key, by the stamps, and whether it departs when it is told to stop then.
    struct HeardBeforeAStop {
        named: &'static str,
        words: &'static [(u64, Says)],
        departs: bool,
    }

    /// Everything another session of the key may say to a member that joined at `FROZEN_CLOCK_MS`.
    const HEARD_BEFORE_A_STOP: [HeardBeforeAStop; 13] = {
        const BEFORE: u64 = FROZEN_CLOCK_MS - 1;
        const AFTER: u64 = FROZEN_CLOCK_MS + 1;
        const LATER_ON: u64 = FROZEN_CLOCK_MS + 2;
        const AFTER_IN_SECONDS: u64 = FROZEN_CLOCK_MS / 1000 + 1;
        const REQUEST: Says = request_of_a_session;
        const HOST_RECORD: Says = |stamp| infrastructure_of(FIRST_SEED, HOST_RELAY, stamp);
        const REPORT: Says = |stamp| unreachable_about(MARKER_SEED, FIRST_SEED, stamp);
        const DEPARTURE: Says = |stamp| departure_of(FIRST_SEED, stamp);
        const EARLIER: Says = presence_of_an_earlier;
        const LATER: Says = presence_of_the_later;
        const UNTOLD: Says = |stamp| presence_of_a_session(None, OTHER_ADDRESS, stamp);
        const EQUAL_ABOVE: Says = |stamp| {
            moved_to(
                presence_of_a_session(Some(FROZEN_CLOCK_MS), OTHER_ADDRESS, stamp),
                above_every_direct_address(),
            )
        };
        const EQUAL_BELOW: Says = |stamp| {
            moved_to(
                presence_of_a_session(Some(FROZEN_CLOCK_MS), OTHER_ADDRESS, stamp),
                below_every_address(),
            )
        };
        [
            HeardBeforeAStop {
                named: "nothing",
                words: &[],
                departs: true,
            },
            HeardBeforeAStop {
                named: "request before the join",
                words: &[(BEFORE, REQUEST)],
                departs: true,
            },
            HeardBeforeAStop {
                named: "request after the join",
                words: &[(AFTER, REQUEST)],
                departs: false,
            },
            HeardBeforeAStop {
                named: "host record",
                words: &[(AFTER_IN_SECONDS, HOST_RECORD)],
                departs: true,
            },
            HeardBeforeAStop {
                named: "report about another card",
                words: &[(AFTER, REPORT)],
                departs: true,
            },
            HeardBeforeAStop {
                named: "departure",
                words: &[(AFTER, DEPARTURE)],
                departs: true,
            },
            HeardBeforeAStop {
                named: "presence, joined earlier",
                words: &[(AFTER, EARLIER)],
                departs: true,
            },
            HeardBeforeAStop {
                named: "presence, joined later",
                words: &[(AFTER, LATER)],
                departs: false,
            },
            HeardBeforeAStop {
                named: "presence, joined at once, above",
                words: &[(AFTER, EQUAL_ABOVE)],
                departs: false,
            },
            HeardBeforeAStop {
                named: "presence, joined at once, below",
                words: &[(AFTER, EQUAL_BELOW)],
                departs: true,
            },
            HeardBeforeAStop {
                named: "presence, join untold",
                words: &[(AFTER, UNTOLD)],
                departs: true,
            },
            HeardBeforeAStop {
                named: "later one that departed",
                words: &[(AFTER, LATER), (LATER_ON, DEPARTURE)],
                departs: true,
            },
            HeardBeforeAStop {
                named: "earlier one that asked",
                words: &[(AFTER, EARLIER), (LATER_ON, REQUEST)],
                departs: true,
            },
        ]
    };

    #[tokio::test]
    async fn doubled_key_decision_11_after_each_word_another_session_may_say_a_stop_departs_unless_a_later_one_was_heard()
     {
        let mut departed = Vec::new();
        for (index, heard) in HEARD_BEFORE_A_STOP.iter().enumerate() {
            let scratch = Scratch::new(&format!("stop-{index}")).await;
            let mut doubled = BesideAnotherSession::started(&scratch).await;

            for (stamp, says) in heard.words {
                doubled.next_seq = *stamp;
                doubled.hears(says).await;
            }

            departed.push((
                heard.named,
                departs_when_told_to_stop(&scratch, doubled).await,
            ));
            drop(scratch);
        }

        assert_eq!(
            departed,
            HEARD_BEFORE_A_STOP.map(|heard| (heard.named, heard.departs))
        );
    }

    #[test]
    fn doubled_key_decision_11_a_request_tells_of_a_later_session_from_the_millisecond_of_the_join_on()
     {
        let now = Instant::now();
        for (stamp, tells) in [(FROZEN_CLOCK_MS - 1, false), (FROZEN_CLOCK_MS, true)] {
            let mut session = DoubledKey::unheard_of(
                card(FIRST_SEED),
                &PublicMapping::of(FIRST_PUBLIC).json_of_a_session(FROZEN_CLOCK_MS),
                &below_every_address(),
            );

            session.hears(&opened(request_of_a_session(stamp)), now);

            assert_eq!(session.has_heard_a_later_one(), tells, "{stamp}");
            assert_eq!(session.ask_due().is_some(), tells, "{stamp}");
        }
    }

    /// Returns once the member's endpoint is closed, by when it holds no connection.
    async fn endpoint_closed(member: &Member) {
        found_within(
            LEFT_WITHIN,
            "closed endpoint of the member that left",
            async || member.endpoint.is_closed().then_some(()),
        )
        .await
        .or_fail_the_test();
    }

    #[tokio::test]
    async fn doubled_key_decision_8_a_superseded_member_closes_its_connections_keeps_its_inbox_and_departs_neither_then_nor_at_its_stop()
     {
        let scratch = Scratch::new("left").await;
        let mut doubled = BesideAnotherSession::started(&scratch).await;
        let friend = client_of_the_card_reaching(SECOND_SEED, &doubled.member).await;
        friend
            .send_transfer(
                endpoint_id(&card(FIRST_SEED)).unwrap(),
                message_to(FIRST_SEED, SECOND_HANDLE),
            )
            .await
            .unwrap();

        doubled.hears(presence_of_the_later).await;
        doubled.clock.move_forward(SPEC_HEARD_OVER);
        doubled.hears(presence_of_the_later).await;
        next_recorded(&mut doubled.events, SUPERSEDED)
            .await
            .or_fail_the_test();
        endpoint_closed(&doubled.member).await;
        doubled.witness.loses_the_neighbor(FIRST_SEED).await;
        let kept = inbox_frames(&doubled.member, 1).await;
        let stopped = Stopping::begun(&scratch, doubled.member.node)
            .await
            .exits_at_once()
            .await;

        assert_eq!(kept[0]["body"], message_to(FIRST_SEED, SECOND_HANDLE).body);
        let steps: Vec<&str> = stopped.iter().map(|(name, _fields)| *name).collect();
        assert_eq!(
            steps,
            [
                "process.claimed",
                "process.input_ended",
                "process.lock_released",
                "process.held_connections_dropped",
                DEPARTURE_WAIT_OVER,
            ]
        );
        let since: Vec<RecordedEvent> =
            std::iter::from_fn(|| doubled.events.try_recv().ok()).collect();
        assert!(
            since.iter().all(|(name, _fields)| {
                ![PAYLOAD_BROADCAST, BROADCAST_FAILED, TOPIC_CLOSED].contains(name)
            }),
            "{since:?}"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_8_a_member_superseded_before_its_handle_is_assigned_still_gets_it_and_announces_nothing()
     {
        let scratch = Scratch::new("early").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let (record, mut events) = recorded_events();
        let (endpoint, starting) = spawn_member(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_clock(frozen_clock(FROZEN_CLOCK_MS))
                .with_monotonic(clock.monotonic())
                .with_report(record),
        )
        .await;
        let witness = Witness::joined_through(WITNESS_SEED, None, &endpoint).await;
        joined_and_asked_for_presence(&mut events).await;

        for seq in [FROZEN_CLOCK_MS + 1, FROZEN_CLOCK_MS + 2] {
            witness
                .broadcast_as(FIRST_SEED, presence_of_the_later(seq))
                .await;
            presence_dropped(&mut events, seq).await;
            clock.move_forward(SPEC_HEARD_OVER);
        }
        let member = answered_within(PAYLOAD_WAIT, "start of the superseded member", starting)
            .await
            .or_fail_the_test()
            .unwrap();

        assert!(member.node.is_superseded());
        assert_eq!(member.node.own_handle().as_str(), FIRST_HANDLE);
        let since: Vec<RecordedEvent> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        assert_eq!(
            broadcasts_of(&since, PRESENCE_KIND),
            Vec::<crate::event::EventFields>::new()
        );
        drop(scratch);
    }

    /// The time every clock of a run of members reads, each with an offset of its own, moved by the test alone.
    #[derive(Clone)]
    struct World(Arc<AtomicU64>);

    impl World {
        fn standing_at(milliseconds: u64) -> Self {
            Self(Arc::new(AtomicU64::new(milliseconds)))
        }

        /// A clock that reads the world's time and the offset.
        fn clock(&self, offset_ms: i64) -> Clock {
            let now = Arc::clone(&self.0);
            Arc::new(move || {
                now.load(Ordering::SeqCst)
                    .checked_add_signed(offset_ms)
                    .unwrap()
            })
        }

        fn passes(&self, milliseconds: u64) {
            self.0.fetch_add(milliseconds, Ordering::SeqCst);
        }
    }

    /// How many hosts the sessions of a run join through: one they share, or one of its own for each, linked to each other.
    #[derive(Debug, Clone, Copy)]
    enum Hosts {
        One,
        Two,
    }

    /// A member of a run, joined through the hosts at the addresses.
    async fn joined(
        scratch: &Scratch,
        plan: MemberPlan,
        hosts: &[(u8, iroh::EndpointAddr)],
        files_index: u8,
    ) -> Member {
        let seeds: Vec<u8> = hosts.iter().map(|(seed, _address)| *seed).collect();
        let addresses: Vec<_> = hosts
            .iter()
            .map(|(_seed, address)| address.clone())
            .collect();
        member_reaching_all(scratch, plan.with_hosts(&seeds), &addresses, files_index).await
    }

    const OLDER_FILES: u8 = 201;
    const NEWER_FILES: u8 = 202;
    const SESSION_STARTED_WITHIN: Duration = Duration::from_secs(20);
    /// The longest a later Presence takes where a returned session has lost its one gossip link: the 15 s of silence, a rebind of 3.7 s, and as long again on a machine that runs other tests beside it.
    const HEARD_AFTER_A_LOST_LINK_WITHIN: Duration = Duration::from_secs(38);

    /// Runs a member's session, a third member and, two hours of the world later, a second session of the member's key, and requires the older to leave and the third's next message to reach the newer, which stays.
    async fn the_older_gives_way(tag: &str, hosts: Hosts, older_offset_ms: i64) {
        let scratch = Scratch::new(tag).await;
        let world = World::standing_at(FROZEN_CLOCK_MS);
        let plan =
            |seed, handle, public| MemberPlan::new(seed, handle, public).with_clock(world.clock(0));
        let first_host = joined(&scratch, plan(HOST_SEED, "hosta", b"{}"), &[], HOST_SEED).await;
        let to_the_first = (HOST_SEED, first_host.endpoint.addr());
        let second_host = match hosts {
            Hosts::One => None,
            Hosts::Two => Some(
                joined(
                    &scratch,
                    plan(SECOND_HOST_SEED, "hostb", b"{}"),
                    std::slice::from_ref(&to_the_first),
                    SECOND_HOST_SEED,
                )
                .await,
            ),
        };
        let to_the_newers_host = second_host.as_ref().map_or_else(
            || to_the_first.clone(),
            |host| (SECOND_HOST_SEED, host.endpoint.addr()),
        );
        let (older_record, mut older_events) = recorded_events();
        let older = joined(
            &scratch,
            plan(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                .with_clock(world.clock(older_offset_ms))
                .with_report(older_record),
            std::slice::from_ref(&to_the_first),
            OLDER_FILES,
        )
        .await;
        let third = joined(
            &scratch,
            plan(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
            &[to_the_first, to_the_newers_host.clone()],
            FIRST_SEED,
        )
        .await;
        listed_within(&third, SECOND_SEED, SESSION_STARTED_WITHIN)
            .await
            .or_fail_the_test();
        third
            .node
            .send(SECOND_HANDLE, "while there is one")
            .await
            .unwrap();
        world.passes(2 * HOUR_MS);

        let newer = joined(
            &scratch,
            plan(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC),
            &[to_the_newers_host],
            NEWER_FILES,
        )
        .await;
        let left = next_recorded_meeting(
            &mut older_events,
            SUPERSEDED,
            |_fields| true,
            SESSION_STARTED_WITHIN,
        )
        .await
        .or_fail_the_test();
        endpoint_closed(&older).await;
        third
            .node
            .send(SECOND_HANDLE, "once the older has left")
            .await
            .unwrap();

        assert!(older.node.is_superseded());
        assert!(!newer.node.is_superseded());
        assert!(
            left.contains(&(
                "successor_joined",
                serde_json::Value::from(FROZEN_CLOCK_MS + 2 * HOUR_MS)
            )),
            "{left:?}"
        );
        assert_eq!(
            inbox_frames(&older, 1).await[0]["body"],
            "while there is one"
        );
        assert_eq!(
            inbox_frames(&newer, 1).await[0]["body"],
            "once the older has left"
        );
        drop(scratch);
    }

    const HOUR_AHEAD_MS: i64 = HOUR_MS.cast_signed();
    /// How far the clock of an older session runs ahead, so that all it says is stamped above the first words of the newer.
    const MINUTE_AHEAD_MS: i64 = 60_000;

    #[tokio::test]
    async fn doubled_key_decision_11_a_third_goes_on_listing_the_newer_session_when_the_older_is_told_to_stop()
     {
        let scratch = Scratch::new("stop-beside-newer").await;
        let world = World::standing_at(FROZEN_CLOCK_MS);
        let plan =
            |seed, handle, public| MemberPlan::new(seed, handle, public).with_clock(world.clock(0));
        let host = joined(&scratch, plan(HOST_SEED, "hosta", b"{}"), &[], HOST_SEED).await;
        let to_the_host = [(HOST_SEED, host.endpoint.addr())];
        let third = joined(
            &scratch,
            plan(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC),
            &to_the_host,
            SECOND_SEED,
        )
        .await;
        let (record, mut events) = recorded_events();
        let clock = StandingClock::standing_an_hour_ahead();
        let (older, _waited) = tokio::join!(
            joined(
                &scratch,
                plan(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_clock(world.clock(MINUTE_AHEAD_MS))
                    .with_monotonic(clock.monotonic())
                    .with_report(record),
                &to_the_host,
                OLDER_FILES,
            ),
            clock.moved_by_the_span_a_waiter_waits("the observer wait", SPEC_OBSERVER_WAIT),
        );
        listed_within(&third, FIRST_SEED, SESSION_STARTED_WITHIN)
            .await
            .or_fail_the_test();
        world.passes(2 * HOUR_MS);

        let newer = joined(
            &scratch,
            plan(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
            &to_the_host,
            NEWER_FILES,
        )
        .await;
        let address_of_the_newer = newer.endpoint.wire_addr();
        let lists_the_newer = |peer: &crate::peers::Peer| {
            peer.status == Status::Online && peer.addr.as_ref() == Some(&address_of_the_newer)
        };
        entry_meeting_within(
            &third,
            FIRST_SEED,
            "newer session listed by the third member",
            lists_the_newer,
            HEARD_AFTER_A_LOST_LINK_WITHIN,
        )
        .await
        .or_fail_the_test();
        next_recorded_meeting(
            &mut events,
            PAYLOAD_ACCEPTED,
            |fields| {
                names_payload(
                    fields,
                    PRESENCE_REQUEST_KIND,
                    FIRST_SEED,
                    FROZEN_CLOCK_MS + 2 * HOUR_MS,
                )
            },
            SESSION_STARTED_WITHIN,
        )
        .await
        .or_fail_the_test();
        Stopping::begun(&scratch, older.node)
            .await
            .exits_at_once()
            .await;
        let _client = attached_client(&newer).await;

        entry_meeting_within(
            &third,
            FIRST_SEED,
            "newer session still listed by the third member at its next word",
            |peer| peer.attached && lists_the_newer(peer),
            HEARD_AFTER_A_LOST_LINK_WITHIN,
        )
        .await
        .or_fail_the_test();
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_11_the_older_of_two_sessions_on_one_host_leaves_and_a_third_reaches_the_newer()
     {
        the_older_gives_way("one-host", Hosts::One, 0).await;
    }

    #[tokio::test]
    async fn doubled_key_decision_11_the_older_of_two_sessions_on_two_hosts_leaves_and_a_third_reaches_the_newer()
     {
        the_older_gives_way("two-hosts", Hosts::Two, 0).await;
    }

    #[tokio::test]
    async fn doubled_key_decision_11_an_older_session_whose_clock_is_an_hour_ahead_leaves_and_a_third_reaches_the_newer()
     {
        the_older_gives_way("ahead", Hosts::One, HOUR_AHEAD_MS).await;
    }

    #[tokio::test]
    async fn doubled_key_decision_11_an_older_session_whose_clock_is_an_hour_behind_leaves_and_a_third_reaches_the_newer()
     {
        the_older_gives_way("behind", Hosts::One, -HOUR_AHEAD_MS).await;
    }

    /// Kills a session whose clock is that far from everybody's, starts the next one of its card with everybody's clock, and requires the third member to hold the next one, and to take its later words, as soon as after a restart.
    async fn the_next_session_is_accepted_after_a_dead_one(tag: &str, dead_offset_ms: i64) {
        let scratch = Scratch::new(tag).await;
        let world = World::standing_at(FROZEN_CLOCK_MS);
        let third = joined(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_clock(world.clock(0)),
            &[],
            FIRST_SEED,
        )
        .await;
        let to_the_third = (FIRST_SEED, third.endpoint.addr());
        let session = |offset_ms| {
            MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                .with_clock(world.clock(offset_ms))
        };
        let dead = MemberOnItsOwnRuntime::start(
            &scratch,
            session(dead_offset_ms).with_hosts(&[FIRST_SEED]),
            vec![to_the_third.clone()],
        )
        .await;
        listed_within(&third, SECOND_SEED, SESSION_STARTED_WITHIN)
            .await
            .or_fail_the_test();
        let dead = dead.vanish().await;
        world.passes(1);

        let next = joined(
            &scratch,
            session(0),
            std::slice::from_ref(&to_the_third),
            NEWER_FILES,
        )
        .await;
        let next_address = next.endpoint.wire_addr();
        entry_meeting_within(
            &third,
            SECOND_SEED,
            "next session of the card held by the third member",
            |peer| peer.addr.as_ref() == Some(&next_address),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        let _client = attached_client(&next).await;
        entry_meeting_within(
            &third,
            SECOND_SEED,
            "later Presence of the next session taken by the third member",
            |peer| peer.attached && peer.status == Status::Online,
            HEARD_AFTER_A_LOST_LINK_WITHIN,
        )
        .await
        .or_fail_the_test();

        assert!(!next.node.is_superseded());
        dead.forget().await;
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_11_the_successor_of_a_dead_session_whose_clock_was_an_hour_ahead_is_accepted_as_after_a_restart()
     {
        the_next_session_is_accepted_after_a_dead_one("dead-ahead", HOUR_AHEAD_MS).await;
    }

    #[tokio::test]
    async fn doubled_key_decision_11_the_successor_of_a_dead_session_whose_clock_was_an_hour_behind_is_accepted_as_after_a_restart()
     {
        the_next_session_is_accepted_after_a_dead_one("dead-behind", -HOUR_AHEAD_MS).await;
    }

    const PAYLOADS_A_NEIGHBOR_ANSWERS: u64 = 40;

    #[tokio::test]
    async fn doubled_key_decision_9_gossip_gives_a_member_none_of_its_own_broadcasts_back() {
        let scratch = Scratch::new("own-broadcast").await;
        let (member, mut sender) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
            None,
        )
        .await;
        let mut neighbor = Witness::joined_through(MARKER_SEED, None, &member.endpoint).await;
        neighbor.joins_through(sender.endpoint()).await;
        neighbor.neighbored_by(WITNESS_SEED).await;
        let mut given_back = Vec::new();

        for seq in 1..=PAYLOADS_A_NEIGHBOR_ANSWERS {
            sender
                .broadcast_as(WITNESS_SEED, presence_request_from(WITNESS_SEED, seq))
                .await;
            neighbor
                .payload_where(PAYLOAD_WAIT, |payload| {
                    let facts = payload.facts();
                    facts.signer == card(WITNESS_SEED) && facts.stamp == PayloadStamp::Seq(seq)
                })
                .await
                .or_fail_the_test();
            neighbor
                .broadcast_as(MARKER_SEED, presence_request_from(MARKER_SEED, seq))
                .await;
            sender
                .payload_where(PAYLOAD_WAIT, |payload| {
                    let facts = payload.facts();
                    if facts.signer == card(WITNESS_SEED) {
                        given_back.push(facts.stamp);
                    }
                    facts.signer == card(MARKER_SEED) && facts.stamp == PayloadStamp::Seq(seq)
                })
                .await
                .or_fail_the_test();
        }

        assert_eq!(given_back, []);
        drop(scratch);
    }
}
