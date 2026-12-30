//! How a member or an observer of a network without a host finds the members of its machine: while no member is its gossip neighbor it reads the registry, the keys of the members kept here, and dials every other card of it where that card's session listens, round after round, and a member beside a neighbor every card it does not list online, less often; it hands gossip each connection a card answers (`spec/network-on-one-machine.md` decisions 3 and 4).

use std::collections::BTreeSet;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use iroh::EndpointId;
use iroh::endpoint::Connection;
use iroh_gossip::{ALPN as GOSSIP_ALPN, Gossip};
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::PresenceLoop;
use super::gossip_neighbors::GossipNeighbors;
use crate::clock::{MonotonicClock, later_by};
use crate::crypto::NetworkKeys;
use crate::event::{Event, GossipEvent, SessionsLookedFor};
use crate::net::endpoint::BoundEndpoint;
use crate::net::gossip::NetworkTopic;
use crate::peers::Status;
use crate::session_start::RegistryUnread;

/// The time from one round of dials to the next while no member is a neighbor.
const ROUND_INTERVAL: Duration = Duration::from_millis(3000);
/// The time from one round of dials to the next while a member is a neighbor.
const ROUND_INTERVAL_BESIDE_A_NEIGHBOR: Duration = Duration::from_millis(60_000);

/// The key of every card this machine's registry holds for the network, read afresh at each call.
pub type ReadRegistryKeys = Arc<dyn Fn() -> RegistryReading + Send + Sync>;
/// A reading of the registry under way.
pub type RegistryReading = Pin<Box<dyn Future<Output = RegistryRead> + Send>>;
/// What a reading of the registry ended with.
pub type RegistryRead = Result<Vec<EndpointId>, RegistryUnread>;

/// The rounds of dials to the registry's cards of one network: when the next is due to a node without a neighbor, the reading of the registry that the last one began with, the cards of the last reading that gave any answer, whether the registry was told unreadable since then, and the dials of the last round, which end at the dials of the next or when this is dropped.
pub struct RegistryMeeting {
    read_registry_keys: ReadRegistryKeys,
    keys: NetworkKeys,
    owner: iroh::PublicKey,
    next_round: Instant,
    reading: JoinSet<RegistryRead>,
    cards_last_read: Vec<EndpointId>,
    told_unreadable: bool,
    dials: JoinSet<Option<Connection>>,
}

/// What a node hears of its last round of dials.
pub enum RoundNews {
    /// The registry was read, or could not be, so the round's dials are to begin.
    RegistryRead(RegistryRead),
    /// A dialed card answered on the connection.
    CardAnswered(Connection),
}

impl RegistryMeeting {
    /// The rounds of a node that has dialed no card yet, the first due at the instant.
    pub fn starting_at(
        first_round: Instant,
        read_registry_keys: ReadRegistryKeys,
        keys: NetworkKeys,
        owner: iroh::PublicKey,
    ) -> Self {
        Self {
            read_registry_keys,
            keys,
            owner,
            next_round: first_round,
            reading: JoinSet::new(),
            cards_last_read: Vec::new(),
            told_unreadable: false,
            dials: JoinSet::new(),
        }
    }

    /// When the next round is due: none until the registry was read for the last one, and the instant given while a member is known to be a neighbor, which one told of before the topic last lagged is not.
    pub fn round_due(
        &self,
        neighbors: &GossipNeighbors,
        beside_a_neighbor: Option<Instant>,
    ) -> Option<Instant> {
        if !self.reading.is_empty() {
            None
        } else if neighbors.hold_one_told_since_the_last_lag() {
            beside_a_neighbor
        } else {
            Some(self.next_round)
        }
    }

    /// Takes the next round of a node without a neighbor to now, for a neighbor that went or may have gone, so a node that has none dials at once.
    pub const fn bring_the_round_forward(&mut self, now: Instant) {
        self.next_round = now;
    }

    /// Starts a round with a reading of the registry in a task of its own, however long it takes, and takes the next round to one interval later.
    pub fn start_round(&mut self, clock: &MonotonicClock) {
        self.next_round = later_by(clock.now(), ROUND_INTERVAL);
        let read_registry_keys = Arc::clone(&self.read_registry_keys);
        self.reading
            .spawn(async move { read_registry_keys().await });
    }

    /// Dials every card of the registry but the endpoint's own and those passed over, giving up the last round's dials: the cards just read or, where the registry could not be read, those last read, which is recorded once until it was read again.
    pub fn dial_cards(
        &mut self,
        read: RegistryRead,
        endpoint: &BoundEndpoint,
        clock: &MonotonicClock,
        report: &(dyn Fn(Event) + Send + Sync),
        passed_over: &[EndpointId],
    ) {
        let already_told = std::mem::replace(&mut self.told_unreadable, read.is_err());
        match read {
            Ok(cards) => self.cards_last_read = cards,
            Err(_) if already_told => {}
            Err(unread) => {
                let looked_for = if self.cards_last_read.is_empty() {
                    SessionsLookedFor::Nobodys
                } else {
                    SessionsLookedFor::OfMembersReadBefore
                };
                report(GossipEvent::RegistryUnreadable { unread, looked_for }.into());
            }
        }
        self.dials = JoinSet::new();
        for card in &self.cards_last_read {
            if *card != endpoint.id() && !passed_over.contains(card) {
                self.dials
                    .spawn(answered_by(*card, endpoint.clone(), Arc::clone(clock)));
            }
        }
    }

    /// Hands gossip the connection a card answered and has it join through that card, so gossip never dials a card by itself that nobody has seen answer, recording a join that failed.
    pub async fn join_through(
        &self,
        answered: Connection,
        gossip: &Gossip,
        clock: &MonotonicClock,
        report: &(dyn Fn(Event) + Send + Sync),
    ) {
        let card = answered.remote_id();
        if gossip.handle_connection(answered).await.is_err() {
            return;
        }
        if let Err(failure) = NetworkTopic::join(
            gossip,
            self.keys.clone(),
            self.owner,
            vec![card],
            Arc::clone(clock),
        )
        .await
        {
            report(GossipEvent::TopicFailed(failure).into());
        }
    }

    /// The next news of the last round, awaited forever when it has none left.
    async fn next_news(&mut self) -> RoundNews {
        tokio::select! {
            read = next_ended(&mut self.reading) => RoundNews::RegistryRead(read),
            answered = next_answered(&mut self.dials) => RoundNews::CardAnswered(answered),
        }
    }
}

/// What the next task to end gave, awaited forever when none is left.
async fn next_ended<Given: 'static>(tasks: &mut JoinSet<Given>) -> Given {
    while let Some(ended) = tasks.join_next().await {
        if let Ok(given) = ended {
            return given;
        }
    }
    std::future::pending().await
}

/// The next connection a dialed card answers, awaited forever when no dial is left.
async fn next_answered(dials: &mut JoinSet<Option<Connection>>) -> Connection {
    loop {
        if let Some(connection) = next_ended(dials).await {
            return connection;
        }
    }
}

/// A member's rounds, which go on while another member is its neighbor, and whom it met since the dials of the last of them began.
pub(super) struct MemberMeeting {
    pub(super) rounds: RegistryMeeting,
    next_round_beside_a_neighbor: Instant,
    met_since_the_dials_began: BTreeSet<EndpointId>,
}

impl MemberMeeting {
    /// What a member that has met nobody yet keeps beside rounds not yet begun.
    pub(super) fn starting_with(rounds: RegistryMeeting) -> Self {
        Self {
            next_round_beside_a_neighbor: later_by(
                rounds.next_round,
                ROUND_INTERVAL_BESIDE_A_NEIGHBOR,
            ),
            rounds,
            met_since_the_dials_began: BTreeSet::new(),
        }
    }

    /// When the next round is due, later while a member is known to be a neighbor.
    fn round_due(&self, neighbors: &GossipNeighbors) -> Option<Instant> {
        self.rounds
            .round_due(neighbors, Some(self.next_round_beside_a_neighbor))
    }

    /// Starts a round with a reading of the registry.
    fn start_round(&mut self, clock: &MonotonicClock) {
        self.next_round_beside_a_neighbor = later_by(clock.now(), ROUND_INTERVAL_BESIDE_A_NEIGHBOR);
        self.rounds.start_round(clock);
    }

    /// Starts the round's dials to every card but those passed over, from which on every node may be met anew.
    fn dial_cards(
        &mut self,
        read: RegistryRead,
        endpoint: &BoundEndpoint,
        clock: &MonotonicClock,
        report: &(dyn Fn(Event) + Send + Sync),
        passed_over: &[EndpointId],
    ) {
        self.met_since_the_dials_began.clear();
        self.rounds
            .dial_cards(read, endpoint, clock, report, passed_over);
    }
}

/// The next news of the last round of a node, awaited forever by one that dials no card of a registry.
pub async fn news_of_the_round(meeting: Option<&mut RegistryMeeting>) -> RoundNews {
    match meeting {
        Some(meeting) => meeting.next_news().await,
        None => std::future::pending().await,
    }
}

/// The gossip connection to the card's session on this machine, or none when no session answers as the card.
async fn answered_by(
    card: EndpointId,
    endpoint: BoundEndpoint,
    clock: MonotonicClock,
) -> Option<Connection> {
    endpoint
        .connect_to_session_here(card, GOSSIP_ALPN, &clock)
        .await
}

impl PresenceLoop {
    /// When the next round of dials to the registry's cards is due, none in a network with a host.
    pub(super) fn registry_round_due(&self) -> Option<Instant> {
        self.registry_meeting
            .as_ref()
            .and_then(|meeting| meeting.round_due(&self.neighbors))
    }

    /// Starts a round of dials to the registry's cards with a reading of the registry, in a network without a host alone.
    pub(super) fn start_registry_round(&mut self) {
        if let Some(meeting) = &mut self.registry_meeting {
            meeting.start_round(&self.monotonic);
        }
    }

    /// Acts on the news of the last round.
    pub(super) async fn take_round_news(&mut self, news: RoundNews) {
        match news {
            RoundNews::RegistryRead(read) => self.dial_registry_cards(read),
            RoundNews::CardAnswered(connection) => self.take_answered_card(connection).await,
        }
    }

    /// Dials the registry's cards as they were read, all of them while no member is known to be a neighbor and those not listed online while one is, in a network without a host alone.
    fn dial_registry_cards(&mut self, read: RegistryRead) {
        let passed_over = if self.neighbors.hold_one_told_since_the_last_lag() {
            self.peers_with_status(|status| status == Status::Online)
        } else {
            Vec::new()
        };
        if let Some(meeting) = &mut self.registry_meeting {
            meeting.dial_cards(
                read,
                self.endpoint.endpoint(),
                &self.monotonic,
                &*self.report,
                &passed_over,
            );
        }
    }

    /// Has gossip join through the card that answered and introduces this member to it, though gossip may hold it as a neighbor already and tell nothing, in a network without a host alone.
    async fn take_answered_card(&mut self, answered: Connection) {
        let card = answered.remote_id();
        if let Some(meeting) = &self.registry_meeting {
            meeting
                .rounds
                .join_through(answered, &self.gossip, &self.monotonic, &*self.report)
                .await;
            self.introduce_to_met(card).await;
        }
    }

    /// Introduces this member to a neighbor gossip told of or a card that answered, unless it lists it online or has met it since the last round's dials began, so an answer and the neighbor it brings call for one Introduce.
    pub(super) async fn introduce_to_met(&mut self, node: EndpointId) {
        let is_met_first = self
            .registry_meeting
            .as_mut()
            .is_none_or(|meeting| meeting.met_since_the_dials_began.insert(node));
        if is_met_first {
            let effects = self.state.rows.take_neighbor_up(node, self.state.now_ms());
            self.perform(effects).await;
        }
    }

    /// Forgets that this member met a neighbor that went or a card its Introduce failed to reach, so it is introduced to again when gossip next tells of it.
    pub(super) fn forget_meeting(&mut self, node: EndpointId) {
        if let Some(meeting) = &mut self.registry_meeting {
            meeting.met_since_the_dials_began.remove(&node);
        }
    }

    /// Takes the next round of dials to the registry's cards to now, for a neighbor that went or may have gone.
    pub(super) fn bring_the_registry_round_forward(&mut self) {
        if let Some(meeting) = &mut self.registry_meeting {
            meeting.rounds.bring_the_round_forward(self.monotonic.now());
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::net::{SocketAddr, UdpSocket};
    use std::num::NonZeroU16;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use iroh::endpoint::Connection;
    use iroh::protocol::{AcceptError, ProtocolHandler};
    use iroh::{EndpointId, SecretKey};
    use iroh_gossip::{ALPN as GOSSIP_ALPN, Gossip};
    use tokio::sync::mpsc::UnboundedReceiver;
    use tokio::sync::{SetOnce, watch};
    use tokio::time::Instant;

    use super::{PresenceLoop, ReadRegistryKeys, RegistryMeeting, RoundNews, news_of_the_round};
    use crate::card_files::registry_keys;
    use crate::clock::{MonotonicClock, MonotonicTime, RuntimeClock, later_by};
    use crate::datagram_sender::came_from_one_of;
    use crate::dirs::OperatingSystemFilesystem;
    use crate::handle::Handle;
    use crate::keeper::KeeperRefusal;
    use crate::net::contested_ports::{ContestedPorts, HeldPorts, dial_of};
    use crate::net::direct::tests::{
        PAYLOAD_ACCEPTED, SPEC_STATE_SNAPSHOT_INTERVAL, STATE_COUNTERS,
        closed_within_the_documented_latency, unrecorded_register, was_taken_at,
    };
    use crate::net::endpoint::{DIRECT_ALPN, NodeEndpoint, StartedRouter};
    use crate::net::gossip::tests::{
        SPEC_JOIN_TIMEOUT, SPEC_REGISTRY_ROUND_INTERVAL, floods_received_by, presence_flood_below,
    };
    use crate::net::gossip::{GossipEvent, NetworkTopic};
    use crate::net::loopback::loopback_address_of;
    use crate::net::placement::tests::card_with_ports_of_its_own;
    use crate::net::placement::{ChosenPlacement, EndpointPlacement};
    use crate::node::direct_requests::{DirectContact, DirectOutcome};
    use crate::node::presence::Wake;
    use crate::node::presence::tests::{
        DEPARTURE_KIND, FIRST_HANDLE, FIRST_PUBLIC, FIRST_SEED, FROZEN_CLOCK_MS,
        HALF_A_SECOND_BETWEEN_ANSWERS, HOST_RELAY, HOST_SEED, KIND, LARGEST_DATAGRAM_BYTES,
        MARKER_SEED, Member, MemberPlan, NEIGHBOR_DOWN, NEIGHBOR_UP, PAYLOAD_BROADCAST, PEER,
        PRESENCE_KIND, PRESENCE_REQUEST_KIND, SECOND_HANDLE, SECOND_PUBLIC, SECOND_SEED,
        SPEC_OBSERVER_WAIT, Scratch, WITNESS_SEED, Witness, idle_presence_loop, inbox_frames,
        infrastructure_of, keys, spawn_member, start_members, start_members_reaching,
        taken_through, unreachable_about,
    };
    use crate::payload::{ZERO_MAC, ZERO_SIGNATURE};
    use crate::peers::Status;
    use crate::session_start::RegistryUnread;
    use crate::test_clocks::{ShiftedClock, StandingClock};
    use crate::test_waits::{
        LOOPBACK_ANY_PORT, OrFailTheTest, RecordedEvent, TOPIC_FAILED, WaitMissed, answered_within,
        events_kept, found_within, next_recorded, next_recorded_among, next_recorded_meeting,
        next_recorded_within, recorded_events, recorded_until, secret_key, short_id_field,
        wall_clock_ms,
    };
    use crate::wire::{Addr, Departure, Payload, Presence, Unreachable, Version};

    const DIAL_WAIT: Duration = Duration::from_secs(10);

    /// A registry whose cards the test changes while a member reads it, counting its readings.
    struct ScriptedRegistry {
        keys: Arc<Mutex<Vec<EndpointId>>>,
        readings: Arc<watch::Sender<usize>>,
    }

    impl ScriptedRegistry {
        /// A registry holding the cards of the keys, read by nobody yet.
        fn of(keys: Vec<EndpointId>) -> Self {
            Self {
                keys: Arc::new(Mutex::new(keys)),
                readings: Arc::new(watch::Sender::new(0)),
            }
        }

        /// Adds the card of the key, which the next reading finds.
        fn add(&self, key: EndpointId) {
            self.keys.lock().unwrap().push(key);
        }

        /// What reads the registry for a node, counted before the keys are read.
        fn reader(&self) -> ReadRegistryKeys {
            let keys = Arc::clone(&self.keys);
            let readings = Arc::clone(&self.readings);
            Arc::new(move || {
                readings.send_modify(|count| *count = count.saturating_add(1));
                let read = Ok(keys.lock().unwrap().clone());
                Box::pin(std::future::ready(read))
            })
        }

        /// What reads the registry as `reader` does and answers none of its readings before the test lets it.
        fn reader_answering_once(&self, let_go: &Arc<SetOnce<()>>) -> ReadRegistryKeys {
            let read = self.reader();
            let let_go = Arc::clone(let_go);
            Arc::new(move || {
                let reading = read();
                let let_go = Arc::clone(&let_go);
                Box::pin(async move {
                    let_go.wait().await;
                    reading.await
                })
            })
        }

        /// What reads the registry as `reader` does the first time and is refused every later reading with the sentence.
        fn reader_refused_after_the_first_time(&self, sentence: &'static str) -> ReadRegistryKeys {
            let read = self.reader();
            let was_read = AtomicBool::new(false);
            Arc::new(move || {
                if was_read.swap(true, Ordering::SeqCst) {
                    let refusal = KeeperRefusal::Refused(sentence.to_owned());
                    Box::pin(std::future::ready(Err(refusal.into())))
                } else {
                    read()
                }
            })
        }
    }

    /// A stranger that holds every port of a card and answers nothing, telling the dials of the card apart by the connection id each begins with.
    struct SilentStranger {
        sockets: Vec<tokio::net::UdpSocket>,
        seen: BTreeSet<Vec<u8>>,
    }

    impl SilentStranger {
        /// The stranger on every port of the card, no dial of which it has seen yet.
        fn holding_the_ports_of(card: EndpointId) -> Self {
            let sockets = loopback_address_of(card)
                .ip_addrs()
                .map(|socket| {
                    let held = UdpSocket::bind(socket).unwrap();
                    held.set_nonblocking(true).unwrap();
                    tokio::net::UdpSocket::from_std(held).unwrap()
                })
                .collect();
            Self {
                sockets,
                seen: BTreeSet::new(),
            }
        }

        /// Waits until a dial from one of the sockets not seen before has reached every port of the card, none of them the dial that reached another port.
        async fn dialed_anew_from(&mut self, sockets: &[SocketAddr]) {
            for socket in &self.sockets {
                let begun = answered_within(
                    DIAL_WAIT,
                    "dial of the card not seen before",
                    first_unseen_dial(socket, sockets, &self.seen),
                )
                .await
                .or_fail_the_test();
                self.seen.insert(begun);
            }
        }

        /// How many of the card's ports a datagram from one of the sockets reached that was not read.
        fn ports_reached_from(&self, sockets: &[SocketAddr]) -> usize {
            let mut datagram = [0; LARGEST_DATAGRAM_BYTES];
            self.sockets
                .iter()
                .filter(|socket| {
                    std::iter::from_fn(|| socket.try_recv_from(&mut datagram).ok())
                        .any(|(_bytes, from)| came_from_one_of(sockets, from))
                })
                .count()
        }
    }

    /// The connection id of the first dial from one of the dialers to reach the socket that is none of those seen, whatever any other process sends there.
    async fn first_unseen_dial(
        socket: &tokio::net::UdpSocket,
        dialers: &[SocketAddr],
        seen: &BTreeSet<Vec<u8>>,
    ) -> Vec<u8> {
        let mut datagram = [0; LARGEST_DATAGRAM_BYTES];
        loop {
            let (_bytes, from) = socket.recv_from(&mut datagram).await.unwrap();
            if came_from_one_of(dialers, from)
                && let Some(dial) = dial_of(&datagram)
                && !seen.contains(&dial)
            {
                return dial;
            }
        }
    }

    /// The plan of a member of a network without a host on the clock and the registry.
    fn member_beside(registry: &ScriptedRegistry, clock: &StandingClock) -> MemberPlan {
        MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
            .placed(EndpointPlacement::OnLoopbackAlone)
            .with_registry(registry.reader())
            .with_monotonic(clock.monotonic())
    }

    /// The public key of a card whose ports no other test holds.
    fn card(seed: u64) -> EndpointId {
        card_with_ports_of_its_own(seed).public()
    }

    /// A datagram that begins a dial, as a packet with a long header, no destination id and the source's id, which counts one byte.
    const fn first_datagram_of_dial(id: u8) -> [u8; 8] {
        [0xc0, 0, 0, 0, 1, 0, 1, id]
    }

    #[tokio::test]
    async fn a_silent_stranger_hears_the_dialer_the_test_names_and_no_other_process_that_dials_a_port_of_the_card()
     {
        let [dialer, another] = [(); 2].map(|()| UdpSocket::bind(LOOPBACK_ANY_PORT).unwrap());
        let card = card(143);
        let mut stranger = SilentStranger::holding_the_ports_of(card);
        let dialers = [dialer.local_addr().unwrap()];
        for (place, port) in (1..).zip(loopback_address_of(card).ip_addrs()) {
            another.send_to(&first_datagram_of_dial(0), port).unwrap();
            dialer
                .send_to(&first_datagram_of_dial(place), port)
                .unwrap();
        }

        stranger.dialed_anew_from(&dialers).await;

        assert_eq!(stranger.seen, BTreeSet::from([vec![1], vec![2], vec![3]]));
        for port in loopback_address_of(card).ip_addrs() {
            another.send_to(&first_datagram_of_dial(0), port).unwrap();
        }
        for socket in &stranger.sockets {
            answered_within(
                DIAL_WAIT,
                "datagram of another process",
                socket.peek_from(&mut [0]),
            )
            .await
            .or_fail_the_test()
            .unwrap();
        }
        assert_eq!(stranger.ports_reached_from(&dialers), 0);
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_member_alone_dials_every_other_card_at_once_and_again_every_3000_ms_with_the_cards_made_meanwhile()
     {
        let scratch = Scratch::new("rounds").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let (early, late) = (card(101), card(102));
        let mut in_place_of_early = SilentStranger::holding_the_ports_of(early);
        let mut in_place_of_late = SilentStranger::holding_the_ports_of(late);
        let registry = ScriptedRegistry::of(vec![secret_key(FIRST_SEED).public(), early]);

        let member = idle_presence_loop(&scratch, member_beside(&registry, &clock)).await;
        let sockets = member.endpoint.endpoint().sockets_dialed_from();
        let _member = tokio::spawn(member.run());

        in_place_of_early.dialed_anew_from(&sockets).await;
        registry.add(late);
        clock
            .moved_by_the_span_a_waiter_waits("the second round", SPEC_REGISTRY_ROUND_INTERVAL)
            .await;
        in_place_of_early.dialed_anew_from(&sockets).await;
        in_place_of_late.dialed_anew_from(&sockets).await;
        clock
            .moved_by_the_span_a_waiter_waits("the third round", SPEC_REGISTRY_ROUND_INTERVAL)
            .await;
        in_place_of_early.dialed_anew_from(&sockets).await;
        in_place_of_late.dialed_anew_from(&sockets).await;
        assert_eq!(*registry.readings.borrow(), 3);
        drop(scratch);
    }
    /// The seed of a card nobody holds, which the flood tells of.
    const PEER_SEED: u8 = 97;
    /// The longest a dialed session takes to become a neighbor, or a neighbor whose endpoint closed to be told gone.
    pub const NEIGHBOR_WAIT: Duration = Duration::from_secs(15);

    /// The longest a session takes to bind its endpoint and join the topic.
    const SESSION_WAIT: Duration = Duration::from_secs(10);

    /// A direct protocol that closes each connection it is handed before it answers any request on it.
    #[derive(Debug)]
    struct AnsweringNoRequest;

    impl ProtocolHandler for AnsweringNoRequest {
        fn accept(
            &self,
            _connection: Connection,
        ) -> impl Future<Output = Result<(), AcceptError>> + Send {
            std::future::ready(Ok(()))
        }
    }

    /// A session holding a card on the network's topic, answering gossip alone and dialing nobody.
    struct GossipingSession {
        endpoint: NodeEndpoint,
        _router: StartedRouter,
        _topic: NetworkTopic,
    }

    impl GossipingSession {
        /// The session bound at the placement under the card and on the topic, failing the test by name when it is not there within the wait.
        async fn holding(card: SecretKey, placement: EndpointPlacement) -> Self {
            answered_within(
                SESSION_WAIT,
                "session on the topic",
                Box::pin(Self::on_the_topic(card, placement)),
            )
            .await
            .or_fail_the_test()
        }

        /// Binds the session's endpoint, serves gossip on it and joins the topic.
        async fn on_the_topic(card: SecretKey, placement: EndpointPlacement) -> Self {
            GossipOffTheTopic::serving(card, placement)
                .await
                .joined_through(Vec::new())
                .await
        }
    }

    /// The endpoint of a card that answers gossip alone and is not on the topic yet, so gossip tells nobody of it as a neighbor.
    struct GossipOffTheTopic {
        endpoint: NodeEndpoint,
        router: StartedRouter,
        gossip: Gossip,
    }

    impl GossipOffTheTopic {
        /// Binds the card's endpoint at the placement and serves gossip on it.
        async fn serving(card: SecretKey, placement: EndpointPlacement) -> Self {
            let endpoint = NodeEndpoint::bind(
                card,
                *keys().gate_key(),
                crate::net::way_to_relays::WayOut::default(),
                |_nonce| {},
                |_closing| {},
                unrecorded_register(),
                placement,
            )
            .await
            .unwrap();
            let gossip = endpoint.endpoint().spawn_gossip();
            let router = endpoint.endpoint().start_router(|protocols| {
                protocols
                    .accept(GOSSIP_ALPN, gossip.clone())
                    .accept(DIRECT_ALPN, AnsweringNoRequest)
            });
            Self {
                endpoint,
                router,
                gossip,
            }
        }

        /// Joins the topic through the nodes, as the card's session.
        async fn joined_through(self, bootstrap: Vec<EndpointId>) -> GossipingSession {
            let topic = NetworkTopic::join(
                &self.gossip,
                keys(),
                secret_key(FIRST_SEED).public(),
                bootstrap,
                Arc::new(RuntimeClock),
            )
            .await
            .unwrap();
            GossipingSession {
                endpoint: self.endpoint,
                _router: self.router,
                _topic: topic,
            }
        }
    }

    /// How many Introduces the member made to the card.
    fn introduces_made_to(member: &Member, card: EndpointId) -> usize {
        let (made, _answered) = member
            .node
            .rows()
            .exchanges_with(card.into(), DirectContact::Introduce);
        made
    }

    /// Waits until the member made that many Introduces to the card.
    async fn introduced_as_often_as(member: &Member, card: EndpointId, times: usize) {
        found_within(PAYLOAD_WAIT, "Introduce to the card made", async || {
            (introduces_made_to(member, card) == times).then_some(())
        })
        .await
        .or_fail_the_test();
    }

    /// Waits until the member made that many Introduces to the card and applied the answer to each.
    async fn introduced_and_answered(member: &Member, card: EndpointId, times: usize) {
        introduced_as_often_as(member, card, times).await;
        member
            .node
            .rows()
            .settled_direct_answers(card.into(), DirectContact::Introduce)
            .await;
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_neighbor_of_gossip_not_listed_online_is_introduced_to_again_by_the_next_round_and_then_listed()
     {
        let scratch = Scratch::new("unlisted").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let registry = ScriptedRegistry::of(Vec::new());
        let neighbor_card = card_with_ports_of_its_own(118);
        let neighbor_key = neighbor_card.public();
        let (record, mut events) = recorded_events();
        let (endpoint, starting) = spawn_member(
            &scratch,
            member_beside(&registry, &clock).with_report(record),
        )
        .await;
        let neighbor = Witness::joined_on_loopback(neighbor_card, None, &endpoint).await;
        clock
            .moved_by_the_span_a_waiter_waits("the observer wait", SPEC_OBSERVER_WAIT)
            .await;
        let member = starting.await.unwrap();
        introduced_as_often_as(&member, neighbor_key, 1).await;
        neighbor
            .first_introduce_from(FIRST_SEED, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
        assert_eq!(status_listed(&member, SECOND_HANDLE), None);
        next_recorded_within(&mut events, NEIGHBOR_UP, NEIGHBOR_WAIT)
            .await
            .or_fail_the_test();

        neighbor.takes_the_handle(SECOND_HANDLE);
        registry.add(neighbor_key);
        clock.move_forward(SPEC_ROUND_INTERVAL_BESIDE_A_NEIGHBOR);

        let listed = found_within(PAYLOAD_WAIT, "neighbor listed by the member", async || {
            status_listed(&member, SECOND_HANDLE)
        })
        .await
        .or_fail_the_test();
        assert_eq!(listed, Status::Online);
        let told_since: Vec<RecordedEvent> = std::iter::from_fn(|| events.try_recv().ok())
            .filter(|(name, _fields)| [NEIGHBOR_UP, NEIGHBOR_DOWN].contains(name))
            .collect();
        assert_eq!(told_since, Vec::new());
        drop(scratch);
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_card_that_answers_and_becomes_a_neighbor_is_introduced_to_once_a_round()
     {
        let scratch = Scratch::new("once").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let registry = ScriptedRegistry::of(Vec::new());
        let (record, mut events) = recorded_events();
        let (member, neighbor) = session_beside_a_neighbor(
            &scratch,
            (member_beside(&registry, &clock).with_report(record), &clock),
            WITNESS_SEED,
        )
        .await;
        let apart = GossipingSession::holding(
            card_with_ports_of_its_own(119),
            EndpointPlacement::OnLoopbackAlone,
        )
        .await;
        let answering_card = card_with_ports_of_its_own(120);
        let answering_key = answering_card.public();
        let answering =
            Witness::joined_on_loopback(answering_card, None, apart.endpoint.endpoint()).await;
        let answering_peer = short_id_field(&answering_key);
        registry.add(answering_key);

        clock.move_forward(SPEC_ROUND_INTERVAL_BESIDE_A_NEIGHBOR);
        next_recorded_meeting(
            &mut events,
            NEIGHBOR_UP,
            |fields| fields.contains(&(PEER, answering_peer.clone())),
            NEIGHBOR_WAIT,
        )
        .await
        .or_fail_the_test();
        let elsewhere = card(114);
        let _silent_elsewhere = SilentStranger::holding_the_ports_of(elsewhere);
        told_online(
            &neighbor,
            (&card_with_ports_of_its_own(125), "after"),
            elsewhere,
            &mut events,
        )
        .await;

        assert_eq!(introduces_made_to(&member, answering_key), 1);
        answering
            .first_introduce_from(FIRST_SEED, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
        clock.move_forward(SPEC_ROUND_INTERVAL_BESIDE_A_NEIGHBOR);
        introduced_as_often_as(&member, answering_key, 2).await;
        drop(scratch);
    }

    /// Waits until an Introduce the member made to the card ended so.
    async fn introduce_ended(member: &Member, card: EndpointId, outcome: DirectOutcome) {
        found_within(
            PAYLOAD_WAIT,
            &format!("Introduce {outcome:?}"),
            async || {
                let (_made, answered) = member
                    .node
                    .rows()
                    .exchanges_with(card.into(), DirectContact::Introduce);
                answered.contains(&outcome).then_some(())
            },
        )
        .await
        .or_fail_the_test();
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_card_that_took_an_introduce_is_sent_no_other_when_gossip_tells_of_it_within_the_round()
     {
        let scratch = Scratch::new("taken").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let registry = ScriptedRegistry::of(Vec::new());
        let (record, mut events) = recorded_events();
        let (member, neighbor) = session_beside_a_neighbor(
            &scratch,
            (member_beside(&registry, &clock).with_report(record), &clock),
            WITNESS_SEED,
        )
        .await;
        let apart = GossipingSession::holding(
            card_with_ports_of_its_own(128),
            EndpointPlacement::OnLoopbackAlone,
        )
        .await;
        let late_card = card_with_ports_of_its_own(129);
        let late_key = late_card.public();
        let (late, _router) =
            Witness::joined_on_loopback(late_card, None, apart.endpoint.endpoint())
                .await
                .off_the_topic();
        registry.add(late_key);
        clock.move_forward(SPEC_ROUND_INTERVAL_BESIDE_A_NEIGHBOR);
        introduce_ended(&member, late_key, DirectOutcome::Acknowledged).await;

        let _topic = NetworkTopic::join(
            &late,
            keys(),
            secret_key(FIRST_SEED).public(),
            vec![member.endpoint.id()],
            Arc::new(RuntimeClock),
        )
        .await
        .unwrap();
        let late_peer = short_id_field(&late_key);
        next_recorded_meeting(
            &mut events,
            NEIGHBOR_UP,
            |fields| fields.contains(&(PEER, late_peer.clone())),
            NEIGHBOR_WAIT,
        )
        .await
        .or_fail_the_test();
        let elsewhere = card(130);
        let _silent_elsewhere = SilentStranger::holding_the_ports_of(elsewhere);
        let after = card_with_ports_of_its_own(131);
        told_online(&neighbor, (&after, "after"), elsewhere, &mut events).await;

        assert_eq!(introduces_made_to(&member, late_key), 1);
        drop(scratch);
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_card_whose_introduce_failed_is_introduced_to_again_when_gossip_tells_of_it_within_the_round()
     {
        let scratch = Scratch::new("failed").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let registry = ScriptedRegistry::of(Vec::new());
        let (member, _neighbor) = session_beside_a_neighbor(
            &scratch,
            (member_beside(&registry, &clock), &clock),
            WITNESS_SEED,
        )
        .await;
        let late_card = card_with_ports_of_its_own(127);
        let late_key = late_card.public();
        let late = GossipOffTheTopic::serving(late_card, EndpointPlacement::OnLoopbackAlone).await;
        late.endpoint.replace_address(member.endpoint.addr());
        registry.add(late_key);
        clock.move_forward(SPEC_ROUND_INTERVAL_BESIDE_A_NEIGHBOR);
        introduce_ended(&member, late_key, DirectOutcome::Failed).await;
        assert_eq!(introduces_made_to(&member, late_key), 1);

        let _late = late.joined_through(vec![member.endpoint.id()]).await;

        introduced_as_often_as(&member, late_key, 2).await;
        drop(scratch);
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_neighbor_that_goes_and_comes_back_within_a_round_is_introduced_to_again()
     {
        let scratch = Scratch::new("back").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let registry = ScriptedRegistry::of(Vec::new());
        let (record, mut events) = recorded_events();
        let (member, _staying) = session_beside_a_neighbor(
            &scratch,
            (member_beside(&registry, &clock).with_report(record), &clock),
            WITNESS_SEED,
        )
        .await;
        let leaving_card = card_with_ports_of_its_own(126);
        let leaving_key = leaving_card.public();
        let leaving =
            Witness::joined_on_loopback(leaving_card.clone(), None, &member.endpoint).await;
        introduced_as_often_as(&member, leaving_key, 1).await;

        closed_within_the_documented_latency(leaving.close()).await;
        next_recorded_within(&mut events, NEIGHBOR_DOWN, NEIGHBOR_WAIT)
            .await
            .or_fail_the_test();
        let _back = Witness::joined_on_loopback(leaving_card, None, &member.endpoint).await;

        introduced_as_often_as(&member, leaving_key, 2).await;
        drop(scratch);
    }

    /// A member that met the one other session of its registry, the first round's dial answered.
    struct MetSession {
        readings: watch::Receiver<usize>,
        events: UnboundedReceiver<RecordedEvent>,
        other: GossipingSession,
    }

    /// A member at the first reading of its clock, once the session of the card, the only one in its registry, is its neighbor.
    async fn member_with_a_neighbor(scratch: &Scratch, neighbor: SecretKey) -> MetSession {
        let clock = StandingClock::standing_an_hour_ahead();
        let registry = ScriptedRegistry::of(vec![neighbor.public()]);
        let (record, mut events) = recorded_events();
        let other = GossipingSession::holding(neighbor, EndpointPlacement::OnLoopbackAlone).await;
        tokio::spawn(
            idle_presence_loop(
                scratch,
                member_beside(&registry, &clock).with_report(record),
            )
            .await
            .run(),
        );
        next_recorded_within(&mut events, NEIGHBOR_UP, NEIGHBOR_WAIT)
            .await
            .or_fail_the_test();
        MetSession {
            readings: registry.readings.subscribe(),
            events,
            other,
        }
    }

    const SPEC_ROUND_INTERVAL_BESIDE_A_NEIGHBOR: Duration = Duration::from_millis(60_000);
    /// The longest a payload a neighbor broadcasts takes to be read, or a node to introduce itself to a neighbor and be answered.
    const PAYLOAD_WAIT: Duration = Duration::from_secs(10);

    /// The Presence of the card's session, announced now at the ports of the other card.
    fn presence_at_the_ports_of(
        card: &SecretKey,
        handle: &str,
        port_holder: EndpointId,
    ) -> Payload {
        Payload::Presence(Presence {
            v: Version::CURRENT,
            card: card.public().into(),
            handle: handle.to_owned(),
            public: FIRST_PUBLIC.to_vec(),
            attached: false,
            addr: Addr::from_endpoint_report(
                [],
                loopback_address_of(port_holder).ip_addrs().copied(),
            ),
            seq: wall_clock_ms(),
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    /// The marker's report that the card is unreachable, observed now and after all that was said of it before.
    fn unreachable_told_now(card: EndpointId) -> Payload {
        Payload::Unreachable(Unreachable {
            v: Version::CURRENT,
            card: card.into(),
            reporter: secret_key(MARKER_SEED).public().into(),
            ts: wall_clock_ms().saturating_add(1),
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    /// Has the neighbor tell the member of the card's session, for which nobody answers at the silent card's ports, and waits until the member took it.
    async fn told_online(
        neighbor: &Witness,
        (card, handle): (&SecretKey, &str),
        silent: EndpointId,
        events: &mut UnboundedReceiver<RecordedEvent>,
    ) {
        neighbor
            .broadcast_signed_by(card, presence_at_the_ports_of(card, handle, silent))
            .await;
        next_recorded_within(events, PAYLOAD_ACCEPTED, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_member_with_a_neighbor_reads_the_registry_every_60_000_ms_and_dials_no_card_it_lists_online_but_one_it_lists_unreachable()
     {
        let scratch = Scratch::new("neighbor").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let online = card_with_ports_of_its_own(107);
        let unreachable = card_with_ports_of_its_own(111);
        let elsewhere = card(114);
        let _silent_elsewhere = SilentStranger::holding_the_ports_of(elsewhere);
        let in_place_of_the_online = SilentStranger::holding_the_ports_of(online.public());
        let mut in_place_of_the_unreachable =
            SilentStranger::holding_the_ports_of(unreachable.public());
        let registry = ScriptedRegistry::of(Vec::new());
        let mut readings = registry.readings.subscribe();
        let (neighbor, mut events, sockets) =
            neighbor_of_a_member(&scratch, member_beside(&registry, &clock), &mut readings).await;
        told_online(&neighbor, (&online, "online"), elsewhere, &mut events).await;
        told_online(
            &neighbor,
            (&unreachable, "unreachable"),
            elsewhere,
            &mut events,
        )
        .await;
        neighbor
            .broadcast_as(MARKER_SEED, unreachable_told_now(unreachable.public()))
            .await;
        next_recorded_within(&mut events, PAYLOAD_ACCEPTED, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
        registry.add(secret_key(FIRST_SEED).public());
        registry.add(online.public());

        clock.move_forward(SPEC_ROUND_INTERVAL_BESIDE_A_NEIGHBOR);
        read_as_often_as(&mut readings, 2).await;
        let second_round = clock.now();
        registry.add(unreachable.public());
        clock
            .moved_by_the_span_a_waiter_waits(
                "the third round",
                SPEC_ROUND_INTERVAL_BESIDE_A_NEIGHBOR,
            )
            .await;

        in_place_of_the_unreachable.dialed_anew_from(&sockets).await;
        assert_eq!(*readings.borrow(), 3);
        assert_eq!(in_place_of_the_online.ports_reached_from(&sockets), 0);
        let asked_between_the_rounds: Vec<Instant> = clock
            .asked_deadlines()
            .into_iter()
            .filter(|asked| *asked > second_round && *asked < clock.now())
            .collect();
        assert_eq!(asked_between_the_rounds, Vec::<Instant>::new());
        drop(scratch);
    }

    /// Starts the member of the plan and, once it has read the registry in its first round, a neighbor of no card of the registry, with the events the member records after the neighbor came and the sockets it dials from.
    async fn neighbor_of_a_member(
        scratch: &Scratch,
        plan: MemberPlan,
        readings: &mut watch::Receiver<usize>,
    ) -> (Witness, UnboundedReceiver<RecordedEvent>, Vec<SocketAddr>) {
        let (record, mut events) = recorded_events();
        let member = idle_presence_loop(scratch, plan.with_report(record)).await;
        let endpoint = member.endpoint.endpoint().clone();
        tokio::spawn(member.run());
        read_as_often_as(readings, 1).await;
        let neighbor = Witness::joined_through(WITNESS_SEED, None, &endpoint).await;
        next_recorded_within(&mut events, NEIGHBOR_UP, NEIGHBOR_WAIT)
            .await
            .or_fail_the_test();
        (neighbor, events, endpoint.sockets_dialed_from())
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_member_whose_last_neighbor_goes_dials_a_card_it_lists_online_too()
     {
        let scratch = Scratch::new("left-alone").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let online = card_with_ports_of_its_own(116);
        let elsewhere = card(117);
        let _silent_elsewhere = SilentStranger::holding_the_ports_of(elsewhere);
        let mut in_place_of_the_online = SilentStranger::holding_the_ports_of(online.public());
        let registry = ScriptedRegistry::of(Vec::new());
        let mut readings = registry.readings.subscribe();
        let (neighbor, mut events, sockets) =
            neighbor_of_a_member(&scratch, member_beside(&registry, &clock), &mut readings).await;
        told_online(&neighbor, (&online, "online"), elsewhere, &mut events).await;
        registry.add(online.public());

        closed_within_the_documented_latency(neighbor.close()).await;

        in_place_of_the_online.dialed_anew_from(&sockets).await;
        drop(scratch);
    }

    /// Waits until the registry was read that many times, failing the test with the count when it was not.
    async fn read_as_often_as(readings: &mut watch::Receiver<usize>, times: usize) {
        answered_within(
            DIAL_WAIT,
            &format!("reading {times} of the registry"),
            readings.wait_for(|count| *count == times),
        )
        .await
        .or_fail_the_test()
        .unwrap();
    }

    /// The status under which the member lists the peer of the handle, none when it lists no such peer.
    fn status_listed(member: &Member, handle: &str) -> Option<Status> {
        member
            .node
            .peers()
            .iter()
            .find(|peer| peer.effective_handle.as_str() == handle)
            .map(|peer| peer.status)
    }

    /// A session of a network without a host that reads the registry, with a neighbor of its own that belongs to no card of it.
    async fn session_beside_a_neighbor(
        scratch: &Scratch,
        (plan, clock): (MemberPlan, &StandingClock),
        neighbor_seed: u8,
    ) -> (Member, Witness) {
        let (endpoint, starting) = spawn_member(scratch, plan).await;
        let neighbor = Witness::joined_through(neighbor_seed, None, &endpoint).await;
        clock
            .moved_by_the_span_a_waiter_waits("the observer wait", SPEC_OBSERVER_WAIT)
            .await;
        (starting.await.unwrap(), neighbor)
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_listing_that_stands_one_way_alone_is_mended_by_the_next_round_beside_a_neighbor()
     {
        let scratch = Scratch::new("one-way").await;
        let (first_card, second_card) = (
            card_with_ports_of_its_own(112),
            card_with_ports_of_its_own(113),
        );
        let second_key = second_card.public();
        let registry = ScriptedRegistry::of(Vec::new());
        let nobody = ScriptedRegistry::of(Vec::new());
        let clock = StandingClock::standing_an_hour_ahead();
        let clock_of_the_second = StandingClock::standing_an_hour_ahead();
        let (first, _neighbor) = session_beside_a_neighbor(
            &scratch,
            (
                member_beside(&registry, &clock).holding(first_card.clone()),
                &clock,
            ),
            WITNESS_SEED,
        )
        .await;
        let (second, neighbor_of_the_second) = session_beside_a_neighbor(
            &scratch,
            (
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                    .placed(EndpointPlacement::OnLoopbackAlone)
                    .with_registry(nobody.reader())
                    .with_monotonic(clock_of_the_second.monotonic())
                    .holding(second_card),
                &clock_of_the_second,
            ),
            MARKER_SEED,
        )
        .await;
        let elsewhere = card(115);
        let _silent_elsewhere = SilentStranger::holding_the_ports_of(elsewhere);
        neighbor_of_the_second
            .broadcast_signed_by(
                &first_card,
                presence_at_the_ports_of(&first_card, FIRST_HANDLE, elsewhere),
            )
            .await;
        found_within(
            PAYLOAD_WAIT,
            "first session listed by the second",
            async || status_listed(&second, FIRST_HANDLE),
        )
        .await
        .or_fail_the_test();
        registry.add(second_key);
        assert_eq!(status_listed(&first, SECOND_HANDLE), None);

        clock.move_forward(SPEC_ROUND_INTERVAL_BESIDE_A_NEIGHBOR);

        let listed = found_within(
            PAYLOAD_WAIT,
            "second session listed by the first",
            async || status_listed(&first, SECOND_HANDLE),
        )
        .await
        .or_fail_the_test();
        assert_eq!(listed, Status::Online);
        assert_eq!(status_listed(&second, FIRST_HANDLE), Some(Status::Online));
        drop(scratch);
    }

    const ONLINE: &str = Status::Online.wire_word();
    const GONE: &str = Status::Gone { since_ms: 0 }.wire_word();
    const UNREACHABLE: &str = Status::Unreachable { since_ms: 0 }.wire_word();

    /// The Departure of the card's session, sent now.
    fn departure_told_now(card: &SecretKey) -> Departure {
        Departure {
            v: Version::CURRENT,
            card: card.public().into(),
            seq: wall_clock_ms(),
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        }
    }

    /// Waits until the member lists the peer of the handle under the status word.
    async fn listed_as(member: &Member, handle: &str, word: &str) -> Result<Status, WaitMissed> {
        found_within(
            PAYLOAD_WAIT,
            &format!("{handle} listed {word}"),
            async || status_listed(member, handle).filter(|status| status.wire_word() == word),
        )
        .await
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_session_that_is_here_and_stands_as_gone_is_listed_online_once_it_answers_an_introduce()
     {
        let scratch = Scratch::new("here-yet-gone").await;
        let second_card = card_with_ports_of_its_own(132);
        let registry = ScriptedRegistry::of(vec![second_card.public()]);
        let nobody = ScriptedRegistry::of(Vec::new());
        let clock = StandingClock::standing_an_hour_ahead();
        let clock_of_the_second = StandingClock::standing_an_hour_ahead();
        let (record_of_the_second, mut events_of_the_second) = recorded_events();
        let _second_and_its_neighbor = session_beside_a_neighbor(
            &scratch,
            (
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                    .placed(EndpointPlacement::OnLoopbackAlone)
                    .with_registry(nobody.reader())
                    .with_monotonic(clock_of_the_second.monotonic())
                    .with_report(record_of_the_second)
                    .holding(second_card.clone()),
                &clock_of_the_second,
            ),
            MARKER_SEED,
        )
        .await;
        let (record, mut events) = recorded_events();
        let (_endpoint, starting) = spawn_member(
            &scratch,
            member_beside(&registry, &clock).with_report(record),
        )
        .await;
        next_recorded_within(&mut events, NEIGHBOR_UP, NEIGHBOR_WAIT)
            .await
            .or_fail_the_test();
        clock
            .moved_by_the_span_a_waiter_waits("the observer wait", SPEC_OBSERVER_WAIT)
            .await;
        let first = starting.await.unwrap();
        listed_as(&first, SECOND_HANDLE, ONLINE)
            .await
            .or_fail_the_test();
        clock_of_the_second.move_forward(HALF_A_SECOND_BETWEEN_ANSWERS);
        for _at_its_join_and_for_the_ask_of_the_first in 0..2 {
            next_recorded_meeting(
                &mut events_of_the_second,
                PAYLOAD_BROADCAST,
                |fields| fields.contains(&(KIND, PRESENCE_KIND.into())),
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test();
        }
        let _dropped_connection = first
            .node
            .rows()
            .take_departure(&departure_told_now(&second_card), wall_clock_ms());
        listed_as(&first, SECOND_HANDLE, GONE)
            .await
            .or_fail_the_test();

        clock.move_forward(SPEC_ROUND_INTERVAL_BESIDE_A_NEIGHBOR);
        clock_of_the_second
            .moved_by_the_span_a_waiter_waits(
                "the Presence owed to the first session",
                HALF_A_SECOND_BETWEEN_ANSWERS,
            )
            .await;

        listed_as(&first, SECOND_HANDLE, ONLINE)
            .await
            .or_fail_the_test();
        drop(scratch);
    }

    /// A member beside a witness that answers direct requests and announces nothing, whose Departure the member took, on the clock that brings its rounds.
    struct BesideADepartedWitness {
        member: Member,
        witness: Witness,
        witness_key: EndpointId,
        clock: StandingClock,
        events: UnboundedReceiver<RecordedEvent>,
    }

    impl BesideADepartedWitness {
        /// The member that met the witness of the card, answering under the handle, and then took its Departure.
        async fn started(
            scratch: &Scratch,
            witness_card: SecretKey,
            handle: Option<&'static str>,
        ) -> Self {
            let clock = StandingClock::standing_an_hour_ahead();
            let witness_key = witness_card.public();
            let registry = ScriptedRegistry::of(Vec::new());
            let (record, mut events) = recorded_events();
            let (endpoint, starting) = spawn_member(
                scratch,
                member_beside(&registry, &clock).with_report(record),
            )
            .await;
            let witness =
                Witness::joined_on_loopback(witness_card.clone(), handle, &endpoint).await;
            clock
                .moved_by_the_span_a_waiter_waits("the observer wait", SPEC_OBSERVER_WAIT)
                .await;
            let member = starting.await.unwrap();
            introduced_and_answered(&member, witness_key, 1).await;
            witness
                .broadcast_signed_by(
                    &witness_card,
                    Payload::Departure(departure_told_now(&witness_card)),
                )
                .await;
            next_recorded_meeting(
                &mut events,
                PAYLOAD_ACCEPTED,
                |fields| fields.contains(&(KIND, DEPARTURE_KIND.into())),
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test();
            registry.add(witness_key);
            Self {
                member,
                witness,
                witness_key,
                clock,
                events,
            }
        }

        /// How many presence requests the member sent in its next round, in which the witness answered one Introduce.
        async fn presence_requests_of_the_next_round(&mut self) -> usize {
            let introduced = introduces_made_to(&self.member, self.witness_key);
            self.clock
                .move_forward(SPEC_ROUND_INTERVAL_BESIDE_A_NEIGHBOR);
            introduced_and_answered(&self.member, self.witness_key, introduced.saturating_add(1))
                .await;
            std::iter::from_fn(|| self.events.try_recv().ok())
                .filter(|(name, fields)| {
                    *name == PAYLOAD_BROADCAST
                        && fields.contains(&(KIND, PRESENCE_REQUEST_KIND.into()))
                })
                .count()
        }
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_card_that_answers_and_announces_nothing_stays_gone_and_is_asked_for_in_three_rounds_and_no_more()
     {
        let scratch = Scratch::new("asked-thrice").await;
        let mut beside = BesideADepartedWitness::started(
            &scratch,
            card_with_ports_of_its_own(133),
            Some(SECOND_HANDLE),
        )
        .await;

        let mut asked = Vec::new();
        for _round in 0..5 {
            asked.push(beside.presence_requests_of_the_next_round().await);
        }

        assert_eq!(asked, [1, 1, 1, 0, 0]);
        listed_as(&beside.member, SECOND_HANDLE, GONE)
            .await
            .or_fail_the_test();
        drop(scratch);
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_departed_card_that_answers_before_it_has_its_handle_is_asked_for_only_once_it_has_it()
     {
        let scratch = Scratch::new("asked-by-handle").await;
        let mut beside =
            BesideADepartedWitness::started(&scratch, card_with_ports_of_its_own(134), None).await;

        let before_the_handle = beside.presence_requests_of_the_next_round().await;
        beside.witness.takes_the_handle(SECOND_HANDLE);
        let under_the_handle = beside.presence_requests_of_the_next_round().await;

        assert_eq!((before_the_handle, under_the_handle), (0, 1));
        drop(scratch);
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_departed_card_that_came_back_is_asked_for_no_more()
    {
        let scratch = Scratch::new("asked-no-more").await;
        let witness_card = card_with_ports_of_its_own(135);
        let mut beside =
            BesideADepartedWitness::started(&scratch, witness_card.clone(), Some(SECOND_HANDLE))
                .await;
        beside
            .witness
            .broadcast_signed_by(
                &witness_card,
                presence_at_the_ports_of(&witness_card, SECOND_HANDLE, beside.witness_key),
            )
            .await;
        listed_as(&beside.member, SECOND_HANDLE, ONLINE)
            .await
            .or_fail_the_test();
        beside
            .witness
            .broadcast_as(MARKER_SEED, unreachable_told_now(beside.witness_key))
            .await;
        listed_as(&beside.member, SECOND_HANDLE, UNREACHABLE)
            .await
            .or_fail_the_test();

        let asked = beside.presence_requests_of_the_next_round().await;

        assert_eq!(asked, 0);
        listed_as(&beside.member, SECOND_HANDLE, ONLINE)
            .await
            .or_fail_the_test();
        drop(scratch);
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_member_whose_last_neighbor_goes_dials_at_once() {
        let scratch = Scratch::new("last-neighbor").await;
        let mut met = member_with_a_neighbor(&scratch, card_with_ports_of_its_own(108)).await;

        closed_within_the_documented_latency(met.other.endpoint.endpoint().close()).await;
        next_recorded_within(&mut met.events, NEIGHBOR_DOWN, NEIGHBOR_WAIT)
            .await
            .or_fail_the_test();

        answered_within(
            DIAL_WAIT,
            "round of a member whose last neighbor went",
            met.readings.wait_for(|count| *count == 2),
        )
        .await
        .or_fail_the_test()
        .unwrap();
        drop(scratch);
    }

    /// The loop once it has taken the wake that tells it of the neighbor.
    pub async fn told_of(
        presence_loop: Box<PresenceLoop>,
        neighbor: EndpointId,
    ) -> Box<PresenceLoop> {
        taken_through(presence_loop, |wake| {
            matches!(
                wake,
                Wake::Topic(Some(Ok(GossipEvent::NeighborUp(node)))) if *node == neighbor
            )
        })
        .await
    }

    /// The longest a member takes to read all it held unread when its topic lagged, thousands of payloads, on a machine that runs other tests beside it.
    const BACKLOG_READ_WAIT: Duration = Duration::from_secs(120);

    /// Broadcasts from the witness of the seed more payloads than a subscription holds unread.
    async fn flooded_by(witness: &Witness, seed: u8) {
        presence_flood_below(FROZEN_CLOCK_MS, async |ts| {
            witness
                .broadcast_as(seed, unreachable_about(PEER_SEED, seed, ts))
                .await;
        })
        .await;
    }

    /// Waits until the gossip instance has seen that many of its neighbors go, whether or not its topic was read since.
    async fn neighbors_went_down(gossip: &Gossip, went: u64) {
        found_within(NEIGHBOR_WAIT, "neighbor gone from the topic", async || {
            (gossip.metrics().neighbor_down.get() == went).then_some(())
        })
        .await
        .or_fail_the_test();
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_member_whose_topic_lagged_past_the_end_of_its_neighbor_dials_until_a_neighbor_is_told_anew()
     {
        let scratch = Scratch::new("lagged").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let registry = ScriptedRegistry::of(Vec::new());
        let (record, mut events) = recorded_events();
        let member = idle_presence_loop(
            &scratch,
            member_beside(&registry, &clock).with_report(record),
        )
        .await;
        let gossip = member.gossip.clone();
        let gone = Witness::joined_through(WITNESS_SEED, None, member.endpoint.endpoint()).await;
        let member = answered_within(
            NEIGHBOR_WAIT,
            "first neighbor told",
            Box::pin(told_of(member, secret_key(WITNESS_SEED).public())),
        )
        .await
        .or_fail_the_test();
        flooded_by(&gone, WITNESS_SEED).await;
        floods_received_by(&gossip, 1).await;
        closed_within_the_documented_latency(gone.close()).await;
        neighbors_went_down(&gossip, 1).await;
        let flooding = Witness::joined_through(MARKER_SEED, None, member.endpoint.endpoint()).await;
        flooded_by(&flooding, MARKER_SEED).await;
        floods_received_by(&gossip, 2).await;
        closed_within_the_documented_latency(flooding.close()).await;
        neighbors_went_down(&gossip, 2).await;
        let present_card = card_with_ports_of_its_own(109);
        registry.add(present_card.public());
        let present = short_id_field(&present_card.public());
        let _present =
            GossipingSession::holding(present_card, EndpointPlacement::OnLoopbackAlone).await;

        let _member = tokio::spawn(member.run());

        let (until_the_lag, _lagged) =
            recorded_until(&mut events, TOPIC_FAILED, |_fields| true, BACKLOG_READ_WAIT)
                .await
                .or_fail_the_test();
        let (until_told_anew, _told) = recorded_until(
            &mut events,
            NEIGHBOR_UP,
            |fields| fields.contains(&(PEER, present.clone())),
            NEIGHBOR_WAIT,
        )
        .await
        .or_fail_the_test();
        let end_of_the_first = (
            NEIGHBOR_DOWN,
            vec![(PEER, short_id_field(&secret_key(WITNESS_SEED).public()))],
        );
        assert!(
            !until_the_lag.contains(&end_of_the_first)
                && !until_told_anew.contains(&end_of_the_first),
            "the topic did not lag past the end of the first neighbor"
        );
        let read_until_told_anew = *registry.readings.borrow();
        let mut readings = registry.readings.subscribe();
        clock.move_forward(SPEC_ROUND_INTERVAL_BESIDE_A_NEIGHBOR);
        read_as_often_as(&mut readings, read_until_told_anew + 1).await;
        let round_of_a_member_alone = later_by(clock.now(), SPEC_REGISTRY_ROUND_INTERVAL);
        clock.move_forward(SPEC_ROUND_INTERVAL_BESIDE_A_NEIGHBOR);
        read_as_often_as(&mut readings, read_until_told_anew + 2).await;
        assert!(!clock.asked_deadlines().contains(&round_of_a_member_alone));
        drop(scratch);
    }

    const STOP_MOMENT: &str = "stop";

    /// Moves the clock through state snapshot intervals, each twenty rounds long, past the point where the loop has taken every wake the first of them made due.
    async fn moved_through_two_snapshots(
        clock: &StandingClock,
        events: &mut UnboundedReceiver<RecordedEvent>,
    ) {
        for _interval in 0..2 {
            clock.move_forward(SPEC_STATE_SNAPSHOT_INTERVAL);
            next_recorded(events, STATE_COUNTERS)
                .await
                .or_fail_the_test();
        }
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_member_that_stops_dials_nobody_any_more() {
        let scratch = Scratch::new("stopped").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let absent = card(103);
        let mut in_place_of_the_absent = SilentStranger::holding_the_ports_of(absent);
        let registry = ScriptedRegistry::of(vec![absent]);
        let (record, mut events) = recorded_events();
        let (endpoint, starting) = spawn_member(
            &scratch,
            member_beside(&registry, &clock).with_report(record),
        )
        .await;
        let sockets = endpoint.sockets_dialed_from();
        in_place_of_the_absent.dialed_anew_from(&sockets).await;
        clock
            .moved_by_the_span_a_waiter_waits("the join timeout", SPEC_JOIN_TIMEOUT)
            .await;
        let member = starting.await.unwrap();
        in_place_of_the_absent.dialed_anew_from(&sockets).await;

        member.node.start_stopping();
        next_recorded_meeting(
            &mut events,
            STATE_COUNTERS,
            |fields| was_taken_at(fields, STOP_MOMENT),
            DIAL_WAIT,
        )
        .await
        .or_fail_the_test();
        let read_before_the_stop = *registry.readings.borrow();
        moved_through_two_snapshots(&clock, &mut events).await;

        assert_eq!(*registry.readings.borrow(), read_before_the_stop);
        drop(scratch);
    }

    /// The seeds, handles and public mappings of three sessions of a network without a host.
    const THREE_SESSIONS: [(u8, &str, &[u8]); 3] = [
        (121, "ana", br#"{"role":"first"}"#),
        (122, "ben", br#"{"role":"second"}"#),
        (123, "cal", br#"{"role":"third"}"#),
    ];
    const FOURTH_SEED: u8 = 124;
    const REBINDING: &str = "transport.rebinding";
    const REBIND_HELD: &str = "transport.rebind_held";
    /// How many state snapshot intervals, a minute each, the sessions hear nothing for.
    const SILENT_INTERVALS: usize = 3;

    /// Waits for the snapshot a session records at its interval, failing the test at a rebind, gone ahead or held back, recorded before it.
    async fn interval_snapshot_before_any_rebind(heard: &mut UnboundedReceiver<RecordedEvent>) {
        loop {
            let (name, fields) =
                next_recorded_among(heard, &[STATE_COUNTERS, REBINDING, REBIND_HELD])
                    .await
                    .or_fail_the_test();
            assert_eq!(
                name, STATE_COUNTERS,
                "a session without a host rebound: {fields:?}"
            );
            if was_taken_at(&fields, "interval") {
                return;
            }
        }
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_5_three_sessions_without_a_host_that_learn_one_while_they_run_never_rebind_and_still_deliver()
     {
        let scratch = Scratch::new("learned-host").await;
        let cards = THREE_SESSIONS.map(|(seed, _, _)| card_with_ports_of_its_own(seed.into()));
        let registry = ScriptedRegistry::of(cards.each_ref().map(SecretKey::public).to_vec());
        let clocks = THREE_SESSIONS.map(|_| ShiftedClock::default());
        let (reports, mut events): (Vec<_>, Vec<_>) = THREE_SESSIONS
            .map(|_| recorded_events())
            .into_iter()
            .unzip();
        let sessions = start_members(
            &scratch,
            THREE_SESSIONS
                .into_iter()
                .zip(cards)
                .zip(&clocks)
                .zip(reports)
                .map(|((((seed, handle, public), card), clock), report)| {
                    MemberPlan::new(seed, handle, public)
                        .holding(card)
                        .placed(EndpointPlacement::OnLoopbackAlone)
                        .with_registry(registry.reader())
                        .with_monotonic(clock.monotonic())
                        .with_report(report)
                })
                .collect(),
        )
        .await;
        let host = Witness::joined_through(HOST_SEED, None, &sessions[0].endpoint).await;
        let _knows_the_host = start_members_reaching(
            &scratch,
            vec![MemberPlan::new(FOURTH_SEED, "dan", FIRST_PUBLIC).with_hosts(&[HOST_SEED])],
            &[(HOST_SEED, host.address())],
        )
        .await;
        let told_at = wall_clock_ms() / 1000;
        host.broadcast_as(HOST_SEED, infrastructure_of(HOST_SEED, HOST_RELAY, told_at))
            .await;
        for heard in &mut events {
            next_recorded_meeting(
                heard,
                PAYLOAD_ACCEPTED,
                |fields| fields.contains(&("ts", serde_json::Value::from(told_at))),
                NEIGHBOR_WAIT,
            )
            .await
            .or_fail_the_test();
        }

        for _interval in 0..SILENT_INTERVALS {
            for clock in &clocks {
                clock.move_forward(SPEC_STATE_SNAPSHOT_INTERVAL);
            }
            for heard in &mut events {
                interval_snapshot_before_any_rebind(heard).await;
            }
        }
        for from in &sessions {
            for (_, to, _) in THREE_SESSIONS {
                if from.node.own_handle().as_str() != to {
                    from.node.send(to, "still here").await.unwrap();
                }
            }
        }
        drop(scratch);
    }

    /// Begins the dials of a round from the session to the card.
    fn dial_the_card(
        meeting: &mut RegistryMeeting,
        session: &GossipOffTheTopic,
        clock: &MonotonicClock,
        card: EndpointId,
    ) {
        meeting.dial_cards(
            Ok(vec![card]),
            session.endpoint.endpoint(),
            clock,
            &|_event| {},
            &[],
        );
    }

    /// Goes on with the round of the session until a dial of its that the stranger had not seen reached the stranger, which answers none.
    async fn dialed_by(
        meeting: &mut RegistryMeeting,
        session: &GossipOffTheTopic,
        stranger: &mut SilentStranger,
    ) {
        let sockets = session.endpoint.endpoint().sockets_dialed_from();
        tokio::select! {
            news = news_of_the_round(Some(meeting)) => match news {
                RoundNews::RegistryRead(_) => panic!("the registry was read, which nobody asked for"),
                RoundNews::CardAnswered(answered) => {
                    panic!("a card answered that nobody holds: {}", answered.remote_id())
                }
            },
            () = stranger.dialed_anew_from(&sockets) => {}
        }
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_card_that_answers_while_the_next_round_still_reads_is_met()
     {
        let clock = StandingClock::standing_an_hour_ahead().monotonic();
        let late = card_with_ports_of_its_own(147);
        let mut in_place_of_late = SilentStranger::holding_the_ports_of(late.public());
        let never_let_go = Arc::new(SetOnce::new());
        let session = GossipOffTheTopic::serving(
            card_with_ports_of_its_own(148),
            EndpointPlacement::OnLoopbackAlone,
        )
        .await;
        let mut meeting = RegistryMeeting::starting_at(
            clock.now(),
            ScriptedRegistry::of(vec![late.public()]).reader_answering_once(&never_let_go),
            keys(),
            secret_key(FIRST_SEED).public(),
        );
        dial_the_card(&mut meeting, &session, &clock, late.public());
        dialed_by(&mut meeting, &session, &mut in_place_of_late).await;

        meeting.start_round(&clock);
        drop(in_place_of_late);
        let _late =
            GossipOffTheTopic::serving(late.clone(), EndpointPlacement::OnLoopbackAlone).await;
        let news = answered_within(
            NEIGHBOR_WAIT,
            "answer to a dial of the round before",
            news_of_the_round(Some(&mut meeting)),
        )
        .await
        .or_fail_the_test();

        assert!(
            matches!(news, RoundNews::CardAnswered(answered) if answered.remote_id() == late.public())
        );
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_round_ends_every_dial_of_the_round_before_it() {
        const ROUNDS: usize = 3;
        const EARLIER_DIALS_END_WITHIN: Duration = Duration::from_secs(5);
        const THE_TEST_AND_ONE_DIAL: usize = 2;
        let clock = StandingClock::standing_an_hour_ahead();
        let silent_card = card(107);
        let mut silent = SilentStranger::holding_the_ports_of(silent_card);
        let session = GossipOffTheTopic::serving(
            card_with_ports_of_its_own(108),
            EndpointPlacement::OnLoopbackAlone,
        )
        .await;
        let mut meeting = RegistryMeeting::starting_at(
            clock.now(),
            ScriptedRegistry::of(Vec::new()).reader(),
            keys(),
            secret_key(FIRST_SEED).public(),
        );

        let held_by_every_live_dial = clock.monotonic();

        for _round in 0..ROUNDS {
            dial_the_card(
                &mut meeting,
                &session,
                &held_by_every_live_dial,
                silent_card,
            );
            dialed_by(&mut meeting, &session, &mut silent).await;
        }

        found_within(
            EARLIER_DIALS_END_WITHIN,
            "end of the earlier rounds' dials",
            async || {
                (Arc::strong_count(&held_by_every_live_dial) == THE_TEST_AND_ONE_DIAL).then_some(())
            },
        )
        .await
        .or_fail_the_test();
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_4_a_card_whose_port_another_estafette_holds_is_met_once_its_session_begins_and_only_then_given_to_gossip()
     {
        let scratch = Scratch::new("stranger").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let second_card = card_with_ports_of_its_own(105);
        let second = short_id_field(&second_card.public());
        let registry = ScriptedRegistry::of(vec![second_card.public()]);
        let port_of_the_second = loopback_address_of(second_card.public())
            .ip_addrs()
            .next()
            .unwrap()
            .port();
        let _stranger = GossipingSession::holding(
            card_with_ports_of_its_own(106),
            EndpointPlacement::OnEveryAddress(ChosenPlacement {
                udp_port: NonZeroU16::new(port_of_the_second),
                ..ChosenPlacement::default()
            }),
        )
        .await;
        let (record, mut events) = recorded_events();
        let first = idle_presence_loop(
            &scratch,
            member_beside(&registry, &clock).with_report(record),
        )
        .await;
        let gossip = first.gossip.clone();
        let _first = tokio::spawn(first.run());
        clock
            .moved_by_the_span_a_waiter_waits("the second round", SPEC_REGISTRY_ROUND_INTERVAL)
            .await;

        let _second =
            GossipingSession::holding(second_card, EndpointPlacement::OnLoopbackAlone).await;
        clock
            .moved_by_the_span_a_waiter_waits("the third round", SPEC_REGISTRY_ROUND_INTERVAL)
            .await;

        next_recorded_meeting(
            &mut events,
            NEIGHBOR_UP,
            |fields| fields.contains(&(PEER, second.clone())),
            NEIGHBOR_WAIT,
        )
        .await
        .or_fail_the_test();
        assert_eq!(gossip.metrics().actor_tick_dialer.get(), 0);
        drop(scratch);
    }

    /// The bodies of the messages one session sends the other, in the order sent.
    const BODIES: [&str; 2] = ["whoever else listens here", "and once more"];

    /// A session nobody can find, since every port of its card is held, beside the session of another card on whose ports a stranger always answers first.
    struct SessionsBesideAStranger {
        finding: Member,
        found: Member,
        _held: (HeldPorts, HeldPorts, ContestedPorts),
        _stranger: GossipOffTheTopic,
        _scratch: Scratch,
    }

    impl SessionsBesideAStranger {
        /// Starts both sessions on this runtime, the stranger behind one port of the second's card and the second's session behind another, each port counted from 0, the three cards drawn from the seeds.
        async fn with_the_ports(
            strangers_port: usize,
            sessions_port: usize,
            seeds: [u64; 3],
        ) -> Self {
            let scratch = Scratch::new(&format!("beside-{strangers_port}")).await;
            let [hidden_card, sought_card, strangers_card] = seeds.map(card_with_ports_of_its_own);
            let sought = sought_card.public();
            let held = (HeldPorts::of(&hidden_card.public()), HeldPorts::of(&sought));
            let stranger =
                GossipOffTheTopic::serving(strangers_card, EndpointPlacement::OnLoopbackAlone)
                    .await;
            let knows_nobody = ScriptedRegistry::of(Vec::new());
            let found = start_members(
                &scratch,
                vec![
                    MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                        .placed(EndpointPlacement::OnLoopbackAlone)
                        .with_registry(knows_nobody.reader())
                        .holding(sought_card),
                ],
            )
            .await
            .remove(0);
            let contested = held.1.contested(
                (
                    strangers_port,
                    stranger.endpoint.endpoint().direct_addresses()[0],
                ),
                (sessions_port, found.endpoint.direct_addresses()[0]),
            );
            let finding = start_members(
                &scratch,
                vec![
                    MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                        .placed(EndpointPlacement::OnLoopbackAlone)
                        .with_registry(ScriptedRegistry::of(vec![sought]).reader())
                        .holding(hidden_card),
                ],
            )
            .await
            .remove(0);
            Self {
                finding,
                found,
                _held: (held.0, held.1, contested),
                _stranger: stranger,
                _scratch: scratch,
            }
        }
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_4_a_session_is_met_and_sent_a_message_whichever_port_of_its_card_a_stranger_that_always_answers_first_holds()
     {
        for (strangers_port, sessions_port, seeds) in [
            (0, 1, [201, 202, 203]),
            (1, 0, [204, 205, 206]),
            (2, 0, [207, 208, 209]),
        ] {
            let beside =
                SessionsBesideAStranger::with_the_ports(strangers_port, sessions_port, seeds).await;

            found_within(
                NEIGHBOR_WAIT,
                "session listed beside a stranger",
                async || status_listed(&beside.finding, SECOND_HANDLE),
            )
            .await
            .or_fail_the_test();
            for body in BODIES {
                beside.finding.node.send(SECOND_HANDLE, body).await.unwrap();
            }

            let received: Vec<serde_json::Value> = inbox_frames(&beside.found, BODIES.len())
                .await
                .into_iter()
                .map(|frame| frame["body"].clone())
                .collect();
            assert_eq!(received, BODIES, "the stranger at port {strangers_port}");
            drop(beside);
        }
    }

    const UNREADABLE_REGISTRY: &str = "gossip.registry_unreadable";

    #[tokio::test]
    async fn network_on_one_machine_decision_3_a_registry_that_cannot_be_read_is_said_once_until_it_was_read_in_between_and_read_again_at_every_round()
     {
        let scratch = Scratch::new("unreadable").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let network: Handle = "acme".parse().unwrap();
        let cards = scratch.directories.cards_directory(&network);
        fs::create_dir_all(cards.parent().unwrap()).unwrap();
        fs::write(&cards, []).unwrap();
        let directories = scratch.directories.clone();
        let filesystem = OperatingSystemFilesystem::of_this_process().unwrap();
        let (record, events) = events_kept();

        let _member = tokio::spawn(
            idle_presence_loop(
                &scratch,
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .placed(EndpointPlacement::OnLoopbackAlone)
                    .with_registry(Arc::new(move || {
                        let read = registry_keys(&directories, &network, &filesystem);
                        Box::pin(std::future::ready(read.map_err(RegistryUnread::from)))
                    }))
                    .with_report(record)
                    .with_monotonic(clock.monotonic()),
            )
            .await
            .run(),
        );
        let round_over = async |next: &str| {
            clock
                .asked_to_wake(next, later_by(clock.now(), SPEC_REGISTRY_ROUND_INTERVAL))
                .await;
        };
        let next_round = async |round: &str| {
            clock
                .moved_by_the_span_a_waiter_waits(round, SPEC_REGISTRY_ROUND_INTERVAL)
                .await;
        };
        next_round("the second round, of an unreadable registry").await;
        round_over("the third round").await;
        fs::remove_file(&cards).unwrap();
        fs::create_dir(&cards).unwrap();
        next_round("the third round, of a readable registry").await;
        round_over("the fourth round").await;
        fs::remove_dir(&cards).unwrap();
        fs::write(&cards, []).unwrap();
        next_round("the fourth round, of an unreadable registry").await;
        next_round("the fifth round, of an unreadable registry").await;
        round_over("the sixth round").await;

        let said = format!(
            "the members kept here could not be read, and none were read before, so no session of this machine is looked for: the card registry at {} could not be read: {}",
            cards.display(),
            std::io::Error::from_raw_os_error(NOT_A_DIRECTORY)
        );
        let kept: Vec<_> = events
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, _fields, _line)| *name == UNREADABLE_REGISTRY)
            .cloned()
            .collect();
        assert_eq!(kept, vec![(UNREADABLE_REGISTRY, Vec::new(), Some(said)); 2]);
        drop(scratch);
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_12_a_member_whose_registry_cannot_be_read_any_more_goes_on_dialing_the_cards_last_read_and_says_so_once()
     {
        const SENTENCE: &str = "The safe is closed.";
        let scratch = Scratch::new("last-read").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let sought = card(144);
        let mut in_place_of_the_sought = SilentStranger::holding_the_ports_of(sought);
        let registry = ScriptedRegistry::of(vec![sought]);
        let (record, events) = events_kept();
        let member = idle_presence_loop(
            &scratch,
            member_beside(&registry, &clock)
                .with_registry(registry.reader_refused_after_the_first_time(SENTENCE))
                .with_report(record),
        )
        .await;
        let sockets = member.endpoint.endpoint().sockets_dialed_from();
        let _member = tokio::spawn(member.run());

        in_place_of_the_sought.dialed_anew_from(&sockets).await;
        for round in ["the second round", "the third round"] {
            clock
                .moved_by_the_span_a_waiter_waits(round, SPEC_REGISTRY_ROUND_INTERVAL)
                .await;
            in_place_of_the_sought.dialed_anew_from(&sockets).await;
        }

        let said: Vec<_> = events
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, _fields, _line)| *name == UNREADABLE_REGISTRY)
            .map(|(_name, _fields, line)| line.clone())
            .collect();
        assert_eq!(
            said,
            [Some(format!(
                "the members kept here could not be read, so only the sessions of those read before are looked for: {SENTENCE}"
            ))]
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_12_a_member_whose_registry_is_slow_to_answer_meets_a_neighbor_meanwhile_and_asks_no_second_time()
     {
        let scratch = Scratch::new("slow-registry").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let sought = card(145);
        let mut in_place_of_the_sought = SilentStranger::holding_the_ports_of(sought);
        let registry = ScriptedRegistry::of(vec![sought]);
        let let_go = Arc::new(SetOnce::new());
        let mut readings = registry.readings.subscribe();
        let (record, mut events) = recorded_events();
        let member = idle_presence_loop(
            &scratch,
            member_beside(&registry, &clock)
                .with_registry(registry.reader_answering_once(&let_go))
                .with_report(record),
        )
        .await;
        let endpoint = member.endpoint.endpoint().clone();
        let _member = tokio::spawn(member.run());

        read_as_often_as(&mut readings, 1).await;
        moved_through_two_snapshots(&clock, &mut events).await;
        let _neighbor = Witness::joined_through(WITNESS_SEED, None, &endpoint).await;
        next_recorded_within(&mut events, NEIGHBOR_UP, NEIGHBOR_WAIT)
            .await
            .or_fail_the_test();
        let read_until_then = *readings.borrow();
        let_go.set(()).unwrap();

        in_place_of_the_sought
            .dialed_anew_from(&endpoint.sockets_dialed_from())
            .await;
        assert_eq!(read_until_then, 1);
        drop(scratch);
    }

    /// The number the operating system gives for a file read as a directory, `ENOTDIR` of errno(2).
    const NOT_A_DIRECTORY: i32 = 20;
}
