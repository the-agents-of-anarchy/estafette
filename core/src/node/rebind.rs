//! The rebind of spec 3.8 and D46: when a member falls deaf or its join gains no neighbor, the rebind itself, and the member join loop after it.

use std::collections::BTreeSet;
use std::future::Future;
use std::num::NonZeroUsize;
use std::ops::ControlFlow;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use iroh::{EndpointAddr, EndpointId, RelayUrl, TransportAddr};
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::clock::{MonotonicTime, WorldInstant, before_deadline, later_by, paused_for};
use crate::event::{Event, GossipEvent, StateEvent, TransportEvent};
use crate::net::direct::DirectHost;
use crate::net::endpoint::{Binding, CounterSnapshot, NodeEndpoint, RebindCause, SnapshotMoment};
use crate::net::gossip::NetworkTopic;
use crate::net::placement::EndpointNotBound;
use crate::net::relay_check::{RelayCheck, RelayFailure};
use crate::node::addresses::endpoint_id;
use crate::node::direct_requests::DirectAnswer;
use crate::node::known_hosts::{KnownHostAddress, seed_lookup_with_known_hosts};
use crate::node::presence::{
    LoopEvent, PresenceLoop, home_relay_changes, own_address_changes, record_counters, serve,
    snapshot_due_after,
};
use crate::node::relay_loss::{
    LOOK_BESIDE_THE_LOOP_BOUND, RelayLossWatch, RelaySaying, RelayWord, look_at, record_looks,
};
use crate::payload::OpenedPayload;
use crate::peers::{Effect, Status};
use crate::stream_items::join_all;
use crate::wire::{self, Addr, IntroduceAck};

/// Silence after which a member that knows a host is deaf and rebinds (spec:781, spec:1016, D46).
pub(super) const DEAF_TIMEOUT: Duration = Duration::from_secs(15);
/// The least time between any two rebinds (spec:781, spec:786, spec:1017).
const REBIND_INTERVAL: Duration = Duration::from_secs(20);
/// How long the look before a rebind waits for the known hosts' relays to answer as relays: a name lookup, TCP, TLS and the relay's own answer, about four round trips (decision 7 of `spec/members-without-a-host.md`).
const REBIND_LOOK_BOUND: Duration = Duration::from_millis(3000);
/// The time between two looks at whether a rebind held back may go ahead (decision 2 of `spec/members-without-a-host.md`).
const HELD_REBIND_LOOK_INTERVAL: Duration = Duration::from_millis(5000);
/// How long after a rebind's join the member waits for a member neighbor before asking to join the members (spec:782, spec:1020).
const MEMBER_JOIN_WAIT: Duration = Duration::from_millis(1500);
/// The time between two asks to join the members (spec:782, spec:1021).
const MEMBER_JOIN_INTERVAL: Duration = Duration::from_millis(3000);
/// The most asks to join the members after one rebind (spec:782, spec:1012).
const MEMBER_JOIN_TRIES: u32 = 10;
/// How long a rebind waits before it tries again to bind the port chosen for the member, still held (`spec/member-wishes.md` decision 8).
const PORT_RETRY_INTERVAL: Duration = Duration::from_millis(1000);

/// The longest a rebind waits for the router of its old endpoint: past the 3 s an unanswered dial keeps one, after which the old ports are free again, and short of the 5 s a send may take to connect, so one called at a wake still finds time to dial.
const OLD_ROUTER_WAIT: Duration = Duration::from_millis(3200);

/// When this member is due to rebind, in the world's time, so that a silence the machine slept through counts: after the deaf timeout of silence or at a join that gained no neighbor, never sooner than the rebind interval after the last rebind (spec 3.8, D46).
struct RebindSchedule {
    silent_since: WorldInstant,
    unjoined_since: Option<WorldInstant>,
    last_rebind: Option<WorldInstant>,
}

impl RebindSchedule {
    /// The schedule of a member that has heard nothing since it subscribed.
    const fn new(subscribed: WorldInstant) -> Self {
        Self {
            silent_since: subscribed,
            unjoined_since: None,
            last_rebind: None,
        }
    }

    /// Notes a gossip payload heard.
    const fn heard(&mut self, now: WorldInstant) {
        self.silent_since = now;
    }

    /// Notes that the topic's join gained no neighbor within the join timeout.
    const fn join_timed_out(&mut self, now: WorldInstant) {
        self.unjoined_since = Some(now);
    }

    /// Notes that the topic reported joined.
    const fn joined(&mut self) {
        self.unjoined_since = None;
    }

    /// Notes a rebind, whose fresh topic has not joined yet.
    const fn rebound(&mut self, now: WorldInstant) {
        self.last_rebind = Some(now);
        self.unjoined_since = None;
    }

    /// When the next rebind is due and why: after the deaf timeout of silence or at a join that gained no neighbor, never sooner than the rebind interval after the last rebind.
    fn next_rebind(&self) -> (WorldInstant, RebindCause) {
        let deaf_at = self.silent_since.later_by(DEAF_TIMEOUT);
        let (triggered_at, cause) = match self.unjoined_since {
            Some(unjoined) if unjoined < deaf_at => (unjoined, RebindCause::JoinGainedNoNeighbor),
            Some(_) | None => (deaf_at, RebindCause::Deaf),
        };
        let due = self.last_rebind.map_or(triggered_at, |last| {
            triggered_at.max(last.later_by(REBIND_INTERVAL))
        });
        (due, cause)
    }
}

/// The member join loop of spec 3.8 after a rebind: when the next ask to join the members is due, and how many asks are left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemberJoins {
    Idle,
    AwaitingRebindJoin,
    Asking { next: Instant, asks_left: u32 },
}

impl MemberJoins {
    /// Starts the member join wait when the topic of a rebind reports joined.
    fn joined(&mut self, now: Instant) {
        if *self == Self::AwaitingRebindJoin {
            *self = Self::Asking {
                next: later_by(now, MEMBER_JOIN_WAIT),
                asks_left: MEMBER_JOIN_TRIES,
            };
        }
    }

    /// When the next ask is due, if one is.
    const fn next_ask(&self) -> Option<Instant> {
        match self {
            Self::Asking { next, .. } => Some(*next),
            Self::Idle | Self::AwaitingRebindJoin => None,
        }
    }

    /// Counts an ask and schedules the next one the member join interval later, or stops after the member join tries.
    fn asked(&mut self, now: Instant) {
        *self = match *self {
            Self::Asking { asks_left, .. } => asks_left
                .checked_sub(1)
                .filter(|left| *left > 0)
                .map_or(Self::Idle, |left| Self::Asking {
                    next: later_by(now, MEMBER_JOIN_INTERVAL),
                    asks_left: left,
                }),
            Self::Idle | Self::AwaitingRebindJoin => Self::Idle,
        };
    }
}

/// A look at the relays under way beside the loop, its words in a mutex nobody locks, since the loop is shared between threads and a question under way may not be.
struct Look {
    began_at: WorldInstant,
    words: Mutex<Pin<Box<dyn Future<Output = Vec<RelayWord>> + Send>>>,
}

/// What a look that has ended found.
pub(super) struct EndedLook {
    began_at: WorldInstant,
    words: Vec<RelayWord>,
}

/// What the rebind of spec 3.8 keeps between wakes: when it is due, the look under way, the last look that held it back, the member join loop after it and the relay probe.
pub(super) struct Rebinding {
    schedule: RebindSchedule,
    look: Option<Look>,
    held_back_at: Option<WorldInstant>,
    member_joins: MemberJoins,
    probe_relay: RelayCheck,
}

impl Rebinding {
    /// The rebind state of a member that has heard nothing since it subscribed.
    pub(super) const fn new(subscribed: WorldInstant, probe_relay: RelayCheck) -> Self {
        Self {
            schedule: RebindSchedule::new(subscribed),
            look: None,
            held_back_at: None,
            member_joins: MemberJoins::Idle,
            probe_relay,
        }
    }

    /// Notes a gossip payload heard, after which the member is deaf no more and no rebind is held back, but for a report that a card is unreachable, which members cut off together tell each other as long as they send in vain.
    pub(super) const fn heard(&mut self, payload: &OpenedPayload, now: WorldInstant) {
        match payload {
            OpenedPayload::Presence(_)
            | OpenedPayload::Departure(_)
            | OpenedPayload::Infrastructure(_)
            | OpenedPayload::PresenceRequest(_) => {
                self.schedule.heard(now);
                self.held_back_at = None;
            }
            OpenedPayload::Unreachable(_) => {}
        }
    }

    /// Notes that the look at `looked_at` held the rebind back.
    const fn held_back(&mut self, looked_at: WorldInstant) {
        self.held_back_at = Some(looked_at);
    }

    /// Whether a rebind is held back.
    const fn is_holding_back(&self) -> bool {
        self.held_back_at.is_some()
    }

    /// When a rebind held back is looked at again, if one is.
    fn next_look(&self) -> Option<WorldInstant> {
        self.held_back_at
            .map(|looked_at| looked_at.later_by(HELD_REBIND_LOOK_INTERVAL))
    }

    /// Waits for the look under way to end and takes what it found, or waits forever when none is.
    pub(super) async fn look_ended(&mut self) -> EndedLook {
        let Some(look) = &mut self.look else {
            return std::future::pending().await;
        };
        let words = look.words.get_mut().await;
        let began_at = look.began_at;
        self.look = None;
        EndedLook { began_at, words }
    }

    /// Whether a look at every relay is under way.
    pub(super) const fn is_looking(&self) -> bool {
        self.look.is_some()
    }

    /// Ends the look under way, if one is, asking its relays no more.
    pub(super) fn end_look(&mut self) {
        self.look = None;
    }

    /// Notes that the topic reported joined, starting the member join wait when the join was a rebind's.
    pub(super) fn joined(&mut self, now: Instant) {
        self.schedule.joined();
        self.member_joins.joined(now);
    }

    /// Notes that the topic's join gained no neighbor within the join timeout.
    pub(super) const fn join_timed_out(&mut self, now: WorldInstant) {
        self.schedule.join_timed_out(now);
    }

    /// When the next rebind is due and why, for a member that may rebind.
    pub(super) fn next_rebind(&self) -> (WorldInstant, RebindCause) {
        self.schedule.next_rebind()
    }

    /// When the next ask to join the members is due, if one is.
    pub(super) const fn next_ask(&self) -> Option<Instant> {
        self.member_joins.next_ask()
    }

    /// Notes a rebind: the next one waits the rebind interval, no look is under way, none is held back, and the fresh topic's join is awaited.
    pub(super) fn rebound(&mut self, now: WorldInstant) {
        self.schedule.rebound(now);
        self.look = None;
        self.held_back_at = None;
        self.member_joins = MemberJoins::AwaitingRebindJoin;
    }

    /// Stops the asks to join the members.
    pub(super) const fn stop_asking(&mut self) {
        self.member_joins = MemberJoins::Idle;
    }

    /// Counts an ask to join the members made at `now`.
    pub(super) fn asked(&mut self, now: Instant) {
        self.member_joins.asked(now);
    }
}

impl PresenceLoop {
    /// Whether this member may rebind: it is not stopping, knows a host and is not on loopback alone, since silence in a network without a host means that nobody else is there, whatever host the member learns while it runs (`spec/network-on-one-machine.md` decision 5).
    pub(super) fn may_rebind(&self) -> bool {
        !self.state.is_stopping()
            && !self.endpoint.is_on_loopback_alone()
            && !self.known_hosts.is_empty()
    }

    /// Whether a rebind is due and not held back, so that the endpoint to go on with is still to come.
    pub(super) fn is_rebind_due(&self) -> bool {
        let (due, _cause) = self.rebinding.next_rebind();
        self.may_rebind() && !self.rebinding.is_holding_back() && due <= self.monotonic.world_now()
    }

    /// When this member next rebinds or looks at whether it may, and why: while another member is a gossip neighbor a rebind held back waits for its next look, and a look under way for its end; none for a member that may not rebind.
    pub(super) fn next_rebind(&self) -> Option<(WorldInstant, RebindCause)> {
        if !self.may_rebind() {
            return None;
        }
        let (due, cause) = self.rebinding.next_rebind();
        if self.member_neighbors().is_none() {
            return Some((due, cause));
        }
        if self.rebinding.is_looking() {
            return None;
        }
        let next_look = self.rebinding.next_look();
        Some((next_look.map_or(due, |look| look.max(due)), cause))
    }

    /// Rebinds by spec 3.8, asking the relays while the old endpoint closes, and goes on as the loop on the fresh endpoint, stopping when no endpoint or topic comes of it, or begins a look at the relays while another member is a gossip neighbor; does neither once a stop has begun.
    pub(super) async fn rebind(
        mut self: Box<Self>,
        cause: RebindCause,
    ) -> ControlFlow<(), Box<Self>> {
        if self.state.is_stopping() {
            return ControlFlow::Continue(self);
        }
        if self.member_neighbors().is_some() {
            self.rebinding.look = Some(Look {
                began_at: self.monotonic.world_now(),
                words: Mutex::new(Box::pin(self.look_before_a_rebind())),
            });
            return ControlFlow::Continue(self);
        }
        let probing = self.look_before_a_rebind();
        let state = Arc::clone(&self.state);
        let probed_unless_stopped = async {
            tokio::select! {
                probed = probing => probed,
                () = state.membership_ended() => Vec::new(),
            }
        };
        let ((), probed) = tokio::join!(self.close_for_rebind(cause), probed_unless_stopped);
        record_looks(&self.endpoint, &probed);
        self.judge_the_relays_by(probed);
        self.rejoin_on_a_fresh_endpoint().await
    }

    /// Judges the relays by what the look found, then rebinds when a relay answered it and was not lost since, or no other member is a gossip neighbor any more, and holds the rebind back otherwise; does neither when the member may not rebind or has been heard since the look began, so that no rebind is due.
    pub(super) async fn take_look(
        mut self: Box<Self>,
        EndedLook { began_at, words }: EndedLook,
    ) -> ControlFlow<(), Box<Self>> {
        let news = self.judge_the_relays_by(words.clone());
        self.have_the_relay_map_follow_the_hosts().await;
        let (due, cause) = self.rebinding.next_rebind();
        if !self.may_rebind() || self.monotonic.world_now() < due {
            record_looks(&self.endpoint, &news);
            return ControlFlow::Continue(self);
        }
        let a_relay_answered = self.has_an_answer_that_stands(&words);
        match self.member_neighbors() {
            Some(member_neighbors) if !a_relay_answered => {
                record_looks(&self.endpoint, &news);
                if !self.rebinding.is_holding_back() {
                    (self.report)(TransportEvent::RebindHeld { member_neighbors }.into());
                }
                self.rebinding.held_back(began_at);
                ControlFlow::Continue(self)
            }
            Some(_) | None => {
                self.close_for_rebind(cause).await;
                record_looks(&self.endpoint, &words);
                self.rejoin_on_a_fresh_endpoint().await
            }
        }
    }

    /// Records the rebind with the known hosts it skips and the endpoint's counters, counts the rebind interval from now, forgets the neighbors of the topic that ends, and closes the endpoint, every send from here on waiting for the fresh one.
    async fn close_for_rebind(&mut self, cause: RebindCause) {
        (self.report)(
            TransportEvent::Rebinding {
                cause,
                doctor: self.doctor.clone(),
            }
            .into(),
        );
        self.record_skipped_known_hosts();
        self.record_state(SnapshotMoment::Rebind);
        self.rebinding.rebound(self.monotonic.world_now());
        self.life_questions
            .begin_a_turn(self.monotonic.now(), self.state.words_taken());
        self.unjudged
            .extend(std::mem::take(&mut self.neighbors).left_by_the_topic());
        self.client.begin_rebind();
        self.close_endpoint().await;
    }

    /// Strips the relays that are down from the other members' addresses and joins the topic again on a fresh endpoint, stopping the loop when no endpoint or topic comes of it.
    async fn rejoin_on_a_fresh_endpoint(self: Box<Self>) -> ControlFlow<(), Box<Self>> {
        let down = self.relays_down();
        self.strip_relays_from_members(&down);
        let mut rebound = self.on_a_fresh_endpoint().await?;
        rebound.leave_queued_failures_unjudged();
        rebound.strip_relays_from_queued_addresses(&down);
        let hosts = rebound.known_hosts.addresses();
        rebound.seed_lookup_recording_each_entry(&hosts);
        let bootstrap = rebound.bootstrap_nodes(&hosts);
        record_counters(
            SnapshotMoment::Rebound,
            rebound.endpoint.endpoint(),
            &rebound.gossip,
            &*rebound.report,
        );
        rebound.watch_fresh_endpoint();
        rebound.subscribe_through(bootstrap).await
    }

    /// Lets go of the closed endpoint with everything here that keeps its sockets, binds a fresh one where the old one was placed with every relay in use, and serves it with a fresh gossip instance, stopping the loop when none is bound.
    async fn on_a_fresh_endpoint(mut self: Box<Self>) -> ControlFlow<(), Box<Self>> {
        let known_relays = self.known_relays();
        self.client.release_endpoint().await;
        drop(self.router);
        drop(self.gossip);
        let binding = self.endpoint.released().await;
        binding.hold_relays_in_use(&self.known_hosts.relays());
        let bound = bound_once_its_port_is_free(
            &binding,
            &known_relays,
            &*self.monotonic,
            &*self.report,
            &mut self.snapshot_due,
        )
        .await;
        self.endpoint = match bound {
            Ok(endpoint) => endpoint,
            Err(failure) => {
                (self.report)(TransportEvent::RebindFailed(failure).into());
                self.client.wind_down();
                return ControlFlow::Break(());
            }
        };
        self.client.follow(self.endpoint.endpoint().clone());
        (self.router, self.gossip) = serve(&self.endpoint, &self.keys, &self.state);
        ControlFlow::Continue(self)
    }

    /// Records each configured host this rebind leaves out because its id does not parse or its relay is refused.
    fn record_skipped_known_hosts(&self) {
        for skipped in self.known_hosts.skipped() {
            (self.report)(TransportEvent::KnownHostSkipped(skipped).into());
        }
    }

    /// Asks the gossip layer to join the Online and Unreachable members, stopping the asks when there are none or one of them is a gossip neighbor already.
    pub(super) async fn ask_members_to_join(&mut self) {
        let members = self.other_members();
        if members.is_empty() || self.neighbors.count_among(&members).is_some() {
            self.rebinding.stop_asking();
            return;
        }
        let now = self.monotonic.now();
        if let Err(failure) = self.topic.join_through(members).await {
            (self.report)(GossipEvent::TopicFailed(failure).into());
        }
        self.rebinding.asked(now);
    }

    /// The node ids of the other members present: the Online peers, then the Unreachable ones.
    fn other_members(&self) -> Vec<EndpointId> {
        let mut members = self.peers_with_status(|status| status == Status::Online);
        members
            .extend(self.peers_with_status(|status| matches!(status, Status::Unreachable { .. })));
        members
    }

    /// How many other members are gossip neighbors, none when no member is.
    fn member_neighbors(&self) -> Option<NonZeroUsize> {
        self.neighbors.count_among(&self.other_members())
    }

    /// The node ids of the peers whose status is `wanted`.
    pub(super) fn peers_with_status(&self, is_wanted: impl Fn(Status) -> bool) -> Vec<EndpointId> {
        let now_ms = self.state.now_ms();
        self.state.rows.read(|table| {
            table
                .peers(now_ms)
                .filter(|peer| is_wanted(peer.status))
                .filter_map(|peer| endpoint_id(&peer.card))
                .collect()
        })
    }

    /// Closes the endpoint with the direct listener and the gossip instance on it, and with them every connection, recording a shutdown that failed or ran past its bound.
    pub(super) async fn close_endpoint(&self) {
        if let Err(failure) = self
            .router
            .shut_down_within(OLD_ROUTER_WAIT, &*self.monotonic)
            .await
        {
            (self.report)(TransportEvent::RouterShutdownFailed(failure).into());
        }
    }

    /// Takes each word on a relay, returning those that told something new.
    pub(super) fn judge_the_relays_by(&self, words: Vec<RelayWord>) -> Vec<RelayWord> {
        let now = self.monotonic.now();
        words
            .into_iter()
            .filter(|word| self.known_hosts.take_relay_word(word, now))
            .collect()
    }

    /// Whether a relay answered by one of the words and is in use still.
    fn has_an_answer_that_stands(&self, words: &[RelayWord]) -> bool {
        let known = self.known_hosts.relays();
        words.iter().any(|word| {
            word.says == RelaySaying::Answered
                && known.get(&word.relay).is_some_and(|known| known.is_in_use)
        })
    }

    /// Judges the relay by what a look at it found while it was down, recording what is new, and has the relay map follow at once.
    pub(super) async fn take_the_word_of_a_look(&self, word: RelayWord) {
        let news = self.judge_the_relays_by(vec![word]);
        record_looks(&self.endpoint, &news);
        self.have_the_relay_map_follow_the_hosts().await;
    }

    /// Begins every look at a relay that is due, each relay in a look of its own.
    pub(super) fn begin_due_relay_looks(&mut self) {
        let due = self
            .known_hosts
            .begin_due_looks(self.monotonic.now(), |relay| {
                self.relay_looks.is_looked_at(relay)
            });
        for relay in due {
            let look = self.look_at(relay.clone(), LOOK_BESIDE_THE_LOOP_BOUND);
            self.relay_looks.begin(relay, look);
        }
    }

    /// The relays of the known hosts.
    fn known_relays(&self) -> BTreeSet<RelayUrl> {
        self.known_hosts.relays().into_keys().collect()
    }

    /// The relays of the known hosts that are down.
    fn relays_down(&self) -> BTreeSet<RelayUrl> {
        self.known_hosts
            .relays()
            .into_iter()
            .filter(|(_, known)| !known.is_in_use)
            .map(|(relay, _)| relay)
            .collect()
    }

    /// Asks every relay of the known hosts at once whether it answers before the bound of the look before a rebind, waiting as long for a look already under way at a relay in place of a second one.
    fn look_before_a_rebind(
        &self,
    ) -> impl Future<Output = Vec<RelayWord>> + Send + 'static + use<> {
        let looks: Vec<_> = self
            .known_relays()
            .into_iter()
            .map(|relay| {
                let under_way = self.relay_looks.word_awaited(&relay);
                let look = self.look_at(relay.clone(), REBIND_LOOK_BOUND);
                let monotonic = Arc::clone(&self.monotonic);
                let began_at = monotonic.now();
                async move {
                    let Some(under_way) = under_way else {
                        return look.await;
                    };
                    let deadline = later_by(began_at, REBIND_LOOK_BOUND);
                    before_deadline(&*monotonic, Some(deadline), under_way)
                        .await
                        .flatten()
                        .unwrap_or(RelayWord {
                            relay,
                            moment: began_at,
                            says: RelaySaying::Failed(RelayFailure::TimedOut),
                        })
                }
            })
            .collect();
        join_all(looks)
    }

    /// Asks the relay, on the way a node that knows every relay of the known hosts goes there, whether it answers as a relay before the node's clock reads the bound past now.
    fn look_at(
        &self,
        relay: RelayUrl,
        bound: Duration,
    ) -> impl Future<Output = RelayWord> + Send + 'static + use<> {
        look_at(
            relay,
            self.endpoint.web_proxy_to(&self.known_relays()),
            &self.rebinding.probe_relay,
            &self.monotonic,
            bound,
        )
    }

    /// Strips the relays found down from the lookup entry of every other member, recording each entry it changes.
    fn strip_relays_from_members(&self, down: &BTreeSet<RelayUrl>) {
        let now_ms = self.state.now_ms();
        let members: Vec<wire::WirePublicKey> = self
            .state
            .rows
            .read(|table| table.peers(now_ms).map(|peer| peer.card).collect());
        for card in members {
            let Some(address) = endpoint_id(&card).and_then(|id| self.endpoint.address_of(id))
            else {
                continue;
            };
            let stripped = without_relays(address.clone(), down);
            if stripped != address {
                self.endpoint.replace_address(stripped);
                self.record_lookup_of(&card);
            }
        }
    }

    /// Every event queued for the loop, in order.
    fn queued_events(&mut self) -> Vec<LoopEvent> {
        std::iter::from_fn(|| self.from_hosts.try_recv().ok()).collect()
    }

    /// Leaves each failure queued while the old endpoint still served unjudged, every other event queued as it was.
    fn leave_queued_failures_unjudged(&mut self) {
        for event in self.queued_events() {
            if let LoopEvent::Answered { answer } = &event
                && answer.failure().is_some()
            {
                self.leave_unjudged(answer);
            } else {
                self.state.hand_to_loop(event);
            }
        }
    }

    /// Strips the relays found down from every other member's address queued while the old endpoint still served, so no event the loop takes on the fresh one puts such a relay back; the address of a host or an observer, which no table lists, stays as sent.
    fn strip_relays_from_queued_addresses(&mut self, down: &BTreeSet<RelayUrl>) {
        let queued = self.queued_events();
        let now_ms = self.state.now_ms();
        let is_listed = |card: &wire::WirePublicKey| {
            self.state
                .rows
                .read(|table| table.handle_of(*card, now_ms).is_some())
        };
        for event in queued {
            self.state
                .hand_to_loop(event_without_relays(event, down, &is_listed));
        }
    }

    /// Gives each known host whose lookup entry holds no address its relay, recording each entry it seeds.
    fn seed_lookup_recording_each_entry(&self, hosts: &[KnownHostAddress]) {
        for card in seed_lookup_with_known_hosts(&self.endpoint, hosts) {
            self.record_lookup_of(&card);
        }
    }

    /// The nodes the join goes through: every known host, then every Online peer whose address the lookup holds.
    fn bootstrap_nodes(&self, hosts: &[KnownHostAddress]) -> Vec<EndpointId> {
        let mut bootstrap: Vec<EndpointId> = hosts.iter().map(|host| host.id).collect();
        bootstrap.extend(
            self.peers_with_status(|status| status == Status::Online)
                .into_iter()
                .filter(|peer| self.endpoint.address_of(*peer).is_some()),
        );
        bootstrap
    }

    /// Follows the fresh endpoint's own addresses and home relays, and starts the relay loss watch afresh.
    fn watch_fresh_endpoint(&mut self) {
        self.own_addresses = own_address_changes(self.endpoint.endpoint());
        self.relay_statuses = home_relay_changes(self.endpoint.endpoint());
        self.relay_loss = RelayLossWatch::default();
    }

    /// Subscribes to the topic through the nodes, stopping the loop when the join fails.
    async fn subscribe_through(
        mut self: Box<Self>,
        bootstrap: Vec<EndpointId>,
    ) -> ControlFlow<(), Box<Self>> {
        match NetworkTopic::join(
            &self.gossip,
            self.keys.clone(),
            self.owner,
            bootstrap,
            Arc::clone(&self.monotonic),
        )
        .await
        {
            Ok(topic) => {
                self.topic = topic;
                ControlFlow::Continue(self)
            }
            Err(failure) => {
                (self.report)(GossipEvent::TopicFailed(failure).into());
                ControlFlow::Break(())
            }
        }
    }
}

/// Binds the endpoint, trying again every port retry interval for as long as the port chosen for it is held, recording the wait once, and a snapshot of no counters whenever one falls due on the member's own schedule.
async fn bound_once_its_port_is_free(
    binding: &Binding,
    known_relays: &BTreeSet<RelayUrl>,
    monotonic: &dyn MonotonicTime,
    report: &(dyn Fn(Event) + Send + Sync),
    snapshot_due: &mut Instant,
) -> Result<NodeEndpoint, EndpointNotBound> {
    let mut wait_recorded = false;
    loop {
        let held = match binding.bind(known_relays).await {
            Err(EndpointNotBound::PortHeld(held)) => held,
            ended => return ended,
        };
        if !wait_recorded {
            report(
                TransportEvent::PortAwaited {
                    held,
                    retried_every: PORT_RETRY_INTERVAL,
                }
                .into(),
            );
            wait_recorded = true;
        }
        paused_for(monotonic, PORT_RETRY_INTERVAL).await;
        let now = monotonic.now();
        if now >= *snapshot_due {
            report(
                StateEvent::Counters(CounterSnapshot::without_endpoint(SnapshotMoment::Interval))
                    .into(),
            );
            *snapshot_due = snapshot_due_after(now);
        }
    }
}

/// The event with every member's address it carries less the relays found down, all else as it was: a member is a card the table lists, or one whose ack names its handle and so enters the table once the loop takes it.
fn event_without_relays(
    event: LoopEvent,
    down: &BTreeSet<RelayUrl>,
    is_listed: &impl Fn(&wire::WirePublicKey) -> bool,
) -> LoopEvent {
    match event {
        LoopEvent::Effects { effects } => LoopEvent::Effects {
            effects: effects
                .into_iter()
                .map(|effect| effect_without_relays(effect, down, is_listed))
                .collect(),
        },
        LoopEvent::Answered {
            answer:
                DirectAnswer::Introduce {
                    card,
                    words_taken_at_send,
                    told,
                    answer: Ok(ack),
                },
        } if ack.handle.is_some() || is_listed(&card) => LoopEvent::Answered {
            answer: DirectAnswer::Introduce {
                card,
                words_taken_at_send,
                told,
                answer: Ok(IntroduceAck {
                    addr: carried_address_without_relays(&ack.addr, down),
                    ..ack
                }),
            },
        },
        LoopEvent::Depart { .. }
        | LoopEvent::Answered {
            answer: DirectAnswer::Introduce { .. } | DirectAnswer::Probe { .. },
        } => event,
    }
}

/// The effect with the address it carries for a card the table lists less the relays found down, or as it was when it carries none.
fn effect_without_relays(
    effect: Effect,
    down: &BTreeSet<RelayUrl>,
    is_listed: &impl Fn(&wire::WirePublicKey) -> bool,
) -> Effect {
    match effect {
        Effect::ReplaceLookupEntry { card, addr } if is_listed(&card) => {
            Effect::ReplaceLookupEntry {
                card,
                addr: carried_address_without_relays(&addr, down),
            }
        }
        Effect::ReplaceLookupEntry { .. }
        | Effect::SendIntroduce(_)
        | Effect::DropHeldConnection(_)
        | Effect::SendProbe(_)
        | Effect::BroadcastUnreachable(_)
        | Effect::RequestPresence
        | Effect::AnnounceSelf => effect,
    }
}

/// The carried address less every relay found down.
fn carried_address_without_relays(addr: &Addr, down: &BTreeSet<RelayUrl>) -> Addr {
    Addr::from_endpoint_report(
        addr.relays()
            .iter()
            .map(|relay| relay.as_str().to_owned())
            .filter(|relay| !relay.parse().is_ok_and(|relay| down.contains(&relay))),
        addr.direct().iter().copied(),
    )
}

/// The address less every relay found down.
fn without_relays(address: EndpointAddr, down: &BTreeSet<RelayUrl>) -> EndpointAddr {
    EndpointAddr::from_parts(
        address.id,
        address
            .addrs
            .into_iter()
            .filter(|path| !matches!(path, TransportAddr::Relay(relay) if down.contains(relay))),
    )
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::BTreeSet;
    use std::num::NonZeroU64;
    use std::ops::ControlFlow;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, PoisonError};
    use std::time::Duration;

    use estafette_trace::Variable;
    use iroh::SecretKey;
    use iroh::dns::DnsResolver;
    use iroh::{EndpointAddr, EndpointId, RelayUrl, TransportAddr};
    use iroh_gossip::ALPN as GOSSIP_ALPN;
    use iroh_relay::tls::CaTlsConfig;
    use rustls::pki_types::CertificateDer;
    use tokio::sync::watch;
    use tokio::task::JoinHandle;
    use tokio::time::{Instant, timeout};

    use super::{EndedLook, MemberJoins, PresenceLoop, RebindSchedule};
    use crate::clock::{
        MILLIS_PER_SECOND, MonotonicClock, MonotonicTime, RuntimeClock, WorldInstant, later_by,
    };
    use crate::config::{Host, HostOrigin};
    use crate::dirs::scratch::private_directory_creator_of_this_process;
    use crate::errors::ErrorCode;
    use crate::event::{Event, EventFields, RunRecord, TransportEvent};
    use crate::net::direct::tests::register_recording_to;
    use crate::net::direct::tests::{
        INTERVAL_MOMENT, INTERVAL_SNAPSHOT_WITHIN, IROH_DOCUMENTED_CLOSE_LATENCY, PAYLOAD_ACCEPTED,
        REQUEST_SENT, SPEC_CONNECT_TIMEOUT, SPEC_DEAF_TIMEOUT, SPEC_PROBE_TIMEOUT,
        SPEC_STATE_SNAPSHOT_INTERVAL, START_MOMENT, STATE_COUNTERS,
        closed_within_the_documented_latency, counters_snapshot_one_interval_on,
        deadline_of_the_gossip_join_timeout, dropping_transport, field, test_salt, was_taken_at,
    };
    use crate::net::direct::{
        AckRefusal, ClientTimeouts, DirectClient, DirectError, DirectHost, DirectServer,
        HeldConnections,
    };
    use crate::net::endpoint::tests::{
        ROUTER_SHUTDOWN_FAILED_EVENT, addresses_looked_up, router_shutdown_left_at_its_bound_line,
        router_whose_shutdown_never_ends,
    };
    use crate::net::endpoint::{
        BoundEndpoint, DIRECT_ALPN, LocationHash, NodeEndpoint, RebindCause, SHUTDOWN_BOUND,
        StartedRouter, TransportRecord,
    };
    use crate::net::gossip::tests::{SPEC_JOIN_TIMEOUT, event_where};
    use crate::net::gossip::{GossipEvent, NetworkTopic};
    use crate::net::placement::{ChosenPlacement, EndpointPlacement};
    use crate::net::relay_check::{RelayAnswer, RelayCheck, relay_check_as_a_member};
    use crate::net::way_to_relays::{WayOut, WayToRelays};
    use crate::node::direct_requests::{DirectAnswer, DirectContact, DirectOutcome, DirectRequest};
    use crate::node::known_hosts::KnownHosts;
    use crate::node::presence::tests::{
        BUILT_FIRST_PAUSE_BETWEEN_DIALS, FIRST_HANDLE, FIRST_PUBLIC, FIRST_SEED,
        HALF_A_SECOND_BETWEEN_ANSWERS, HOST_SEED, KIND, LOOKUP_REPLACED, MARKER_SEED, Member,
        MemberPlan, NEIGHBOR_DOWN, NEIGHBOR_UP, OWNER_SEED, PAYLOAD_BROADCAST, PAYLOAD_WAIT, PEER,
        PRESENCE_KIND, PRESENCE_REQUEST_KIND, SECOND_HANDLE, SECOND_PUBLIC, SECOND_SEED, SEQ,
        SPEC_OBSERVER_WAIT, SPEC_RECORD_INTERVAL, SPEC_TURN_INTERVAL, Scratch, THIRD_HANDLE,
        THIRD_PUBLIC, THIRD_SEED, TS, TWO_RECORDS_OF_A_HOST, UNREACHABLE_KIND, UnansweredDial,
        WITNESS_HANDLE, WITNESS_SEED, Witness, answering_every_dial, bind, card, config_with_hosts,
        dials_noted_from, entry_meeting_within, entry_wait_missed, frozen_clock,
        idle_presence_loop, inbox_frames, infrastructure_of, joined_and_asked_for_presence, keys,
        lookup_entry, member_that_learned_a_host, message_to, presence_from, presence_request_by,
        relay_url, second_reader_of, settable_clock, short_peer_id, spawn_member, start_members,
        start_members_reaching, status_within, taken_through, unreachable_about,
        wake_ready_at_once, woken_by,
    };
    #[cfg(feature = "relay")]
    use crate::node::presence::tests::{
        HOME_RELAY, PAYLOAD_DROPPED, RELAY_MAP_EDITED, SPEC_RELAY_LOSS_WAIT,
    };
    use crate::node::presence::{LoopEvent, Node, NodeState, RunningLoop, Wake, presence_request};
    use crate::node::relay_loss::RelaySaying;
    use crate::node::relay_loss::tests::{RAN_OUT, word_on};
    use crate::payload::{OpenedPayload, ToldPublicFacts, ZERO_MAC, ZERO_SIGNATURE};
    use crate::peers::{Effect, Status, WordsTaken};
    use crate::port_for_one_test::port_for_one_test;
    use crate::public_mapping::PublicMapping;
    use crate::seeded_draws::Draws;
    use crate::session_start::NetworkKeeping;
    use crate::test_clocks::{ShiftedClock, StandingClock};
    use crate::test_relays::{
        LOOPBACK_NAME, answered_by, every_relay_answers, web_server_certified_for,
    };
    #[cfg(feature = "relay")]
    use crate::test_relays::{RelayBehindAPort, RelayWithAGuestBook};
    use crate::test_waits::{
        KeptEvent, LOOPBACK_ANY_PORT, OrFailTheTest, RecordedEvent, WaitMissed, answered_at_once,
        answered_within, events_kept, found_within, next_recorded, recorded_events, recorded_until,
        secret_key, wall_clock_ms,
    };
    use crate::wire::{
        Addr, Departure, Introduce, IntroduceAck, Message, Nonce, Payload, Presence,
        PresenceRequest, Version,
    };

    const SPEC_REBIND_INTERVAL: Duration = Duration::from_secs(20);
    /// The bound of a look, for the whole question put to a relay (decision 7 of spec/members-without-a-host.md).
    const SPEC_LOOK_BOUND: Duration = Duration::from_millis(3000);
    const SPEC_MEMBER_JOIN_WAIT: Duration = Duration::from_millis(1500);
    const SPEC_MEMBER_JOIN_INTERVAL: Duration = Duration::from_millis(3000);
    const SPEC_MEMBER_JOIN_TRIES: u32 = 10;
    const SPEC_TEST_24_RUN: Duration = Duration::from_secs(180);
    const LONGEST_PAYLOAD_GAP_MS: NonZeroU64 = NonZeroU64::new(5000).unwrap();
    const LONGEST_DRAWN_MS: NonZeroU64 = NonZeroU64::new(60_000).unwrap();
    const LONGEST_ASK_LATENESS_MS: NonZeroU64 = NonZeroU64::new(700).unwrap();
    const PROPERTY_CASES: u64 = 500;
    const STEPS_PER_CASE: u64 = 40;
    const SCHEDULE_EVENT_KINDS: NonZeroU64 = NonZeroU64::new(3).unwrap();
    const FROZEN_CLOCK_MS: u64 = 1_800_000_000_000;
    const LIVE_HOST_SEED: u8 = 93;
    const DEAD_HOST_SEED: u8 = 94;
    const PEER_SEED: u8 = 95;
    const NEVER_FED_SEED: u8 = 92;
    const KEPT_PEER_SEED: u8 = 96;
    const BARE_PEER_SEED: u8 = 97;
    const PEER_HANDLE: &str = "pat";
    const PEER_PUBLIC: &[u8] = br#"{"role":"peer"}"#;
    const SENT_BODY: &str = "a send that reaches the peer";
    const LIVE_RELAY: &str = "https://relay-live.estafette.invalid/";
    const DEAD_RELAY: &str = "https://relay-dead.estafette.invalid/";
    const PEER_ONLY_RELAY: &str = "https://relay-peer.estafette.invalid/";
    const KEPT_RELAY: &str = "https://relay-answers-in-time.estafette.invalid/";
    const STRIPPED_RELAY: &str = "https://relay-answers-late.estafette.invalid/";
    const ANSWER_WITHIN_THE_LOOK_BOUND: Duration = Duration::from_millis(2000);
    const ANSWER_AFTER_THE_LOOK_BOUND: Duration = Duration::from_millis(3500);
    const REBIND_SLACK: Duration = Duration::from_secs(2);

    const ATTACHED_ONLY_IN_THE_PEERS_ACK: bool = true;
    const REBINDS_JOIN_ONCE_DEAF_WITHIN: Duration = IROH_DOCUMENTED_CLOSE_LATENCY
        .saturating_add(SPEC_LOOK_BOUND)
        .saturating_add(REBIND_SLACK);

    /// What a test heard, in order, waking each waiter at every new entry.
    struct Heard<T>(Arc<watch::Sender<Vec<T>>>);

    impl<T> Clone for Heard<T> {
        fn clone(&self) -> Self {
            Self(Arc::clone(&self.0))
        }
    }

    impl<T> Default for Heard<T> {
        fn default() -> Self {
            Self(Arc::new(watch::Sender::new(Vec::new())))
        }
    }

    impl<T: Send + Sync> Heard<T> {
        /// Records the entry after every earlier one and wakes each waiter.
        fn push(&self, entry: T) {
            self.0.send_modify(|entries| entries.push(entry));
        }

        /// Every entry heard so far, in order.
        fn entries(&self) -> watch::Ref<'_, Vec<T>> {
            self.0.borrow()
        }

        /// What `found` first finds in the entries heard within `within`, or the awaited condition and the bound when it finds nothing by then.
        async fn first_within<Found: Send>(
            &self,
            within: Duration,
            awaited: &str,
            found: impl Fn(&[T]) -> Option<Found> + Send + Sync,
        ) -> Result<Found, WaitMissed> {
            let missed = || WaitMissed::new(awaited, within);
            let mut entries = self.0.subscribe();
            let entries =
                tokio::time::timeout(within, entries.wait_for(|entries| found(entries).is_some()))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .ok_or_else(missed)?;
            found(&entries).ok_or_else(missed)
        }
    }

    #[derive(Clone, Default)]
    struct RebindLog {
        started: Heard<Instant>,
    }

    impl RebindLog {
        /// A run record that notes the instant of each rebind it is given.
        fn sink(&self) -> RunRecord {
            let started = self.started.clone();
            Arc::new(move |event| {
                if matches!(event, Event::Transport(TransportEvent::Rebinding { .. })) {
                    started.push(Instant::now());
                }
            })
        }

        async fn nth_within(&self, index: usize, within: Duration) -> Result<Instant, WaitMissed> {
            let awaited = format!("rebind number {index} started");
            self.started
                .first_within(within, &awaited, |started| started.get(index).copied())
                .await
        }
    }

    struct QuietNode {
        endpoint: NodeEndpoint,
        introduction: Addr,
        messages: Heard<String>,
        presences: Heard<(Instant, u64)>,
        neighbors_up: Heard<(Instant, EndpointId)>,
        _router: StartedRouter,
        _listening: JoinHandle<()>,
    }

    impl QuietNode {
        async fn start(seed: u8) -> Self {
            Self::serving(seed, None, None).await
        }

        async fn answering(seed: u8, relays: &[&str]) -> Self {
            Self::serving(seed, Some(relays), None).await
        }

        async fn broadcasting(seed: u8, every: Duration, clock: MonotonicClock) -> Self {
            let first = clock.now().checked_add(every).unwrap();
            Self::serving(
                seed,
                None,
                Some(BroadcastSchedule {
                    clock,
                    every,
                    next: first,
                    sent: 0,
                }),
            )
            .await
        }

        async fn serving(
            seed: u8,
            introduced_with_relays: Option<&[&str]>,
            mut broadcasts: Option<BroadcastSchedule>,
        ) -> Self {
            let endpoint = bind(seed).await;
            let introduction = Addr::from_endpoint_report(
                introduced_with_relays
                    .unwrap_or_default()
                    .iter()
                    .map(|relay| (*relay).to_owned()),
                endpoint.endpoint().addr().ip_addrs().copied(),
            );
            let messages = Heard::default();
            let gossip = endpoint.endpoint().spawn_gossip();
            let router = endpoint.endpoint().start_router(|protocols| {
                let protocols = protocols.accept(GOSSIP_ALPN, gossip.clone());
                if introduced_with_relays.is_some() {
                    protocols.accept(
                        DIRECT_ALPN,
                        DirectServer::new(
                            keys(),
                            AnsweringPeer {
                                addr: introduction.clone(),
                                messages: messages.clone(),
                            },
                            &endpoint,
                        ),
                    )
                } else {
                    protocols
                }
            });
            let mut topic = NetworkTopic::join(
                &gossip,
                keys(),
                secret_key(OWNER_SEED).public(),
                Vec::new(),
                Arc::new(RuntimeClock),
            )
            .await
            .unwrap();
            let presences = Heard::default();
            let neighbors_up = Heard::default();
            let heard = presences.clone();
            let met = neighbors_up.clone();
            let listening = tokio::spawn(async move {
                loop {
                    let event = tokio::select! {
                        event = topic.next_event() => event,
                        ordinal = next_broadcast(&mut broadcasts) => {
                            drop(topic.broadcast(
                                &secret_key(seed),
                                infrastructure_of(seed, LIVE_RELAY, (wall_clock_ms() / MILLIS_PER_SECOND).saturating_add(ordinal)),
                            ).await);
                            continue;
                        }
                    };
                    let Some(event) = event else {
                        break;
                    };
                    match event {
                        Ok(GossipEvent::Payload(payload)) => {
                            if let Payload::Presence(presence) = Payload::from(*payload) {
                                heard.push((Instant::now(), presence.seq));
                            }
                        }
                        Ok(GossipEvent::NeighborUp(neighbor)) => {
                            met.push((Instant::now(), neighbor));
                        }
                        Ok(
                            GossipEvent::Joined
                            | GossipEvent::JoinTimedOut
                            | GossipEvent::NeighborDown(_),
                        )
                        | Err(_) => {}
                    }
                }
            });
            Self {
                endpoint,
                introduction,
                messages,
                presences,
                neighbors_up,
                _router: router,
                _listening: listening,
            }
        }

        fn addr(&self) -> EndpointAddr {
            self.endpoint.endpoint().addr()
        }

        /// Introduces the node to the member and returns the client that holds its connection there open.
        async fn introduce_to(&self, member: &BoundEndpoint) -> DirectClient {
            self.endpoint.replace_address(member.addr());
            let client = DirectClient::new(
                self.endpoint.endpoint().clone(),
                keys(),
                ClientTimeouts::SPEC,
                crate::net::direct::tests::unrecorded_register(),
            );
            client
                .introduce(member.id(), peer_introduction(self.introduction.clone()))
                .await
                .unwrap();
            client
        }

        async fn first_neighbor_up_of(
            &self,
            seed: u8,
            within: Duration,
        ) -> Result<Instant, WaitMissed> {
            let neighbor = secret_key(seed).public();
            let awaited = format!("card of seed {seed} up as a neighbor");
            self.neighbors_up
                .first_within(within, &awaited, |ups| {
                    ups.iter()
                        .find(|(_, up)| *up == neighbor)
                        .map(|(at, _)| *at)
                })
                .await
        }

        fn last_seq_before(&self, at: Instant) -> Option<u64> {
            self.presences
                .entries()
                .iter()
                .rfind(|(heard, _)| *heard < at)
                .map(|(_, seq)| *seq)
        }

        async fn first_seq_after(&self, at: Instant, within: Duration) -> Result<u64, WaitMissed> {
            self.presences
                .first_within(within, "presence heard after the rebind", |presences| {
                    presences
                        .iter()
                        .find(|(heard, _)| *heard > at)
                        .map(|(_, seq)| *seq)
                })
                .await
        }
    }

    struct AnsweringPeer {
        addr: Addr,
        messages: Heard<String>,
    }

    impl DirectHost for AnsweringPeer {
        fn is_stopping(&self) -> bool {
            false
        }

        fn own_card(&self) -> Option<crate::wire::WirePublicKey> {
            Some(card(PEER_SEED))
        }

        fn is_attached(&self) -> bool {
            false
        }

        fn receive_message(&self, _sender: crate::wire::WirePublicKey, message: Message) -> bool {
            self.messages.push(message.body);
            false
        }

        fn receive_file(
            &self,
            _sender: crate::wire::WirePublicKey,
            _file: crate::wire::SentFile,
        ) -> impl Future<Output = Result<bool, AckRefusal>> + Send {
            std::future::ready(Err(AckRefusal::Refused))
        }

        fn has_arrived(
            &self,
            _sender: crate::wire::WirePublicKey,
            _transfer: crate::wire::MessageId,
        ) -> bool {
            false
        }

        fn receive_introduce(
            &self,
            _sender: crate::wire::WirePublicKey,
            _introduce: Introduce,
        ) -> IntroduceAck {
            IntroduceAck {
                attached: ATTACHED_ONLY_IN_THE_PEERS_ACK,
                ..IntroduceAck::from(peer_introduction(self.addr.clone()))
            }
        }
    }

    /// When a stand-in host broadcasts its next record: every span on the clock, counting the records sent.
    struct BroadcastSchedule {
        clock: MonotonicClock,
        every: Duration,
        next: Instant,
        sent: u64,
    }

    /// The ordinal of the next host record, once the clock reads its instant, the one after it scheduled a span later; never, for a node that does not broadcast.
    async fn next_broadcast(broadcasts: &mut Option<BroadcastSchedule>) -> u64 {
        match broadcasts {
            Some(schedule) => {
                schedule.clock.reached(schedule.next).await;
                schedule.next = schedule.next.checked_add(schedule.every).unwrap();
                schedule.sent = schedule.sent.saturating_add(1);
                schedule.sent
            }
            None => std::future::pending().await,
        }
    }

    fn peer_introduction(addr: Addr) -> Introduce {
        Introduce {
            v: Version::CURRENT,
            handle: Some(PEER_HANDLE.to_owned()),
            public: PEER_PUBLIC.to_vec(),
            attached: false,
            addr,
            mac: ZERO_MAC,
        }
    }

    fn relays_of(address: &EndpointAddr) -> Vec<String> {
        address.relay_urls().map(ToString::to_string).collect()
    }

    /// The entry the lookup of the member's endpoint holds for the seed's card, none for a missing entry or while a rebind has bound no fresh endpoint.
    async fn lookup_entry_of(member: &Member, seed: u8) -> Option<EndpointAddr> {
        lookup_entry(&member.node.client.endpoint()?, seed).await
    }

    async fn entry_within(
        member: &Member,
        seed: u8,
        awaited: &str,
        wanted: impl Fn(&EndpointAddr) -> bool + Send + Sync,
        within: Duration,
    ) -> Result<EndpointAddr, WaitMissed> {
        let found = found_within(within, awaited, async || {
            lookup_entry_of(member, seed)
                .await
                .filter(|entry| wanted(entry))
        })
        .await;
        match found {
            Ok(entry) => Ok(entry),
            Err(_missed) => Err(entry_wait_missed(
                awaited,
                &lookup_entry_of(member, seed).await,
                within,
            )),
        }
    }

    fn answering_only(live: &'static str) -> RelayCheck {
        answered_by(move |relay| {
            let answers = relay.to_string() == live;
            async move {
                if !answers {
                    std::future::pending::<()>().await;
                }
                answers
            }
        })
    }

    /// Stand-in relays that each answer the probe once the clock reads its delay past the probe, noting every relay asked and every one that answered; a relay without a delay answers no at once.
    #[derive(Clone)]
    struct RelaysAnsweringOnTheClock {
        clock: MonotonicClock,
        delays: &'static [(&'static str, Duration)],
        asked: Arc<std::sync::Mutex<Vec<String>>>,
        answered: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl RelaysAnsweringOnTheClock {
        fn new(clock: MonotonicClock, delays: &'static [(&'static str, Duration)]) -> Self {
            Self {
                clock,
                delays,
                asked: Arc::default(),
                answered: Arc::default(),
            }
        }

        /// The relay probe a member takes, answered by these relays.
        fn probe(&self) -> RelayCheck {
            let relays = self.clone();
            answered_by(move |relay| relays.clone().answer(relay.to_string()))
        }

        /// Notes the relay asked, then answers yes once the clock reads its delay past now, noting the answer, or no at once for a relay without a delay.
        async fn answer(self, relay: String) -> bool {
            self.asked.lock().unwrap().push(relay.clone());
            let Some(delay) = self
                .delays
                .iter()
                .find(|(answering, _)| relay == *answering)
                .map(|(_, delay)| *delay)
            else {
                return false;
            };
            let asked_at = self.clock.now();
            self.clock
                .reached(asked_at.checked_add(delay).unwrap())
                .await;
            self.answered.lock().unwrap().push(relay);
            true
        }

        /// How many relays were asked so far.
        fn asked(&self) -> usize {
            self.asked.lock().unwrap().len()
        }

        /// Whether the relay has answered.
        fn has_answered(&self, relay: &str) -> bool {
            self.answered
                .lock()
                .unwrap()
                .iter()
                .any(|answered| answered == relay)
        }
    }

    /// A member whose host broadcasts its record at every record interval of the clock both stand on, the events the member records, and those among them that a wait has passed.
    struct HearingItsHost {
        member: Member,
        clock: StandingClock,
        events: tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        recorded: Vec<RecordedEvent>,
        _host: QuietNode,
    }

    impl HearingItsHost {
        /// Starts the member through its running host and returns once the member is past its observer wait.
        async fn started(scratch: &Scratch) -> Self {
            let clock = StandingClock::standing_now();
            let host =
                QuietNode::broadcasting(HOST_SEED, SPEC_RECORD_INTERVAL, clock.monotonic()).await;
            let (record, mut events) = recorded_events();
            let running_host = [(HOST_SEED, host.addr())];
            let (mut members, recorded) = tokio::join!(
                start_members_reaching(
                    scratch,
                    vec![
                        MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                            .with_hosts(&[HOST_SEED])
                            .with_report(record)
                            .with_monotonic(clock.monotonic()),
                    ],
                    &running_host,
                ),
                async {
                    let joined = joined_and_asked_for_presence(&mut events).await;
                    clock.move_forward(SPEC_OBSERVER_WAIT);
                    joined
                }
            );
            Self {
                member: members.pop().unwrap(),
                clock,
                events,
                recorded,
                _host: host,
            }
        }

        /// Moves the clock by the record interval and returns once the member has taken the host's next record.
        async fn hears_the_next_record(&mut self) {
            self.clock.move_forward(SPEC_RECORD_INTERVAL);
            let (before_the_record, _record) = recorded_until(
                &mut self.events,
                PAYLOAD_ACCEPTED,
                |fields| fields.contains(&(PEER, short_peer_id(HOST_SEED))),
                RECORD_HEARD_WITHIN,
            )
            .await
            .or_fail_the_test();
            self.recorded.extend(before_the_record);
        }

        /// Fails the test when a rebind is among what the member recorded.
        fn assert_never_rebound(&self) {
            assert_eq!(
                rebinds_among(&self.recorded),
                0,
                "the member rebound while hearing its host: {:?}",
                self.recorded
            );
        }
    }

    #[tokio::test]
    async fn spec_3_15_test_24_logic_a_member_whose_host_broadcasts_every_5_s_records_no_rebind_past_the_deaf_timeout()
     {
        let scratch = Scratch::new("hearing").await;
        let mut hearing = HearingItsHost::started(&scratch).await;

        for _record in 0..RECORDS_PAST_THE_DEAF_TIMEOUT {
            hearing.hears_the_next_record().await;
        }

        hearing.assert_never_rebound();
        drop(scratch);
    }

    #[tokio::test]
    async fn d46_a_member_that_hears_its_host_records_no_rebind_beside_a_neighbor_that_tells_it_of_sends_that_fail()
     {
        let scratch = Scratch::new("hearing-vain").await;
        let mut hearing = HearingItsHost::started(&scratch).await;
        let sends_in_vain =
            Witness::joined_through(WITNESS_SEED, Some(WITNESS_HANDLE), &hearing.member.endpoint)
                .await;
        status_within(
            &hearing.member,
            WITNESS_SEED,
            "neighbor listed online",
            |status| status == Status::Online,
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();

        for _record in 0..RECORDS_PAST_THE_DEAF_TIMEOUT {
            hearing.hears_the_next_record().await;
            sends_in_vain
                .broadcast_as(
                    WITNESS_SEED,
                    unreachable_about(MARKER_SEED, WITNESS_SEED, wall_clock_ms()),
                )
                .await;
            let before_the_report =
                recorded_until_about(&mut hearing.events, DROPPED_PAYLOAD, WITNESS_SEED).await;
            hearing.recorded.extend(before_the_report);
        }

        hearing.assert_never_rebound();
        drop(scratch);
    }

    /// A member plan whose two known hosts hold the kept and the stripped relay, recording its events and the transport of its held connections to the record.
    fn plan_with_kept_and_stripped_host_relays(record: &RunRecord) -> MemberPlan {
        MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
            .with_host_relays(&[
                (LIVE_HOST_SEED, KEPT_RELAY),
                (DEAD_HOST_SEED, STRIPPED_RELAY),
            ])
            .with_report(Arc::clone(record))
            .with_register(crate::net::direct::HeldConnections::new(
                Arc::new(RuntimeClock),
                TransportRecord::new(Arc::clone(record), test_salt()),
            ))
    }

    #[tokio::test]
    async fn members_without_a_host_7_a_relay_answering_within_the_3000_ms_of_a_look_is_kept_and_one_answering_after_them_is_stripped()
     {
        let scratch = Scratch::new("probe-timeout").await;
        let clock = StandingClock::standing_now();
        let relays = RelaysAnsweringOnTheClock::new(
            clock.monotonic(),
            &[
                (KEPT_RELAY, ANSWER_WITHIN_THE_LOOK_BOUND),
                (STRIPPED_RELAY, ANSWER_AFTER_THE_LOOK_BOUND),
            ],
        );
        let (record, mut events) = recorded_events();
        let peer = QuietNode::answering(PEER_SEED, &KNOWN_HOST_RELAYS).await;
        let (member_endpoint, starting) = spawn_member(
            &scratch,
            plan_with_kept_and_stripped_host_relays(&record)
                .with_relay_probe(relays.probe())
                .with_monotonic(clock.monotonic()),
        )
        .await;
        peer.introduce_to(&member_endpoint).await;
        next_recorded(&mut events, STATE_COUNTERS)
            .await
            .or_fail_the_test();
        clock.move_forward(SPEC_JOIN_TIMEOUT);
        let member = starting.await.unwrap();

        recorded_until(
            &mut events,
            REBINDING,
            |_fields| true,
            SPEC_JOIN_TIMEOUT + REBIND_SLACK,
        )
        .await
        .or_fail_the_test();
        found_within(
            RELAYS_ASKED_WITHIN,
            "rebind asking every known host relay",
            async || (relays.asked() == KNOWN_HOST_RELAYS.len()).then_some(()),
        )
        .await
        .unwrap_or_else(|missed| {
            panic!(
                "{missed}: it asked {} of the {} relays",
                relays.asked(),
                KNOWN_HOST_RELAYS.len()
            )
        });
        clock.move_forward(ANSWER_WITHIN_THE_LOOK_BOUND);
        found_within(
            RELAY_ANSWER_TAKEN_WITHIN,
            "answer of the relay answering within the look's bound, counted from the clock reading it",
            async || relays.has_answered(KEPT_RELAY).then_some(()),
        )
        .await
        .or_fail_the_test();
        let judged_early: Vec<RecordedEvent> = std::iter::from_fn(|| events.try_recv().ok())
            .filter(|(name, _fields)| *name == RELAY_PROBED)
            .collect();
        assert!(
            judged_early.is_empty(),
            "relays were judged before the clock read the look's bound past the look: {judged_early:?}"
        );
        clock.move_forward(LOOK_BOUND_LEFT_AFTER_THE_ANSWER_WITHIN_IT);
        next_recorded(&mut events, RELAY_PROBED)
            .await
            .or_fail_the_test();
        next_recorded(&mut events, RELAY_PROBED)
            .await
            .or_fail_the_test();
        let stripped = entry_within(
            &member,
            PEER_SEED,
            "peer's lookup entry without the stripped relay",
            |entry| !relays_of(entry).contains(&STRIPPED_RELAY.to_owned()),
            REBIND_SLACK,
        )
        .await
        .or_fail_the_test();

        assert_eq!(relays_of(&stripped), vec![KEPT_RELAY.to_owned()]);
        drop(scratch);
    }

    #[tokio::test]
    async fn observability_decision_9_a_rebind_records_its_cause_the_old_endpoints_counters_before_it_closes_and_each_relay_probes_answer_by_port_and_salted_hash()
     {
        let scratch = Scratch::new("probe-record").await;
        let (record, mut events) = recorded_events();
        let peer = QuietNode::answering(PEER_SEED, &KNOWN_HOST_RELAYS).await;
        let (member_endpoint, starting) = spawn_member(
            &scratch,
            plan_with_kept_and_stripped_host_relays(&record)
                .with_relay_probe(answering_only(KEPT_RELAY)),
        )
        .await;
        peer.introduce_to(&member_endpoint).await;
        let _member = starting.await.unwrap();

        let rebinding = next_recorded(&mut events, "transport.rebinding")
            .await
            .or_fail_the_test();
        let (before_the_snapshot, at_the_rebind) = recorded_until(
            &mut events,
            STATE_COUNTERS,
            |_fields| true,
            SNAPSHOT_AT_THE_REBIND_WITHIN,
        )
        .await
        .or_fail_the_test();
        assert!(
            !before_the_snapshot
                .iter()
                .any(|(name, _fields)| SHOWS_THE_OLD_ENDPOINT_CLOSED.contains(name)),
            "the counters are read before the old endpoint closes: {before_the_snapshot:?}"
        );
        let first_probe = next_recorded(&mut events, RELAY_PROBED)
            .await
            .or_fail_the_test();
        let second_probe = next_recorded(&mut events, RELAY_PROBED)
            .await
            .or_fail_the_test();

        assert_eq!(
            rebinding,
            vec![("cause", serde_json::Value::from("join_gained_no_neighbor"))]
        );
        let probe_of = |relay: &str, answered: bool| {
            let relay = relay_url(relay);
            vec![
                ("kind", serde_json::Value::from("relay")),
                (
                    "port",
                    serde_json::Value::from(relay.port_or_known_default().unwrap()),
                ),
                (
                    "location",
                    serde_json::Value::from(LocationHash::of(&test_salt(), relay.as_str()).hex()),
                ),
                ("answered", serde_json::Value::from(answered)),
            ]
        };
        assert!(
            was_taken_at(&at_the_rebind, REBIND_MOMENT),
            "{at_the_rebind:?}"
        );
        assert!(
            at_the_rebind
                .iter()
                .any(|(name, count)| *name == RECEIVED_DATAGRAMS
                    && count.as_u64().is_some_and(|count| count > 0)),
            "the old endpoint's datagrams are counted: {at_the_rebind:?}"
        );
        let mut probes = vec![first_probe, second_probe];
        probes.sort_by_key(Vec::len);
        let mut failed_probe = probe_of(STRIPPED_RELAY, false);
        failed_probe.push(("reason", serde_json::Value::from("timeout")));
        assert_eq!(probes, vec![probe_of(KEPT_RELAY, true), failed_probe]);
        drop(scratch);
    }

    const NOT_A_NODE_ID_BYTE: u8 = 2;
    const NOT_A_NODE_ID: crate::wire::WirePublicKey =
        crate::wire::WirePublicKey::from_bytes([NOT_A_NODE_ID_BYTE; crate::crypto::KEY_LEN]);
    const NOT_A_RELAY_URL: &str = "not a relay url";
    const PLAIN_HTTP_RELAY: &str = "http://relay-plain.estafette.invalid/";

    fn configured_host_of(id: crate::wire::WirePublicKey, relay: &str) -> Host {
        Host {
            id,
            relay: relay.to_owned(),
            ts: None,
            origin: HostOrigin::Configured,
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_rebind_records_each_known_host_it_skips_by_its_place_and_the_part_that_did_not_parse_and_goes_on()
     {
        let scratch = Scratch::new("rb-skip").await;
        let (record, mut events) = recorded_events();
        let mut presence_loop = idle_presence_loop(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(record),
        )
        .await;
        let live_id = crate::wire::WirePublicKey::from(secret_key(LIVE_HOST_SEED).public());
        presence_loop.known_hosts = Arc::new(KnownHosts::new(
            config_with_hosts(vec![
                configured_host_of(NOT_A_NODE_ID, LIVE_RELAY),
                configured_host_of(live_id, LIVE_RELAY),
                configured_host_of(live_id, NOT_A_RELAY_URL),
            ]),
            NetworkKeeping::InThisProcessAlone,
        ));

        let flow = presence_loop.rebind(RebindCause::Deaf).await;
        let first_skipped = next_recorded(&mut events, "transport.known_host_skipped")
            .await
            .or_fail_the_test();
        let second_skipped = next_recorded(&mut events, "transport.known_host_skipped")
            .await
            .or_fail_the_test();

        assert!(flow.is_continue());
        assert_eq!(
            first_skipped,
            vec![
                ("index", serde_json::Value::from(0)),
                ("reason", serde_json::Value::from("id")),
            ]
        );
        assert_eq!(
            second_skipped,
            vec![
                ("index", serde_json::Value::from(2)),
                ("reason", serde_json::Value::from("relay")),
            ]
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_d51_a_rebind_records_a_known_host_with_a_plain_http_or_an_over_length_relay_as_skipped_for_its_relay()
     {
        let scratch = Scratch::new("rb-skip-relay").await;
        let (record, mut events) = recorded_events();
        let mut presence_loop = idle_presence_loop(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(record),
        )
        .await;
        let live_id = crate::wire::WirePublicKey::from(secret_key(LIVE_HOST_SEED).public());
        let over_length_relay =
            format!("https://{}/", "r".repeat(crate::wire::MAX_RELAY_URL_BYTES));
        presence_loop.known_hosts = Arc::new(KnownHosts::new(
            config_with_hosts(vec![
                configured_host_of(live_id, LIVE_RELAY),
                configured_host_of(live_id, PLAIN_HTTP_RELAY),
                configured_host_of(live_id, &over_length_relay),
            ]),
            NetworkKeeping::InThisProcessAlone,
        ));

        let flow = presence_loop.rebind(RebindCause::Deaf).await;
        let first_skipped = next_recorded(&mut events, "transport.known_host_skipped")
            .await
            .or_fail_the_test();
        let second_skipped = next_recorded(&mut events, "transport.known_host_skipped")
            .await
            .or_fail_the_test();

        assert!(flow.is_continue());
        assert_eq!(
            first_skipped,
            vec![
                ("index", serde_json::Value::from(1)),
                ("reason", serde_json::Value::from("relay")),
            ]
        );
        assert_eq!(
            second_skipped,
            vec![
                ("index", serde_json::Value::from(2)),
                ("reason", serde_json::Value::from("relay")),
            ]
        );
        drop(scratch);
    }

    /// How long the machine slept whose member has a connection still open that its peer has forgotten.
    const SLEPT: Duration = Duration::from_secs(30);
    /// The longest a rebind waits for its old router, which leaves a send called at the wake time to dial.
    const SPEC_OLD_ROUTER_WAIT: Duration = Duration::from_millis(3200);

    /// Moves the clock by the rebind's wait for its old router, once that wait is asked of it.
    async fn moved_past_the_old_router_wait(clock: &StandingClock) {
        clock
            .moved_by_the_span_a_waiter_waits(
                "the end of the rebind's old router",
                SPEC_OLD_ROUTER_WAIT,
            )
            .await;
    }

    /// Past the shutdown bound on the paused clock, by which a rebind whose old router never shuts down must have ended.
    const REBIND_ENDS_WITHIN: Duration = SHUTDOWN_BOUND.saturating_add(REBIND_SLACK);

    #[tokio::test]
    async fn spec_3_8_a_rebind_whose_old_router_never_shuts_down_gives_it_up_and_is_on_its_fresh_endpoint_while_a_send_may_still_connect()
     {
        let scratch = Scratch::new("rb-hung-router").await;
        let (report, kept) = events_kept();
        let mut presence_loop = idle_presence_loop(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(report),
        )
        .await;
        presence_loop.router = router_whose_shutdown_never_ends(presence_loop.endpoint.endpoint());
        let slept =
            UnansweredDial::begun_over_a_sleep_from(presence_loop.endpoint.endpoint(), SLEPT).await;
        let peer = QuietNode::answering(PEER_SEED, &KNOWN_HOST_RELAYS).await;
        tokio::time::pause();
        let began = tokio::time::Instant::now();

        let flow = timeout(REBIND_ENDS_WITHIN, presence_loop.rebind(RebindCause::Deaf))
            .await
            .unwrap_or_else(|_elapsed| {
                panic!("no end of the rebind within {REBIND_ENDS_WITHIN:?}")
            });
        let took = began.elapsed();
        tokio::time::resume();

        let ControlFlow::Continue(presence_loop) = flow else {
            panic!("the rebind stopped the loop");
        };
        let (failed_shutdowns, counters_at_rebound) = {
            let kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
            (
                kept.iter()
                    .filter(|(name, _fields, _line)| *name == ROUTER_SHUTDOWN_FAILED_EVENT)
                    .cloned()
                    .collect::<Vec<KeptEvent>>(),
                kept.iter().any(|(name, fields, _line)| {
                    *name == STATE_COUNTERS && was_taken_at(fields, REBOUND_MOMENT)
                }),
            )
        };
        assert_eq!(
            failed_shutdowns,
            vec![(
                ROUTER_SHUTDOWN_FAILED_EVENT,
                Vec::new(),
                Some(router_shutdown_left_at_its_bound_line(SPEC_OLD_ROUTER_WAIT))
            )]
        );
        assert!(counters_at_rebound, "no counters at moment rebound");
        assert!(
            (SPEC_OLD_ROUTER_WAIT..ClientTimeouts::SPEC.connect).contains(&took),
            "the rebind took {took:?}"
        );
        peer.introduce_to(presence_loop.endpoint.endpoint()).await;
        drop(slept);
        drop(scratch);
    }

    /// A way out no endpoint can be bound with once the binds are refused, its authorities being read at each bind.
    fn way_out_until_refused(binds_refused: Arc<AtomicBool>) -> WayOut {
        let authorities = CaTlsConfig::custom_server_cert_verifier(Arc::new(move |provider| {
            if binds_refused.load(Ordering::SeqCst) {
                Err(std::io::Error::other("the authorities cannot be read"))
            } else {
                CaTlsConfig::default().server_cert_verifier(provider)
            }
        }));
        WayOut {
            way_to_relays: Arc::new(WayToRelays::trusting(authorities)),
            ..WayOut::default()
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_rebind_that_binds_no_endpoint_answers_the_send_it_held_up_and_a_later_one_at_once()
     {
        let scratch = Scratch::new("bind-refused").await;
        let binds_refused = Arc::new(AtomicBool::new(false));
        let presence_loop = idle_presence_loop(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .going_out(way_out_until_refused(Arc::clone(&binds_refused)))
                .with_register(HeldConnections::new(
                    StandingClock::standing_now().monotonic(),
                    dropping_transport(),
                )),
        )
        .await;
        let client = Arc::clone(&presence_loop.client);
        let send = || {
            client.send_transfer(
                secret_key(PEER_SEED).public(),
                message_to(PEER_SEED, FIRST_HANDLE),
            )
        };
        binds_refused.store(true, Ordering::SeqCst);
        let mut rebinding =
            Box::pin(async { presence_loop.rebind(RebindCause::Deaf).await.is_break() });
        assert!(answered_at_once(&mut rebinding).await.is_none());
        let mut held_up = Box::pin(send());
        assert!(answered_at_once(&mut held_up).await.is_none());

        let stopped_the_loop = answered_within(REBIND_ENDS_WITHIN, "end of the rebind", rebinding)
            .await
            .or_fail_the_test();
        let held_up = answered_within(
            PAYLOAD_WAIT,
            "answer of the send held up by a rebind that bound no endpoint",
            held_up,
        )
        .await
        .or_fail_the_test();
        let later = answered_within(
            PAYLOAD_WAIT,
            "answer of a send called after a rebind that bound no endpoint",
            send(),
        )
        .await
        .or_fail_the_test();

        assert!(stopped_the_loop, "the rebind bound an endpoint");
        assert_eq!(
            [held_up, later],
            [Err(DirectError::Unreachable), Err(DirectError::Unreachable)]
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn observability_decision_9_a_rebind_records_the_fresh_endpoints_counters_once_it_is_bound_after_every_relay_probe()
     {
        let scratch = Scratch::new("rebound-record").await;
        let (record, mut events) = recorded_events();
        let peer = QuietNode::answering(PEER_SEED, &KNOWN_HOST_RELAYS).await;
        let (member_endpoint, starting) = spawn_member(
            &scratch,
            plan_with_kept_and_stripped_host_relays(&record)
                .with_relay_probe(answering_only(KEPT_RELAY)),
        )
        .await;
        peer.introduce_to(&member_endpoint).await;
        let _member = starting.await.unwrap();

        next_recorded(&mut events, REBINDING)
            .await
            .or_fail_the_test();
        let at_the_rebind = next_recorded(&mut events, STATE_COUNTERS)
            .await
            .or_fail_the_test();
        let (before_the_fresh_snapshot, at_the_fresh_bind) = recorded_until(
            &mut events,
            STATE_COUNTERS,
            |_fields| true,
            SNAPSHOT_AT_THE_REBIND_WITHIN,
        )
        .await
        .or_fail_the_test();

        assert!(
            was_taken_at(&at_the_fresh_bind, REBOUND_MOMENT),
            "{at_the_fresh_bind:?}"
        );
        assert_eq!(
            before_the_fresh_snapshot
                .iter()
                .filter(|(name, _fields)| *name == RELAY_PROBED)
                .count(),
            KNOWN_HOST_RELAYS.len(),
            "the fresh endpoint's counters follow every relay probe: {before_the_fresh_snapshot:?}"
        );
        assert!(
            counted_in(&at_the_fresh_bind, RECEIVED_DATAGRAMS)
                < counted_in(&at_the_rebind, RECEIVED_DATAGRAMS),
            "the fresh endpoint counts its datagrams afresh, below the old endpoint's: {at_the_fresh_bind:?} after {at_the_rebind:?}"
        );
        assert!(
            counted_in(&at_the_fresh_bind, GOSSIP_REQUESTS_TAKEN)
                < counted_in(&at_the_rebind, GOSSIP_REQUESTS_TAKEN),
            "the fresh gossip instance counts its requests afresh, below the old instance's: {at_the_fresh_bind:?} after {at_the_rebind:?}"
        );
        drop(scratch);
    }

    /// How often a rebind tries again to bind a port still held (spec/member-wishes.md decision 8).
    const WISHED_PORT_RETRY_INTERVAL: Duration = Duration::from_millis(1000);
    const PORT_RETRY_WAITER: &str = "the rebind's next try for its port";
    pub(in crate::node) const PORT_AWAITED: &str = "transport.port_awaited";

    /// The UDP ports the endpoint's sockets are bound to, each once.
    fn ports_bound(endpoint: &BoundEndpoint) -> BTreeSet<u16> {
        endpoint
            .bound_sockets()
            .iter()
            .map(std::net::SocketAddr::port)
            .collect()
    }

    /// Moves the clock to a rebind's next try for its port, once it has asked to be woken exactly one retry interval on.
    pub(in crate::node) async fn moved_to_the_next_try(clock: &StandingClock) {
        clock
            .moved_by_the_span_a_waiter_waits(PORT_RETRY_WAITER, WISHED_PORT_RETRY_INTERVAL)
            .await;
    }

    /// What became of a rebind on a chosen port that the test held for some tries: the port, the loop on its fresh endpoint, when it was bound and every event recorded.
    struct ReboundOnItsPort {
        port: std::num::NonZeroU16,
        presence_loop: Box<PresenceLoop>,
        bound_at: Instant,
        kept: Vec<KeptEvent>,
    }

    /// Rebinds a member on its chosen port, a second holder of its old endpoint keeping that port for the tries, on a clock moved from each try to the next.
    async fn rebound_once_its_port_was_held_for(scratch: &Scratch, tries: u32) -> ReboundOnItsPort {
        let clock = StandingClock::standing_now();
        let (report, kept) = events_kept();
        let port = port_for_one_test();
        let presence_loop = idle_presence_loop(
            scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_report(report)
                .with_monotonic(clock.monotonic())
                .placed(EndpointPlacement::OnEveryAddress(ChosenPlacement {
                    udp_port: Some(port),
                    ..ChosenPlacement::default()
                })),
        )
        .await;
        let old_endpoint_holding_the_port = presence_loop.endpoint.endpoint().clone();
        let flow = tokio::select! {
            flow = presence_loop.rebind(RebindCause::Deaf) => flow,
            () = async {
                for _ in 0..tries {
                    moved_to_the_next_try(&clock).await;
                }
                drop(old_endpoint_holding_the_port);
                loop {
                    moved_to_the_next_try(&clock).await;
                }
            } => panic!("the clock stopped moving"),
        };
        let ControlFlow::Continue(presence_loop) = flow else {
            panic!("the rebind stopped the loop while its port was held");
        };
        let kept = kept.lock().unwrap_or_else(PoisonError::into_inner).clone();
        ReboundOnItsPort {
            port,
            presence_loop,
            bound_at: clock.now(),
            kept,
        }
    }

    #[tokio::test]
    async fn member_wishes_decision_8_a_rebind_whose_old_endpoint_still_holds_the_port_tries_again_every_1000_ms_and_binds_that_port_once_it_is_free()
     {
        const TRIES_WHILE_HELD: u32 = 3;
        let scratch = Scratch::new("rb-port").await;

        let rebound = rebound_once_its_port_was_held_for(&scratch, TRIES_WHILE_HELD).await;

        let port = rebound.port;
        assert_eq!(
            ports_bound(rebound.presence_loop.endpoint.endpoint()),
            BTreeSet::from([port.get()])
        );
        let waits: Vec<KeptEvent> = rebound
            .kept
            .into_iter()
            .filter(|(name, _fields, _line)| *name == PORT_AWAITED)
            .collect();
        assert_eq!(
            waits,
            vec![(
                PORT_AWAITED,
                vec![("port", serde_json::Value::from(port.get()))],
                Some(format!(
                    "UDP port {port} is still held, so this member tries to bind it again every 1000 ms"
                ))
            )]
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn observability_decision_9_a_member_waiting_a_minute_for_its_port_records_one_snapshot_of_no_counters()
     {
        const TRIES_IN_A_MINUTE: u32 = 60;
        let scratch = Scratch::new("rb-port-minute").await;

        let rebound = rebound_once_its_port_was_held_for(&scratch, TRIES_IN_A_MINUTE).await;

        assert!(
            rebound.presence_loop.snapshot_due > rebound.bound_at,
            "the member owes a second snapshot as soon as it is bound"
        );
        let interval_snapshots: Vec<EventFields> = rebound
            .kept
            .into_iter()
            .filter(|(name, fields, _line)| {
                *name == STATE_COUNTERS && was_taken_at(fields, INTERVAL_MOMENT)
            })
            .map(|(_name, fields, _line)| fields)
            .collect();
        assert_eq!(
            interval_snapshots,
            vec![vec![("moment", serde_json::Value::from(INTERVAL_MOMENT))]]
        );
        drop(scratch);
    }

    /// The count the snapshot read for the counter.
    #[track_caller]
    fn counted_in(snapshot: &EventFields, counter: &str) -> u64 {
        snapshot
            .iter()
            .find(|(name, _count)| *name == counter)
            .and_then(|(_name, count)| count.as_u64())
            .unwrap_or_else(|| panic!("no {counter} count in {snapshot:?}"))
    }

    const SNAPSHOT_AT_THE_REBIND_WITHIN: Duration = Duration::from_secs(10);
    pub(in crate::node) const REBOUND_MOMENT: &str = "rebound";
    const RECEIVED_DATAGRAMS: &str = "socket.recv_datagrams";
    /// The requests a gossip instance has taken, its topic joins among them, so a fresh instance counts none before its join.
    const GOSSIP_REQUESTS_TAKEN: &str = "gossip.actor_tick_rx";
    /// The events a rebind records only once its old endpoint has closed: that endpoint's connections and paths ending, then the relay probes.
    const SHOWS_THE_OLD_ENDPOINT_CLOSED: [&str; 3] = [
        "transport.connection_closed",
        "transport.path_closed",
        RELAY_PROBED,
    ];
    const REBINDING: &str = "transport.rebinding";
    const DROPPED_PAYLOAD: &str = "gossip.payload_dropped";
    const RELAY_PROBED: &str = "transport.relay_probed";
    /// The relays of the two known hosts a rebind probes.
    const KNOWN_HOST_RELAYS: [&str; 2] = [KEPT_RELAY, STRIPPED_RELAY];
    /// The longest from a rebind's start by which every relay must have been asked, which it is while the old endpoint closes.
    const RELAYS_ASKED_WITHIN: Duration =
        IROH_DOCUMENTED_CLOSE_LATENCY.saturating_add(REBIND_SLACK);
    /// The longest a stand-in relay takes to answer once the clock reads its delay.
    const RELAY_ANSWER_TAKEN_WITHIN: Duration = Duration::from_secs(5);
    const LOOK_BOUND_LEFT_AFTER_THE_ANSWER_WITHIN_IT: Duration =
        SPEC_LOOK_BOUND.saturating_sub(ANSWER_WITHIN_THE_LOOK_BOUND);
    const SOCKET_COUNTERS: usize = 35;
    const GOSSIP_COUNTERS: usize = 18;
    /// The fields of a counters snapshot: its moment, then the counters iroh keeps for the socket and for the gossip.
    const SNAPSHOT_FIELDS: usize = 1 + SOCKET_COUNTERS + GOSSIP_COUNTERS;
    const REBIND_MOMENT: &str = "rebind";
    const STOP_MOMENT: &str = "stop";
    /// The longest a host's record takes to reach the member that hears it.
    const RECORD_HEARD_WITHIN: Duration = Duration::from_secs(10);
    /// How many records, an interval apart on the clock, move it past the deaf timeout and its slack.
    const RECORDS_PAST_THE_DEAF_TIMEOUT: u32 = 4;
    const _: () = assert!(
        SPEC_RECORD_INTERVAL
            .saturating_mul(RECORDS_PAST_THE_DEAF_TIMEOUT)
            .as_millis()
            >= SPEC_DEAF_TIMEOUT.saturating_add(REBIND_SLACK).as_millis()
    );

    /// Whether the counters were recorded after the start: at the interval, at a rebind or at a stop.
    fn is_snapshot_after_the_start(fields: &EventFields) -> bool {
        !was_taken_at(fields, START_MOMENT)
    }

    impl RebindSchedule {
        /// The reading at which the next rebind is due, for a member that may rebind and whose machine never slept.
        fn due(&self) -> Instant {
            self.next_rebind().0.reading_after(Duration::ZERO)
        }
    }

    /// The world's instant at the reading on a machine that never slept.
    fn awake_at(reading: Instant) -> WorldInstant {
        WorldInstant::at(reading, Duration::ZERO)
    }

    /// How many rebinds the events hold.
    fn rebinds_among(events: &[RecordedEvent]) -> usize {
        events
            .iter()
            .filter(|(name, _fields)| *name == REBINDING)
            .count()
    }

    type StampedEvent = (Instant, &'static str, crate::event::EventFields);

    /// A run record that hands each event's name and fields to the receiver, stamped with the instant it was recorded.
    fn stamped_events() -> (
        RunRecord,
        tokio::sync::mpsc::UnboundedReceiver<StampedEvent>,
    ) {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let record: RunRecord = Arc::new(move |event: Event| {
            drop(sender.send((Instant::now(), event.name(), event.fields())));
        });
        (record, receiver)
    }

    /// The instant, on the paused test clock, of the next counters snapshot recorded, with its fields.
    async fn next_snapshot(
        events: &mut tokio::sync::mpsc::UnboundedReceiver<StampedEvent>,
    ) -> (Instant, crate::event::EventFields) {
        let found = tokio::time::timeout(INTERVAL_SNAPSHOT_WITHIN, async {
            loop {
                let (at, name, fields) = events.recv().await.unwrap();
                if name == STATE_COUNTERS {
                    return (at, fields);
                }
            }
        })
        .await;
        found.unwrap_or_else(|_elapsed| {
            panic!("no {STATE_COUNTERS} within {INTERVAL_SNAPSHOT_WITHIN:?}")
        })
    }

    #[tokio::test(start_paused = true)]
    async fn observability_decision_9_a_quiet_member_records_its_socket_and_gossip_counters_at_start_and_every_60_s_on_the_clock_it_waits_on()
     {
        let scratch = Scratch::new("state-interval").await;
        let (record, mut events) = stamped_events();
        let _members = start_members(
            &scratch,
            vec![MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(record)],
        )
        .await;

        let (started, at_start) = next_snapshot(&mut events).await;
        let (first_interval, at_first_interval) = next_snapshot(&mut events).await;
        let (second_interval, _) = next_snapshot(&mut events).await;

        assert!(was_taken_at(&at_start, START_MOMENT), "{at_start:?}");
        assert!(
            was_taken_at(&at_first_interval, INTERVAL_MOMENT),
            "{at_first_interval:?}"
        );
        assert_eq!(first_interval - started, SPEC_STATE_SNAPSHOT_INTERVAL);
        assert_eq!(
            second_interval - first_interval,
            SPEC_STATE_SNAPSHOT_INTERVAL
        );
        let names: Vec<&str> = at_start.iter().map(|(name, _)| *name).collect();
        assert!(names.contains(&RECEIVED_DATAGRAMS), "{names:?}");
        assert!(names.contains(&"gossip.neighbor_up"), "{names:?}");
        assert_eq!(names.len(), SNAPSHOT_FIELDS, "{names:?}");
        drop(scratch);
    }

    #[tokio::test]
    async fn observability_decision_9_a_quiet_member_records_its_counters_once_its_handed_clock_reads_60_s_past_its_start_and_again_60_s_past_that_reading()
     {
        let scratch = Scratch::new("state-on-the-clock").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let (record, mut events) = recorded_events();

        let (_members, at_the_intervals) = tokio::join!(
            start_members(
                &scratch,
                vec![
                    MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                        .with_report(record)
                        .with_monotonic(clock.monotonic()),
                ],
            ),
            async {
                next_recorded(&mut events, STATE_COUNTERS)
                    .await
                    .or_fail_the_test();
                let mut at_the_intervals = Vec::new();
                let mut asked = deadline_of_the_gossip_join_timeout(&clock);
                for interval in ["first", "second"] {
                    let (_, snapshot) = counters_snapshot_one_interval_on(
                        &clock,
                        &mut events,
                        &format!("the quiet member's {interval} interval counters"),
                        &mut asked,
                        is_snapshot_after_the_start,
                    )
                    .await;
                    at_the_intervals.push(snapshot);
                }
                at_the_intervals
            }
        );

        for at_the_interval in at_the_intervals {
            assert!(
                was_taken_at(&at_the_interval, INTERVAL_MOMENT),
                "{at_the_interval:?}"
            );
        }
        drop(scratch);
    }

    const LIVE_RUN_BYTES: [u8; crate::trace::RUN_ID_BYTES] = [0x1a; crate::trace::RUN_ID_BYTES];
    const PRUNING_RUN_BYTES: [u8; crate::trace::RUN_ID_BYTES] = [0x2b; crate::trace::RUN_ID_BYTES];
    const STALE_EVENTS_FILE: &str = "20000101T000000Z-0000000000000003-estafette.events.jsonl";
    const STALE_RAW_FILE: &str = "20000101T000000Z-0000000000000003-estafette.raw.jsonl";
    const DATA_HOME_VARIABLE: &str = "XDG_DATA_HOME";
    const ONE_MILLISECOND: Duration = Duration::from_millis(1);
    const STALE_RUN_AGE: Duration = Duration::from_hours(24);

    /// The trace directory under a fresh data home for the test.
    fn trace_directory_for(test_name: &str) -> (std::path::PathBuf, crate::dirs::TraceDirectory) {
        let root = crate::this_process_directory::fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            &format!("estafette-rebind-{test_name}"),
        )
        .unwrap();
        let data_home = root.join("data");
        let directory = crate::dirs::TraceDirectory::resolve(&move |variable: Variable| {
            (variable.name() == DATA_HOME_VARIABLE).then(|| std::ffi::OsString::from(&data_home))
        })
        .unwrap();
        (root, directory)
    }

    /// The trace clocks reading the milliseconds since the Unix epoch of the machine's clock.
    fn machine_trace_clocks(
        wall_ms: impl Fn() -> u64 + Send + Sync + 'static,
    ) -> crate::trace::TraceClocks {
        crate::trace::TraceClocks {
            monotonic_ms: Arc::new(|| 0),
            wall_ms: Arc::new(wall_ms),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn observability_decisions_9_and_13_a_quiet_live_member_writes_its_events_file_every_60_s_so_a_second_start_spares_its_run()
     {
        use crate::trace::{RunId, Trace, TraceBounds, TraceEffects};

        let scratch = Scratch::new("state-file").await;
        let (root, directory) = trace_directory_for("state-file");
        let live = Arc::new(
            Trace::start(
                &directory,
                &private_directory_creator_of_this_process(),
                RunId::from_random_bytes(LIVE_RUN_BYTES),
                &TraceEffects::of_the_operating_system(machine_trace_clocks(wall_clock_ms)),
                TraceBounds::SPEC,
            )
            .unwrap(),
        );
        let (stamped, mut events) = stamped_events();
        let tracing = Arc::clone(&live);
        let record: RunRecord = Arc::new(move |event: Event| {
            tracing.record(&event);
            stamped(event);
        });
        let _members = start_members(
            &scratch,
            vec![MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(record)],
        )
        .await;
        let (started, _) = next_snapshot(&mut events).await;
        let (interval, _) = next_snapshot(&mut events).await;
        assert!(matches!(
            live.finish(),
            [
                crate::trace::TraceStop::Drained,
                crate::trace::TraceStop::Drained
            ]
        ));
        let traces = directory.path();
        for stale in [STALE_EVENTS_FILE, STALE_RAW_FILE] {
            std::fs::write(traces.join(stale), b"{}\n").unwrap();
            std::fs::File::options()
                .write(true)
                .open(traces.join(stale))
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + STALE_RUN_AGE)
                .unwrap();
        }
        let live_events = std::fs::read_to_string(&live.files().events).unwrap();
        let written_ms = u64::try_from(
            std::fs::metadata(&live.files().events)
                .unwrap()
                .modified()
                .unwrap()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        let just_before_the_next_snapshot_ms = written_ms
            + u64::try_from(
                (interval - started)
                    .checked_sub(ONE_MILLISECOND)
                    .unwrap()
                    .as_millis(),
            )
            .unwrap();

        let pruning = Trace::start(
            &directory,
            &private_directory_creator_of_this_process(),
            RunId::from_random_bytes(PRUNING_RUN_BYTES),
            &TraceEffects::of_the_operating_system(machine_trace_clocks(move || {
                just_before_the_next_snapshot_ms
            })),
            TraceBounds {
                directory_bytes: 1,
                ..TraceBounds::SPEC
            },
        )
        .unwrap();
        drop(pruning.finish());

        assert_eq!(interval - started, SPEC_STATE_SNAPSHOT_INTERVAL);
        assert!(
            live_events.contains("\"event\":\"state.counters\",\"moment\":\"interval\""),
            "{live_events}"
        );
        assert!(live.files().events.exists());
        assert!(live.files().raw.exists());
        assert!(!traces.join(STALE_EVENTS_FILE).exists());
        assert!(!traces.join(STALE_RAW_FILE).exists());
        crate::remove_scratch::remove_scratch(&root).unwrap();
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_rebind_ends_the_lag_noted_on_the_topic_it_replaces() {
        let scratch = Scratch::new("lag-ends").await;
        let mut presence_loop = idle_presence_loop(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
        )
        .await;
        presence_loop.neighbors.topic_lagged();
        assert!(
            presence_loop.neighbors.may_hold_one(),
            "a lagged topic is not held to have no neighbor"
        );

        let flow = answered_within(
            REBIND_ENDS_WITHIN,
            "end of the rebind",
            Box::pin(presence_loop.rebind(RebindCause::Deaf)),
        )
        .await
        .or_fail_the_test();

        let ControlFlow::Continue(rebound) = flow else {
            panic!("the rebind stopped the loop");
        };
        assert!(
            !rebound.neighbors.may_hold_one(),
            "the fresh topic after a rebind still carries the lag of the topic it replaced"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn observability_decision_9_a_stopping_member_records_its_counters_at_the_stop() {
        let scratch = Scratch::new("state-stop").await;
        let (record, mut events) = recorded_events();
        let members = start_members(
            &scratch,
            vec![MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(record)],
        )
        .await;
        let at_start = next_recorded(&mut events, STATE_COUNTERS)
            .await
            .or_fail_the_test();

        members.first().unwrap().node.start_stopping();
        let at_stop = next_recorded(&mut events, STATE_COUNTERS)
            .await
            .or_fail_the_test();

        assert!(was_taken_at(&at_start, START_MOMENT), "{at_start:?}");
        assert!(was_taken_at(&at_stop, STOP_MOMENT), "{at_stop:?}");
        drop(scratch);
    }

    #[tokio::test]
    async fn d46_a_member_silent_for_the_deaf_timeout_rebinds_once_and_not_again_within_the_rebind_interval()
     {
        let scratch = Scratch::new("deaf").await;
        let host = QuietNode::start(HOST_SEED).await;
        let rebinds = RebindLog::default();
        let started = Instant::now();

        let _member = start_members_reaching(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_hosts(&[HOST_SEED])
                    .with_report(rebinds.sink()),
            ],
            &[(HOST_SEED, host.addr())],
        )
        .await;
        let first = rebinds
            .nth_within(0, SPEC_DEAF_TIMEOUT + REBIND_SLACK)
            .await
            .or_fail_the_test();
        let second = rebinds
            .nth_within(1, SPEC_REBIND_INTERVAL + REBIND_SLACK)
            .await
            .or_fail_the_test();

        assert!(first.duration_since(started) >= SPEC_DEAF_TIMEOUT);
        assert!(second.duration_since(first) >= SPEC_REBIND_INTERVAL);
        assert!(second.duration_since(first) < SPEC_REBIND_INTERVAL + REBIND_SLACK);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_after_a_rebind_the_member_rejoins_through_its_known_host_and_announces_the_next_seq()
     {
        let scratch = Scratch::new("rejoin").await;
        let host = QuietNode::start(HOST_SEED).await;
        let rebinds = RebindLog::default();

        let _member = start_members_reaching(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_hosts(&[HOST_SEED])
                    .with_clock(frozen_clock(FROZEN_CLOCK_MS))
                    .with_report(rebinds.sink()),
            ],
            &[(HOST_SEED, host.addr())],
        )
        .await;
        let rebound = rebinds
            .nth_within(0, SPEC_DEAF_TIMEOUT + REBIND_SLACK)
            .await
            .or_fail_the_test();
        let announced_after = host
            .first_seq_after(rebound, SPEC_JOIN_TIMEOUT)
            .await
            .or_fail_the_test();

        assert_eq!(host.last_seq_before(rebound), Some(FROZEN_CLOCK_MS));
        assert_eq!(announced_after, FROZEN_CLOCK_MS + 1);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_member_whose_wall_clock_stands_still_asks_again_at_its_rebinds_join_and_a_member_answers()
     {
        let scratch = Scratch::new("ask-again").await;
        let (answering_record, mut answering_events) = recorded_events();
        let answering = start_members(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_clock(frozen_clock(FROZEN_CLOCK_MS))
                    .with_report(answering_record),
            ],
        )
        .await
        .pop()
        .unwrap();
        let mut witness = Witness::joined_through(WITNESS_SEED, None, &answering.endpoint).await;
        let asking_clock = ShiftedClock::default();
        let (asking_record, mut asking_events) = recorded_events();

        let _asking = start_members_reaching(
            &scratch,
            vec![
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                    .with_hosts(&[WITNESS_SEED])
                    .with_clock(frozen_clock(FROZEN_CLOCK_MS))
                    .with_monotonic(asking_clock.monotonic())
                    .with_report(asking_record),
            ],
            &[(WITNESS_SEED, witness.address())],
        )
        .await;
        let first_ask = witness
            .payload_where(PAYLOAD_WAIT, presence_request_by(SECOND_SEED))
            .await;
        recorded_until(
            &mut asking_events,
            PAYLOAD_ACCEPTED,
            |fields| {
                fields.contains(&(KIND, serde_json::Value::from(PRESENCE_KIND)))
                    && fields.contains(&(PEER, short_peer_id(FIRST_SEED)))
            },
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        asking_clock.move_forward(SPEC_DEAF_TIMEOUT);
        let ask_at_the_rebinds_join = recorded_seq(
            &recorded_until(
                &mut asking_events,
                PAYLOAD_BROADCAST,
                |fields| fields.contains(&(KIND, serde_json::Value::from(PRESENCE_REQUEST_KIND))),
                REBINDS_JOIN_ONCE_DEAF_WITHIN,
            )
            .await
            .or_fail_the_test()
            .1,
        );
        let (before_the_answering_member_took_the_ask, _ask) = recorded_until(
            &mut answering_events,
            PAYLOAD_ACCEPTED,
            |fields| {
                fields.contains(&(KIND, serde_json::Value::from(PRESENCE_REQUEST_KIND)))
                    && fields.contains(&(SEQ, serde_json::Value::from(ask_at_the_rebinds_join)))
            },
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        let answer = recorded_seq(
            &recorded_until(
                &mut answering_events,
                PAYLOAD_BROADCAST,
                |fields| fields.contains(&(KIND, serde_json::Value::from(PRESENCE_KIND))),
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test()
            .1,
        );
        let (mut is_ask_heard, mut is_answer_heard) = (false, false);
        let both_in_either_order = witness
            .payload_where(PAYLOAD_WAIT, |payload| {
                is_ask_heard |= matches!(payload, Payload::PresenceRequest(request) if request.requester == card(SECOND_SEED) && request.seq == ask_at_the_rebinds_join);
                is_answer_heard |= matches!(payload, Payload::Presence(presence) if presence.card == card(FIRST_SEED) && presence.seq == answer);
                is_ask_heard && is_answer_heard
            })
            .await;

        assert!(
            both_in_either_order.is_ok(),
            "on the witness's topic, the ask at the rebind's join heard: {is_ask_heard}, the first member's answer to it heard: {is_answer_heard}"
        );
        assert!(request_seq(first_ask) < ask_at_the_rebinds_join);
        assert_eq!(
            rebinds_among(&before_the_answering_member_took_the_ask),
            0,
            "the answering member began a rebind before the ask at the other's rebind's join reached it: {before_the_answering_member_took_the_ask:?}"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn doubled_key_decision_8_a_presence_after_a_rebind_carries_the_time_of_the_join_and_not_of_the_rebind()
     {
        let scratch = Scratch::new("joined-kept").await;
        let answering = start_members(
            &scratch,
            vec![MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)],
        )
        .await
        .pop()
        .unwrap();
        let mut witness = Witness::joined_through(WITNESS_SEED, None, &answering.endpoint).await;
        let (wall_clock, reading) = settable_clock(FROZEN_CLOCK_MS);
        let monotonic = ShiftedClock::default();
        let (record, mut events) = recorded_events();
        let _member = start_members_reaching(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_hosts(&[WITNESS_SEED])
                    .with_clock(wall_clock)
                    .with_monotonic(monotonic.monotonic())
                    .with_report(record),
            ],
            &[(WITNESS_SEED, witness.address())],
        )
        .await;
        let first = witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await;

        reading.store(
            AN_HOUR_AFTER_THE_JOIN_MS,
            std::sync::atomic::Ordering::SeqCst,
        );
        monotonic.move_forward(SPEC_DEAF_TIMEOUT);
        next_recorded(&mut events, REBINDING)
            .await
            .or_fail_the_test();
        let after = witness
            .payload_where(
                REBINDS_JOIN_ONCE_DEAF_WITHIN,
                |payload| matches!(payload, Payload::Presence(presence) if presence.card == card(FIRST_SEED) && presence.seq >= AN_HOUR_AFTER_THE_JOIN_MS),
            )
            .await;

        assert_eq!(told_join(first), Some(FROZEN_CLOCK_MS));
        assert_eq!(told_join(after), Some(FROZEN_CLOCK_MS));
        drop(scratch);
    }

    const AN_HOUR_AFTER_THE_JOIN_MS: u64 = FROZEN_CLOCK_MS + 3_600_000;

    /// The time of the join a Presence tells.
    fn told_join(payload: Result<Payload, WaitMissed>) -> Option<u64> {
        let Payload::Presence(presence) = payload.or_fail_the_test() else {
            panic!("a Presence was expected");
        };
        ToldPublicFacts::of(&presence.public).joined_ms
    }

    /// The seq of the payload a recorded event tells of.
    fn recorded_seq(fields: &EventFields) -> u64 {
        crate::net::direct::tests::field(fields, SEQ)
            .and_then(serde_json::Value::as_u64)
            .expect("the seq of the payload the event tells of")
    }

    fn request_seq(payload: Result<Payload, WaitMissed>) -> u64 {
        let Payload::PresenceRequest(request) = payload.or_fail_the_test() else {
            panic!("a presence request was expected");
        };
        request.seq
    }

    #[tokio::test(start_paused = true)]
    async fn spec_3_8_a_member_that_knows_no_other_node_never_rebinds_on_silence_or_at_its_join_timeout()
     {
        let scratch = Scratch::new("alone").await;
        let (record, mut events) = recorded_events();
        let started = Instant::now();

        let _member = start_members(
            &scratch,
            vec![MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(record)],
        )
        .await;
        let (before_the_next_snapshot, _snapshot) = recorded_until(
            &mut events,
            STATE_COUNTERS,
            is_snapshot_after_the_start,
            INTERVAL_SNAPSHOT_WITHIN,
        )
        .await
        .or_fail_the_test();

        assert_eq!(
            rebinds_among(&before_the_next_snapshot),
            0,
            "the member that knows no other node rebound: {before_the_next_snapshot:?}"
        );
        assert!(started.elapsed() >= SPEC_DEAF_TIMEOUT + REBIND_SLACK);
        drop(scratch);
    }

    /// How many state snapshot intervals, each four times the deaf timeout, a test keeps a member silent.
    const SILENT_SNAPSHOT_INTERVALS: usize = 5;
    /// The longest a member takes to record its counters once its clock reads that they are due.
    const SILENT_SNAPSHOT_RECORDED_WITHIN: Duration = Duration::from_secs(10);

    /// Whom a member kept silent has beside it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Company {
        Nobody,
        OnlinePeer,
        MemberNeighbor,
    }

    /// The names of the rebinds, gone ahead or held back, of a member with the hosts and the company, no relay answering, that hears nothing while the clock it is handed reads one state snapshot interval after another.
    async fn rebinds_through_a_long_silence(hosts: &[u8], company: Company) -> Vec<&'static str> {
        let scratch = Scratch::new("silence").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let (record, mut events) = recorded_events();
        let (member_endpoint, starting) = spawn_member(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_hosts(hosts)
                .with_relay_probe(no_relay_answers())
                .with_report(record)
                .with_monotonic(clock.monotonic()),
        )
        .await;
        let peer = QuietNode::answering(PEER_SEED, &[]).await;
        if company == Company::OnlinePeer {
            peer.introduce_to(&member_endpoint).await;
        }
        clock
            .moved_by_the_span_a_waiter_waits("the join timeout", SPEC_JOIN_TIMEOUT)
            .await;
        let member = starting.await.unwrap();
        let neighbor = if company == Company::MemberNeighbor {
            let neighbor =
                Witness::joined_through(WITNESS_SEED, Some(WITNESS_HANDLE), &member_endpoint).await;
            recorded_until_about(&mut events, NEIGHBOR_UP, WITNESS_SEED).await;
            Some(neighbor)
        } else {
            None
        };
        let online = match company {
            Company::Nobody => None,
            Company::OnlinePeer => Some(PEER_SEED),
            Company::MemberNeighbor => Some(WITNESS_SEED),
        };
        if let Some(seed) = online {
            status_within(
                &member,
                seed,
                "company listed online",
                |status| status == Status::Online,
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test();
        }
        let mut rebinds = Vec::new();
        for _interval in 0..SILENT_SNAPSHOT_INTERVALS {
            clock.move_forward(SPEC_STATE_SNAPSHOT_INTERVAL);
            let (before_the_snapshot, _snapshot) = recorded_until(
                &mut events,
                STATE_COUNTERS,
                is_snapshot_after_the_start,
                SILENT_SNAPSHOT_RECORDED_WITHIN,
            )
            .await
            .or_fail_the_test();
            rebinds.extend(
                before_the_snapshot
                    .iter()
                    .map(|(name, _fields)| *name)
                    .filter(|name| [REBINDING, REBIND_HELD].contains(name)),
            );
        }
        drop(neighbor);
        rebinds
    }

    /// Whether a member at the placement that heard of its first host while it runs may rebind.
    async fn may_rebind_once_it_learned_a_host(tag: &str, placement: EndpointPlacement) -> bool {
        let scratch = Scratch::new(tag).await;
        let member = member_that_learned_a_host(&scratch, placement).await;
        drop(scratch);
        member.next_rebind().is_some()
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_5_a_member_that_learned_a_host_may_rebind_on_every_address_and_never_on_loopback()
     {
        let on_loopback = EndpointPlacement::OnLoopbackAlone;
        let on_every_address = EndpointPlacement::default();

        assert!(!may_rebind_once_it_learned_a_host("stays", on_loopback).await);
        assert!(may_rebind_once_it_learned_a_host("moves", on_every_address).await);
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_5_a_member_without_a_host_never_rebinds_nor_holds_a_rebind_back_on_silence_alone_or_not_and_one_with_a_host_rebinds()
     {
        for company in [
            Company::Nobody,
            Company::OnlinePeer,
            Company::MemberNeighbor,
        ] {
            assert_eq!(
                rebinds_through_a_long_silence(&[], company).await,
                Vec::<&str>::new(),
                "beside {company:?}"
            );
        }
        assert!(
            rebinds_through_a_long_silence(&[HOST_SEED], Company::Nobody)
                .await
                .contains(&REBINDING)
        );
    }

    #[tokio::test]
    async fn spec_3_8_a_rebind_strips_the_relays_found_down_from_other_members_entries_only_and_keeps_the_table()
     {
        let scratch = Scratch::new("strip").await;
        let rebinds = RebindLog::default();
        let peer =
            QuietNode::answering(PEER_SEED, &[LIVE_RELAY, DEAD_RELAY, PEER_ONLY_RELAY]).await;
        let (member_endpoint, starting) = spawn_member(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_host_relays(&[(LIVE_HOST_SEED, LIVE_RELAY), (DEAD_HOST_SEED, DEAD_RELAY)])
                .with_relay_probe(answering_only(LIVE_RELAY))
                .with_report(rebinds.sink()),
        )
        .await;
        peer.introduce_to(&member_endpoint).await;
        let held_before = lookup_entry(&member_endpoint, PEER_SEED).await.unwrap();
        let member = starting.await.unwrap();

        let rebound = rebinds
            .nth_within(0, SPEC_JOIN_TIMEOUT + REBIND_SLACK)
            .await;
        let stripped = entry_within(
            &member,
            PEER_SEED,
            "peer's lookup entry without the dead relay",
            |entry| !relays_of(entry).contains(&DEAD_RELAY.to_owned()),
            REBINDS_JOIN_ONCE_DEAF_WITHIN,
        )
        .await
        .or_fail_the_test();
        let dead_host = lookup_entry_of(&member, DEAD_HOST_SEED).await.unwrap();

        rebound.or_fail_the_test();
        assert_eq!(
            relays_of(&held_before),
            vec![DEAD_RELAY, LIVE_RELAY, PEER_ONLY_RELAY]
        );
        assert_eq!(relays_of(&stripped), vec![LIVE_RELAY, PEER_ONLY_RELAY]);
        assert_eq!(
            stripped.ip_addrs().collect::<Vec<_>>(),
            held_before.ip_addrs().collect::<Vec<_>>()
        );
        assert_eq!(relays_of(&dead_host), vec![DEAD_RELAY]);
        assert!(
            member
                .node
                .peers()
                .iter()
                .any(|listed| listed.card == card(PEER_SEED))
        );
        drop(scratch);
    }

    /// Spec 3.8: a relay silent at one rebind is left out of the look for a card until a later rebind's probe of it is answered.
    #[tokio::test]
    async fn spec_3_8_a_relay_a_rebind_found_down_is_left_out_of_the_look_for_a_card_never_fed_until_a_later_rebind_finds_it_answering()
     {
        let scratch = Scratch::new("look-past-down").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let (record, mut events) = recorded_events();
        let healed = Arc::new(AtomicBool::new(false));
        let heals = Arc::clone(&healed);
        let (_member_endpoint, starting) = spawn_member(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_host_relays(&[(LIVE_HOST_SEED, LIVE_RELAY), (DEAD_HOST_SEED, DEAD_RELAY)])
                .going_out(WayOut {
                    relays: vec![relay_url(LIVE_RELAY), relay_url(DEAD_RELAY)],
                    way_to_relays: Arc::default(),
                })
                .with_relay_probe(answered_by(move |relay| {
                    let answers = relay == relay_url(LIVE_RELAY) || heals.load(Ordering::SeqCst);
                    async move { answers }
                }))
                .with_monotonic(clock.monotonic())
                .with_report(record),
        )
        .await;
        let at = |relays: &[&str]| {
            Some(
                relays
                    .iter()
                    .map(|relay| TransportAddr::Relay(relay_url(relay)))
                    .collect::<BTreeSet<_>>(),
            )
        };
        let never_fed = secret_key(NEVER_FED_SEED).public();
        clock
            .moved_by_the_span_a_waiter_waits("the join timeout", SPEC_JOIN_TIMEOUT)
            .await;
        let member = starting.await.unwrap();
        recorded_until(
            &mut events,
            STATE_COUNTERS,
            |fields| was_taken_at(fields, REBOUND_MOMENT),
            SNAPSHOT_AT_THE_REBIND_WITHIN,
        )
        .await
        .or_fail_the_test();
        let after_the_first_rebind =
            addresses_looked_up(&member.node.client.endpoint().unwrap(), never_fed).await;

        healed.store(true, Ordering::SeqCst);
        clock.move_forward(SPEC_REBIND_INTERVAL);
        recorded_until(
            &mut events,
            STATE_COUNTERS,
            |fields| was_taken_at(fields, REBOUND_MOMENT),
            SNAPSHOT_AT_THE_REBIND_WITHIN,
        )
        .await
        .or_fail_the_test();
        let after_the_second_rebind =
            addresses_looked_up(&member.node.client.endpoint().unwrap(), never_fed).await;

        assert_eq!(after_the_first_rebind, at(&[LIVE_RELAY]));
        assert_eq!(after_the_second_rebind, at(&[LIVE_RELAY, DEAD_RELAY]));
        drop(scratch);
    }

    #[tokio::test]
    async fn observability_decision_9_a_rebind_records_each_member_lookup_entry_it_strips_of_a_relay_found_down_and_none_it_leaves_as_it_was()
     {
        let scratch = Scratch::new("strip-record").await;
        let (record, mut events) = recorded_events();
        let stripped_peer = QuietNode::answering(PEER_SEED, &[STRIPPED_RELAY]).await;
        let kept_peer = QuietNode::answering(KEPT_PEER_SEED, &[KEPT_RELAY]).await;
        let bare_peer = QuietNode::answering(BARE_PEER_SEED, &[]).await;
        let (member_endpoint, starting) = spawn_member(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_host_relays(&[
                    (LIVE_HOST_SEED, KEPT_RELAY),
                    (DEAD_HOST_SEED, STRIPPED_RELAY),
                ])
                .with_relay_probe(answering_only(KEPT_RELAY))
                .with_report(record),
        )
        .await;
        for peer in [&stripped_peer, &kept_peer, &bare_peer] {
            peer.introduce_to(&member_endpoint).await;
        }
        let _member = starting.await.unwrap();

        next_recorded(&mut events, REBINDING)
            .await
            .or_fail_the_test();
        next_recorded(&mut events, STATE_COUNTERS)
            .await
            .or_fail_the_test();
        let (between_the_snapshots, _at_the_fresh_bind) = recorded_until(
            &mut events,
            STATE_COUNTERS,
            |_fields| true,
            SNAPSHOT_AT_THE_REBIND_WITHIN,
        )
        .await
        .or_fail_the_test();

        let replaced: Vec<&EventFields> = between_the_snapshots
            .iter()
            .filter(|(name, _fields)| *name == LOOKUP_REPLACED)
            .map(|(_name, fields)| fields)
            .collect();
        assert_eq!(replaced.len(), 1, "{between_the_snapshots:?}");
        assert_eq!(field(replaced[0], "peer"), Some(&short_peer_id(PEER_SEED)));
        assert_eq!(
            field(replaced[0], "relay"),
            Some(&serde_json::Value::from(false))
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_after_a_rebinds_join_without_a_member_neighbor_the_member_asks_to_join_an_unreachable_member()
     {
        let scratch = Scratch::new("member-joins").await;
        let host = QuietNode::start(HOST_SEED).await;
        let unreachable_member = QuietNode::start(PEER_SEED).await;
        let rebinds = RebindLog::default();

        let member = start_members_reaching(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_hosts(&[HOST_SEED])
                    .with_report(rebinds.sink()),
            ],
            &[(HOST_SEED, host.addr())],
        )
        .await
        .pop()
        .unwrap();
        unreachable_member.introduce_to(&member.endpoint).await;
        let rebound = rebinds
            .nth_within(0, SPEC_DEAF_TIMEOUT + REBIND_SLACK)
            .await
            .or_fail_the_test();
        let met = unreachable_member
            .first_neighbor_up_of(
                FIRST_SEED,
                IROH_DOCUMENTED_CLOSE_LATENCY
                    + SPEC_MEMBER_JOIN_WAIT
                    + SPEC_MEMBER_JOIN_INTERVAL
                    + REBIND_SLACK,
            )
            .await
            .or_fail_the_test();

        assert!(met.duration_since(rebound) >= SPEC_MEMBER_JOIN_WAIT);
        drop(scratch);
    }

    /// The longest the member takes to ask to join the members once its handed clock reads the member join wait past its rebind's join, which the runtime's timer would never reach on a clock an hour ahead.
    const MEMBER_JOIN_ASKED_ONCE_THE_CLOCK_READS_IT_WITHIN: Duration = Duration::from_secs(5);
    /// Whether the event's fields name the peer of the test.
    fn event_names_the_peer(fields: &EventFields) -> bool {
        fields.contains(&(PEER, short_peer_id(PEER_SEED)))
    }

    /// The longest the member takes to record a peer a gossip neighbor once that peer recorded the member one, bounded as a close is: by iroh's documented close latency and the rebind slack.
    const NEIGHBOR_UP_RECORDED_WITHIN: Duration =
        IROH_DOCUMENTED_CLOSE_LATENCY.saturating_add(REBIND_SLACK);
    /// The longest the member takes to record a gossip neighbor gone once that neighbor's endpoint closed.
    const NEIGHBOR_DOWN_RECORDED_WITHIN: Duration =
        IROH_DOCUMENTED_CLOSE_LATENCY.saturating_add(REBIND_SLACK);

    #[tokio::test]
    async fn spec_3_8_after_a_rebinds_join_the_member_asks_to_join_an_unreachable_member_once_its_handed_clock_reads_the_member_join_wait_then_one_member_join_interval_after_each_ask()
     {
        let scratch = Scratch::new("joins-on-clock").await;
        let host = QuietNode::start(HOST_SEED).await;
        let unreachable_member = QuietNode::start(PEER_SEED).await;
        let clock = StandingClock::standing_an_hour_ahead();
        let started = clock.now();
        let (record, mut events) = recorded_events();
        let running_host = [(HOST_SEED, host.addr())];

        let (mut members, ()) = tokio::join!(
            start_members_reaching(
                &scratch,
                vec![
                    MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                        .with_hosts(&[HOST_SEED])
                        .with_report(record)
                        .with_monotonic(clock.monotonic()),
                ],
                &running_host,
            ),
            async {
                joined_and_asked_for_presence(&mut events).await;
                clock.move_forward(SPEC_OBSERVER_WAIT);
            }
        );
        let member = members.pop().unwrap();
        unreachable_member.introduce_to(&member.endpoint).await;
        status_within(
            &member,
            PEER_SEED,
            "peer listed as unreachable",
            |status| matches!(status, Status::Unreachable { .. }),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        clock.move_forward(SPEC_DEAF_TIMEOUT);
        let rebound_at = clock.now();
        recorded_until(&mut events, REBINDING, |_fields| true, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
        joined_and_asked_for_presence(&mut events).await;
        let first_ask_due = later_by(clock.now(), SPEC_MEMBER_JOIN_WAIT);
        let mut asked = BTreeSet::from([
            later_by(started, SPEC_OBSERVER_WAIT),
            later_by(started, SPEC_JOIN_TIMEOUT),
            later_by(started, SPEC_DEAF_TIMEOUT),
            later_by(started, SPEC_STATE_SNAPSHOT_INTERVAL),
            later_by(rebound_at, SPEC_LOOK_BOUND),
            later_by(rebound_at, SPEC_OLD_ROUTER_WAIT),
            first_ask_due,
            later_by(rebound_at, SPEC_JOIN_TIMEOUT),
            later_by(rebound_at, SPEC_REBIND_INTERVAL),
            later_by(rebound_at, SPEC_STATE_SNAPSHOT_INTERVAL),
        ]);
        clock.asked_exactly("the member join wait", &asked).await;
        clock.move_late_past(first_ask_due);
        let first_ask_reading = clock.now();
        unreachable_member
            .first_neighbor_up_of(FIRST_SEED, MEMBER_JOIN_ASKED_ONCE_THE_CLOCK_READS_IT_WITHIN)
            .await
            .unwrap_or_else(|missed| {
                panic!("the unreachable member met no ask to join: {missed}, counted from the clock reading the member join wait")
            });
        recorded_until(
            &mut events,
            NEIGHBOR_UP,
            event_names_the_peer,
            NEIGHBOR_UP_RECORDED_WITHIN,
        )
        .await
        .or_fail_the_test();
        closed_within_the_documented_latency(unreachable_member.endpoint.endpoint().close()).await;
        recorded_until(
            &mut events,
            NEIGHBOR_DOWN,
            event_names_the_peer,
            NEIGHBOR_DOWN_RECORDED_WITHIN,
        )
        .await
        .or_fail_the_test();
        let second_ask_due = later_by(first_ask_reading, SPEC_MEMBER_JOIN_INTERVAL);
        asked.insert(second_ask_due);
        clock
            .asked_exactly(
                "the second ask, one member join interval after the first ask's reading",
                &asked,
            )
            .await;
        clock.move_late_past(second_ask_due);

        asked.insert(later_by(clock.now(), SPEC_MEMBER_JOIN_INTERVAL));
        clock
            .asked_exactly(
                "the third ask, one member join interval after the second ask's reading",
                &asked,
            )
            .await;
        drop(scratch);
    }

    const SPEC_LOOK_INTERVAL: Duration = Duration::from_millis(5000);
    const LATER_LOOKS_AT_ONE_HOLD: u32 = 2;
    /// What is left until the next look, counted from the start of the one before, once that one ran out its bound.
    const LOOK_INTERVAL_LEFT_AFTER_ITS_BOUND: Duration =
        SPEC_LOOK_INTERVAL.saturating_sub(SPEC_LOOK_BOUND);
    const REBIND_HELD: &str = "transport.rebind_held";
    /// How far into a hold a payload is heard, short of the next look.
    const HEARD_INTO_THE_HOLD: Duration = Duration::from_millis(1700);
    const CONNECTION_OPENED: &str = "transport.connection_opened";
    const CONNECTION_CLOSED: &str = "transport.connection_closed";
    const CONNECTION: &str = "connection";

    /// A member standing on a clock the test moves, with the events it records and the gossip connection it holds to its member neighbor.
    struct MemberOnItsClock {
        member: Member,
        clock: StandingClock,
        events: tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        neighbor_connection: serde_json::Value,
    }

    /// The gossip connection to the seed's node whose opening the events hold.
    fn gossip_connection_opened_to(seed: u8, events: &[RecordedEvent]) -> serde_json::Value {
        events
            .iter()
            .find(|(name, fields)| {
                *name == CONNECTION_OPENED
                    && fields.contains(&(PEER, short_peer_id(seed)))
                    && fields.contains(&("protocol", serde_json::Value::from("gossip")))
            })
            .and_then(|(_name, fields)| field(fields, CONNECTION).cloned())
            .unwrap_or_else(|| panic!("no gossip connection opened to seed {seed}: {events:?}"))
    }

    /// Every event recorded before the one of the name about the seed's node.
    pub(in crate::node) async fn recorded_until_about(
        events: &mut tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        name: &str,
        seed: u8,
    ) -> Vec<RecordedEvent> {
        recorded_until(
            events,
            name,
            |fields| fields.contains(&(PEER, short_peer_id(seed))),
            NEIGHBOR_DOWN_RECORDED_WITHIN,
        )
        .await
        .or_fail_the_test()
        .0
    }

    impl MemberOnItsClock {
        /// Waits until the member has asked to be woken the span past its clock's reading.
        async fn waits_for(&self, waiter: &str, span: Duration) {
            self.clock
                .asked_to_wake(waiter, later_by(self.clock.now(), span))
                .await;
        }

        /// The rebinds, the neighbors gone and the close of the connection to the member neighbor among the events the member recorded and no wait consumed yet.
        fn partings_recorded(&mut self) -> Vec<RecordedEvent> {
            self.events_recorded()
                .into_iter()
                .filter(|event| self.is_a_parting(event))
                .collect()
        }

        /// Whether the event is a rebind, a neighbor gone or the close of the connection to the member neighbor.
        fn is_a_parting(&self, (name, fields): &RecordedEvent) -> bool {
            [REBINDING, NEIGHBOR_DOWN].contains(name)
                || (*name == CONNECTION_CLOSED
                    && field(fields, CONNECTION) == Some(&self.neighbor_connection))
        }

        /// Moves the clock past the deaf timeout and waits until the member holds its rebind back, asking to look again the look interval later.
        async fn holds_its_rebind_back(&self) {
            self.clock.move_forward(SPEC_DEAF_TIMEOUT);
            self.waits_for("the next look at the rebind held back", SPEC_LOOK_INTERVAL)
                .await;
        }

        /// Moves the clock by the span to a look at relays whose handshakes never end and, once the look has reached the port of each, by the bound of one look, and waits until the member asks to look again.
        #[cfg(feature = "relay")]
        async fn holds_after_a_look_at_stalled_relays(
            &self,
            until_the_look: Duration,
            relays: &[&RelayBehindAPort],
        ) {
            let taken_before_the_look: Vec<usize> = relays
                .iter()
                .map(|relay| relay.connections_taken())
                .collect();
            self.clock.move_forward(until_the_look);
            for (relay, taken) in relays.iter().zip(taken_before_the_look) {
                relay.reached_since(taken).await;
            }
            self.clock
                .moved_by_the_span_a_waiter_waits("the answers of the relays", SPEC_LOOK_BOUND)
                .await;
            self.waits_for(
                "the next look at the rebind held back",
                LOOK_INTERVAL_LEFT_AFTER_ITS_BOUND,
            )
            .await;
        }

        /// Waits until the member records the rebind of a deaf member, and returns every event it recorded before.
        async fn rebinds_deaf(&mut self) -> Vec<RecordedEvent> {
            recorded_until(
                &mut self.events,
                REBINDING,
                |fields| fields.contains(&("cause", serde_json::Value::from("deaf"))),
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test()
            .0
        }

        /// What a send to the handle ends with when the member's clock moves once, by as long as its rebind waits for its old router.
        async fn sends_until_the_old_router_is_given_up(
            &self,
            to: &str,
        ) -> Result<crate::node::send::Delivery, crate::node::send::Undelivered> {
            let (sent, ()) = tokio::join!(
                biased;
                self.member.node.send(to, SENT_BODY),
                moved_past_the_old_router_wait(&self.clock),
            );
            sent
        }

        /// Whether the next relay the member records probed answered.
        async fn next_relay_probed_answered(&mut self) -> bool {
            let probed = next_recorded(&mut self.events, RELAY_PROBED)
                .await
                .or_fail_the_test();
            field(&probed, "answered") == Some(&serde_json::Value::from(true))
        }

        /// Every event the member recorded and no wait consumed yet, in order.
        fn events_recorded(&mut self) -> Vec<RecordedEvent> {
            std::iter::from_fn(|| self.events.try_recv().ok()).collect()
        }
    }

    /// Two members, each other's gossip neighbors and listing each other online, whose only host stood until both were joined and has gone since, every probe of its relay answered by the probe given.
    async fn two_members_whose_only_host_has_gone(
        scratch: &Scratch,
        probe_relay: &RelayCheck,
    ) -> (MemberOnItsClock, MemberOnItsClock) {
        two_members_whose_running_host_has_gone(scratch, &[(HOST_SEED, DEAD_RELAY)], probe_relay)
            .await
    }

    /// Two members, each other's gossip neighbors and listing each other online, knowing the hosts by their relays, the one of them that ran having stood until both were joined and gone since, every probe of a relay answered by the probe given.
    async fn two_members_whose_running_host_has_gone(
        scratch: &Scratch,
        host_relays: &[(u8, &str)],
        probe_relay: &RelayCheck,
    ) -> (MemberOnItsClock, MemberOnItsClock) {
        two_members_going_out_whose_running_host_has_gone(
            scratch,
            host_relays,
            probe_relay,
            &WayOut::default(),
            &EndpointPlacement::default(),
        )
        .await
    }

    /// The two members of `two_members_whose_running_host_has_gone`, their endpoints bound with the way out given and the first one's where it is placed.
    async fn two_members_going_out_whose_running_host_has_gone(
        scratch: &Scratch,
        host_relays: &[(u8, &str)],
        probe_relay: &RelayCheck,
        way_out: &WayOut,
        first_placed: &EndpointPlacement,
    ) -> (MemberOnItsClock, MemberOnItsClock) {
        let host = QuietNode::start(HOST_SEED).await;
        let running_host = [(HOST_SEED, host.addr())];
        let clocks = [
            StandingClock::standing_an_hour_ahead(),
            StandingClock::standing_an_hour_ahead(),
        ];
        let (first_record, mut first_events) = recorded_events();
        let (second_record, mut second_events) = recorded_events();
        let plan = |seed, handle, public, other, clock: &StandingClock, record: RunRecord| {
            MemberPlan::new(seed, handle, public)
                .with_host_relays(host_relays)
                .reaching(&[other])
                .going_out(way_out.clone())
                .with_relay_probe(Arc::clone(probe_relay))
                .with_monotonic(clock.monotonic())
                .with_register(crate::net::direct::HeldConnections::new(
                    Arc::new(RuntimeClock),
                    TransportRecord::new(Arc::clone(&record), test_salt()),
                ))
                .with_report(record)
        };
        let (members, neighbor_connections) = tokio::join!(
            start_members_reaching(
                scratch,
                vec![
                    plan(
                        FIRST_SEED,
                        FIRST_HANDLE,
                        FIRST_PUBLIC,
                        SECOND_SEED,
                        &clocks[0],
                        first_record,
                    )
                    .placed(first_placed.clone()),
                    plan(
                        SECOND_SEED,
                        SECOND_HANDLE,
                        SECOND_PUBLIC,
                        FIRST_SEED,
                        &clocks[1],
                        second_record,
                    ),
                ],
                &running_host,
            ),
            async {
                let mut neighbor_connections = Vec::new();
                for (clock, events, other) in [
                    (&clocks[0], &mut first_events, SECOND_SEED),
                    (&clocks[1], &mut second_events, FIRST_SEED),
                ] {
                    let mut until_neighbors = joined_and_asked_for_presence(events).await;
                    clock
                        .moved_by_the_span_a_waiter_waits("the observer wait", SPEC_OBSERVER_WAIT)
                        .await;
                    until_neighbors.extend(recorded_until_about(events, NEIGHBOR_UP, other).await);
                    neighbor_connections.push(gossip_connection_opened_to(other, &until_neighbors));
                }
                neighbor_connections
            }
        );
        let mut pair: Vec<MemberOnItsClock> = members
            .into_iter()
            .zip(clocks)
            .zip([first_events, second_events])
            .zip(neighbor_connections)
            .map(
                |(((member, clock), events), neighbor_connection)| MemberOnItsClock {
                    member,
                    clock,
                    events,
                    neighbor_connection,
                },
            )
            .collect();
        for (member, other) in pair.iter().zip([SECOND_SEED, FIRST_SEED]) {
            status_within(
                &member.member,
                other,
                "other member listed online",
                |status| status == Status::Online,
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test();
        }
        closed_within_the_documented_latency(host.endpoint.endpoint().close()).await;
        for member in &mut pair {
            recorded_until_about(&mut member.events, NEIGHBOR_DOWN, HOST_SEED).await;
        }
        let second = pair.pop().unwrap();
        (pair.pop().unwrap(), second)
    }

    /// What a short sleep leaves of the deaf timeout.
    const LEFT_AFTER_A_SHORT_SLEEP: Duration = Duration::from_millis(1300);
    /// A sleep of the machine that ends short of the deaf timeout.
    const SHORT_SLEEP: Duration = SPEC_DEAF_TIMEOUT.saturating_sub(LEFT_AFTER_A_SHORT_SLEEP);

    #[tokio::test]
    async fn d46_a_member_whose_machine_slept_less_than_the_deaf_timeout_waits_the_rest_and_once_its_sleeps_pass_it_rebinds_and_waits_the_whole_rebind_interval()
     {
        let scratch = Scratch::new("machine-slept").await;
        let (mut first, _second) =
            two_members_whose_only_host_has_gone(&scratch, &answering_only(DEAD_RELAY)).await;
        first
            .waits_for("the deaf timeout of a machine awake", SPEC_DEAF_TIMEOUT)
            .await;

        first.clock.sleep_through(SHORT_SLEEP);
        first
            .waits_for(
                "the rest of the deaf timeout at the first wake",
                LEFT_AFTER_A_SHORT_SLEEP,
            )
            .await;
        assert_eq!(first.partings_recorded(), Vec::new());
        first.clock.sleep_through(LEFT_AFTER_A_SHORT_SLEEP);

        first.rebinds_deaf().await;
        first
            .waits_for("the next rebind", SPEC_REBIND_INTERVAL)
            .await;
        drop(scratch);
    }

    /// A sleep of the machine, far longer than every span of the rebind.
    const LONG_SLEEP: Duration = Duration::from_secs(3600);

    #[tokio::test]
    async fn d46_a_member_that_hears_a_payload_after_its_machine_slept_waits_the_whole_deaf_timeout_from_it()
     {
        let scratch = Scratch::new("machine-woke").await;
        let (mut first, _second) =
            two_members_whose_only_host_has_gone(&scratch, &no_relay_answers()).await;
        let witness = Witness::joined_through(WITNESS_SEED, None, &first.member.endpoint).await;
        recorded_until_about(&mut first.events, NEIGHBOR_UP, WITNESS_SEED).await;
        first.clock.sleep_through(LONG_SLEEP);
        first
            .waits_for("the next look at the rebind held back", SPEC_LOOK_INTERVAL)
            .await;

        first.clock.move_forward(HEARD_INTO_THE_HOLD);
        witness
            .broadcast_as(
                WITNESS_SEED,
                presence_request(card(WITNESS_SEED), wall_clock_ms()),
            )
            .await;
        recorded_until_about(&mut first.events, PAYLOAD_ACCEPTED, WITNESS_SEED).await;
        first
            .waits_for("the deaf timeout after the payload", SPEC_DEAF_TIMEOUT)
            .await;

        drop(scratch);
    }

    /// The way the program asks a relay, trusting the certificates given.
    fn asked_as_production_asks(
        certificates: impl IntoIterator<Item = CertificateDer<'static>>,
    ) -> RelayCheck {
        relay_check_as_a_member(
            &CaTlsConfig::custom_roots(certificates),
            DnsResolver::new,
            SecretKey::generate,
        )
        .unwrap()
    }

    /// The probe of a relay that is down: it answers no at once.
    fn no_relay_answers() -> RelayCheck {
        answered_by(|_relay| async { false })
    }

    #[tokio::test]
    async fn members_without_a_host_1_two_neighbors_whose_only_host_is_gone_stay_together_past_the_deaf_timeout()
     {
        let scratch = Scratch::new("no-host-stay").await;
        let (mut first, mut second) =
            two_members_whose_only_host_has_gone(&scratch, &no_relay_answers()).await;

        for member in [&first, &second] {
            member.clock.move_forward(SPEC_DEAF_TIMEOUT);
        }
        for member in [&first, &second] {
            member
                .waits_for("the wait that follows the deaf timeout", SPEC_JOIN_TIMEOUT)
                .await;
        }
        let sent = first.member.node.send(SECOND_HANDLE, SENT_BODY).await;

        let partings = [first.partings_recorded(), second.partings_recorded()];
        assert!(
            sent.is_ok() && partings.iter().all(Vec::is_empty),
            "the members parted: the send ended {sent:?}; they recorded {partings:?}"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn a_rebind_keeps_its_ports_5_two_members_deaf_at_once_beside_a_relay_that_answers_meet_again_on_the_addresses_they_hold()
     {
        let scratch = Scratch::new("kept-ports").await;
        let pair =
            two_members_whose_only_host_has_gone(&scratch, &answering_only(DEAD_RELAY)).await;
        let [(first, mut first_events), (_second, mut second_events)] =
            <[MemberOnItsClock; 2]>::from(pair).map(|member| {
                member.clock.move_forward(SPEC_DEAF_TIMEOUT);
                (member.member.node, member.events)
            });

        for events in [&mut first_events, &mut second_events] {
            recorded_until(
                events,
                STATE_COUNTERS,
                |fields| was_taken_at(fields, REBOUND_MOMENT),
                SNAPSHOT_AT_THE_REBIND_WITHIN,
            )
            .await
            .or_fail_the_test();
        }

        recorded_until_about(&mut first_events, NEIGHBOR_UP, SECOND_SEED).await;
        first.send(SECOND_HANDLE, SENT_BODY).await.unwrap();
        drop(scratch);
    }

    /// Two members whose only host has gone, the first in a rebind that waits for its chosen port, which its old endpoint holds until the test drops it.
    async fn two_members_the_first_in_a_rebind_that_waits_for_its_port(
        scratch: &Scratch,
    ) -> (MemberOnItsClock, MemberOnItsClock) {
        let (first, second) = two_members_going_out_whose_running_host_has_gone(
            scratch,
            &[(HOST_SEED, DEAD_RELAY)],
            &answering_only(DEAD_RELAY),
            &WayOut::default(),
            &EndpointPlacement::OnEveryAddress(ChosenPlacement {
                udp_port: Some(port_for_one_test()),
                ..ChosenPlacement::default()
            }),
        )
        .await;
        first.clock.move_forward(SPEC_DEAF_TIMEOUT);
        first
            .waits_for(PORT_RETRY_WAITER, WISHED_PORT_RETRY_INTERVAL)
            .await;
        (first, second)
    }

    /// What the call ends with when it begins while the member's rebind waits for the port its old endpoint holds, which is let go once the call has begun.
    async fn called_until_the_port_is_free<Ended>(
        clock: &StandingClock,
        old_endpoint: BoundEndpoint,
        call: impl Future<Output = Ended>,
    ) -> Ended {
        tokio::select! {
            (ended, ()) = async { tokio::join!(call, async { drop(old_endpoint) }) } => ended,
            () = async {
                loop {
                    moved_to_the_next_try(clock).await;
                }
            } => panic!("the clock stopped moving"),
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_send_called_in_its_own_sessions_rebind_goes_out_by_the_fresh_endpoint() {
        let scratch = Scratch::new("send-in-rebind").await;
        let (first, second) =
            two_members_the_first_in_a_rebind_that_waits_for_its_port(&scratch).await;
        let Member { node, endpoint, .. } = first.member;

        let sent = called_until_the_port_is_free(
            &first.clock,
            endpoint,
            node.send(SECOND_HANDLE, SENT_BODY),
        )
        .await;

        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(inbox_frames(&second.member, 1).await[0]["body"], SENT_BODY);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_a_send_called_while_its_own_sessions_rebind_closes_the_old_endpoint_goes_out_by_the_fresh_one()
     {
        let scratch = Scratch::new("send-at-close").await;
        let (mut first, second) =
            two_members_whose_only_host_has_gone(&scratch, &answering_only(DEAD_RELAY)).await;
        let unanswered = UnansweredDial::begun_from(&first.member.endpoint).await;
        first.clock.move_forward(SPEC_DEAF_TIMEOUT);
        first.rebinds_deaf().await;

        let mut sending = Box::pin(first.member.node.send(SECOND_HANDLE, SENT_BODY));
        assert!(answered_at_once(&mut sending).await.is_none());
        assert!(
            !first.member.endpoint.is_closed(),
            "the old endpoint had closed before the send was called"
        );
        let sent = answered_within(REBIND_ENDS_WITHIN, "answer of the send", sending)
            .await
            .or_fail_the_test();

        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(inbox_frames(&second.member, 1).await[0]["body"], SENT_BODY);
        drop(unanswered);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_a_send_called_at_a_wake_arrives_though_a_connection_that_slept_keeps_the_old_router_waiting()
     {
        let scratch = Scratch::new("send-at-wake").await;
        let (mut first, second) =
            two_members_whose_only_host_has_gone(&scratch, &answering_only(DEAD_RELAY)).await;
        let slept = UnansweredDial::begun_over_a_sleep_from(&first.member.endpoint, SLEPT).await;
        first.clock.move_forward(SPEC_DEAF_TIMEOUT);
        first.rebinds_deaf().await;

        let sent = first
            .sends_until_the_old_router_is_given_up(SECOND_HANDLE)
            .await;

        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(inbox_frames(&second.member, 1).await[0]["body"], SENT_BODY);
        drop(slept);
        drop(scratch);
    }

    /// A Presence of the peer that says it is reached at the address.
    fn presence_of_the_peer_at(addr: Addr) -> Payload {
        let introduction = peer_introduction(addr);
        Payload::Presence(Presence {
            v: introduction.v,
            card: card(PEER_SEED),
            handle: PEER_HANDLE.to_owned(),
            public: introduction.public,
            attached: introduction.attached,
            addr: introduction.addr,
            seq: wall_clock_ms(),
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    /// A member whose host is back and heard no more, and which lists the peer at an address where a stranger answers each dial under its own key; its rebinds and its direct requests are timed by a clock each.
    struct SendingPastAStranger {
        node: Arc<Node>,
        first_endpoint: BoundEndpoint,
        clock: StandingClock,
        requests_clock: StandingClock,
        events: tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        _host: Witness,
    }

    impl SendingPastAStranger {
        /// Starts the member and the stranger, and returns once the member's own Introduce to the peer has failed at the stranger.
        async fn started(scratch: &Scratch) -> Self {
            let clock = StandingClock::standing_an_hour_ahead();
            let requests_clock = StandingClock::standing_now();
            let (record, mut events) = recorded_events();
            let (endpoint, starting) = spawn_member(
                scratch,
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_host_relays(&[(HOST_SEED, DEAD_RELAY)])
                    .with_relay_probe(answering_only(DEAD_RELAY))
                    .with_monotonic(clock.monotonic())
                    .with_register(HeldConnections::new(
                        requests_clock.monotonic(),
                        TransportRecord::new(Arc::clone(&record), test_salt()),
                    ))
                    .with_report(record),
            )
            .await;
            let host = Witness::joined_through(HOST_SEED, None, &endpoint).await;
            joined_and_asked_for_presence(&mut events).await;
            clock
                .moved_by_the_span_a_waiter_waits("the observer wait", SPEC_OBSERVER_WAIT)
                .await;
            let member = starting.await.unwrap();
            let stranger = bind(THIRD_SEED).await;
            host.broadcast_as(
                PEER_SEED,
                presence_of_the_peer_at(stranger.endpoint().wire_addr()),
            )
            .await;
            answering_every_dial(stranger);
            status_within(
                &member,
                PEER_SEED,
                "peer held unreachable past the stranger",
                |status| matches!(status, Status::Unreachable { .. }),
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test();
            Self {
                node: Arc::new(member.node),
                first_endpoint: member.endpoint,
                clock,
                requests_clock,
                events,
                _host: host,
            }
        }

        /// Returns once a dial that the stranger has answered pauses, the first time since it began.
        async fn dial_pauses_after_the_stranger(&self) {
            self.requests_clock
                .asked_to_wake(
                    "the first pause of a dial that the stranger answered",
                    later_by(self.requests_clock.now(), BUILT_FIRST_PAUSE_BETWEEN_DIALS),
                )
                .await;
        }

        /// Ends the pause of the dial.
        fn dial_goes_on(&self) {
            self.requests_clock
                .move_forward(BUILT_FIRST_PAUSE_BETWEEN_DIALS);
        }

        /// Has the member rebind while its dial pauses, which goes on once the first endpoint is closed, and returns once the fresh one is bound.
        async fn rebinds_under_the_dial(&mut self) {
            self.clock.move_forward(SPEC_DEAF_TIMEOUT);
            found_within(
                REBIND_ENDS_WITHIN,
                "close of the first endpoint",
                async || self.first_endpoint.is_closed().then_some(()),
            )
            .await
            .or_fail_the_test();
            self.dial_goes_on();
            recorded_until(
                &mut self.events,
                STATE_COUNTERS,
                |fields| was_taken_at(fields, REBOUND_MOMENT),
                SNAPSHOT_AT_THE_REBIND_WITHIN,
            )
            .await
            .or_fail_the_test();
        }

        /// Starts the peer's next process and returns it, with the client that holds its connection to the member open, once the member has learned from it where it is reached.
        async fn peer_is_back(&mut self) -> (QuietNode, DirectClient) {
            let peer = QuietNode::answering(PEER_SEED, &[]).await;
            let connected = peer
                .introduce_to(&self.node.client.endpoint().unwrap())
                .await;
            recorded_until_about(&mut self.events, LOOKUP_REPLACED, PEER_SEED).await;
            (peer, connected)
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_send_kept_waiting_by_a_stranger_when_its_own_session_rebinds_goes_on_by_the_fresh_endpoint_and_arrives_once_its_receiver_is_back()
     {
        let scratch = Scratch::new("stranger-rebind").await;
        let mut sending = SendingPastAStranger::started(&scratch).await;
        let node = Arc::clone(&sending.node);
        let sent = tokio::spawn(async move { node.send(PEER_HANDLE, SENT_BODY).await });
        sending.dial_pauses_after_the_stranger().await;

        sending.rebinds_under_the_dial().await;
        sending.dial_pauses_after_the_stranger().await;
        let (peer, _connected) = sending.peer_is_back().await;
        sending.dial_goes_on();
        let sent = answered_within(PAYLOAD_WAIT, "answer of the send", sent)
            .await
            .or_fail_the_test()
            .unwrap();

        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(*peer.messages.entries(), [SENT_BODY]);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_a_broadcast_called_in_its_own_sessions_rebind_goes_out_by_the_fresh_endpoint()
     {
        let scratch = Scratch::new("cast-in-rebind").await;
        let (first, second) =
            two_members_the_first_in_a_rebind_that_waits_for_its_port(&scratch).await;
        let Member { node, endpoint, .. } = first.member;
        let to_the_second = [SECOND_HANDLE.to_owned()];

        let results = called_until_the_port_is_free(
            &first.clock,
            endpoint,
            node.broadcast(&to_the_second, SENT_BODY),
        )
        .await;

        assert!(results[0].outcome.is_ok(), "{results:?}");
        assert_eq!(inbox_frames(&second.member, 1).await[0]["body"], SENT_BODY);
        drop(scratch);
    }

    #[tokio::test]
    async fn a_rebind_keeps_its_ports_5_a_member_whose_own_old_endpoint_still_holds_its_ports_takes_others_at_once()
     {
        let scratch = Scratch::new("own-ports").await;
        let (report, kept) = events_kept();
        let presence_loop = idle_presence_loop(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_report(report)
                .with_monotonic(StandingClock::standing_now().monotonic()),
        )
        .await;
        let old_endpoint_holding_its_ports = presence_loop.endpoint.endpoint().clone();

        let flow = answered_within(
            REBIND_ENDS_WITHIN,
            "end of the rebind on a clock that stands",
            Box::pin(presence_loop.rebind(RebindCause::Deaf)),
        )
        .await
        .or_fail_the_test();

        let ControlFlow::Continue(presence_loop) = flow else {
            panic!("the rebind stopped the loop");
        };
        let sockets_held = old_endpoint_holding_its_ports.bound_sockets();
        assert!(
            presence_loop
                .endpoint
                .endpoint()
                .bound_sockets()
                .iter()
                .all(|socket| !sockets_held.contains(socket))
        );
        let waited_for_a_port = kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|(name, _fields, _line)| *name == PORT_AWAITED);
        assert!(!waited_for_a_port);
        drop(scratch);
    }

    /// The probe of a relay that is down until the test brings it up, and the switch that does.
    fn relay_down_until_switched_on() -> (RelayCheck, Arc<std::sync::atomic::AtomicBool>) {
        let up = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let switch = Arc::clone(&up);
        let probe = answered_by(move |_relay| {
            let answers = up.load(std::sync::atomic::Ordering::SeqCst);
            async move { answers }
        });
        (probe, switch)
    }

    /// Whether the events hold a rebind held back.
    fn holds_a_rebind_held(events: &[RecordedEvent]) -> bool {
        events.iter().any(|(name, _fields)| *name == REBIND_HELD)
    }

    #[tokio::test]
    async fn members_without_a_host_2_a_held_rebind_goes_ahead_at_the_look_5000_ms_later_that_finds_a_relay_answering()
     {
        let scratch = Scratch::new("no-host-returns").await;
        let (probe_relay, relay_up) = relay_down_until_switched_on();
        let (mut first, _second) =
            two_members_whose_only_host_has_gone(&scratch, &probe_relay).await;
        first.holds_its_rebind_back().await;

        relay_up.store(true, std::sync::atomic::Ordering::SeqCst);
        first.clock.move_forward(SPEC_LOOK_INTERVAL);
        let before_the_rebind = first.rebinds_deaf().await;

        assert!(
            holds_a_rebind_held(&before_the_rebind),
            "{before_the_rebind:?}"
        );
        assert!(first.next_relay_probed_answered().await);
        first
            .waits_for("the next rebind", SPEC_REBIND_INTERVAL)
            .await;
        drop(scratch);
    }

    /// The time from one failed send to the next, too short for a member that hears of each to be silent for the deaf timeout, and no divisor of it, so that no wait begun at a failed send ends when a look is due.
    const SENDS_FAIL_EVERY: Duration = Duration::from_secs(4);
    const FAILED_SENDS_SHORT_OF_THE_DEAF_TIMEOUT: u32 = 2;
    const DEAF_TIMEOUT_LEFT_AFTER_THE_FAILED_SENDS: Duration = SPEC_DEAF_TIMEOUT
        .saturating_sub(SENDS_FAIL_EVERY.saturating_mul(FAILED_SENDS_SHORT_OF_THE_DEAF_TIMEOUT));

    /// Has the second member tell everybody that it cannot reach a card, as after a send that failed, and returns what the first recorded before it took that report.
    async fn second_tells_of_a_failed_send(
        second: &MemberOnItsClock,
        first: &mut MemberOnItsClock,
    ) -> Vec<RecordedEvent> {
        second.member.node.state.hand_to_loop(LoopEvent::Effects {
            effects: vec![Effect::BroadcastUnreachable(card(MARKER_SEED))],
        });
        recorded_until_about(&mut first.events, DROPPED_PAYLOAD, SECOND_SEED).await
    }

    #[tokio::test]
    async fn members_without_a_host_2_a_member_finds_the_host_that_is_back_though_its_neighbor_keeps_telling_it_of_sends_that_fail()
     {
        let scratch = Scratch::new("vain-sends").await;
        let (probe_relay, relay_up) = relay_down_until_switched_on();
        let (mut first, second) =
            two_members_whose_only_host_has_gone(&scratch, &probe_relay).await;
        for _failed_send in 0..FAILED_SENDS_SHORT_OF_THE_DEAF_TIMEOUT {
            first.clock.move_forward(SENDS_FAIL_EVERY);
            second_tells_of_a_failed_send(&second, &mut first).await;
        }
        first
            .clock
            .move_forward(DEAF_TIMEOUT_LEFT_AFTER_THE_FAILED_SENDS);
        first
            .waits_for("the next look at the rebind held back", SPEC_LOOK_INTERVAL)
            .await;

        let mut before_the_rebind = second_tells_of_a_failed_send(&second, &mut first).await;
        relay_up.store(true, std::sync::atomic::Ordering::SeqCst);
        first.clock.move_forward(SPEC_LOOK_INTERVAL);
        before_the_rebind.extend(first.rebinds_deaf().await);

        let holds_begun = before_the_rebind
            .iter()
            .filter(|(name, _fields)| *name == REBIND_HELD)
            .count();
        assert_eq!(holds_begun, 1, "{before_the_rebind:?}");
        drop(scratch);
    }

    /// A session started while the only host was away and the returned host it joined through, neither known to anybody else, the session's handle assigned on the clock it stands on, which comes third.
    async fn session_beside_the_returned_host(
        scratch: &Scratch,
    ) -> (Member, Witness, StandingClock) {
        let clock = StandingClock::standing_an_hour_ahead();
        let (record, mut events) = recorded_events();
        let (endpoint, starting) = spawn_member(
            scratch,
            MemberPlan::new(THIRD_SEED, THIRD_HANDLE, THIRD_PUBLIC)
                .with_hosts(&[HOST_SEED])
                .with_monotonic(clock.monotonic())
                .with_report(record),
        )
        .await;
        let host = Witness::joined_through(HOST_SEED, None, &endpoint).await;
        joined_and_asked_for_presence(&mut events).await;
        clock
            .moved_by_the_span_a_waiter_waits("the observer wait", SPEC_OBSERVER_WAIT)
            .await;
        (starting.await.unwrap(), host, clock)
    }

    /// Waits until each of the members of the first three seeds lists the two others online.
    async fn lists_whole(members: [&Member; 3]) {
        let seeds = [FIRST_SEED, SECOND_SEED, THIRD_SEED];
        for (member, own_seed) in members.into_iter().zip(seeds) {
            for seed in seeds.into_iter().filter(|seed| *seed != own_seed) {
                status_within(
                    member,
                    seed,
                    &format!("card of seed {seed} listed online by the member of seed {own_seed}"),
                    |status| status == Status::Online,
                    PAYLOAD_WAIT,
                )
                .await
                .or_fail_the_test();
            }
        }
    }

    /// Has the node relay the host's record with the ts, and waits until each member takes it.
    async fn take_the_host_record(
        members: [&mut MemberOnItsClock; 2],
        relayed_by: &Witness,
        ts: u64,
    ) {
        relayed_by
            .broadcast_as(HOST_SEED, infrastructure_of(HOST_SEED, DEAD_RELAY, ts))
            .await;
        for member in members {
            recorded_until(
                &mut member.events,
                PAYLOAD_ACCEPTED,
                |fields| fields.contains(&(TS, ts.into())),
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test();
        }
    }

    #[tokio::test]
    async fn spec_d18_members_that_stayed_together_and_a_session_the_host_brought_back_list_each_other_once_the_members_hear_the_host_again()
     {
        let scratch = Scratch::new("whole-again").await;
        let (mut first, mut second) =
            two_members_whose_only_host_has_gone(&scratch, &no_relay_answers()).await;
        let last_heard = wall_clock_ms() / MILLIS_PER_SECOND;
        let relays_the_last_record =
            Witness::joined_through(MARKER_SEED, None, &second.member.endpoint).await;
        take_the_host_record(
            [&mut first, &mut second],
            &relays_the_last_record,
            last_heard,
        )
        .await;
        let (third, mut host, _clock) = session_beside_the_returned_host(&scratch).await;
        for member in [&first, &second] {
            member.clock.move_forward(TWO_RECORDS_OF_A_HOST);
        }

        host.joins_through(&first.member.endpoint).await;
        recorded_until_about(&mut first.events, NEIGHBOR_UP, HOST_SEED).await;
        host.neighbored_by(FIRST_SEED).await;
        take_the_host_record(
            [&mut first, &mut second],
            &host,
            last_heard.saturating_add(TWO_RECORDS_OF_A_HOST.as_secs()),
        )
        .await;

        lists_whole([&first.member, &second.member, &third]).await;
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_d18_members_that_stayed_together_and_a_session_the_host_brought_back_list_each_other_once_one_that_rebound_through_a_member_hears_the_host()
     {
        let scratch = Scratch::new("whole-by-rebind").await;
        let (probe_relay, relay_up) = relay_down_until_switched_on();
        let (mut first, mut second) =
            two_members_whose_only_host_has_gone(&scratch, &probe_relay).await;
        let last_heard = wall_clock_ms() / MILLIS_PER_SECOND;
        let relays_the_last_record =
            Witness::joined_through(MARKER_SEED, None, &second.member.endpoint).await;
        take_the_host_record(
            [&mut first, &mut second],
            &relays_the_last_record,
            last_heard,
        )
        .await;
        let (third, mut host, clock_of_the_third) =
            session_beside_the_returned_host(&scratch).await;
        first.holds_its_rebind_back().await;
        relay_up.store(true, std::sync::atomic::Ordering::SeqCst);
        first.clock.move_forward(SPEC_LOOK_INTERVAL);
        first.rebinds_deaf().await;
        joined_and_asked_for_presence(&mut first.events).await;
        recorded_until_about(&mut first.events, NEIGHBOR_UP, SECOND_SEED).await;

        host.joins_through(&first.member.node.client.endpoint().unwrap())
            .await;
        recorded_until_about(&mut first.events, NEIGHBOR_UP, HOST_SEED).await;
        host.neighbored_by(FIRST_SEED).await;
        take_the_host_record(
            [&mut first, &mut second],
            &host,
            last_heard.saturating_add(SPEC_DEAF_TIMEOUT.as_secs()),
        )
        .await;
        clock_of_the_third
            .moved_by_the_span_a_waiter_waits(
                "the Presence owed to the member that asked",
                HALF_A_SECOND_BETWEEN_ANSWERS,
            )
            .await;

        lists_whole([&first.member, &second.member, &third]).await;
        drop(scratch);
    }

    #[tokio::test]
    async fn members_without_a_host_2_a_look_that_runs_out_its_3000_ms_is_followed_by_the_next_5000_ms_after_it_began()
     {
        let scratch = Scratch::new("no-host-silent").await;
        let (first, _second) =
            two_members_whose_only_host_has_gone(&scratch, &answering_only(LIVE_RELAY)).await;

        first.clock.move_forward(SPEC_DEAF_TIMEOUT);
        first
            .waits_for("the answer of the relay", SPEC_LOOK_BOUND)
            .await;
        first.clock.move_forward(SPEC_LOOK_BOUND);

        first
            .waits_for(
                "the next look at the rebind held back",
                LOOK_INTERVAL_LEFT_AFTER_ITS_BOUND,
            )
            .await;
        drop(scratch);
    }

    #[tokio::test]
    async fn members_without_a_host_2_a_held_rebind_goes_ahead_at_once_when_the_last_member_neighbor_is_gone()
     {
        let scratch = Scratch::new("no-host-alone").await;
        let (mut first, second) =
            two_members_whose_only_host_has_gone(&scratch, &no_relay_answers()).await;
        first.holds_its_rebind_back().await;

        closed_within_the_documented_latency(second.member.endpoint.close()).await;
        recorded_until_about(&mut first.events, NEIGHBOR_DOWN, SECOND_SEED).await;

        first.rebinds_deaf().await;
        assert!(!first.next_relay_probed_answered().await);
        drop(scratch);
    }

    #[tokio::test]
    async fn members_without_a_host_2_a_payload_heard_ends_the_hold_and_the_deaf_timeout_after_it_begins_another()
     {
        let scratch = Scratch::new("no-host-hears").await;
        let (mut first, _second) =
            two_members_whose_only_host_has_gone(&scratch, &no_relay_answers()).await;
        let witness = Witness::joined_through(WITNESS_SEED, None, &first.member.endpoint).await;
        recorded_until_about(&mut first.events, NEIGHBOR_UP, WITNESS_SEED).await;
        first.holds_its_rebind_back().await;
        assert!(holds_a_rebind_held(&first.events_recorded()));

        first.clock.move_forward(HEARD_INTO_THE_HOLD);
        witness
            .broadcast_as(
                WITNESS_SEED,
                presence_request(card(WITNESS_SEED), wall_clock_ms()),
            )
            .await;
        recorded_until_about(&mut first.events, PAYLOAD_ACCEPTED, WITNESS_SEED).await;
        first
            .waits_for("the deaf timeout after the payload", SPEC_DEAF_TIMEOUT)
            .await;
        first.holds_its_rebind_back().await;

        assert!(holds_a_rebind_held(&first.events_recorded()));
        drop(scratch);
    }

    /// How far into a silence a payload is heard, short of the deaf timeout.
    const HEARD_INTO_THE_SILENCE: Duration = Duration::from_millis(2300);

    /// Has a member hear the peer's payload in a silence, and returns once the member counts the whole deaf timeout from that payload on.
    async fn silence_begins_again_at(tag: &str, payload: Payload) {
        let scratch = Scratch::new(tag).await;
        let (mut first, _second) =
            two_members_whose_only_host_has_gone(&scratch, &no_relay_answers()).await;
        let witness = Witness::joined_through(WITNESS_SEED, None, &first.member.endpoint).await;
        recorded_until_about(&mut first.events, NEIGHBOR_UP, WITNESS_SEED).await;

        first.clock.move_forward(HEARD_INTO_THE_SILENCE);
        witness.broadcast_as(PEER_SEED, payload).await;
        recorded_until_about(&mut first.events, PAYLOAD_ACCEPTED, PEER_SEED).await;

        first
            .waits_for("the deaf timeout after the payload", SPEC_DEAF_TIMEOUT)
            .await;
        drop(scratch);
    }

    #[tokio::test]
    async fn d46_a_presence_heard_ends_the_silence_and_the_deaf_timeout_begins_again() {
        silence_begins_again_at(
            "presence-heard",
            presence_of_the_peer_at(Addr::from_endpoint_report([], [])),
        )
        .await;
    }

    #[tokio::test]
    async fn d46_a_departure_heard_ends_the_silence_and_the_deaf_timeout_begins_again() {
        silence_begins_again_at(
            "departure-heard",
            Payload::Departure(Departure {
                v: Version::CURRENT,
                card: card(PEER_SEED),
                seq: wall_clock_ms(),
                mac: ZERO_MAC,
                sig: ZERO_SIGNATURE,
            }),
        )
        .await;
    }

    #[tokio::test]
    async fn members_without_a_host_3_a_member_that_finds_one_relay_answering_rebinds_after_the_probe_and_closes_nothing_before_it_ends()
     {
        let scratch = Scratch::new("no-host-second").await;
        let (mut first, _second) = two_members_whose_running_host_has_gone(
            &scratch,
            &[(HOST_SEED, DEAD_RELAY), (LIVE_HOST_SEED, LIVE_RELAY)],
            &answering_only(LIVE_RELAY),
        )
        .await;

        first.clock.move_forward(SPEC_DEAF_TIMEOUT);
        first
            .waits_for("the answers of the relays", SPEC_LOOK_BOUND)
            .await;
        assert_eq!(first.partings_recorded(), Vec::new());
        first.clock.move_forward(SPEC_LOOK_BOUND);
        let before_the_rebind = first.rebinds_deaf().await;

        assert!(
            !holds_a_rebind_held(&before_the_rebind),
            "{before_the_rebind:?}"
        );
        assert_ne!(
            first.next_relay_probed_answered().await,
            first.next_relay_probed_answered().await,
            "the probe of one relay was answered and the other's was not"
        );
        drop(scratch);
    }

    /// Introduces the peer to the member and waits until the member has applied the ack of its own Introduce to the peer, so no exchange between them is left in flight.
    async fn introduced_both_ways(peer: &QuietNode, member: &Member, seed: u8) {
        peer.introduce_to(&member.endpoint).await;
        entry_meeting_within(
            member,
            seed,
            "peer's entry showing the ack of the member's own Introduce applied",
            |listed| listed.attached == ATTACHED_ONLY_IN_THE_PEERS_ACK,
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
    }

    #[tokio::test]
    async fn members_without_a_host_3_a_relay_found_down_leaves_every_peers_address_though_a_peer_introduces_itself_with_it_during_the_probe()
     {
        let scratch = Scratch::new("no-host-strip").await;
        let (mut first, _second) = two_members_whose_running_host_has_gone(
            &scratch,
            &[(HOST_SEED, DEAD_RELAY), (LIVE_HOST_SEED, LIVE_RELAY)],
            &answering_only(LIVE_RELAY),
        )
        .await;
        let both_relays = [DEAD_RELAY, LIVE_RELAY];
        let quiet_peer = QuietNode::answering(KEPT_PEER_SEED, &both_relays).await;
        let introducing_peer = QuietNode::answering(PEER_SEED, &both_relays).await;
        introduced_both_ways(&quiet_peer, &first.member, KEPT_PEER_SEED).await;
        introduced_both_ways(&introducing_peer, &first.member, PEER_SEED).await;

        first.clock.move_forward(SPEC_DEAF_TIMEOUT);
        first
            .waits_for("the answers of the relays", SPEC_LOOK_BOUND)
            .await;
        introducing_peer.introduce_to(&first.member.endpoint).await;
        recorded_until_about(&mut first.events, LOOKUP_REPLACED, PEER_SEED).await;
        first.clock.move_forward(SPEC_LOOK_BOUND);
        recorded_until(
            &mut first.events,
            STATE_COUNTERS,
            |fields| was_taken_at(fields, REBOUND_MOMENT),
            SNAPSHOT_AT_THE_REBIND_WITHIN,
        )
        .await
        .or_fail_the_test();

        let fresh_endpoint = first.member.node.client.endpoint().unwrap();
        for (peer, seed) in [
            ("that kept quiet", KEPT_PEER_SEED),
            ("that introduced itself during the probe", PEER_SEED),
        ] {
            let entry = lookup_entry(&fresh_endpoint, seed).await.unwrap();
            assert_eq!(
                relays_of(&entry),
                vec![LIVE_RELAY.to_owned()],
                "the relays of the peer {peer}"
            );
        }
        drop(scratch);
    }

    #[tokio::test]
    async fn members_without_a_host_3_a_relay_found_down_leaves_the_address_of_an_introduce_ack_queued_through_the_rebind()
     {
        let scratch = Scratch::new("no-host-ack").await;
        let mut presence_loop = idle_presence_loop(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_relay_probe(answered_by(
                |relay| async move { relay.to_string() == LIVE_RELAY },
            )),
        )
        .await;
        presence_loop.known_hosts = Arc::new(KnownHosts::new(
            config_with_hosts(vec![
                configured_host_of(card(DEAD_HOST_SEED), DEAD_RELAY),
                configured_host_of(card(LIVE_HOST_SEED), LIVE_RELAY),
            ]),
            NetworkKeeping::InThisProcessAlone,
        ));
        let direct_address = LOOPBACK_ANY_PORT.parse().unwrap();
        let both_relays = [DEAD_RELAY.to_owned(), LIVE_RELAY.to_owned()];
        presence_loop.state.hand_to_loop(LoopEvent::Answered {
            answer: DirectAnswer::Introduce {
                card: card(PEER_SEED),
                words_taken_at_send: presence_loop.state.rows.words_taken(),
                told: None,
                answer: Ok(IntroduceAck::from(peer_introduction(
                    Addr::from_endpoint_report(both_relays, [direct_address]),
                ))),
            },
        });

        let ControlFlow::Continue(mut presence_loop) =
            presence_loop.rebind(RebindCause::Deaf).await
        else {
            panic!("the rebind stopped the loop");
        };
        while let Ok(event) = presence_loop.from_hosts.try_recv() {
            presence_loop.take_loop_event(event).await;
        }

        let entry = presence_loop
            .endpoint
            .address_of(secret_key(PEER_SEED).public())
            .unwrap();
        assert_eq!(relays_of(&entry), vec![LIVE_RELAY.to_owned()]);
        assert_eq!(
            entry.ip_addrs().copied().collect::<Vec<_>>(),
            vec![direct_address]
        );
        drop(scratch);
    }

    /// How an address reaches the loop's queue: in an Introduce the direct server served, or in the ack of an Introduce this node sent.
    #[derive(Clone, Copy, Debug)]
    enum QueuedIn {
        ServedIntroduce,
        IntroduceAck,
    }

    /// The relays the seed's lookup entry holds after a rebind that finds the dead relay down, the node's introduction with both relays, under the handle given, queued before it with the seq the loop holds for the card, and the loop that rebind leaves.
    async fn relays_after_a_rebind_with_an_introduction_queued(
        presence_loop: Box<PresenceLoop>,
        seed: u8,
        handle: Option<&str>,
        queued_in: QueuedIn,
    ) -> (Vec<String>, Box<PresenceLoop>) {
        let introduction = Introduce {
            handle: handle.map(str::to_owned),
            ..peer_introduction(Addr::from_endpoint_report(
                [DEAD_RELAY.to_owned(), LIVE_RELAY.to_owned()],
                [LOOPBACK_ANY_PORT.parse().unwrap()],
            ))
        };
        match queued_in {
            QueuedIn::ServedIntroduce => {
                drop(
                    presence_loop
                        .state
                        .receive_introduce(card(seed), introduction),
                );
            }
            QueuedIn::IntroduceAck => presence_loop.state.hand_to_loop(LoopEvent::Answered {
                answer: DirectAnswer::Introduce {
                    card: card(seed),
                    words_taken_at_send: presence_loop.state.rows.words_taken(),
                    told: None,
                    answer: Ok(IntroduceAck::from(introduction)),
                },
            }),
        }
        let ControlFlow::Continue(mut presence_loop) =
            presence_loop.rebind(RebindCause::Deaf).await
        else {
            panic!("the rebind stopped the loop");
        };
        while let Ok(event) = presence_loop.from_hosts.try_recv() {
            presence_loop.take_loop_event(event).await;
        }
        let entry = presence_loop
            .endpoint
            .address_of(secret_key(seed).public())
            .unwrap();
        (relays_of(&entry), presence_loop)
    }

    /// A member's presence loop that knows a host whose relay is down and one whose relay answers.
    async fn presence_loop_with_one_relay_down(scratch: &Scratch) -> Box<PresenceLoop> {
        let mut presence_loop = idle_presence_loop(
            scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_relay_probe(answered_by(
                |relay| async move { relay.to_string() == LIVE_RELAY },
            )),
        )
        .await;
        presence_loop.known_hosts = Arc::new(KnownHosts::new(
            config_with_hosts(vec![
                configured_host_of(card(DEAD_HOST_SEED), DEAD_RELAY),
                configured_host_of(card(LIVE_HOST_SEED), LIVE_RELAY),
            ]),
            NetworkKeeping::InThisProcessAlone,
        ));
        presence_loop
    }

    #[tokio::test]
    async fn members_without_a_host_3_a_known_host_and_an_observer_keep_the_relay_found_down_in_the_address_queued_through_the_rebind()
     {
        for (node, seed) in [("host", DEAD_HOST_SEED), ("observer", WITNESS_SEED)] {
            for queued_in in [QueuedIn::ServedIntroduce, QueuedIn::IntroduceAck] {
                let scratch = Scratch::new("no-host-spared").await;
                let presence_loop = presence_loop_with_one_relay_down(&scratch).await;

                let (relays, _presence_loop) = relays_after_a_rebind_with_an_introduction_queued(
                    presence_loop,
                    seed,
                    None,
                    queued_in,
                )
                .await;

                assert_eq!(
                    relays,
                    vec![DEAD_RELAY.to_owned(), LIVE_RELAY.to_owned()],
                    "the relays of the {node} after an address queued in {queued_in:?}"
                );
                drop(scratch);
            }
        }
    }

    #[tokio::test]
    async fn members_without_a_host_3_a_listed_member_loses_the_relay_found_down_though_its_introduce_ack_carries_no_handle()
     {
        let scratch = Scratch::new("no-host-unnamed").await;
        let mut presence_loop = presence_loop_with_one_relay_down(&scratch).await;

        for (handle, queued_in) in [
            (Some(PEER_HANDLE), QueuedIn::ServedIntroduce),
            (None, QueuedIn::IntroduceAck),
        ] {
            let relays;
            (relays, presence_loop) = relays_after_a_rebind_with_an_introduction_queued(
                presence_loop,
                PEER_SEED,
                handle,
                queued_in,
            )
            .await;

            assert_eq!(
                relays,
                vec![LIVE_RELAY.to_owned()],
                "the relays of the member after an address queued in {queued_in:?}"
            );
        }
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_member_held_by_its_presence_takes_the_address_of_an_introduce_ack_queued_through_the_rebind()
     {
        let scratch = Scratch::new("ack-kept-seq").await;
        let mut presence_loop = presence_loop_with_one_relay_down(&scratch).await;
        let announced_at_ms = wall_clock_ms();
        let introduction = peer_introduction(Addr::from_endpoint_report([], []));
        presence_loop
            .take_payload(
                OpenedPayload::Presence(Presence {
                    v: introduction.v,
                    card: card(PEER_SEED),
                    handle: PEER_HANDLE.to_owned(),
                    public: introduction.public,
                    attached: introduction.attached,
                    addr: introduction.addr,
                    seq: announced_at_ms,
                    mac: ZERO_MAC,
                    sig: ZERO_SIGNATURE,
                }),
                announced_at_ms,
            )
            .await;

        let (relays, _presence_loop) = relays_after_a_rebind_with_an_introduction_queued(
            presence_loop,
            PEER_SEED,
            Some(PEER_HANDLE),
            QueuedIn::IntroduceAck,
        )
        .await;

        assert_eq!(relays, vec![LIVE_RELAY.to_owned()]);
        drop(scratch);
    }

    #[tokio::test]
    async fn members_without_a_host_3_a_deaf_member_whose_neighbors_are_no_members_rebinds_though_no_relay_answers()
     {
        let scratch = Scratch::new("no-member-neighbor").await;
        let host = QuietNode::start(HOST_SEED).await;
        let running_host = [(HOST_SEED, host.addr())];
        let clock = StandingClock::standing_an_hour_ahead();
        let (record, mut events) = recorded_events();
        let (_members, ()) = tokio::join!(
            start_members_reaching(
                &scratch,
                vec![
                    MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                        .with_host_relays(&[(HOST_SEED, DEAD_RELAY)])
                        .with_relay_probe(no_relay_answers())
                        .with_monotonic(clock.monotonic())
                        .with_report(record),
                ],
                &running_host,
            ),
            async {
                joined_and_asked_for_presence(&mut events).await;
                clock
                    .moved_by_the_span_a_waiter_waits("the observer wait", SPEC_OBSERVER_WAIT)
                    .await;
                recorded_until_about(&mut events, NEIGHBOR_UP, HOST_SEED).await;
            }
        );

        clock.move_forward(SPEC_DEAF_TIMEOUT);
        let (before_the_rebind, cause) =
            recorded_until(&mut events, REBINDING, |_fields| true, PAYLOAD_WAIT)
                .await
                .or_fail_the_test();

        assert!(
            !holds_a_rebind_held(&before_the_rebind),
            "{before_the_rebind:?}"
        );
        assert_eq!(cause, vec![("cause", serde_json::Value::from("deaf"))]);
        drop(scratch);
    }

    #[tokio::test]
    async fn members_without_a_host_4_a_rebind_held_back_over_several_looks_is_recorded_once_with_the_count_of_member_neighbors()
     {
        let scratch = Scratch::new("no-host-record").await;
        let (mut first, _second) =
            two_members_whose_only_host_has_gone(&scratch, &no_relay_answers()).await;
        let _member_witness =
            Witness::joined_through(WITNESS_SEED, Some(WITNESS_HANDLE), &first.member.endpoint)
                .await;
        recorded_until_about(&mut first.events, NEIGHBOR_UP, WITNESS_SEED).await;
        let _observer = Witness::joined_through(PEER_SEED, None, &first.member.endpoint).await;
        recorded_until_about(&mut first.events, NEIGHBOR_UP, PEER_SEED).await;
        status_within(
            &first.member,
            WITNESS_SEED,
            "witness listed online",
            |status| status == Status::Online,
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();

        first.holds_its_rebind_back().await;
        for _look in 0..LATER_LOOKS_AT_ONE_HOLD {
            first.clock.move_forward(SPEC_LOOK_INTERVAL);
            first
                .waits_for("the next look at the rebind held back", SPEC_LOOK_INTERVAL)
                .await;
        }

        let recorded = first.events_recorded();
        let of = |wanted: &str| -> Vec<&RecordedEvent> {
            recorded
                .iter()
                .filter(|(name, _fields)| *name == wanted)
                .collect()
        };
        assert_eq!(of(REBINDING), Vec::<&RecordedEvent>::new());
        assert_eq!(
            of(REBIND_HELD),
            [&(
                REBIND_HELD,
                vec![("member_neighbors", serde_json::Value::from(2))]
            )]
        );
        assert_eq!(of(RELAY_PROBED).len(), 1, "{recorded:?}");
        drop(scratch);
    }

    #[tokio::test]
    async fn members_without_a_host_4_a_rebind_ends_the_hold_so_a_later_one_is_recorded_as_its_own()
    {
        let scratch = Scratch::new("no-host-again").await;
        let (mut first, second) =
            two_members_whose_only_host_has_gone(&scratch, &no_relay_answers()).await;
        first.holds_its_rebind_back().await;
        closed_within_the_documented_latency(second.member.endpoint.close()).await;
        let until_the_rebind = first.rebinds_deaf().await;
        recorded_until(
            &mut first.events,
            STATE_COUNTERS,
            |fields| was_taken_at(fields, REBOUND_MOMENT),
            SNAPSHOT_AT_THE_REBIND_WITHIN,
        )
        .await
        .or_fail_the_test();
        let fresh_endpoint = first.member.node.client.endpoint().unwrap();
        let _new_neighbor =
            Witness::joined_through(WITNESS_SEED, Some(WITNESS_HANDLE), &fresh_endpoint).await;
        recorded_until_about(&mut first.events, NEIGHBOR_UP, WITNESS_SEED).await;
        status_within(
            &first.member,
            WITNESS_SEED,
            "new neighbor listed online",
            |status| status == Status::Online,
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();

        first.clock.move_forward(SPEC_REBIND_INTERVAL);
        first
            .waits_for("the next look at the later hold", SPEC_LOOK_INTERVAL)
            .await;

        assert!(
            holds_a_rebind_held(&until_the_rebind),
            "{until_the_rebind:?}"
        );
        let after_the_rebind = first.events_recorded();
        assert!(
            holds_a_rebind_held(&after_the_rebind),
            "{after_the_rebind:?}"
        );
        drop(scratch);
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn members_without_a_host_7_a_relay_whose_port_opens_and_whose_tls_handshake_never_ends_holds_the_rebind_until_the_look_it_answers_as_a_relay()
     {
        let scratch = Scratch::new("stalled-relay").await;
        let relay = RelayBehindAPort::stalled().await;
        let (mut first, _second) = two_members_whose_running_host_has_gone(
            &scratch,
            &[(HOST_SEED, relay.url())],
            &asked_as_production_asks([relay.certificate()]),
        )
        .await;

        first
            .holds_after_a_look_at_stalled_relays(SPEC_DEAF_TIMEOUT, &[&relay])
            .await;
        let sent = first.member.node.send(SECOND_HANDLE, SENT_BODY).await;
        let recorded = first.events_recorded();
        let told = recorded
            .iter()
            .filter(|(name, _fields)| *name == REBIND_HELD)
            .count();
        assert!(
            sent.is_ok() && told == 1 && !recorded.iter().any(|event| first.is_a_parting(event)),
            "the member did not hold its rebind: the send ended {sent:?}; it recorded {recorded:?}"
        );

        relay.answer();
        first.clock.move_forward(LOOK_INTERVAL_LEFT_AFTER_ITS_BOUND);

        first.rebinds_deaf().await;
        assert!(first.next_relay_probed_answered().await);
        drop(scratch);
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn members_without_a_host_7_a_member_whose_last_member_neighbor_is_gone_rebinds_beside_a_relay_whose_tls_handshake_never_ends()
     {
        let scratch = Scratch::new("stalled-alone").await;
        let relay = RelayBehindAPort::stalled().await;
        let (mut first, second) = two_members_whose_running_host_has_gone(
            &scratch,
            &[(HOST_SEED, relay.url())],
            &asked_as_production_asks([relay.certificate()]),
        )
        .await;
        first
            .holds_after_a_look_at_stalled_relays(SPEC_DEAF_TIMEOUT, &[&relay])
            .await;

        closed_within_the_documented_latency(second.member.endpoint.close()).await;
        recorded_until_about(&mut first.events, NEIGHBOR_DOWN, SECOND_SEED).await;

        first.rebinds_deaf().await;
        first
            .clock
            .moved_by_the_span_a_waiter_waits("the answer of the relay", SPEC_LOOK_BOUND)
            .await;
        assert!(!first.next_relay_probed_answered().await);
        recorded_until(
            &mut first.events,
            STATE_COUNTERS,
            |fields| was_taken_at(fields, REBOUND_MOMENT),
            SNAPSHOT_AT_THE_REBIND_WITHIN,
        )
        .await
        .or_fail_the_test();
        drop(scratch);
    }

    #[tokio::test]
    async fn members_without_a_host_7_a_relay_that_answers_2000_ms_after_it_was_asked_counts_as_living_and_the_member_rebinds()
     {
        let scratch = Scratch::new("far-relay").await;
        let relay_clock = StandingClock::standing_now();
        let relays = RelaysAnsweringOnTheClock::new(
            relay_clock.monotonic(),
            &[(DEAD_RELAY, ANSWER_WITHIN_THE_LOOK_BOUND)],
        );
        let (mut first, _second) =
            two_members_whose_only_host_has_gone(&scratch, &relays.probe()).await;

        first.clock.move_forward(SPEC_DEAF_TIMEOUT);
        first
            .waits_for("the answer of the relay", SPEC_LOOK_BOUND)
            .await;
        first.clock.move_forward(ANSWER_WITHIN_THE_LOOK_BOUND);
        relay_clock
            .moved_by_the_span_a_waiter_waits("the relay's answer", ANSWER_WITHIN_THE_LOOK_BOUND)
            .await;

        let before_the_rebind = first.rebinds_deaf().await;
        assert!(
            !holds_a_rebind_held(&before_the_rebind),
            "{before_the_rebind:?}"
        );
        assert!(first.next_relay_probed_answered().await);
        drop(scratch);
    }

    /// Two members whose only host has gone, the first at a look on a relay that never answers.
    async fn two_members_the_first_at_a_look_that_waits(
        scratch: &Scratch,
    ) -> (
        MemberOnItsClock,
        MemberOnItsClock,
        RelaysAnsweringOnTheClock,
    ) {
        let relays = RelaysAnsweringOnTheClock::new(
            StandingClock::standing_now().monotonic(),
            &[(DEAD_RELAY, ANSWER_AFTER_THE_LOOK_BOUND)],
        );
        let (first, second) = two_members_whose_only_host_has_gone(scratch, &relays.probe()).await;
        first.clock.move_forward(SPEC_DEAF_TIMEOUT);
        first
            .waits_for("the answer of the relay", SPEC_LOOK_BOUND)
            .await;
        (first, second, relays)
    }

    #[tokio::test]
    async fn members_without_a_host_7_a_member_sends_takes_a_message_and_answers_a_presence_request_while_its_one_look_waits()
     {
        let scratch = Scratch::new("look-beside").await;
        let (mut first, second, relays) =
            two_members_the_first_at_a_look_that_waits(&scratch).await;

        first
            .member
            .node
            .send(SECOND_HANDLE, SENT_BODY)
            .await
            .unwrap();
        second
            .member
            .node
            .send(FIRST_HANDLE, SENT_BODY)
            .await
            .unwrap();
        let witness = Witness::joined_through(WITNESS_SEED, None, &first.member.endpoint).await;
        recorded_until_about(&mut first.events, NEIGHBOR_UP, WITNESS_SEED).await;
        witness
            .broadcast_as(
                WITNESS_SEED,
                presence_request(card(WITNESS_SEED), wall_clock_ms()),
            )
            .await;
        recorded_until_about(&mut first.events, PAYLOAD_ACCEPTED, WITNESS_SEED).await;
        first.clock.move_forward(HALF_A_SECOND_BETWEEN_ANSWERS);

        recorded_until(
            &mut first.events,
            PAYLOAD_BROADCAST,
            |fields| fields.contains(&(KIND, serde_json::Value::from(PRESENCE_KIND))),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        assert_eq!(relays.asked(), 1);
        drop(scratch);
    }

    #[tokio::test]
    async fn members_without_a_host_2_a_member_whose_last_member_neighbor_goes_while_its_look_waits_rebinds_without_waiting_for_its_end()
     {
        let scratch = Scratch::new("look-alone").await;
        let (mut first, second, _relays) =
            two_members_the_first_at_a_look_that_waits(&scratch).await;

        closed_within_the_documented_latency(second.member.endpoint.close()).await;

        let before_the_rebind = first.rebinds_deaf().await;
        assert!(
            !holds_a_rebind_held(&before_the_rebind),
            "{before_the_rebind:?}"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_a_send_called_while_its_own_sessions_rebind_asks_the_relays_goes_out_by_the_fresh_endpoint()
     {
        const RELAY_ASKED_BY_THE_LOOK_AND_BY_THE_REBIND: usize = 2;
        let scratch = Scratch::new("send-at-probe").await;
        let (mut first, second, relays) =
            two_members_the_first_at_a_look_that_waits(&scratch).await;
        let peer = QuietNode::answering(PEER_SEED, &[DEAD_RELAY]).await;
        introduced_both_ways(&peer, &first.member, PEER_SEED).await;
        closed_within_the_documented_latency(second.member.endpoint.close()).await;
        first.rebinds_deaf().await;
        found_within(
            REBIND_ENDS_WITHIN,
            "question of the rebind to the relay",
            async || (relays.asked() == RELAY_ASKED_BY_THE_LOOK_AND_BY_THE_REBIND).then_some(()),
        )
        .await
        .or_fail_the_test();
        let mut sending = Box::pin(first.member.node.send(PEER_HANDLE, SENT_BODY));
        assert!(answered_at_once(&mut sending).await.is_none());

        first.clock.move_forward(SPEC_LOOK_BOUND);
        let sent = answered_within(REBIND_ENDS_WITHIN, "answer of the send", sending)
            .await
            .or_fail_the_test();

        assert!(sent.is_ok(), "{sent:?}");
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_a_send_called_at_a_wake_arrives_though_no_relay_answers_beside_an_old_router_that_waits()
     {
        let scratch = Scratch::new("wake-no-relay").await;
        let (mut first, second, _relays) =
            two_members_the_first_at_a_look_that_waits(&scratch).await;
        let peer = QuietNode::answering(PEER_SEED, &[DEAD_RELAY]).await;
        introduced_both_ways(&peer, &first.member, PEER_SEED).await;
        let slept = UnansweredDial::begun_over_a_sleep_from(&first.member.endpoint, SLEPT).await;
        closed_within_the_documented_latency(second.member.endpoint.close()).await;
        first.rebinds_deaf().await;

        let sent = first
            .sends_until_the_old_router_is_given_up(PEER_HANDLE)
            .await;

        assert!(sent.is_ok(), "{sent:?}");
        drop(slept);
        drop(scratch);
    }

    /// The probe of a relay that is up and answers a moment after it was asked, not in the same breath.
    fn answering_a_moment_later() -> RelayCheck {
        answered_by(|_relay| async {
            tokio::task::yield_now().await;
            true
        })
    }

    #[tokio::test]
    async fn spec_3_8_a_relay_that_answers_while_the_old_router_waits_its_whole_bound_stays_in_the_members_addresses()
     {
        let scratch = Scratch::new("kept-beside").await;
        let clock = StandingClock::standing_now();
        let (record, mut events) = recorded_events();
        let peer = QuietNode::answering(PEER_SEED, &[LIVE_RELAY]).await;
        let (member_endpoint, starting) = spawn_member(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_host_relays(&[(LIVE_HOST_SEED, LIVE_RELAY)])
                .with_relay_probe(answering_a_moment_later())
                .with_monotonic(clock.monotonic())
                .with_report(record),
        )
        .await;
        peer.introduce_to(&member_endpoint).await;
        let slept = UnansweredDial::begun_over_a_sleep_from(&member_endpoint, SLEPT).await;
        next_recorded(&mut events, STATE_COUNTERS)
            .await
            .or_fail_the_test();
        clock.move_forward(SPEC_JOIN_TIMEOUT);
        let member = starting.await.unwrap();

        moved_past_the_old_router_wait(&clock).await;
        recorded_until(
            &mut events,
            STATE_COUNTERS,
            |fields| was_taken_at(fields, REBOUND_MOMENT),
            SNAPSHOT_AT_THE_REBIND_WITHIN,
        )
        .await
        .or_fail_the_test();
        let held = lookup_entry_of(&member, PEER_SEED).await.unwrap();

        assert_eq!(relays_of(&held), [LIVE_RELAY]);
        drop(slept);
        drop(scratch);
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn members_without_a_host_7_a_look_asks_every_known_relay_at_once_so_two_that_stall_cost_one_bound()
     {
        let scratch = Scratch::new("stalled-twice").await;
        let relays = [
            RelayBehindAPort::stalled().await,
            RelayBehindAPort::stalled().await,
        ];
        let (mut first, _second) = two_members_whose_running_host_has_gone(
            &scratch,
            &[
                (HOST_SEED, relays[0].url()),
                (LIVE_HOST_SEED, relays[1].url()),
            ],
            &asked_as_production_asks(relays.iter().map(RelayBehindAPort::certificate)),
        )
        .await;

        first
            .holds_after_a_look_at_stalled_relays(SPEC_DEAF_TIMEOUT, &[&relays[0], &relays[1]])
            .await;

        assert_eq!(first.partings_recorded(), Vec::new());
        drop(scratch);
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn members_without_a_host_7_a_look_leaves_the_connection_a_member_holds_to_the_relay_it_asks_as_it_was()
     {
        let scratch = Scratch::new("own-relay-connection").await;
        let relay = RelayWithAGuestBook::answering(
            [FIRST_SEED, SECOND_SEED].map(|seed| secret_key(seed).public()),
        )
        .await;
        let (first, _second) = two_members_going_out_whose_running_host_has_gone(
            &scratch,
            &[(HOST_SEED, relay.url())],
            &asked_as_production_asks([relay.certificate()]),
            &relay.way_out(),
            &EndpointPlacement::default(),
        )
        .await;
        let member = first.member.endpoint.id();
        let before_the_look = relay.connections_of(member).await;

        first.clock.move_forward(SPEC_DEAF_TIMEOUT);
        relay.left_a_stranger_waiting().await;
        let during_the_look = relay.connections_of(member).await;
        first
            .clock
            .moved_by_the_span_a_waiter_waits("the answer of the relay", SPEC_LOOK_BOUND)
            .await;
        first
            .waits_for(
                "the next look at the rebind held back",
                LOOK_INTERVAL_LEFT_AFTER_ITS_BOUND,
            )
            .await;

        assert_eq!(before_the_look.len(), 1, "{before_the_look:?}");
        assert_eq!(during_the_look, before_the_look);
        assert_eq!(relay.connections_of(member).await, before_the_look);
        drop(scratch);
    }

    #[cfg(feature = "relay")]
    const HOME_RELAY_CHANGES_WITHIN: Duration = Duration::from_secs(10);
    /// The longest a member that lost its relay for 600 ms goes without it (point 14 of `spec/each-host-is-known-by-itself.md`).
    #[cfg(feature = "relay")]
    const LOST_RELAY_IS_BACK_WITHIN: Duration = Duration::from_secs(6);
    /// How long the relay was lost in point 14 of `spec/each-host-is-known-by-itself.md`.
    #[cfg(feature = "relay")]
    const RELAY_LOST_FOR: Duration = Duration::from_millis(600);

    /// A member on a clock the test moves, connected to the relay of its only host, which stands behind a port of the test's.
    #[cfg(feature = "relay")]
    struct MemberAtItsHostsRelay {
        starting: JoinHandle<Member>,
        endpoint: BoundEndpoint,
        relay: RelayBehindAPort,
        clock: StandingClock,
        events: tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
    }

    #[cfg(feature = "relay")]
    impl MemberAtItsHostsRelay {
        /// Starts the member as the plan has it, asking relays by the probe made for this one, and returns once the relay is its home relay.
        async fn connected(
            scratch: &Scratch,
            plan: MemberPlan,
            probe_of: impl FnOnce(&RelayBehindAPort) -> RelayCheck,
        ) -> Self {
            let relay = RelayBehindAPort::stalled().await;
            relay.answer();
            let clock = StandingClock::standing_an_hour_ahead();
            let (record, events) = recorded_events();
            let probe = probe_of(&relay);
            let (endpoint, starting) = spawn_member(
                scratch,
                plan.with_host_relays(&[(HOST_SEED, relay.url())])
                    .going_out(relay.way_out())
                    .with_relay_probe(probe)
                    .with_register(register_recording_to(Arc::clone(&record)))
                    .with_monotonic(clock.monotonic())
                    .with_report(record),
            )
            .await;
            let mut member = Self {
                starting,
                endpoint,
                relay,
                clock,
                events,
            };
            member.takes_its_home_relay_for(true).await;
            member
        }

        /// Waits until the member takes its home relay for connected, or for lost.
        async fn takes_its_home_relay_for(&mut self, connected: bool) -> Vec<RecordedEvent> {
            recorded_until(
                &mut self.events,
                HOME_RELAY,
                |fields| field(fields, "connected") == Some(&connected.into()),
                HOME_RELAY_CHANGES_WITHIN,
            )
            .await
            .or_fail_the_test()
            .0
        }

        /// Waits until the relay map gains the relay, or loses it, and gives every event before that.
        async fn has_the_relay_map_edited(&mut self, edit: &str) -> Vec<RecordedEvent> {
            recorded_until(
                &mut self.events,
                RELAY_MAP_EDITED,
                |fields| fields.contains(&("edit", edit.into())),
                HOME_RELAY_CHANGES_WITHIN,
            )
            .await
            .or_fail_the_test()
            .0
        }

        /// Has the relay go away for longer than the relay loss wait, after which the relay map holds it no more.
        async fn loses_its_relay(&mut self) {
            self.relay.go_away();
            self.takes_its_home_relay_for(false).await;
            self.clock
                .moved_by_the_span_a_waiter_waits("the relay loss wait", SPEC_RELAY_LOSS_WAIT)
                .await;
            self.has_the_relay_map_edited("removed").await;
        }
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn each_host_is_known_by_itself_4_a_rebind_that_finds_a_lost_relay_answering_binds_with_it()
     {
        let scratch = Scratch::new("binds-with-it").await;
        let is_rebinding = Arc::new(AtomicBool::new(false));
        let answers_a_rebind_alone = {
            let is_rebinding = Arc::clone(&is_rebinding);
            answered_by(move |_relay| {
                let is_rebinding = Arc::clone(&is_rebinding);
                async move { is_rebinding.load(Ordering::SeqCst) }
            })
        };
        let mut member = MemberAtItsHostsRelay::connected(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
            |_relay| answers_a_rebind_alone,
        )
        .await;
        member.loses_its_relay().await;
        member.relay.answer();

        is_rebinding.store(true, Ordering::SeqCst);
        member.clock.move_forward(SPEC_JOIN_TIMEOUT);
        recorded_until(&mut member.events, REBINDING, |_fields| true, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
        let (during_the_rebind, _counters) = recorded_until(
            &mut member.events,
            STATE_COUNTERS,
            |fields| was_taken_at(fields, REBOUND_MOMENT),
            SNAPSHOT_AT_THE_REBIND_WITHIN,
        )
        .await
        .or_fail_the_test();

        let added = during_the_rebind
            .iter()
            .filter(|(name, fields)| {
                *name == RELAY_MAP_EDITED && fields.contains(&("edit", "added".into()))
            })
            .count();
        assert_eq!(added, 1, "{during_the_rebind:?}");
        member.takes_its_home_relay_for(true).await;
        drop(member.starting.await.unwrap());
        drop(scratch);
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn each_host_is_known_by_itself_14_a_relay_lost_for_600_ms_is_back_within_6_s_of_a_clock_an_hour_off()
     {
        const AN_HOUR_MS: u64 = 3_600_000;
        let scratch = Scratch::new("hour-off").await;
        let mut member = MemberAtItsHostsRelay::connected(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_clock(Arc::new(|| wall_clock_ms().saturating_sub(AN_HOUR_MS))),
            |relay| asked_as_production_asks([relay.certificate()]),
        )
        .await;
        let witness = Witness::joined_through(WITNESS_SEED, None, &member.endpoint).await;
        member.loses_its_relay().await;
        member
            .clock
            .move_forward(RELAY_LOST_FOR.saturating_sub(SPEC_RELAY_LOSS_WAIT));
        member.relay.answer();

        witness
            .broadcast_as(
                HOST_SEED,
                infrastructure_of(
                    HOST_SEED,
                    member.relay.url(),
                    wall_clock_ms() / MILLIS_PER_SECOND,
                ),
            )
            .await;
        next_recorded(&mut member.events, PAYLOAD_DROPPED)
            .await
            .or_fail_the_test();
        member
            .clock
            .move_forward(LOST_RELAY_IS_BACK_WITHIN.saturating_sub(RELAY_LOST_FOR));

        member.has_the_relay_map_edited("added").await;
        drop(scratch);
    }

    /// A member's loop, not yet running, on the clock, that knows a host at each relay, every relay in use and in its relay map, and asks them by the probe.
    async fn loop_knowing_relays(
        scratch: &Scratch,
        clock: &StandingClock,
        relays: &[(u8, &str)],
        plan: MemberPlan,
    ) -> Box<PresenceLoop> {
        let mut presence_loop =
            idle_presence_loop(scratch, plan.with_monotonic(clock.monotonic())).await;
        presence_loop.known_hosts = Arc::new(KnownHosts::new(
            config_with_hosts(
                relays
                    .iter()
                    .map(|(seed, relay)| configured_host_of(card(*seed), relay))
                    .collect(),
            ),
            NetworkKeeping::InThisProcessAlone,
        ));
        presence_loop.have_the_relay_map_follow_the_hosts().await;
        presence_loop
    }

    /// The first member, asking relays by the probe.
    fn first_member_asking(probe: RelayCheck) -> MemberPlan {
        MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_relay_probe(probe)
    }

    impl PresenceLoop {
        /// Has the relay be lost now.
        async fn loses(&self, relay: &RelayUrl) {
            self.judge_the_relays_by(vec![word_on(
                relay,
                RelaySaying::Lost,
                self.monotonic.now(),
            )]);
            self.have_the_relay_map_follow_the_hosts().await;
        }

        /// Whether the relay map holds the relay.
        fn holds(&self, relay: &RelayUrl) -> bool {
            self.endpoint.relay_map().contains(relay)
        }

        /// Takes the word of the next look beside the loop that ends.
        async fn takes_the_next_look_to_end(&mut self) {
            let word = answered_within(
                PAYLOAD_WAIT,
                "end of a look beside the loop",
                self.relay_looks.next_ended(),
            )
            .await
            .or_fail_the_test();
            self.take_the_word_of_a_look(word).await;
        }

        /// Whether the end of the look before a rebind held the rebind back, the loop it leaves given with it.
        async fn takes_the_look_before_its_rebind(mut self: Box<Self>) -> (Box<Self>, bool) {
            let look = answered_within(
                PAYLOAD_WAIT,
                "end of the look before a rebind",
                self.rebinding.look_ended(),
            )
            .await
            .or_fail_the_test();
            self.follows(look).await
        }

        /// Whether the ended look before a rebind held the rebind back, the loop it leaves given with it.
        async fn follows(self: Box<Self>, look: EndedLook) -> (Box<Self>, bool) {
            let flow = answered_within(
                REBIND_ENDS_WITHIN,
                "what follows the look before a rebind",
                Box::pin(self.take_look(look)),
            )
            .await
            .or_fail_the_test();
            let ControlFlow::Continue(presence_loop) = flow else {
                panic!("the loop stopped at the end of the look");
            };
            let is_held = presence_loop.rebinding.is_holding_back();
            (presence_loop, is_held)
        }
    }

    /// The question asked of relays that never answer, and how often it was asked.
    fn asked_in_vain() -> (RelayCheck, Arc<AtomicUsize>) {
        let asked = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&asked);
        let probe = answered_by(move |_relay| {
            counted.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<bool>()
        });
        (probe, asked)
    }

    /// The question asked of relays that answer once the clock has moved by the span since they were asked.
    fn answering_after(clock: &StandingClock, span: Duration) -> RelayCheck {
        let clock = clock.monotonic();
        answered_by(move |_relay| {
            let answered = clock.reached(later_by(clock.now(), span));
            async move {
                answered.await;
                true
            }
        })
    }

    /// Spec/each-host-is-known-by-itself.md, point 2: a look before a rebind that ran out after a newer look was answered leaves the relay in the relay map.
    #[tokio::test]
    async fn each_host_is_known_by_itself_2_a_look_before_a_rebind_that_runs_out_after_a_newer_one_was_answered_leaves_the_relay_in_use()
     {
        let scratch = Scratch::new("looks-crossed").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let (probe, _asked) = asked_in_vain();
        let relay = relay_url(LIVE_RELAY);
        let mut presence_loop = loop_knowing_relays(
            &scratch,
            &clock,
            &[(LIVE_HOST_SEED, LIVE_RELAY)],
            first_member_asking(probe),
        )
        .await;
        member_neighbor_of(&mut presence_loop).await;
        presence_loop.loses(&relay).await;
        clock.move_forward(SPEC_DEAF_TIMEOUT);
        let mut presence_loop = rebind_called_on(presence_loop).await;
        clock.move_forward(Duration::from_secs(1));
        presence_loop
            .take_the_word_of_a_look(word_on(&relay, RelaySaying::Answered, clock.now()))
            .await;
        assert!(presence_loop.holds(&relay));

        let ((), look) = tokio::join!(
            async { clock.move_forward(SPEC_LOOK_BOUND) },
            answered_within(
                PAYLOAD_WAIT,
                "end of the look before a rebind",
                presence_loop.rebinding.look_ended(),
            ),
        );
        let flow = Box::pin(presence_loop.take_look(look.or_fail_the_test())).await;

        let ControlFlow::Continue(presence_loop) = flow else {
            panic!("the loop stopped at the end of the look");
        };
        assert!(presence_loop.holds(&relay));
        assert_eq!(presence_loop.relay_look_due(), None);
        drop(scratch);
    }

    /// Spec/each-host-is-known-by-itself.md, points 2 and 4: a relay that answered the look before a rebind and was lost while that look still waited for another stays out of the relay map, and its answer no longer has the rebind go ahead.
    #[tokio::test]
    async fn each_host_is_known_by_itself_2_a_relay_lost_after_it_answered_a_look_still_under_way_stays_down_and_lets_no_rebind_go_ahead()
     {
        let scratch = Scratch::new("answer-outdated").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let (answered, mut has_answered) = watch::channel(false);
        let probe = answered_by(move |relay| {
            let is_live = relay == relay_url(LIVE_RELAY);
            let answered = answered.clone();
            async move {
                if !is_live {
                    std::future::pending::<()>().await;
                }
                answered.send_replace(true);
                true
            }
        });
        let relay = relay_url(LIVE_RELAY);
        let mut presence_loop = loop_knowing_relays(
            &scratch,
            &clock,
            &[(LIVE_HOST_SEED, LIVE_RELAY), (DEAD_HOST_SEED, DEAD_RELAY)],
            first_member_asking(probe),
        )
        .await;
        member_neighbor_of(&mut presence_loop).await;
        clock.move_forward(SPEC_DEAF_TIMEOUT);
        let mut presence_loop = rebind_called_on(presence_loop).await;
        let known_hosts = Arc::clone(&presence_loop.known_hosts);

        let ((), look) = tokio::join!(
            async {
                answered_within(
                    PAYLOAD_WAIT,
                    "answer of the live relay",
                    has_answered.wait_for(|answered| *answered),
                )
                .await
                .or_fail_the_test()
                .unwrap();
                clock.move_forward(Duration::from_secs(1));
                known_hosts.take_relay_word(
                    &word_on(&relay, RelaySaying::Lost, clock.now()),
                    clock.now(),
                );
                clock.move_forward(SPEC_LOOK_BOUND);
            },
            answered_within(
                PAYLOAD_WAIT,
                "end of the look before a rebind",
                presence_loop.rebinding.look_ended(),
            ),
        );
        let flow = Box::pin(presence_loop.take_look(look.or_fail_the_test())).await;

        let ControlFlow::Continue(presence_loop) = flow else {
            panic!("the loop stopped at the end of the look");
        };
        assert!(!presence_loop.holds(&relay));
        assert!(presence_loop.rebinding.is_holding_back());
        drop(scratch);
    }

    /// Spec/each-host-is-known-by-itself.md, points 2 and 4: an answer speaks of the moment it came, so a relay lost while the look before a rebind waited for it, and answering after that, is in the relay map and has the rebind go ahead.
    #[tokio::test]
    async fn each_host_is_known_by_itself_2_a_relay_that_answers_after_it_was_lost_in_the_look_before_a_rebind_has_it_go_ahead()
     {
        const HANDSHAKE: Duration = Duration::from_secs(2);
        const LOST_AFTER: Duration = Duration::from_secs(1);
        let scratch = Scratch::new("lost-then-answered").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let relay = relay_url(LIVE_RELAY);
        let probe = answering_after(&clock, HANDSHAKE);
        let mut presence_loop = loop_knowing_relays(
            &scratch,
            &clock,
            &[(LIVE_HOST_SEED, LIVE_RELAY)],
            first_member_asking(probe),
        )
        .await;
        member_neighbor_of(&mut presence_loop).await;
        clock.move_forward(SPEC_DEAF_TIMEOUT);
        let mut presence_loop = rebind_called_on(presence_loop).await;
        let known_hosts = Arc::clone(&presence_loop.known_hosts);
        let answers_at = later_by(clock.now(), HANDSHAKE);

        let ((), look) = tokio::join!(
            async {
                clock
                    .asked_to_wake("the answer of the slow relay", answers_at)
                    .await;
                clock.move_forward(LOST_AFTER);
                known_hosts.take_relay_word(
                    &word_on(&relay, RelaySaying::Lost, clock.now()),
                    clock.now(),
                );
                assert!(!known_hosts.relays()[&relay].is_in_use);
                clock.move_late_past(answers_at);
            },
            answered_within(
                PAYLOAD_WAIT,
                "end of the look before a rebind",
                presence_loop.rebinding.look_ended(),
            ),
        );
        let (presence_loop, is_held) = presence_loop.follows(look.or_fail_the_test()).await;

        assert!(!is_held);
        assert!(presence_loop.holds(&relay));
        drop(scratch);
    }

    /// Spec/each-host-is-known-by-itself.md, point 2: where every relay is silent the look that holds the rebind back takes the relay out of the relay map, to be looked at in 5 seconds.
    #[tokio::test]
    async fn each_host_is_known_by_itself_2_a_silent_relay_leaves_the_relay_map_at_the_look_that_holds_the_rebind_back()
     {
        const SPEC_FIRST_PAUSE: Duration = Duration::from_secs(5);
        let scratch = Scratch::new("held-and-out").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let relay = relay_url(LIVE_RELAY);
        let mut presence_loop = loop_knowing_relays(
            &scratch,
            &clock,
            &[(LIVE_HOST_SEED, LIVE_RELAY)],
            first_member_asking(answered_by(|_relay| async { false })),
        )
        .await;
        member_neighbor_of(&mut presence_loop).await;
        assert!(presence_loop.holds(&relay));
        clock.move_forward(SPEC_DEAF_TIMEOUT);

        let presence_loop = rebind_called_on(presence_loop).await;
        let (presence_loop, is_held) = presence_loop.takes_the_look_before_its_rebind().await;

        assert!(is_held);
        assert!(!presence_loop.holds(&relay));
        assert_eq!(
            presence_loop.relay_look_due(),
            Some(later_by(clock.now(), SPEC_FIRST_PAUSE))
        );
        drop(scratch);
    }

    /// Spec/each-host-is-known-by-itself.md, point 3: a look beside the loop waits up to 10 seconds, so a relay whose handshake takes 4 comes back once it is down.
    #[tokio::test]
    async fn each_host_is_known_by_itself_3_a_relay_whose_handshake_takes_4_s_comes_back_and_one_that_takes_over_10_does_not()
     {
        const SPEC_RELAY_DOWN_LOOK_BOUND: Duration = Duration::from_secs(10);
        for (handshake_s, comes_back) in [(4, true), (11, false)] {
            let handshake = Duration::from_secs(handshake_s);
            let scratch = Scratch::new("slow-handshake").await;
            let clock = StandingClock::standing_an_hour_ahead();
            let relay = relay_url(LIVE_RELAY);
            let probe = answering_after(&clock, handshake);
            let mut presence_loop = loop_knowing_relays(
                &scratch,
                &clock,
                &[(LIVE_HOST_SEED, LIVE_RELAY)],
                first_member_asking(probe),
            )
            .await;
            presence_loop.loses(&relay).await;
            assert!(!presence_loop.holds(&relay));

            presence_loop.begin_due_relay_looks();
            clock
                .asked_to_wake(
                    "the answer of the slow relay",
                    later_by(clock.now(), handshake),
                )
                .await;
            clock
                .asked_to_wake(
                    "the end of a look beside the loop",
                    later_by(clock.now(), SPEC_RELAY_DOWN_LOOK_BOUND),
                )
                .await;
            clock.move_forward(handshake.min(SPEC_RELAY_DOWN_LOOK_BOUND));
            presence_loop.takes_the_next_look_to_end().await;

            assert_eq!(presence_loop.holds(&relay), comes_back, "{handshake:?}");
            drop(scratch);
        }
    }

    /// Spec/each-host-is-known-by-itself.md, point 3: a relay whose look is under way is asked by no second one, neither when its next look is due nor before a rebind.
    #[tokio::test]
    async fn each_host_is_known_by_itself_3_one_relay_has_one_look_at_a_time() {
        let scratch = Scratch::new("one-look").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let (probe, asked) = asked_in_vain();
        let relay = relay_url(LIVE_RELAY);
        let mut presence_loop = loop_knowing_relays(
            &scratch,
            &clock,
            &[(LIVE_HOST_SEED, LIVE_RELAY)],
            first_member_asking(probe),
        )
        .await;
        member_neighbor_of(&mut presence_loop).await;
        presence_loop.loses(&relay).await;
        clock.move_forward(SPEC_DEAF_TIMEOUT);
        let asked_so_often = async |count| {
            found_within(PAYLOAD_WAIT, "question to the relay", async || {
                (asked.load(Ordering::SeqCst) == count).then_some(())
            })
            .await
            .or_fail_the_test();
        };
        presence_loop.begin_due_relay_looks();
        asked_so_often(1).await;

        clock.move_forward(Duration::from_secs(5));
        assert_eq!(presence_loop.relay_look_due(), None);
        presence_loop.begin_due_relay_looks();
        let presence_loop = rebind_called_on(presence_loop).await;
        clock.move_forward(SPEC_LOOK_BOUND);
        let (mut presence_loop, is_held) = presence_loop.takes_the_look_before_its_rebind().await;
        assert!(is_held);
        assert_eq!(asked.load(Ordering::SeqCst), 1);

        clock.move_forward(Duration::from_secs(2));
        presence_loop.takes_the_next_look_to_end().await;
        assert!(
            presence_loop
                .relay_look_due()
                .is_some_and(|due| due <= clock.now())
        );
        let presence_loop = rebind_called_on(presence_loop).await;
        assert_eq!(presence_loop.relay_look_due(), None);
        clock.move_forward(SPEC_LOOK_BOUND);
        let (presence_loop, is_held) = presence_loop.takes_the_look_before_its_rebind().await;
        assert!(is_held);
        assert!(!presence_loop.holds(&relay));
        drop(scratch);
    }

    /// Spec/each-host-is-known-by-itself.md, points 3 and 4: the look before a rebind takes the answer of a look already under way at a relay, so a relay with a slow handshake has the rebind go ahead.
    #[tokio::test]
    async fn each_host_is_known_by_itself_3_the_look_before_a_rebind_takes_the_answer_of_the_look_under_way()
     {
        const HANDSHAKE: Duration = Duration::from_secs(4);
        let scratch = Scratch::new("look-shared").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let relay = relay_url(LIVE_RELAY);
        let probe = answering_after(&clock, HANDSHAKE);
        let mut presence_loop = loop_knowing_relays(
            &scratch,
            &clock,
            &[(LIVE_HOST_SEED, LIVE_RELAY)],
            first_member_asking(probe),
        )
        .await;
        member_neighbor_of(&mut presence_loop).await;
        presence_loop.loses(&relay).await;
        clock.move_forward(SPEC_DEAF_TIMEOUT);
        presence_loop.begin_due_relay_looks();
        clock
            .asked_to_wake(
                "the answer of the slow relay",
                later_by(clock.now(), HANDSHAKE),
            )
            .await;
        clock.move_forward(Duration::from_secs(2));

        let presence_loop = rebind_called_on(presence_loop).await;
        clock.move_forward(Duration::from_secs(2));
        let (presence_loop, is_held) = presence_loop.takes_the_look_before_its_rebind().await;

        assert!(!is_held);
        assert!(presence_loop.holds(&relay));
        drop(scratch);
    }

    /// Spec/each-host-is-known-by-itself.md, point 3: a change of the member's own address, told by its endpoint, makes the look at a relay that is down due at once.
    #[tokio::test]
    async fn each_host_is_known_by_itself_3_a_change_of_the_own_address_makes_the_look_due_at_once()
    {
        let scratch = Scratch::new("own-address").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let presence_loop = loop_knowing_relays(
            &scratch,
            &clock,
            &[(LIVE_HOST_SEED, LIVE_RELAY)],
            first_member_asking(answered_by(|_relay| async { false })),
        )
        .await;
        presence_loop.judge_the_relays_by(vec![word_on(
            &relay_url(LIVE_RELAY),
            RAN_OUT,
            clock.now(),
        )]);
        clock.move_forward(Duration::from_secs(1));
        assert!(presence_loop.relay_look_due() > Some(clock.now()));

        let flow = presence_loop.take(Wake::OwnAddressChanged).await;

        let ControlFlow::Continue(presence_loop) = flow else {
            panic!("the loop stopped at a change of its address");
        };
        assert_eq!(presence_loop.relay_look_due(), Some(clock.now()));
        drop(scratch);
    }

    /// The question asked of a relay that answers with each answer in turn, and with the last from then on.
    fn answering_in_turn(answers: Vec<fn() -> RelayAnswer>) -> RelayCheck {
        let asked = AtomicUsize::new(0);
        Arc::new(move |_relay, _web_proxy| {
            let turn = asked.fetch_add(1, Ordering::SeqCst);
            let answer = answers.get(turn).or_else(|| answers.last()).unwrap();
            Box::pin(std::future::ready(answer()))
        })
    }

    /// Spec/each-host-is-known-by-itself.md, point 3, and spec/observability.md decision 9: of the looks at a relay that is down the trace tells the first failure with its cause, a failure for another cause and the answer, and not each failure again.
    #[tokio::test]
    async fn each_host_is_known_by_itself_3_the_trace_tells_the_first_failure_another_cause_and_the_answer()
     {
        let silent = || RelayAnswer::Silent(String::new());
        let not_a_relay = || RelayAnswer::NotARelay(String::new());
        let answers: Vec<fn() -> RelayAnswer> =
            vec![silent, silent, not_a_relay, not_a_relay, || {
                RelayAnswer::Relay
            }];
        let looks = answers.len();
        let scratch = Scratch::new("looks-told").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let (record, mut events) = recorded_events();
        let relay = relay_url(LIVE_RELAY);
        let mut presence_loop = loop_knowing_relays(
            &scratch,
            &clock,
            &[(LIVE_HOST_SEED, LIVE_RELAY)],
            first_member_asking(answering_in_turn(answers))
                .with_register(register_recording_to(Arc::clone(&record)))
                .with_report(record),
        )
        .await;
        presence_loop.loses(&relay).await;

        for _look in 0..looks {
            presence_loop.begin_due_relay_looks();
            presence_loop.takes_the_next_look_to_end().await;
            clock.move_forward(Duration::from_secs(30));
        }

        let told: Vec<(Option<serde_json::Value>, Option<serde_json::Value>)> =
            std::iter::from_fn(|| events.try_recv().ok())
                .filter(|(name, _fields)| *name == RELAY_PROBED)
                .map(|(_name, fields)| {
                    (
                        field(&fields, "answered").cloned(),
                        field(&fields, "reason").cloned(),
                    )
                })
                .collect();
        assert_eq!(
            told,
            [
                (Some(false.into()), Some("silent".into())),
                (Some(false.into()), Some("not_a_relay".into())),
                (Some(true.into()), None),
            ]
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn each_host_is_known_by_itself_3_a_relay_that_answers_is_back_though_the_look_at_another_still_waits()
     {
        let scratch = Scratch::new("looks-apart").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let (live, dead) = (relay_url(LIVE_RELAY), relay_url(DEAD_RELAY));
        let probe = answered_by(|relay| async move {
            if relay != relay_url(LIVE_RELAY) {
                std::future::pending::<()>().await;
            }
            true
        });
        let mut presence_loop = loop_knowing_relays(
            &scratch,
            &clock,
            &[(LIVE_HOST_SEED, LIVE_RELAY), (DEAD_HOST_SEED, DEAD_RELAY)],
            first_member_asking(probe),
        )
        .await;
        for relay in [&live, &dead] {
            presence_loop.loses(relay).await;
        }

        presence_loop.begin_due_relay_looks();
        presence_loop.takes_the_next_look_to_end().await;

        assert!(presence_loop.holds(&live));
        assert!(!presence_loop.holds(&dead));
        drop(scratch);
    }

    #[tokio::test]
    async fn each_host_is_known_by_itself_3_a_stop_ends_the_look_under_way_and_begins_no_other() {
        let scratch = Scratch::new("looks-stopped").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let held_by_a_look = Arc::new(());
        let held = Arc::clone(&held_by_a_look);
        let probe = answered_by(move |_relay| {
            let held = Arc::clone(&held);
            async move {
                std::future::pending::<()>().await;
                drop(held);
                true
            }
        });
        let mut presence_loop = loop_knowing_relays(
            &scratch,
            &clock,
            &[(DEAD_HOST_SEED, DEAD_RELAY)],
            first_member_asking(probe),
        )
        .await;
        presence_loop.loses(&relay_url(DEAD_RELAY)).await;
        let held_by_the_probe_alone = Arc::strong_count(&held_by_a_look);
        presence_loop.begin_due_relay_looks();
        found_within(PAYLOAD_WAIT, "look under way", async || {
            (Arc::strong_count(&held_by_a_look) > held_by_the_probe_alone).then_some(())
        })
        .await
        .or_fail_the_test();

        presence_loop.state.start_stopping();
        presence_loop.depart(FROZEN_CLOCK_MS).await;

        found_within(PAYLOAD_WAIT, "end of the look under way", async || {
            (Arc::strong_count(&held_by_a_look) == held_by_the_probe_alone).then_some(())
        })
        .await
        .or_fail_the_test();
        clock.move_forward(Duration::from_secs(30));
        assert_eq!(presence_loop.relay_look_due(), None);
        drop(scratch);
    }

    /// What a proxy answers for a host behind it that is gone.
    const HOST_GONE_ANSWER: &str = "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n";

    #[tokio::test]
    async fn members_without_a_host_7_a_proxy_that_ends_the_tls_handshake_for_a_host_that_is_gone_is_no_relay_and_holds_the_rebind()
     {
        let scratch = Scratch::new("proxy-alone").await;
        let (proxy, certificate) = web_server_certified_for(LOOPBACK_NAME, HOST_GONE_ANSWER).await;
        let (mut first, _second) = two_members_whose_running_host_has_gone(
            &scratch,
            &[(HOST_SEED, proxy.as_str())],
            &asked_as_production_asks([certificate]),
        )
        .await;

        first.holds_its_rebind_back().await;
        for _look in 0..LATER_LOOKS_AT_ONE_HOLD {
            first.clock.move_forward(SPEC_LOOK_INTERVAL);
            first
                .waits_for("the next look at the rebind held back", SPEC_LOOK_INTERVAL)
                .await;
        }

        assert_eq!(first.partings_recorded(), Vec::new());
        drop(scratch);
    }

    /// Makes the peer an Online member of the loop's table, reached at the address.
    async fn list_the_peer_at(presence_loop: &mut PresenceLoop, addr: Addr) {
        list_the_peer_as(presence_loop, peer_introduction(addr)).await;
    }

    /// Makes the peer an Online member of the loop's table, as it introduces itself.
    async fn list_the_peer_as(presence_loop: &mut PresenceLoop, introduction: Introduce) {
        drop(
            presence_loop
                .state
                .receive_introduce(card(PEER_SEED), introduction),
        );
        while let Ok(event) = presence_loop.from_hosts.try_recv() {
            presence_loop.take_loop_event(event).await;
        }
    }

    /// Makes the peer an Online member of the loop's table, reached through the live relay, and its gossip neighbor.
    async fn member_neighbor_of(presence_loop: &mut PresenceLoop) -> EndpointId {
        list_the_peer_at(
            presence_loop,
            Addr::from_endpoint_report(
                [LIVE_RELAY.to_owned()],
                [LOOPBACK_ANY_PORT.parse().unwrap()],
            ),
        )
        .await;
        let neighbor = secret_key(PEER_SEED).public();
        presence_loop.neighbors.up(neighbor);
        neighbor
    }

    /// The loop as a rebind called on it leaves it.
    async fn rebind_called_on(presence_loop: Box<PresenceLoop>) -> Box<PresenceLoop> {
        let flow = answered_within(
            REBIND_ENDS_WITHIN,
            "end of the rebind on a clock that stands",
            Box::pin(presence_loop.rebind(RebindCause::Deaf)),
        )
        .await
        .or_fail_the_test();
        let ControlFlow::Continue(still_running) = flow else {
            panic!("the rebind stopped the loop");
        };
        still_running
    }

    /// The loop as the end of the look under way leaves it.
    async fn look_taken_by(mut presence_loop: Box<PresenceLoop>) -> Box<PresenceLoop> {
        let ended = answered_within(
            REBIND_ENDS_WITHIN,
            "end of the look on a clock that stands",
            presence_loop.rebinding.look_ended(),
        )
        .await
        .or_fail_the_test();
        let ControlFlow::Continue(still_running) = presence_loop.take_look(ended).await else {
            panic!("the end of the look stopped the loop");
        };
        still_running
    }

    /// A member's presence loop past its deaf timeout at a look beside a member neighbor, whose one relay answers, and the events it keeps.
    async fn loop_at_a_look(
        scratch: &Scratch,
    ) -> (Box<PresenceLoop>, Arc<std::sync::Mutex<Vec<KeptEvent>>>) {
        let clock = StandingClock::standing_now();
        let (report, kept) = events_kept();
        let mut presence_loop = idle_presence_loop(
            scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_report(report)
                .with_relay_probe(every_relay_answers())
                .with_monotonic(clock.monotonic()),
        )
        .await;
        presence_loop.known_hosts = Arc::new(KnownHosts::new(
            config_with_hosts(vec![configured_host_of(card(LIVE_HOST_SEED), LIVE_RELAY)]),
            NetworkKeeping::InThisProcessAlone,
        ));
        member_neighbor_of(&mut presence_loop).await;
        clock.move_forward(SPEC_DEAF_TIMEOUT);
        (rebind_called_on(presence_loop).await, kept)
    }

    /// How far a test moves the clock between a probe and the one that takes its place, short of the probe timeout.
    const BETWEEN_THE_TWO_PROBES: Duration = Duration::from_millis(700);

    /// A member's presence loop that lists the peer Online, its rebinds and its direct requests timed by one clock that stands, and the events it keeps.
    struct LoopListingAPeer {
        presence_loop: Box<PresenceLoop>,
        clock: StandingClock,
        wall_clock: Arc<AtomicU64>,
        kept: Arc<std::sync::Mutex<Vec<KeptEvent>>>,
    }

    impl LoopListingAPeer {
        /// The loop, not yet running, that lists the peer at the address.
        async fn at(scratch: &Scratch, addr: Addr) -> Self {
            Self::placed(scratch, EndpointPlacement::default(), addr).await
        }

        /// The loop, not yet running, on an endpoint placed as given, that lists the peer at the address.
        async fn placed(scratch: &Scratch, placement: EndpointPlacement, addr: Addr) -> Self {
            Self::told_by(scratch, placement, peer_introduction(addr)).await
        }

        /// The loop, not yet running, on an endpoint placed as given, that lists the peer as it introduced itself.
        async fn told_by(
            scratch: &Scratch,
            placement: EndpointPlacement,
            introduction: Introduce,
        ) -> Self {
            let clock = StandingClock::standing_now();
            let (reads_the_wall_clock, wall_clock) = settable_clock(FROZEN_CLOCK_MS);
            let (report, kept) = events_kept();
            let mut presence_loop = idle_presence_loop(
                scratch,
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_clock(reads_the_wall_clock)
                    .with_monotonic(clock.monotonic())
                    .with_register(HeldConnections::new(
                        clock.monotonic(),
                        TransportRecord::new(Arc::clone(&report), test_salt()),
                    ))
                    .placed(placement)
                    .with_report(report),
            )
            .await;
            list_the_peer_as(&mut presence_loop, introduction).await;
            Self {
                presence_loop,
                clock,
                wall_clock,
                kept,
            }
        }

        /// Has the loop take each event that reaches it until it has applied the answer of the request of the kind it made to the peer, and returns what that request ended with.
        async fn answer_applied(&mut self, kind: DirectContact) -> Vec<DirectOutcome> {
            self.answers_applied(kind, 1).await
        }

        /// As `answer_applied`, until so many answers to requests of the kind are applied.
        async fn answers_applied(
            &mut self,
            kind: DirectContact,
            count: usize,
        ) -> Vec<DirectOutcome> {
            answered_within(
                PAYLOAD_WAIT,
                "answers of the peer applied by the loop",
                async {
                    loop {
                        let (_made, outcomes) = self
                            .presence_loop
                            .state
                            .rows
                            .exchanges_with(card(PEER_SEED), kind);
                        if outcomes.len() >= count {
                            return outcomes;
                        }
                        let event = self.presence_loop.from_hosts.recv().await.unwrap();
                        self.presence_loop.take_loop_event(event).await;
                    }
                },
            )
            .await
            .or_fail_the_test()
        }

        /// Waits until a request that failed for the first time pauses before it is made again.
        async fn pauses_after_a_failure(&self) {
            self.clock
                .asked_to_wake(
                    "the first pause before a request is made again",
                    later_by(self.clock.now(), BUILT_FIRST_PAUSE_BETWEEN_DIALS),
                )
                .await;
        }

        /// Ends the first pause of a request that failed.
        fn asks_again(&self) {
            self.clock.move_forward(BUILT_FIRST_PAUSE_BETWEEN_DIALS);
        }

        /// Has the peer connect to the loop's endpoint, which knows the peer's address from then on, and returns the client that keeps the connection.
        async fn is_reached_by(&self, peer: &QuietNode) -> DirectClient {
            let connected = peer
                .introduce_to(self.presence_loop.endpoint.endpoint())
                .await;
            self.presence_loop.endpoint.replace_address(peer.addr());
            connected
        }

        /// Has the loop probe the peer.
        fn probes_the_peer(&self) {
            self.presence_loop
                .send_requests(vec![DirectRequest::SendProbe(
                    card(PEER_SEED),
                    Nonce::default(),
                )]);
        }

        /// Waits until a probe made at the clock's reading waits for its answer.
        async fn awaits_the_answer_of_a_probe(&self) {
            self.clock
                .asked_to_wake(
                    "the timeout of the probe",
                    later_by(self.clock.now(), SPEC_PROBE_TIMEOUT),
                )
                .await;
        }

        /// The fields of each direct request the loop's client recorded as sent, in order, one that never connected among them.
        fn requests_sent(&self) -> Vec<EventFields> {
            self.kept
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .filter(|(name, _fields, _line)| *name == REQUEST_SENT)
                .map(|(_name, fields, _line)| fields.clone())
                .collect()
        }

        /// The status of a member that nobody could reach from the wall clock's reading on.
        fn unreachable_since_now(&self) -> Status {
            Status::Unreachable {
                since_ms: self.wall_clock.load(Ordering::SeqCst),
            }
        }

        /// The status the loop lists the peer with, and how often it told the others that a member is unreachable.
        fn said_of_the_peer(&self) -> (Status, usize) {
            (
                status_listed(&self.presence_loop.state),
                unreachable_told(&self.kept),
            )
        }
    }

    /// The status the node lists the peer with, by the node's own clock.
    fn status_listed(node: &NodeState) -> Status {
        node.rows.read(|table| {
            table
                .peers(node.now_ms())
                .find(|peer| peer.card == card(PEER_SEED))
                .unwrap()
                .status
        })
    }

    /// How many reports that a member is unreachable were broadcast among the events kept.
    fn unreachable_told(kept: &std::sync::Mutex<Vec<KeptEvent>>) -> usize {
        told_of_kind(kept, UNREACHABLE_KIND)
    }

    /// How many payloads of the kind were broadcast among the events kept.
    fn told_of_kind(kept: &std::sync::Mutex<Vec<KeptEvent>>, kind: &str) -> usize {
        kept.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(name, fields, _line)| {
                *name == PAYLOAD_BROADCAST && fields.contains(&(KIND, kind.into()))
            })
            .count()
    }

    #[tokio::test]
    async fn d20_a_living_member_asked_while_this_members_rebind_closes_its_endpoint_stays_online_told_of_to_nobody_and_answers_the_fresh_one()
     {
        for (request, kind) in every_question() {
            let scratch = Scratch::new("asked-in-rebind").await;
            let peer = QuietNode::answering(PEER_SEED, &[]).await;
            let mut listing = LoopListingAPeer::at(&scratch, peer.introduction.clone()).await;

            listing.presence_loop.send_requests(vec![request]);
            listing.presence_loop = rebind_called_on(listing.presence_loop).await;
            let outcomes = listing.answer_applied(kind).await;

            assert_eq!(outcomes, [DirectOutcome::Acknowledged], "{kind:?}");
            assert_eq!(listing.said_of_the_peer(), (Status::Online, 0), "{kind:?}");
            drop(scratch);
        }
    }

    #[tokio::test]
    async fn d20_a_member_that_is_away_is_told_of_once_the_probe_timeout_runs_out_on_the_fresh_endpoint_and_not_when_the_rebind_cuts_its_first_probe_off()
     {
        let scratch = Scratch::new("away-in-rebind").await;
        let answers_nothing = tokio::net::UdpSocket::bind(LOOPBACK_ANY_PORT)
            .await
            .unwrap();
        let silent_address = answers_nothing.local_addr().unwrap();
        let mut listing =
            LoopListingAPeer::at(&scratch, Addr::from_endpoint_report([], [silent_address])).await;
        listing.probes_the_peer();
        listing.awaits_the_answer_of_a_probe().await;
        listing.clock.move_forward(BETWEEN_THE_TWO_PROBES);

        listing.presence_loop = rebind_called_on(listing.presence_loop).await;
        listing.pauses_after_a_failure().await;
        listing.asks_again();
        listing.awaits_the_answer_of_a_probe().await;
        assert_eq!(listing.said_of_the_peer(), (Status::Online, 0));
        listing.clock.move_forward(SPEC_PROBE_TIMEOUT);
        let outcomes = listing.answer_applied(DirectContact::Probe).await;

        assert_eq!(outcomes, [DirectOutcome::Failed]);
        assert_eq!(
            listing.said_of_the_peer(),
            (listing.unreachable_since_now(), 1)
        );
        drop(answers_nothing);
        drop(scratch);
    }

    #[tokio::test]
    async fn a_request_that_runs_out_after_a_word_of_its_member_was_taken_tells_nobody_that_it_is_unreachable_spec_3_8()
     {
        for ((request, kind), timeout) in every_question()
            .into_iter()
            .zip([SPEC_PROBE_TIMEOUT, SPEC_CONNECT_TIMEOUT])
        {
            let scratch = Scratch::new("overtaken-failure").await;
            let answers_nothing = tokio::net::UdpSocket::bind(LOOPBACK_ANY_PORT)
                .await
                .unwrap();
            let silent = Addr::from_endpoint_report([], [answers_nothing.local_addr().unwrap()]);
            let mut listing = LoopListingAPeer::at(&scratch, silent.clone()).await;
            listing.presence_loop.send_requests(vec![request]);
            listing
                .clock
                .asked_to_wake(
                    "the timeout of the request",
                    later_by(listing.clock.now(), timeout),
                )
                .await;

            drop(
                listing
                    .presence_loop
                    .state
                    .receive_introduce(card(PEER_SEED), peer_introduction(silent)),
            );
            listing.clock.move_forward(timeout);
            let outcomes = listing.answer_applied(kind).await;

            assert_eq!(outcomes, [DirectOutcome::Failed], "{kind:?}");
            assert_eq!(listing.said_of_the_peer(), (Status::Online, 0), "{kind:?}");
            drop(answers_nothing);
            drop(scratch);
        }
    }

    /// An Introduce of the peer that shows the public mapping.
    fn peer_showing(public: &[u8]) -> Introduce {
        Introduce {
            public: public.to_vec(),
            ..peer_introduction(Addr::from_endpoint_report([], []))
        }
    }

    impl LoopListingAPeer {
        /// A loop that holds the peer's card by a Presence, and has called for a question since the peer introduced itself with another card.
        async fn asking_the_peer_back(scratch: &Scratch) -> Self {
            let listing = Self::holding_the_peer_by_a_presence(scratch).await;
            assert!(listing.asks_back_at(SECOND_PUBLIC));
            listing
        }

        /// A loop that holds the peer's card by a Presence.
        async fn holding_the_peer_by_a_presence(scratch: &Scratch) -> Self {
            let listing = Self::at(scratch, Addr::from_endpoint_report([], [])).await;
            let held = peer_showing(PEER_PUBLIC);
            let effects = listing.presence_loop.state.rows.take_presence(
                &Presence {
                    v: Version::CURRENT,
                    card: card(PEER_SEED),
                    handle: PEER_HANDLE.to_owned(),
                    public: held.public,
                    attached: held.attached,
                    addr: held.addr,
                    seq: wall_clock_ms(),
                    mac: ZERO_MAC,
                    sig: ZERO_SIGNATURE,
                },
                wall_clock_ms(),
            );
            assert_ne!(effects, [], "a setup Presence was not taken");
            listing
        }

        /// Whether an Introduce of the peer with that card calls for a question at once.
        fn asks_back_at(&self, public: &[u8]) -> bool {
            self.presence_loop
                .state
                .rows
                .change(|table| {
                    table.receive_introduce(card(PEER_SEED), &peer_showing(public), wall_clock_ms())
                })
                .contains(&Effect::SendIntroduce(card(PEER_SEED)))
        }

        /// Whether a question to the peer is among what is queued for the loop.
        fn asks_back_of_itself(&mut self) -> bool {
            let asked = Effect::SendIntroduce(card(PEER_SEED));
            self.presence_loop.queued_events().iter().any(
                |event| matches!(event, LoopEvent::Effects { effects } if effects.contains(&asked)),
            )
        }

        /// The end of a question to the peer that failed.
        fn failed_question(&self) -> LoopEvent {
            LoopEvent::Answered {
                answer: DirectAnswer::Introduce {
                    card: card(PEER_SEED),
                    words_taken_at_send: self.presence_loop.state.rows.words_taken(),
                    told: None,
                    answer: Err(DirectError::Unreachable),
                },
            }
        }
    }

    #[tokio::test]
    async fn a_question_that_fails_while_a_rebind_is_due_or_queued_before_it_lets_the_next_one_leave_spec_3_8()
     {
        for fails_before_the_rebind_begins in [true, false] {
            for differs_again_while_it_is_out in [false, true] {
                let scratch = Scratch::new("question-unjudged").await;
                let mut listing = LoopListingAPeer::asking_the_peer_back(&scratch).await;
                listing.presence_loop.known_hosts = Arc::new(KnownHosts::new(
                    config_with_hosts(vec![configured_host_of(card(LIVE_HOST_SEED), LIVE_RELAY)]),
                    NetworkKeeping::InThisProcessAlone,
                ));
                if differs_again_while_it_is_out {
                    assert!(!listing.asks_back_at(THIRD_PUBLIC), "two questions are out");
                }
                let failed = listing.failed_question();

                if fails_before_the_rebind_begins {
                    listing.clock.move_forward(SPEC_DEAF_TIMEOUT);
                    assert!(listing.presence_loop.is_rebind_due(), "no rebind is due");
                    listing.presence_loop.take_loop_event(failed).await;
                } else {
                    listing.presence_loop.state.hand_to_loop(failed);
                    listing.presence_loop = rebind_called_on(listing.presence_loop).await;
                }

                assert_eq!(
                    listing.asks_back_of_itself(),
                    differs_again_while_it_is_out,
                    "{fails_before_the_rebind_begins}"
                );
                assert_eq!(
                    listing.asks_back_at(THIRD_PUBLIC),
                    !differs_again_while_it_is_out,
                    "{fails_before_the_rebind_begins}"
                );
                drop(scratch);
            }
        }
    }

    #[tokio::test]
    async fn a_member_is_asked_one_question_at_a_time_though_an_earlier_introduce_or_a_probe_fails_while_a_rebind_is_due_spec_3_8()
     {
        let scratch = Scratch::new("q-earlier").await;
        let mut listing = LoopListingAPeer::holding_the_peer_by_a_presence(&scratch).await;
        listing.presence_loop.known_hosts = Arc::new(KnownHosts::new(
            config_with_hosts(vec![configured_host_of(card(LIVE_HOST_SEED), LIVE_RELAY)]),
            NetworkKeeping::InThisProcessAlone,
        ));
        let earlier_introduce_failed = listing.failed_question();
        assert!(listing.asks_back_at(SECOND_PUBLIC));
        listing.clock.move_forward(SPEC_DEAF_TIMEOUT);
        assert!(listing.presence_loop.is_rebind_due(), "no rebind is due");

        listing
            .presence_loop
            .take_loop_event(earlier_introduce_failed)
            .await;

        assert!(!listing.asks_back_at(THIRD_PUBLIC), "two questions are out");
        let probe_failed = LoopEvent::Answered {
            answer: DirectAnswer::Probe {
                card: card(PEER_SEED),
                words_taken_at_send: listing.presence_loop.state.rows.words_taken(),
                answer: Err(DirectError::Unreachable),
            },
        };
        listing.presence_loop.take_loop_event(probe_failed).await;
        assert!(!listing.asks_back_of_itself(), "two questions are out");
        let question_failed = listing.failed_question();
        listing.presence_loop.take_loop_event(question_failed).await;
        assert!(listing.asks_back_of_itself(), "no next question left");
        drop(scratch);
    }

    /// Where the loop's endpoint looks for the peer's card once the loop has taken every event that waits.
    async fn looks_for_the_peer_at(
        presence_loop: &mut PresenceLoop,
    ) -> Option<BTreeSet<TransportAddr>> {
        while let Ok(event) = presence_loop.from_hosts.try_recv() {
            presence_loop.take_loop_event(event).await;
        }
        addresses_looked_up(
            presence_loop.endpoint.endpoint(),
            secret_key(PEER_SEED).public(),
        )
        .await
    }

    #[tokio::test]
    async fn spec_3_8_a_card_is_looked_for_at_the_relay_its_introduce_named_and_not_at_a_known_hosts_relay_again_for_an_older_answer()
     {
        let scratch = Scratch::new("older-answer").await;
        let mut listing = LoopListingAPeer::holding_the_peer_by_a_presence(&scratch).await;
        let presence_loop = &mut listing.presence_loop;
        presence_loop.known_hosts = Arc::new(KnownHosts::new(
            config_with_hosts(vec![configured_host_of(card(LIVE_HOST_SEED), LIVE_RELAY)]),
            NetworkKeeping::InThisProcessAlone,
        ));
        presence_loop.have_the_relay_map_follow_the_hosts().await;
        let left = presence_loop.state.rows.words_taken();
        let while_it_named_no_relay = looks_for_the_peer_at(presence_loop).await;
        let names_its_own_relay =
            peer_introduction(Addr::from_endpoint_report([DEAD_RELAY.to_owned()], []));
        drop(
            presence_loop
                .state
                .receive_introduce(card(PEER_SEED), names_its_own_relay),
        );
        let once_it_named_its_own = looks_for_the_peer_at(presence_loop).await;
        let older_answer = LoopEvent::Answered {
            answer: DirectAnswer::Introduce {
                card: card(PEER_SEED),
                words_taken_at_send: left,
                told: None,
                answer: Ok(IntroduceAck::from(peer_showing(PEER_PUBLIC))),
            },
        };

        presence_loop.take_loop_event(older_answer).await;

        let after_the_older_answer = looks_for_the_peer_at(presence_loop).await;
        assert_eq!(
            [
                while_it_named_no_relay,
                once_it_named_its_own,
                after_the_older_answer
            ],
            [LIVE_RELAY, DEAD_RELAY, DEAD_RELAY]
                .map(|relay| Some(BTreeSet::from([TransportAddr::Relay(relay_url(relay))])))
        );
        drop(scratch);
    }

    /// The node of the loop, which rebinds at once and runs on after that.
    fn node_rebinding(presence_loop: Box<PresenceLoop>) -> Node {
        Node {
            state: Arc::clone(&presence_loop.state),
            client: Arc::clone(&presence_loop.client),
            fill_random_bytes: Arc::clone(&presence_loop.fill_probe_nonce),
            own_handle: FIRST_HANDLE.parse().unwrap(),
            known_hosts: Arc::clone(&presence_loop.known_hosts),
            report: Arc::clone(&presence_loop.report),
            kept_members: None,
            keeps_to_this_machine: false,
            presence_loop: RunningLoop(tokio::spawn(async {
                let ControlFlow::Continue(rebound) = presence_loop.rebind(RebindCause::Deaf).await
                else {
                    panic!("the rebind stopped the loop");
                };
                rebound.run().await;
            })),
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_send_that_runs_out_while_its_own_session_has_no_endpoint_is_unreachable_and_its_receiver_is_judged_from_the_fresh_one_alone()
     {
        let scratch = Scratch::new("send-ran-out").await;
        let peer = QuietNode::answering(PEER_SEED, &[]).await;
        let LoopListingAPeer {
            presence_loop,
            clock,
            wall_clock: _,
            kept,
        } = LoopListingAPeer::placed(
            &scratch,
            EndpointPlacement::OnEveryAddress(ChosenPlacement {
                udp_port: Some(port_for_one_test()),
                ..ChosenPlacement::default()
            }),
            peer.introduction.clone(),
        )
        .await;
        let old_endpoint_holding_the_port = presence_loop.endpoint.endpoint().clone();
        let node = node_rebinding(presence_loop);
        clock
            .asked_to_wake(
                PORT_RETRY_WAITER,
                later_by(clock.now(), WISHED_PORT_RETRY_INTERVAL),
            )
            .await;

        let (sent, ()) = tokio::join!(
            biased;
            node.send(PEER_HANDLE, SENT_BODY),
            async { clock.move_forward(ClientTimeouts::SPEC.connect) },
        );
        assert_eq!(sent.map_err(ErrorCode::from), Err(ErrorCode::Unreachable));
        assert_eq!(status_listed(&node.state), Status::Online);
        let probed = called_until_the_port_is_free(
            &clock,
            old_endpoint_holding_the_port,
            found_within(PAYLOAD_WAIT, "probe of the receiver", async || {
                let (_made, outcomes) = node
                    .state
                    .rows
                    .exchanges_with(card(PEER_SEED), DirectContact::Probe);
                (!outcomes.is_empty()).then_some(outcomes)
            }),
        )
        .await
        .or_fail_the_test();

        assert_eq!(probed, [DirectOutcome::Acknowledged]);
        assert_eq!(status_listed(&node.state), Status::Online);
        assert_eq!(unreachable_told(&kept), 0);
        drop(scratch);
    }

    #[tokio::test]
    async fn d20_a_neighbor_of_the_topic_a_rebind_ends_is_probed_from_the_fresh_endpoint() {
        let scratch = Scratch::new("neighbor-lost").await;
        let peer = QuietNode::answering(PEER_SEED, &[]).await;
        let mut listing = LoopListingAPeer::at(&scratch, peer.introduction.clone()).await;
        listing
            .presence_loop
            .neighbors
            .up(secret_key(PEER_SEED).public());

        listing
            .presence_loop
            .close_for_rebind(RebindCause::Deaf)
            .await;
        let flow = listing.presence_loop.rejoin_on_a_fresh_endpoint().await;
        let ControlFlow::Continue(rebound) = flow else {
            panic!("the rebind stopped the loop");
        };
        listing.presence_loop = rebound;
        listing.presence_loop.probe_the_unjudged().await;

        assert_eq!(
            listing.answer_applied(DirectContact::Probe).await,
            [DirectOutcome::Acknowledged]
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn d20_a_failure_queued_as_a_rebind_began_is_judged_from_the_fresh_endpoint() {
        let scratch = Scratch::new("failure-queued").await;
        let peer = QuietNode::answering(PEER_SEED, &[]).await;
        let mut listing = LoopListingAPeer::at(&scratch, peer.introduction.clone()).await;
        let words_taken = listing.presence_loop.state.rows.words_taken();
        listing
            .presence_loop
            .state
            .hand_to_loop(LoopEvent::Answered {
                answer: DirectAnswer::Probe {
                    card: card(PEER_SEED),
                    words_taken_at_send: words_taken,
                    answer: Err(DirectError::Unreachable),
                },
            });

        listing.presence_loop = rebind_called_on(listing.presence_loop).await;
        listing.answer_applied(DirectContact::Probe).await;
        assert_eq!(listing.said_of_the_peer(), (Status::Online, 0));
        listing.presence_loop.probe_the_unjudged().await;
        let event = answered_within(
            PAYLOAD_WAIT,
            "answer of the probe from the fresh endpoint",
            listing.presence_loop.from_hosts.recv(),
        )
        .await
        .or_fail_the_test()
        .unwrap();
        listing.presence_loop.take_loop_event(event).await;

        assert_eq!(
            listing.answer_applied(DirectContact::Probe).await,
            [DirectOutcome::Failed, DirectOutcome::Acknowledged]
        );
        assert_eq!(listing.said_of_the_peer(), (Status::Online, 0));
        drop(scratch);
    }

    #[tokio::test]
    async fn d20_a_member_that_turns_a_probe_from_a_fresh_endpoint_away_is_asked_again_and_told_of_to_nobody_once_it_answers()
     {
        let scratch = Scratch::new("turned-away").await;
        let stranger = bind(THIRD_SEED).await;
        let mut listing = LoopListingAPeer::at(&scratch, stranger.endpoint().wire_addr()).await;
        answering_every_dial(stranger);
        listing.presence_loop = rebind_called_on(listing.presence_loop).await;

        listing.probes_the_peer();
        listing.pauses_after_a_failure().await;
        let peer = QuietNode::answering(PEER_SEED, &[]).await;
        let _connected = listing.is_reached_by(&peer).await;
        listing.asks_again();
        let outcomes = listing.answer_applied(DirectContact::Probe).await;

        assert_eq!(outcomes, [DirectOutcome::Acknowledged]);
        assert_eq!(listing.said_of_the_peer(), (Status::Online, 0));
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_9_a_session_that_stops_between_the_tries_of_a_request_asks_nothing_more_though_it_holds_a_connection_to_the_peer()
     {
        for request in [
            DirectRequest::SendProbe(card(PEER_SEED), Nonce::default()),
            DirectRequest::SendIntroduce(card(PEER_SEED)),
        ] {
            let scratch = Scratch::new("stop-in-tries").await;
            let stranger = bind(THIRD_SEED).await;
            let mut listing = LoopListingAPeer::at(&scratch, stranger.endpoint().wire_addr()).await;
            answering_every_dial(stranger);
            listing.presence_loop = rebind_called_on(listing.presence_loop).await;
            let client = Arc::clone(&listing.presence_loop.client);
            let clients_held_before_the_request = Arc::strong_count(&client);

            listing.presence_loop.send_requests(vec![request]);
            listing.pauses_after_a_failure().await;
            let peer = QuietNode::answering(PEER_SEED, &[]).await;
            let _connected = listing.is_reached_by(&peer).await;
            client
                .send_transfer(
                    secret_key(PEER_SEED).public(),
                    message_to(PEER_SEED, FIRST_HANDLE),
                )
                .await
                .unwrap();
            let sent_before_the_stop = listing.requests_sent();
            listing.presence_loop.state.start_stopping();
            listing.asks_again();
            found_within(
                PAYLOAD_WAIT,
                "end of the request, which holds the client",
                async || {
                    (Arc::strong_count(&client) == clients_held_before_the_request).then_some(())
                },
            )
            .await
            .or_fail_the_test();

            assert_eq!(listing.requests_sent(), sent_before_the_stop);
            drop(scratch);
        }
    }

    #[tokio::test]
    async fn d20_a_member_that_turns_a_probe_away_is_told_of_at_once_when_the_fresh_endpoint_has_stood_for_the_probe_timeout()
     {
        let scratch = Scratch::new("turned-away-late").await;
        let stranger = bind(THIRD_SEED).await;
        let mut listing = LoopListingAPeer::at(&scratch, stranger.endpoint().wire_addr()).await;
        answering_every_dial(stranger);
        listing.presence_loop = rebind_called_on(listing.presence_loop).await;
        listing.clock.move_forward(SPEC_PROBE_TIMEOUT);

        listing.probes_the_peer();
        let outcomes = listing.answer_applied(DirectContact::Probe).await;

        assert_eq!(outcomes, [DirectOutcome::Failed]);
        assert_eq!(
            listing.said_of_the_peer(),
            (listing.unreachable_since_now(), 1)
        );
        drop(scratch);
    }

    /// When the two sessions of the peer's key joined, as each tells the others.
    const EARLIER_JOINED_MS: u64 = FROZEN_CLOCK_MS;
    const LATER_JOINED_MS: u64 = FROZEN_CLOCK_MS + 1;

    /// A session of the peer's key that is leaving: it let one member in before, refuses every dial since, and goes once told.
    struct LeavingSession {
        address: Addr,
        endpoint: NodeEndpoint,
    }

    impl LeavingSession {
        /// The session, which nobody has reached yet.
        async fn bound() -> Self {
            let endpoint = bind(PEER_SEED).await;
            Self {
                address: endpoint.endpoint().wire_addr(),
                endpoint,
            }
        }

        /// Lets the member in and refuses every dial from then on, returning once iroh has the member's dials go to this session alone, with what makes it go.
        async fn lets_in_for_the_last_time(self, member: &BoundEndpoint) -> Refusing {
            let (connected, arrived) = answered_within(
                PAYLOAD_WAIT,
                "connection of the member that the earlier session lets in",
                async {
                    tokio::join!(
                        member.connect(secret_key(PEER_SEED).public(), DIRECT_ALPN),
                        async {
                            let members_sockets = member.sockets_dialed_from();
                            let session = self.endpoint.endpoint();
                            let dial = session.next_dial_from(&members_sockets).await;
                            dial.unwrap().await
                        }
                    )
                },
            )
            .await
            .or_fail_the_test();
            let (connected, arrived) = (connected.unwrap(), arrived.unwrap());
            found_within(
                PAYLOAD_WAIT,
                "path to the earlier session selected",
                async || {
                    connected
                        .paths()
                        .iter()
                        .any(|path| path.is_selected())
                        .then_some(())
                },
            )
            .await
            .or_fail_the_test();
            let (tells_to_go, mut told_to_go) = tokio::sync::oneshot::channel();
            let gone = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        _told = &mut told_to_go => break,
                        dial = self.endpoint.endpoint().accept() => dial.unwrap().refuse(),
                    }
                }
                drop(arrived);
                self.endpoint.endpoint().close().await;
            });
            Refusing {
                tells_to_go,
                gone,
                held_by_the_member: connected,
            }
        }
    }

    /// A leaving session at work, with the connection a member still holds to it.
    struct Refusing {
        tells_to_go: tokio::sync::oneshot::Sender<()>,
        gone: JoinHandle<()>,
        held_by_the_member: iroh::endpoint::Connection,
    }

    impl Refusing {
        /// Has the session go, returning once it is gone and the member knows it.
        async fn goes(self) {
            self.tells_to_go.send(()).unwrap();
            self.gone.await.unwrap();
            self.held_by_the_member.closed().await;
        }
    }

    /// How a session of the peer's key that joined then introduces itself at the address.
    fn session_introduction(joined_ms: u64, addr: Addr) -> Introduce {
        Introduce {
            public: PublicMapping::of(PEER_PUBLIC).json_of_a_session(joined_ms),
            ..peer_introduction(addr)
        }
    }

    /// What is said under the peer's key: a Presence of the session that joined then, or what does not tell its session.
    #[derive(Debug, Clone, Copy)]
    enum Said {
        PresenceOfTheOneJoinedAt(u64),
        Departure,
        Message,
    }

    impl LoopListingAPeer {
        /// The loop, not yet running, that lists the peer by the word of its earlier session at the address.
        async fn of_the_earlier_session(scratch: &Scratch, addr: Addr) -> Self {
            Self::told_by(
                scratch,
                EndpointPlacement::default(),
                session_introduction(EARLIER_JOINED_MS, addr),
            )
            .await
        }

        /// Has the loop take what is said under the peer's key at the address, sent at the wall clock's reading.
        async fn hears(&mut self, said: Said, addr: &Addr) {
            let now_ms = self.wall_clock.load(Ordering::SeqCst);
            match said {
                Said::PresenceOfTheOneJoinedAt(joined_ms) => {
                    let Payload::Presence(presence) = presence_of_the_peer_at(addr.clone()) else {
                        panic!("the peer's Presence is another payload");
                    };
                    let presence = OpenedPayload::Presence(Presence {
                        public: session_introduction(joined_ms, addr.clone()).public,
                        seq: now_ms,
                        ..presence
                    });
                    self.presence_loop.take_payload(presence, now_ms).await;
                }
                Said::Departure => {
                    let departure = OpenedPayload::Departure(Departure {
                        v: Version::CURRENT,
                        card: card(PEER_SEED),
                        seq: now_ms,
                        mac: ZERO_MAC,
                        sig: ZERO_SIGNATURE,
                    });
                    self.presence_loop.take_payload(departure, now_ms).await;
                }
                Said::Message => {
                    let message = Message {
                        sent_at: now_ms,
                        ..message_to(FIRST_SEED, PEER_HANDLE)
                    };
                    self.presence_loop
                        .state
                        .receive_message(card(PEER_SEED), message);
                }
            }
        }

        /// Has the loop hear each word the milliseconds after the one before, by the wall clock alone.
        async fn hears_in_turn(&mut self, words: &[(u64, Said)], addr: &Addr) {
            for (after_ms, said) in words {
                self.wall_clock.fetch_add(*after_ms, Ordering::SeqCst);
                self.hears(*said, addr).await;
            }
        }

        /// Fails unless the peer is told of at the first refusal of the question, which makes as many reports of it in all.
        async fn is_told_of_at_the_first_refusal(
            &mut self,
            (request, kind): (DirectRequest, DirectContact),
            reports_in_all: usize,
        ) {
            self.presence_loop.send_requests(vec![request]);
            let outcomes = self.answer_applied(kind).await;

            assert_eq!(outcomes, [DirectOutcome::Failed], "{kind:?}");
            assert_eq!(
                self.said_of_the_peer(),
                (self.unreachable_since_now(), reports_in_all),
                "{kind:?}"
            );
        }

        /// Fails unless the question goes on past its first refusal and the peer is told of to nobody.
        async fn goes_on_past_a_refusal(&self, (request, kind): (DirectRequest, DirectContact)) {
            self.presence_loop.send_requests(vec![request]);
            self.pauses_after_a_failure().await;

            assert_eq!(self.said_of_the_peer(), (Status::Online, 0), "{kind:?}");
        }

        /// Has the loop take the word of the later session of the peer's key at the address.
        async fn takes_the_word_of_the_later_session(&mut self, addr: Addr) {
            list_the_peer_as(
                &mut self.presence_loop,
                session_introduction(LATER_JOINED_MS, addr),
            )
            .await;
        }
    }

    /// The questions a loop puts to the peer, each with the kind its answer is told by.
    fn every_question() -> [(DirectRequest, DirectContact); 2] {
        [
            (
                DirectRequest::SendProbe(card(PEER_SEED), Nonce::default()),
                DirectContact::Probe,
            ),
            (
                DirectRequest::SendIntroduce(card(PEER_SEED)),
                DirectContact::Introduce,
            ),
        ]
    }

    /// The loop that lists the peer by the word of its earlier session, which refuses every dial of this member from now on.
    async fn refused_by_the_earlier_session(scratch: &Scratch) -> (LoopListingAPeer, Refusing) {
        let earlier = LeavingSession::bound().await;
        let listing =
            LoopListingAPeer::of_the_earlier_session(scratch, earlier.address.clone()).await;
        let refusing = earlier
            .lets_in_for_the_last_time(listing.presence_loop.endpoint.endpoint())
            .await;
        (listing, refusing)
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_probe_or_an_introduce_that_the_leaving_session_refuses_is_answered_by_the_later_one_and_nobody_is_told()
     {
        for (request, kind) in every_question() {
            let scratch = Scratch::new("leaving-refuses").await;
            let (mut listing, refusing) = refused_by_the_earlier_session(&scratch).await;
            let later = QuietNode::answering(PEER_SEED, &[]).await;
            listing
                .takes_the_word_of_the_later_session(later.introduction.clone())
                .await;
            let clock = listing.clock.clone();
            let first_pause_over = later_by(clock.now(), BUILT_FIRST_PAUSE_BETWEEN_DIALS);

            listing.presence_loop.send_requests(vec![request]);
            let leaving = tokio::spawn(async move {
                clock
                    .asked_to_wake("the pause after the refusals", first_pause_over)
                    .await;
                refusing.goes().await;
                clock.move_forward(BUILT_FIRST_PAUSE_BETWEEN_DIALS);
            });
            let outcomes = listing.answer_applied(kind).await;

            assert_eq!(outcomes, [DirectOutcome::Acknowledged], "{kind:?}");
            assert_eq!(listing.said_of_the_peer(), (Status::Online, 0), "{kind:?}");
            leaving.abort();
            drop(scratch);
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_member_that_leaves_with_no_later_session_is_told_of_at_its_first_refusal()
     {
        for (request, kind) in every_question() {
            let scratch = Scratch::new("leaving-alone").await;
            let (mut listing, _refusing) = refused_by_the_earlier_session(&scratch).await;

            listing.presence_loop.send_requests(vec![request]);
            let outcomes = listing.answer_applied(kind).await;

            assert_eq!(outcomes, [DirectOutcome::Failed], "{kind:?}");
            assert_eq!(
                listing.said_of_the_peer(),
                (listing.unreachable_since_now(), 1),
                "{kind:?}"
            );
            drop(scratch);
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_stranger_that_turns_a_question_away_ends_it_at_once_though_a_later_session_is_held()
     {
        for (request, kind) in every_question() {
            let scratch = Scratch::new("stranger-refuses").await;
            let stranger = bind(THIRD_SEED).await;
            let address = stranger.endpoint().wire_addr();
            let mut listing =
                LoopListingAPeer::of_the_earlier_session(&scratch, address.clone()).await;
            listing.takes_the_word_of_the_later_session(address).await;
            let dialed_the_stranger_from = answering_every_dial(stranger);
            let members_sockets = listing
                .presence_loop
                .endpoint
                .endpoint()
                .sockets_dialed_from();

            listing.presence_loop.send_requests(vec![request]);
            let outcomes = listing.answer_applied(kind).await;

            assert_eq!(outcomes, [DirectOutcome::Failed], "{kind:?}");
            assert_eq!(
                listing.said_of_the_peer(),
                (listing.unreachable_since_now(), 1),
                "{kind:?}"
            );
            assert_eq!(
                dials_noted_from(&members_sockets, &dialed_the_stranger_from),
                1,
                "{kind:?}"
            );
            drop(scratch);
        }
    }

    /// How long an earlier session of a key may go on refusing dials once it was last heard beside a later one, where it hears the later one no later than the asking member did, in milliseconds: the 2500 within which the later one shows it another word, then the 5000 of a departure wait and the 5000 of a close.
    const SPEC_EARLIER_SESSION_MAY_REFUSE_FOR_MS: u64 = 12_500;

    #[tokio::test]
    async fn doubled_key_decision_11_a_member_that_restarted_once_and_leaves_is_told_of_at_its_first_refusal_once_the_time_its_earlier_session_may_refuse_for_is_over()
     {
        for question in every_question() {
            let scratch = Scratch::new("restarted-once").await;
            let (mut listing, _refusing, _address) = refused_beside_two_sessions(&scratch).await;
            listing
                .wall_clock
                .fetch_add(SPEC_EARLIER_SESSION_MAY_REFUSE_FOR_MS, Ordering::SeqCst);

            listing.is_told_of_at_the_first_refusal(question, 1).await;
            drop(scratch);
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_refused_question_goes_on_for_as_long_as_an_earlier_session_may_still_be_ending()
     {
        for (request, kind) in every_question() {
            let scratch = Scratch::new("still-ending").await;
            let (listing, _refusing) = beside_a_later_session_out_of_reach(&scratch).await;
            listing
                .wall_clock
                .fetch_add(SPEC_EARLIER_SESSION_MAY_REFUSE_FOR_MS - 1, Ordering::SeqCst);

            listing.presence_loop.send_requests(vec![request]);
            listing.pauses_after_a_failure().await;

            assert_eq!(listing.said_of_the_peer(), (Status::Online, 0), "{kind:?}");
            drop(scratch);
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_refused_question_goes_on_where_the_later_session_spoke_before_a_presence_of_the_earlier_one()
     {
        for question in every_question() {
            let scratch = Scratch::new("later-spoke-first").await;
            let earlier = LeavingSession::bound().await;
            let address = earlier.address.clone();
            let mut listing = LoopListingAPeer::told_by(
                &scratch,
                EndpointPlacement::default(),
                session_introduction(LATER_JOINED_MS, address.clone()),
            )
            .await;
            let _refusing = earlier
                .lets_in_for_the_last_time(listing.presence_loop.endpoint.endpoint())
                .await;
            listing
                .hears(Said::PresenceOfTheOneJoinedAt(EARLIER_JOINED_MS), &address)
                .await;

            listing.goes_on_past_a_refusal(question).await;
            drop(scratch);
        }
    }

    /// The loop that heard the earlier and then the later session of the peer's key at one instant, at an address where every dial is refused from now on.
    async fn refused_beside_two_sessions(scratch: &Scratch) -> (LoopListingAPeer, Refusing, Addr) {
        let leaving = LeavingSession::bound().await;
        let address = leaving.address.clone();
        let mut listing = LoopListingAPeer::of_the_earlier_session(scratch, address.clone()).await;
        listing
            .takes_the_word_of_the_later_session(address.clone())
            .await;
        let refusing = leaving
            .lets_in_for_the_last_time(listing.presence_loop.endpoint.endpoint())
            .await;
        (listing, refusing, address)
    }

    /// The last millisecond in which an earlier session of the key may still be what refuses.
    const LAST_MS_AN_EARLIER_SESSION_MAY_REFUSE: u64 = SPEC_EARLIER_SESSION_MAY_REFUSE_FOR_MS - 1;
    /// How long two sessions of one key have run side by side when the earlier one is stopped.
    const SIDE_BY_SIDE_FOR_MS: u64 = 60_000;
    /// What the loop hears once the earlier of two sessions is stopped, whose Departure the later one answers.
    const EARLIER_LEAVES_AND_LATER_ANSWERS: [(u64, Said); 2] = [
        (SIDE_BY_SIDE_FOR_MS, Said::Departure),
        (1, Said::PresenceOfTheOneJoinedAt(LATER_JOINED_MS)),
    ];

    #[tokio::test]
    async fn doubled_key_decision_11_the_time_an_earlier_session_may_refuse_for_starts_again_at_its_own_word()
     {
        for question in every_question() {
            let scratch = Scratch::new("earlier-again").await;
            let (mut listing, _refusing, address) = refused_beside_two_sessions(&scratch).await;
            let earlier_again = Said::PresenceOfTheOneJoinedAt(EARLIER_JOINED_MS);
            listing
                .hears_in_turn(
                    &[(LAST_MS_AN_EARLIER_SESSION_MAY_REFUSE, earlier_again)],
                    &address,
                )
                .await;
            listing
                .wall_clock
                .fetch_add(LAST_MS_AN_EARLIER_SESSION_MAY_REFUSE, Ordering::SeqCst);

            listing.goes_on_past_a_refusal(question).await;
            drop(scratch);
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11_no_later_word_of_the_later_session_starts_the_time_an_earlier_one_may_refuse_for_again()
     {
        let later_again = (
            LAST_MS_AN_EARLIER_SESSION_MAY_REFUSE,
            Said::PresenceOfTheOneJoinedAt(LATER_JOINED_MS),
        );
        let [departure, answer] = EARLIER_LEAVES_AND_LATER_ANSWERS;
        for words in [vec![later_again], vec![departure, answer, later_again]] {
            for question in every_question() {
                let scratch = Scratch::new("later-again").await;
                let (mut listing, _refusing, address) = refused_beside_two_sessions(&scratch).await;
                listing.hears_in_turn(&words, &address).await;
                listing
                    .wall_clock
                    .fetch_add(LAST_MS_AN_EARLIER_SESSION_MAY_REFUSE, Ordering::SeqCst);

                listing.is_told_of_at_the_first_refusal(question, 1).await;
                drop(scratch);
            }
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_refused_question_goes_on_once_the_later_session_answered_the_departure_of_the_earlier_one()
     {
        let [departure, answer] = EARLIER_LEAVES_AND_LATER_ANSWERS;
        for words in [
            vec![departure, answer],
            vec![departure, (1, Said::Message), answer],
        ] {
            for question in every_question() {
                let scratch = Scratch::new("departure-answered").await;
                let (mut listing, _refusing, address) = refused_beside_two_sessions(&scratch).await;
                listing.hears_in_turn(&words, &address).await;
                listing
                    .wall_clock
                    .fetch_add(LAST_MS_AN_EARLIER_SESSION_MAY_REFUSE, Ordering::SeqCst);

                listing.goes_on_past_a_refusal(question).await;
                drop(scratch);
            }
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11_the_first_refusal_ends_a_question_to_an_earlier_session_that_took_the_place_of_an_unreachable_later_one()
     {
        let unreachable = Status::Unreachable {
            since_ms: FROZEN_CLOCK_MS,
        };
        let said_after_each_refusal = [
            vec![(Status::Online, 1), (unreachable, 2)],
            vec![(unreachable, 2)],
        ];
        for ((_request, kind), said_after_each_refusal) in
            every_question().into_iter().zip(said_after_each_refusal)
        {
            let scratch = Scratch::new("earlier-held").await;
            let (mut listing, _refusing, address) = refused_beside_two_sessions(&scratch).await;
            let state = &listing.presence_loop.state;
            state.contact_failed(card(PEER_SEED), state.words_taken());
            listing
                .hears(Said::PresenceOfTheOneJoinedAt(EARLIER_JOINED_MS), &address)
                .await;

            for (refusals_before, said) in said_after_each_refusal.into_iter().enumerate() {
                let refusals = refusals_before + 1;
                let asked_again = every_question()
                    .into_iter()
                    .filter(|(_request, asked)| *asked == kind)
                    .map(|(request, _kind)| request)
                    .collect();
                listing.presence_loop.send_requests(asked_again);
                let outcomes = listing.answers_applied(kind, refusals).await;

                assert_eq!(outcomes, vec![DirectOutcome::Failed; refusals], "{kind:?}");
                assert_eq!(
                    listing.said_of_the_peer(),
                    said,
                    "{kind:?} after {refusals} refusals: a Probe asks everybody first"
                );
            }
            drop(scratch);
        }
    }

    /// The loop that holds the word of a later session of the peer's key which nothing reaches, while the earlier one refuses every dial.
    async fn beside_a_later_session_out_of_reach(
        scratch: &Scratch,
    ) -> (LoopListingAPeer, Refusing) {
        let (mut listing, refusing) = refused_by_the_earlier_session(scratch).await;
        listing
            .takes_the_word_of_the_later_session(Addr::from_endpoint_report(
                [],
                [LOOPBACK_ANY_PORT.parse().unwrap()],
            ))
            .await;
        (listing, refusing)
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_question_the_leaving_session_goes_on_refusing_ends_when_the_time_of_its_first_dial_does()
     {
        for ((request, kind), dial_ends_within) in every_question()
            .into_iter()
            .zip([SPEC_PROBE_TIMEOUT, SPEC_CONNECT_TIMEOUT])
        {
            let scratch = Scratch::new("refused-on").await;
            let (mut listing, _refusing) = beside_a_later_session_out_of_reach(&scratch).await;
            let dial_ends_at = later_by(listing.clock.now(), dial_ends_within);

            listing.presence_loop.send_requests(vec![request]);
            listing.pauses_after_a_failure().await;
            listing.clock.move_late_past(dial_ends_at);
            let outcomes = listing.answer_applied(kind).await;

            assert_eq!(outcomes, [DirectOutcome::Failed], "{kind:?}");
            assert_eq!(
                listing.said_of_the_peer(),
                (listing.unreachable_since_now(), 1),
                "{kind:?}"
            );
            drop(scratch);
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_question_the_leaving_session_refused_to_its_end_tells_nobody_of_a_later_one_that_spoke_since_it_left()
     {
        for ((request, kind), dial_ends_within) in every_question()
            .into_iter()
            .zip([SPEC_PROBE_TIMEOUT, SPEC_CONNECT_TIMEOUT])
        {
            let scratch = Scratch::new("spoke-since").await;
            let (mut listing, _refusing) = beside_a_later_session_out_of_reach(&scratch).await;
            let dial_ends_at = later_by(listing.clock.now(), dial_ends_within);
            let out_of_reach = Addr::from_endpoint_report([], [LOOPBACK_ANY_PORT.parse().unwrap()]);

            listing.presence_loop.send_requests(vec![request]);
            listing.pauses_after_a_failure().await;
            drop(listing.presence_loop.state.receive_introduce(
                card(PEER_SEED),
                session_introduction(LATER_JOINED_MS, out_of_reach),
            ));
            listing.clock.move_late_past(dial_ends_at);
            let outcomes = listing.answer_applied(kind).await;

            assert_eq!(outcomes, [DirectOutcome::Failed], "{kind:?}");
            assert_eq!(listing.said_of_the_peer(), (Status::Online, 0), "{kind:?}");
            drop(scratch);
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_session_that_stops_ends_a_question_the_leaving_one_goes_on_refusing()
     {
        for (request, kind) in every_question() {
            let scratch = Scratch::new("stop-refused").await;
            let (listing, _refusing) = beside_a_later_session_out_of_reach(&scratch).await;
            let client = Arc::clone(&listing.presence_loop.client);
            let clients_held_before_the_request = Arc::strong_count(&client);

            listing.presence_loop.send_requests(vec![request]);
            listing.pauses_after_a_failure().await;
            listing.presence_loop.state.start_stopping();
            found_within(
                PAYLOAD_WAIT,
                "end of the question, which holds the client",
                async || {
                    (Arc::strong_count(&client) == clients_held_before_the_request).then_some(())
                },
            )
            .await
            .or_fail_the_test();

            assert_eq!(listing.said_of_the_peer(), (Status::Online, 0), "{kind:?}");
            drop(scratch);
        }
    }

    #[tokio::test]
    async fn d20_a_member_that_reaches_the_fresh_endpoint_while_a_probe_of_it_runs_out_is_asked_again_and_told_of_to_nobody()
     {
        let scratch = Scratch::new("heard-meanwhile").await;
        let answers_nothing = tokio::net::UdpSocket::bind(LOOPBACK_ANY_PORT)
            .await
            .unwrap();
        let silent_address = answers_nothing.local_addr().unwrap();
        let mut listing =
            LoopListingAPeer::at(&scratch, Addr::from_endpoint_report([], [silent_address])).await;
        listing.presence_loop = rebind_called_on(listing.presence_loop).await;
        listing.probes_the_peer();
        listing.awaits_the_answer_of_a_probe().await;

        let peer = QuietNode::answering(PEER_SEED, &[]).await;
        let _connected = listing.is_reached_by(&peer).await;
        listing.clock.move_forward(SPEC_PROBE_TIMEOUT);
        listing.pauses_after_a_failure().await;
        listing.asks_again();
        let outcomes = listing.answer_applied(DirectContact::Probe).await;

        assert_eq!(outcomes, [DirectOutcome::Acknowledged]);
        assert_eq!(listing.said_of_the_peer(), (Status::Online, 0));
        drop(answers_nothing);
        drop(scratch);
    }

    /// A running member with a rebind due, its look at the one relay under way until the test tells what the relay answers, that has probed its one neighbor, a stranger having turned the probe away.
    struct ProbedWhenDue {
        old_endpoint: BoundEndpoint,
        state: Arc<NodeState>,
        relay_answers: watch::Sender<Option<bool>>,
        kept: Arc<std::sync::Mutex<Vec<KeptEvent>>>,
        running: JoinHandle<()>,
    }

    impl ProbedWhenDue {
        /// Starts the member, and returns once the probe has failed.
        async fn started(scratch: &Scratch) -> Self {
            let (relay_answers, told) = watch::channel(None);
            let stranger = bind(THIRD_SEED).await;
            let LoopListingAPeer {
                mut presence_loop,
                clock,
                wall_clock: _,
                kept,
            } = LoopListingAPeer::at(scratch, stranger.endpoint().wire_addr()).await;
            answering_every_dial(stranger);
            presence_loop.rebinding.probe_relay = answered_by(move |_relay| {
                let mut told = told.clone();
                async move {
                    told.wait_for(Option::is_some)
                        .await
                        .is_ok_and(|told| *told == Some(true))
                }
            });
            presence_loop.known_hosts = Arc::new(KnownHosts::new(
                config_with_hosts(vec![configured_host_of(card(LIVE_HOST_SEED), LIVE_RELAY)]),
                NetworkKeeping::InThisProcessAlone,
            ));
            presence_loop.neighbors.up(secret_key(PEER_SEED).public());
            clock.move_forward(SPEC_DEAF_TIMEOUT);
            presence_loop.state.hand_to_loop(LoopEvent::Effects {
                effects: vec![Effect::SendProbe(card(PEER_SEED))],
            });
            let probed = Self {
                old_endpoint: presence_loop.endpoint.endpoint().clone(),
                state: Arc::clone(&presence_loop.state),
                relay_answers,
                kept,
                running: tokio::spawn(presence_loop.run()),
            };
            probed.probes_ended(1).await;
            probed
        }

        /// What the probes of the peer ended with, once as many have.
        async fn probes_ended(&self, count: usize) -> Vec<DirectOutcome> {
            found_within(
                REBINDS_JOIN_ONCE_DEAF_WITHIN,
                "end of a probe",
                async || {
                    let (_made, outcomes) = self
                        .state
                        .rows
                        .exchanges_with(card(PEER_SEED), DirectContact::Probe);
                    (outcomes.len() == count).then_some(outcomes)
                },
            )
            .await
            .or_fail_the_test()
        }

        /// The status the member lists the peer with, and how often it told the others that a member is unreachable.
        fn said_of_the_peer(&self) -> (Status, usize) {
            (status_listed(&self.state), unreachable_told(&self.kept))
        }
    }

    #[tokio::test]
    async fn d20_a_probe_that_fails_while_a_rebind_is_due_is_judged_from_the_fresh_endpoint_and_the_peer_told_of_to_nobody()
     {
        let scratch = Scratch::new("probe-when-due").await;
        let probed = ProbedWhenDue::started(&scratch).await;
        assert_eq!(probed.said_of_the_peer(), (Status::Online, 0));

        let peer = QuietNode::answering(PEER_SEED, &[]).await;
        let _connected = peer.introduce_to(&probed.old_endpoint).await;
        probed.relay_answers.send_replace(Some(true));
        let outcomes = probed.probes_ended(2).await;

        assert_eq!(
            outcomes,
            [DirectOutcome::Failed, DirectOutcome::Acknowledged]
        );
        assert_eq!(probed.said_of_the_peer(), (Status::Online, 0));
        probed.running.abort();
        drop(scratch);
    }

    #[tokio::test]
    async fn d20_a_probe_that_fails_while_a_rebind_is_due_is_judged_as_ever_once_that_rebind_is_held_back()
     {
        let scratch = Scratch::new("probe-when-held").await;
        let probed = ProbedWhenDue::started(&scratch).await;

        probed.relay_answers.send_replace(Some(false));
        let outcomes = probed.probes_ended(2).await;

        assert_eq!(outcomes, [DirectOutcome::Failed, DirectOutcome::Failed]);
        let (status, told) = probed.said_of_the_peer();
        assert!(matches!(status, Status::Unreachable { .. }), "{status:?}");
        assert!(told > 0, "the others were told of nobody");
        probed.running.abort();
        drop(scratch);
    }

    /// A state a member is in as it would next ask whether another lives.
    type ComesAbout = fn(&mut LoopListingAPeer);

    /// Has the member know a host and hear nobody for as long as makes it deaf.
    fn falls_deaf(listing: &mut LoopListingAPeer) {
        listing.presence_loop.known_hosts = Arc::new(KnownHosts::new(
            config_with_hosts(vec![configured_host_of(card(LIVE_HOST_SEED), LIVE_RELAY)]),
            NetworkKeeping::InThisProcessAlone,
        ));
        listing.clock.move_forward(SPEC_DEAF_TIMEOUT);
    }

    /// Each state with how many of two turns in it ask a silent member whether it lives.
    const TURNS_OF_A_MEMBER: [(&str, ComesAbout, usize); 5] = [
        ("a member beside others", |_listing| {}, 1),
        ("one whose rebind is due", falls_deaf, 0),
        (
            "one whose rebind is held back",
            |listing| {
                falls_deaf(listing);
                let looked_at = listing.clock.world_now();
                listing.presence_loop.rebinding.held_back(looked_at);
            },
            1,
        ),
        (
            "one on its way out",
            |listing| assert!(listing.presence_loop.state.start_stopping()),
            0,
        ),
        (
            "one that a later session of its key replaced",
            |listing| assert!(listing.presence_loop.state.give_way_to_the_successor()),
            0,
        ),
    ];

    #[tokio::test]
    async fn a_dead_member_3_a_member_on_its_way_out_a_replaced_one_and_one_that_rebinds_ask_nobody_whether_it_lives()
     {
        for (state, comes_about, asked) in TURNS_OF_A_MEMBER {
            let scratch = Scratch::new("asks-who-lives").await;
            let peer = QuietNode::answering(PEER_SEED, &[]).await;
            let mut listing = LoopListingAPeer::at(&scratch, peer.introduction.clone()).await;
            comes_about(&mut listing);

            for _turn in 0..2 {
                let ControlFlow::Continue(presence_loop) =
                    Box::pin(listing.presence_loop.take(Wake::LifeQuestionDue)).await
                else {
                    panic!("{state}: the loop ended at a turn");
                };
                listing.presence_loop = presence_loop;
            }

            let (made, _outcomes) = listing
                .presence_loop
                .state
                .rows
                .exchanges_with(card(PEER_SEED), DirectContact::Probe);
            assert_eq!(made, asked, "{state}");
            drop(scratch);
        }
    }

    #[tokio::test]
    async fn a_dead_member_3_a_turn_that_a_rebind_overtook_comes_a_minute_after_it() {
        let scratch = Scratch::new("turn-after-rebind").await;
        let peer = QuietNode::answering(PEER_SEED, &[]).await;
        let mut listing = LoopListingAPeer::at(&scratch, peer.introduction.clone()).await;
        listing.clock.move_forward(SPEC_TURN_INTERVAL);

        listing.presence_loop = rebind_called_on(listing.presence_loop).await;

        assert_eq!(
            listing.presence_loop.life_questions.due,
            later_by(listing.clock.now(), SPEC_TURN_INTERVAL)
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn d20_a_probe_that_waits_for_a_rebind_that_binds_no_endpoint_ends_with_it() {
        let scratch = Scratch::new("probe-unbound").await;
        let binds_refused = Arc::new(AtomicBool::new(false));
        let presence_loop = idle_presence_loop(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .going_out(way_out_until_refused(Arc::clone(&binds_refused))),
        )
        .await;
        let client = Arc::downgrade(&presence_loop.client);
        binds_refused.store(true, Ordering::SeqCst);

        presence_loop.send_requests(vec![DirectRequest::SendProbe(
            card(PEER_SEED),
            Nonce::default(),
        )]);
        let flow = answered_within(
            REBIND_ENDS_WITHIN,
            "end of the rebind",
            Box::pin(presence_loop.rebind(RebindCause::Deaf)),
        )
        .await
        .or_fail_the_test();

        assert!(flow.is_break(), "the rebind bound an endpoint");
        found_within(
            PAYLOAD_WAIT,
            "end of the probe, which holds the client",
            async || (client.strong_count() == 0).then_some(()),
        )
        .await
        .or_fail_the_test();
        drop(scratch);
    }

    /// The names of the events kept so far, in order.
    fn names_of(kept: &std::sync::Mutex<Vec<KeptEvent>>) -> Vec<&'static str> {
        kept.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(name, _fields, _line)| *name)
            .collect()
    }

    /// The names of the events a loop recorded by the end of a look its relay answered, the change given having befallen it while the look was under way.
    async fn recorded_by_a_look_during_which(
        tag: &str,
        befalls: impl FnOnce(&mut PresenceLoop),
    ) -> Vec<&'static str> {
        let scratch = Scratch::new(tag).await;
        let (mut presence_loop, kept) = loop_at_a_look(&scratch).await;

        befalls(&mut presence_loop);
        drop(look_taken_by(presence_loop).await);

        drop(scratch);
        names_of(&kept)
    }

    #[tokio::test]
    async fn members_without_a_host_7_a_stop_ends_the_look_under_way() {
        let scratch = Scratch::new("look-ended").await;
        let (mut presence_loop, _kept) = loop_at_a_look(&scratch).await;
        assert!(presence_loop.rebinding.look.is_some());

        presence_loop.state.start_stopping();
        while let Ok(event) = presence_loop.from_hosts.try_recv() {
            presence_loop.take_loop_event(event).await;
        }

        assert!(presence_loop.rebinding.look.is_none());
        drop(scratch);
    }

    #[tokio::test]
    async fn members_without_a_host_7_a_look_whose_relay_answers_ends_in_no_rebind_once_a_stop_has_begun_or_a_payload_was_heard()
     {
        let undisturbed =
            recorded_by_a_look_during_which("look-undisturbed", |_undisturbed| {}).await;
        let stopping = recorded_by_a_look_during_which("look-stopping", |presence_loop| {
            presence_loop.state.start_stopping();
        })
        .await;
        let hearing = recorded_by_a_look_during_which("look-hearing", |presence_loop| {
            let now = presence_loop.monotonic.world_now();
            let asked_for_presence = OpenedPayload::PresenceRequest(PresenceRequest {
                v: Version::CURRENT,
                requester: card(PEER_SEED),
                seq: FROZEN_CLOCK_MS,
                mac: ZERO_MAC,
                sig: ZERO_SIGNATURE,
            });
            presence_loop.rebinding.heard(&asked_for_presence, now);
        })
        .await;

        assert!(undisturbed.contains(&REBINDING), "{undisturbed:?}");
        for recorded in [stopping, hearing] {
            assert!(
                !recorded.contains(&REBINDING) && !recorded.contains(&REBIND_HELD),
                "{recorded:?}"
            );
        }
    }

    #[tokio::test]
    async fn members_without_a_host_7_a_member_alone_begins_no_rebind_once_a_stop_has_begun() {
        let scratch = Scratch::new("stopped-alone").await;
        let (report, kept) = events_kept();
        let presence_loop = idle_presence_loop(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(report),
        )
        .await;
        presence_loop.state.start_stopping();

        drop(rebind_called_on(presence_loop).await);

        assert!(!names_of(&kept).contains(&REBINDING));
        drop(scratch);
    }

    #[tokio::test]
    async fn members_without_a_host_7_a_stop_once_begun_ends_every_wait_for_it() {
        let scratch = Scratch::new("stop-awaited").await;
        let presence_loop = idle_presence_loop(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
        )
        .await;
        presence_loop.state.start_stopping();

        for wait in ["first wait for the stop", "second wait for the stop"] {
            answered_within(PAYLOAD_WAIT, wait, presence_loop.state.membership_ended())
                .await
                .or_fail_the_test();
        }

        drop(scratch);
    }

    #[tokio::test]
    async fn network_on_one_machine_5_a_member_of_a_network_without_a_host_asks_no_relay_not_even_one_a_neighbor_is_reached_through()
     {
        let scratch = Scratch::new("hostless-look").await;
        let clock = StandingClock::standing_now();
        let relays = RelaysAnsweringOnTheClock::new(clock.monotonic(), &[]);
        let mut presence_loop = idle_presence_loop(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_relay_probe(relays.probe())
                .with_monotonic(clock.monotonic()),
        )
        .await;
        let neighbor = member_neighbor_of(&mut presence_loop).await;
        let reached_through = presence_loop.endpoint.address_of(neighbor).unwrap();
        assert_eq!(relays_of(&reached_through), [LIVE_RELAY]);

        presence_loop = rebind_called_on(presence_loop).await;
        presence_loop = look_taken_by(presence_loop).await;
        presence_loop.neighbors.down(neighbor);
        drop(rebind_called_on(presence_loop).await);

        assert_eq!(relays.asked(), 0);
        drop(scratch);
    }

    #[test]
    fn spec_3_15_test_24_logic_a_member_hearing_a_payload_at_least_every_5_s_never_rebinds_in_180_s()
     {
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let started = Instant::now();
            let mut schedule = RebindSchedule::new(awake_at(started));
            schedule.joined();
            let mut now = started;
            while now.duration_since(started) < SPEC_TEST_24_RUN {
                let next_payload =
                    now + Duration::from_millis(1 + draws.below(LONGEST_PAYLOAD_GAP_MS));
                assert!(schedule.due() > next_payload, "case {case}");
                schedule.heard(awake_at(next_payload));
                now = next_payload;
            }
        }
    }

    /// The loop once it has taken the failure of a Probe of the peer, which left when so many words were taken and whose failure woke it.
    async fn failed_probe_taken_by(
        presence_loop: Box<PresenceLoop>,
        words_taken_at_send: WordsTaken,
    ) -> Box<PresenceLoop> {
        answered_within(
            PAYLOAD_WAIT,
            "failed request taken by the loop",
            Box::pin(taken_through(
                woken_by(
                    presence_loop,
                    Wake::Loop(LoopEvent::Answered {
                        answer: DirectAnswer::Probe {
                            card: card(PEER_SEED),
                            words_taken_at_send,
                            answer: Err(DirectError::Unreachable),
                        },
                    }),
                ),
                |wake| matches!(wake, Wake::Loop(LoopEvent::Answered { .. })),
            )),
        )
        .await
        .or_fail_the_test()
    }

    #[tokio::test]
    async fn d46_a_failed_request_told_after_a_member_stood_still_is_judged_once_the_payload_that_came_meanwhile_is_heard()
     {
        let scratch = Scratch::new("still-failed").await;
        let clock = StandingClock::standing_now();
        let (mut presence_loop, witness) = silent_loop_and_a_witness(&scratch, &clock).await;
        member_neighbor_of(&mut presence_loop).await;
        let (report, kept) = events_kept();
        presence_loop.report = report;
        let words_taken_at_send = presence_loop.state.rows.words_taken();
        payload_waits_for(&presence_loop, &witness).await;
        clock.move_forward(SPEC_DEAF_TIMEOUT);

        let after_the_answer = failed_probe_taken_by(presence_loop, words_taken_at_send).await;

        let status = status_listed(&after_the_answer.state);
        assert!(matches!(status, Status::Unreachable { .. }), "{status:?}");
        assert_eq!(unreachable_told(&kept), 1);
        drop(scratch);
    }

    #[tokio::test]
    async fn d20_a_failed_request_to_a_member_whose_presence_came_while_this_one_stood_still_is_told_to_nobody()
     {
        let scratch = Scratch::new("still-present").await;
        let clock = StandingClock::standing_now();
        let (mut presence_loop, witness) = silent_loop_and_a_witness(&scratch, &clock).await;
        member_neighbor_of(&mut presence_loop).await;
        let (report, kept) = events_kept();
        presence_loop.report = report;
        let words_taken_at_send = presence_loop.state.rows.words_taken();
        signed_payload_waits_for(
            &presence_loop,
            &witness,
            PEER_SEED,
            presence_of_the_peer_at(Addr::from_endpoint_report([LIVE_RELAY.to_owned()], [])),
        )
        .await;

        let after_the_answer = failed_probe_taken_by(presence_loop, words_taken_at_send).await;

        assert_eq!(
            (
                status_listed(&after_the_answer.state),
                unreachable_told(&kept)
            ),
            (Status::Online, 0)
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn a_dead_member_1_a_turn_that_comes_due_beside_a_presence_that_waits_does_not_probe_its_sender()
     {
        let scratch = Scratch::new("still-turn").await;
        let clock = StandingClock::standing_now();
        let (mut presence_loop, witness) = joined_loop_and_a_witness(&scratch, &clock).await;
        let address = Addr::from_endpoint_report([LIVE_RELAY.to_owned()], []);
        list_the_peer_at(&mut presence_loop, address.clone()).await;
        presence_loop
            .life_questions
            .begin_a_turn(clock.now(), presence_loop.state.rows.words_taken());
        presence_loop.life_questions.due = clock.now();
        signed_payload_waits_for(
            &presence_loop,
            &witness,
            PEER_SEED,
            presence_of_the_peer_at(address),
        )
        .await;

        let after_the_turn = answered_within(
            PAYLOAD_WAIT,
            "turn taken by the loop",
            Box::pin(taken_through(
                woken_by(presence_loop, Wake::LifeQuestionDue),
                |wake| matches!(wake, Wake::LifeQuestionDue),
            )),
        )
        .await
        .or_fail_the_test();

        let (probes_made, _outcomes) = after_the_turn
            .state
            .rows
            .exchanges_with(card(PEER_SEED), DirectContact::Probe);
        assert_eq!(probes_made, 0);
        drop(scratch);
    }

    #[tokio::test]
    async fn a_dead_member_4_a_failed_probe_of_one_that_outlived_a_report_asks_everybody_unless_its_presence_waits()
     {
        let scratch = Scratch::new("still-outlived").await;
        let clock = StandingClock::standing_now();
        let (mut presence_loop, witness) = joined_loop_and_a_witness(&scratch, &clock).await;
        let address = Addr::from_endpoint_report([LIVE_RELAY.to_owned()], []);
        list_the_peer_at(&mut presence_loop, address.clone()).await;
        let now_ms = presence_loop.state.now_ms();
        let Payload::Unreachable(report) =
            unreachable_about(PEER_SEED, WITNESS_SEED, wall_clock_ms())
        else {
            panic!("a report is a payload of its own kind");
        };
        presence_loop.state.rows.take_unreachable(&report, now_ms);
        let status_once_reported = status_listed(&presence_loop.state);
        let Payload::Presence(mut outliving) = presence_of_the_peer_at(address.clone()) else {
            panic!("a Presence is a payload of its own kind");
        };
        outliving.seq = outliving.seq.saturating_sub(1);
        drop(presence_loop.state.rows.take_presence(&outliving, now_ms));
        let (report, kept) = events_kept();
        presence_loop.report = report;
        let asked_of_everybody = || told_of_kind(&kept, PRESENCE_REQUEST_KIND);
        let words_taken_at_send = presence_loop.state.rows.words_taken();
        signed_payload_waits_for(
            &presence_loop,
            &witness,
            PEER_SEED,
            presence_of_the_peer_at(address),
        )
        .await;

        let after_the_presence = failed_probe_taken_by(presence_loop, words_taken_at_send).await;
        let asked_beside_the_presence = asked_of_everybody();
        let words_taken_at_send = after_the_presence.state.rows.words_taken();
        let after_the_silence =
            failed_probe_taken_by(after_the_presence, words_taken_at_send).await;

        assert!(
            matches!(status_once_reported, Status::Unreachable { .. }),
            "{status_once_reported:?}"
        );
        assert_eq!(asked_beside_the_presence, 0);
        assert_eq!(asked_of_everybody(), 1);
        assert_eq!(
            (
                status_listed(&after_the_silence.state),
                unreachable_told(&kept)
            ),
            (Status::Online, 0)
        );
        drop(scratch);
    }

    /// The loop once it has begun the look of a member whose silence has lasted the deaf timeout.
    async fn at_the_look_of_a_silent_member(
        mut presence_loop: Box<PresenceLoop>,
    ) -> Box<PresenceLoop> {
        while presence_loop.rebinding.look.is_none() {
            let wake = presence_loop.next_wake().await;
            let ControlFlow::Continue(after) = presence_loop.take(wake).await else {
                panic!("the loop stopped");
            };
            presence_loop = after;
        }
        presence_loop
    }

    /// The loop once it has taken a payload of its topic, failing when it judges its member's silence before.
    async fn payload_heard_before_the_silence_is_judged(
        presence_loop: Box<PresenceLoop>,
    ) -> Box<PresenceLoop> {
        answered_within(
            PAYLOAD_WAIT,
            "payload taken by the loop",
            Box::pin(taken_through(presence_loop, |wake| {
                assert!(
                    !matches!(wake, Wake::RebindDue(_) | Wake::LookEnded(_)),
                    "judged silent beside a payload that waits"
                );
                matches!(wake, Wake::Topic(Some(Ok(GossipEvent::Payload(_)))))
            })),
        )
        .await
        .or_fail_the_test()
    }

    /// A member's presence loop that knows a host, whose relay answers, on a clock that stands, and a witness joined through it.
    async fn silent_loop_and_a_witness(
        scratch: &Scratch,
        clock: &StandingClock,
    ) -> (Box<PresenceLoop>, Witness) {
        let mut presence_loop = idle_presence_loop(
            scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_relay_probe(every_relay_answers())
                .with_monotonic(clock.monotonic()),
        )
        .await;
        presence_loop.known_hosts = Arc::new(KnownHosts::new(
            config_with_hosts(vec![configured_host_of(card(LIVE_HOST_SEED), LIVE_RELAY)]),
            NetworkKeeping::InThisProcessAlone,
        ));
        let witness =
            Witness::joined_through(WITNESS_SEED, None, presence_loop.endpoint.endpoint()).await;
        (presence_loop, witness)
    }

    /// As `silent_loop_and_a_witness`, once the loop has taken its join and the witness as its neighbor, each of which has it speak to all.
    async fn joined_loop_and_a_witness(
        scratch: &Scratch,
        clock: &StandingClock,
    ) -> (Box<PresenceLoop>, Witness) {
        let (presence_loop, witness) = silent_loop_and_a_witness(scratch, clock).await;
        let joined = answered_within(
            PAYLOAD_WAIT,
            "witness taken as a neighbor by the loop",
            Box::pin(taken_through(presence_loop, |wake| {
                matches!(wake, Wake::Topic(Some(Ok(GossipEvent::NeighborUp(_)))))
            })),
        )
        .await
        .or_fail_the_test();
        (joined, witness)
    }

    /// Has the witness broadcast a payload of its own and waits until it lies unread in the loop's topic.
    async fn payload_waits_for(presence_loop: &PresenceLoop, witness: &Witness) {
        let received_before = presence_loop.gossip.metrics().msgs_data_recv.get();
        let seq_above_every_earlier_one = wall_clock_ms().saturating_add(received_before);
        signed_payload_waits_for(
            presence_loop,
            witness,
            WITNESS_SEED,
            presence_request(card(WITNESS_SEED), seq_above_every_earlier_one),
        )
        .await;
    }

    /// Has the witness broadcast the payload signed by the seed's card and waits until it lies unread in the loop's topic.
    async fn signed_payload_waits_for(
        presence_loop: &PresenceLoop,
        witness: &Witness,
        signer_seed: u8,
        payload: Payload,
    ) {
        let mut second_reader = second_reader_of(presence_loop).await;
        witness.broadcast_as(signer_seed, payload).await;
        event_where(&mut second_reader, |event| {
            matches!(event, GossipEvent::Payload(_)).then_some(())
        })
        .await;
    }

    #[tokio::test]
    async fn d46_a_member_that_stood_still_hears_the_payload_that_came_meanwhile_before_its_silence_is_judged()
     {
        let scratch = Scratch::new("stood-still").await;
        let clock = StandingClock::standing_now();
        let (presence_loop, witness) = silent_loop_and_a_witness(&scratch, &clock).await;
        payload_waits_for(&presence_loop, &witness).await;
        clock.move_forward(SPEC_DEAF_TIMEOUT);

        let mut after_the_payload = payload_heard_before_the_silence_is_judged(woken_by(
            presence_loop,
            Wake::RebindDue(RebindCause::Deaf),
        ))
        .await;
        let next = wake_ready_at_once(&mut after_the_payload).await;

        assert!(
            !matches!(next, Some(Wake::RebindDue(_))),
            "the member would rebind right after it heard somebody"
        );
        drop(scratch);
    }

    /// How often a test has a payload wait as a member's silence is judged, enough that a rebind the loop's choice at random puts before the payload shows.
    const SILENCES_JUDGED_BESIDE_A_PAYLOAD: usize = 24;

    #[tokio::test]
    async fn d46_a_member_that_stands_still_again_and_again_hears_each_payload_that_waits_before_its_silence_is_judged()
     {
        let scratch = Scratch::new("still-again").await;
        let clock = StandingClock::standing_now();
        let (mut presence_loop, witness) = silent_loop_and_a_witness(&scratch, &clock).await;

        for _silence in 0..SILENCES_JUDGED_BESIDE_A_PAYLOAD {
            payload_waits_for(&presence_loop, &witness).await;
            clock.move_forward(SPEC_DEAF_TIMEOUT);
            presence_loop = payload_heard_before_the_silence_is_judged(presence_loop).await;
        }
        drop(scratch);
    }

    #[tokio::test]
    async fn members_without_a_host_2_a_member_that_stood_still_in_a_look_hears_the_payload_that_came_meanwhile_before_the_look_ends()
     {
        let scratch = Scratch::new("still-look").await;
        let clock = StandingClock::standing_now();
        let (mut presence_loop, witness) = silent_loop_and_a_witness(&scratch, &clock).await;
        member_neighbor_of(&mut presence_loop).await;
        clock.move_forward(SPEC_DEAF_TIMEOUT);
        let mut looking = answered_within(
            PAYLOAD_WAIT,
            "look of the silent member",
            Box::pin(at_the_look_of_a_silent_member(presence_loop)),
        )
        .await
        .or_fail_the_test();
        payload_waits_for(&looking, &witness).await;
        let ended = answered_within(
            REBIND_ENDS_WITHIN,
            "end of the look on a clock that stands",
            looking.rebinding.look_ended(),
        )
        .await
        .or_fail_the_test();

        let mut after_the_payload =
            payload_heard_before_the_silence_is_judged(woken_by(looking, Wake::LookEnded(ended)))
                .await;
        let next = wake_ready_at_once(&mut after_the_payload).await;

        assert!(
            matches!(next, Some(Wake::LookEnded(_))),
            "the end of the look was lost beside the payload"
        );
        drop(scratch);
    }

    #[test]
    fn d46_silence_of_the_deaf_timeout_is_due_then_and_no_rebind_comes_within_20_s_of_the_last() {
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let started = Instant::now();
            let mut schedule = RebindSchedule::new(awake_at(started));
            let heard = started + Duration::from_millis(draws.below(LONGEST_DRAWN_MS));
            schedule.heard(awake_at(heard));
            assert_eq!(schedule.due(), heard + SPEC_DEAF_TIMEOUT, "case {case}");

            let rebound = heard + Duration::from_millis(draws.below(LONGEST_DRAWN_MS));
            schedule.rebound(awake_at(rebound));
            for _ in 0..STEPS_PER_CASE {
                let at = rebound + Duration::from_millis(draws.below(LONGEST_DRAWN_MS));
                match draws.below(SCHEDULE_EVENT_KINDS) {
                    0 => schedule.heard(awake_at(at)),
                    1 => schedule.join_timed_out(awake_at(at)),
                    _ => schedule.joined(),
                }
                assert!(
                    schedule.due() >= rebound + SPEC_REBIND_INTERVAL,
                    "case {case}"
                );
            }
        }
    }

    #[test]
    fn spec_3_8_a_join_without_a_neighbor_is_due_at_once_and_after_a_rebind_no_sooner_than_the_interval()
     {
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let started = Instant::now();
            let mut schedule = RebindSchedule::new(awake_at(started));
            let timed_out = started + Duration::from_millis(draws.below(LONGEST_DRAWN_MS));
            schedule.join_timed_out(awake_at(timed_out));
            assert_eq!(
                schedule.due(),
                timed_out.min(started + SPEC_DEAF_TIMEOUT),
                "case {case}"
            );

            schedule.rebound(awake_at(timed_out));
            let timed_out_again = timed_out + SPEC_JOIN_TIMEOUT;
            schedule.join_timed_out(awake_at(timed_out_again));
            assert_eq!(
                schedule.due(),
                timed_out + SPEC_REBIND_INTERVAL,
                "case {case}"
            );
        }
    }

    #[test]
    fn observability_decision_9_a_rebind_is_caused_by_the_join_without_a_neighbor_only_when_it_came_before_the_deaf_timeout_ran_out()
     {
        let started = Instant::now();
        let deaf_timeout_ran_out = started + SPEC_DEAF_TIMEOUT;
        let a_millisecond_before = deaf_timeout_ran_out.checked_sub(ONE_MILLISECOND).unwrap();
        let a_millisecond_after = deaf_timeout_ran_out + ONE_MILLISECOND;
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let at_a_random_instant =
                started + Duration::from_millis(draws.below(LONGEST_DRAWN_MS));
            for timed_out in [
                at_a_random_instant,
                a_millisecond_before,
                deaf_timeout_ran_out,
                a_millisecond_after,
            ] {
                let mut schedule = RebindSchedule::new(awake_at(started));
                assert_eq!(schedule.next_rebind().1, RebindCause::Deaf, "case {case}");
                schedule.join_timed_out(awake_at(timed_out));
                let expected = if timed_out < deaf_timeout_ran_out {
                    RebindCause::JoinGainedNoNeighbor
                } else {
                    RebindCause::Deaf
                };
                assert_eq!(
                    schedule.next_rebind().1,
                    expected,
                    "case {case}, join timed out {timed_out:?}"
                );
            }
        }
    }

    #[test]
    fn spec_3_8_a_late_join_clears_the_join_timeout_mark_so_only_silence_makes_a_rebind_due() {
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let started = Instant::now();
            let mut schedule = RebindSchedule::new(awake_at(started));
            let timed_out = started + Duration::from_millis(draws.below(LONGEST_DRAWN_MS));
            schedule.join_timed_out(awake_at(timed_out));
            schedule.joined();

            assert_eq!(schedule.due(), started + SPEC_DEAF_TIMEOUT, "case {case}");
        }
    }

    #[test]
    fn spec_3_8_member_joins_start_1_5_s_after_a_rebinds_join_repeat_every_3_s_and_stop_after_10() {
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let joined = Instant::now() + Duration::from_millis(draws.below(LONGEST_DRAWN_MS));
            let mut joins = MemberJoins::AwaitingRebindJoin;
            joins.joined(joined);
            let mut expected_due = joined + SPEC_MEMBER_JOIN_WAIT;
            let mut asks: u32 = 0;
            while let Some(due) = joins.next_ask() {
                assert_eq!(due, expected_due, "case {case}");
                asks += 1;
                assert!(asks <= SPEC_MEMBER_JOIN_TRIES, "case {case}");
                let asked_at = due + Duration::from_millis(draws.below(LONGEST_ASK_LATENESS_MS));
                joins.asked(asked_at);
                expected_due = asked_at + SPEC_MEMBER_JOIN_INTERVAL;
            }

            assert_eq!(asks, SPEC_MEMBER_JOIN_TRIES, "case {case}");
        }
    }

    #[test]
    fn spec_3_8_the_first_join_starts_no_member_joins() {
        let mut joins = MemberJoins::Idle;
        joins.joined(Instant::now());

        assert_eq!(joins.next_ask(), None);
    }
}
