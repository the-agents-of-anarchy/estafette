//! The member's runtime of spec 3.8: one loop task owns the topic and performs every effect, sharing the node's state with the direct server, which never awaits it.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use iroh::endpoint::RelayStatus;
use iroh::{EndpointAddr, EndpointId, SecretKey, Watcher};
use iroh_gossip::{ALPN as GOSSIP_ALPN, Gossip};
use tokio::sync::{Notify, SetOnce, mpsc, oneshot};
use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time::Instant;

use super::addresses::{endpoint_id, lookup_replaced_event, replace_lookup_entry};
use super::announcements::{
    Announcer, CardPace, HeardPresenceRequests, OwedTo, OwnPublic, ReannounceStep, RequestSeqs,
    rumor_admission,
};
use super::direct_requests::{DirectAnswer, DirectRequest, DirectRequester, send_in_background};
use super::doubled_key::{DoubledKey, HeardOfAnother, LivingSuccessor};
use super::init::{Init, InitAction, InitEvent, PendingHandle};
use super::known_hosts::{
    KnownHosts, PARTED_FROM_A_HOST_AFTER, SavesWith, known_host_addresses,
    seed_lookup_with_known_hosts,
};
use super::node_error::{NetworkKeyField, NodeError};
use super::payload_records::{
    broadcast_recording_outcome, named_admission_record, next_recorded_gossip_event,
};
use super::peer_rows::PeerRows;
use super::relay_loss::{RelayLooks, RelayLossWatch, RelayWord, home_relays};
use super::taken_transfers::TakenTransfers;
use crate::card::PublicMapping;
use crate::clock::{MonotonicClock, MonotonicTime, WorldInstant, deadline_reached, later_by};
use crate::config::NetworkConfig;
use crate::crypto::NetworkKeys;
use crate::dirs::OperatingSystemFilesystem;
use crate::errors::DoctorCommand;
use crate::event::{Event, InboxEvent, ProcessEvent, RunRecord};
use crate::file_name::FileName;
use crate::handle::{AnnouncedHandle, LocalHandle};
use crate::inbox::buffer::ReceivedMessage;
use crate::inbox::socket::{Attached, InboxSocket};
use crate::keeper::Keeper;
use crate::keys::{parse_network_secret, parse_public_key};
use crate::net::direct::{
    AckRefusal, ClientTimeouts, DirectClient, DirectError, DirectHost, DirectServer,
    HeldConnections,
};
use crate::net::endpoint::{
    BoundEndpoint, CounterSnapshot, DIRECT_ALPN, LocationKind, NodeEndpoint, RebindCause,
    SnapshotMoment, StartedRouter,
};
use crate::net::gossip::{GossipError, GossipEvent, NetworkTopic};
use crate::net::relay_check::RelayCheck;
use crate::payload::{
    DescribedPayload, OpenedPayload, PayloadDropRule, PayloadFacts, ZERO_MAC, ZERO_SIGNATURE,
};
use crate::peers::{
    ContactSucceeded, Effect, FailedContactKind, MetMember, Operated, Peer, WordsTaken,
    announced_sender_handle,
};
use crate::received_files::{KeptFile, ReceivedFiles};
use crate::session_start::NetworkKeeping;
use crate::shown_card::{CardRefused, LinkedCard};
use crate::stream_items::{Stream, StreamExt};
use crate::transfer::Envelope;
use crate::wire::{
    self, Addr, Departure, Introduce, IntroduceAck, Message, MessageId, Nonce, Payload, Presence,
    PresenceRequest, SentFile, Unreachable, Version,
};
pub use gossip_neighbors::GossipNeighbors;
use kept_members::KeptMembers;
use rebind::{DEAF_TIMEOUT, EndedLook, Rebinding};
use registry_meeting::MemberMeeting;
pub use registry_meeting::{
    ReadRegistryKeys, RegistryMeeting, RegistryRead, RoundNews, news_of_the_round,
};

/// How often a member asks one of those it lists whether it lives, on the clock that stands while the machine sleeps, so that a sleep in between is no part of the minute.
const TURN_INTERVAL: Duration = Duration::from_secs(60);
/// How long those asked to announce themselves may stay silent before a member asks each of them whether it lives, on the clock that stands while the machine sleeps, so that who could not be heard in a sleep still has the rest of it.
const ASK_ANSWERED_WITHIN: Duration = Duration::from_secs(5);
/// The time from one Probe to a silent member to the next: as long as a Probe may take, so that one is out at a time.
const NEXT_SILENT_AFTER: Duration = ClientTimeouts::SPEC.probe;

/// The longest a node goes without a snapshot of its counters, so a live process writes its events file at least this often (`spec/observability.md` decisions 9 and 13).
const STATE_SNAPSHOT_INTERVAL: Duration = Duration::from_secs(60);
/// A live process writes its events file more often than the trace counts it fresh.
const _: () =
    assert!(STATE_SNAPSHOT_INTERVAL.as_nanos() < estafette_trace::TRACE_FRESHNESS.as_nanos());
/// A member counts itself parted from every host before it counts itself deaf.
const _: () = assert!(PARTED_FROM_A_HOST_AFTER.as_nanos() < DEAF_TIMEOUT.as_nanos());

pub use crate::trace::Clock;

/// Fills a probe nonce from the random source.
pub type ProbeNonceSource = Arc<dyn Fn(&mut Nonce) + Send + Sync>;
type Changes<T> = Pin<Box<dyn Stream<Item = T> + Send + Sync>>;

/// The card this node holds: its key, the handle it requests, and the public mapping it announces.
pub struct Identity {
    pub card_key: SecretKey,
    pub requested_handle: AnnouncedHandle,
    pub public: PublicMapping,
}

/// The network this node joins: its configuration and where that is kept, with the keys and owner key derived from it.
pub struct Network {
    keys: NetworkKeys,
    owner: iroh::PublicKey,
    config: NetworkConfig,
    keeping: NetworkKeeping,
}

impl Network {
    /// Takes the network configuration and where it is kept, deriving the network keys from its secret and reading its owner key.
    ///
    /// # Errors
    /// `NodeError::NetworkKeyInvalid` when the secret or the owner key does not parse.
    pub fn new(
        config: NetworkConfig,
        keeping: impl Into<NetworkKeeping>,
    ) -> Result<Self, NodeError> {
        let secret = parse_network_secret(&config.secret).map_err(|source| {
            NodeError::NetworkKeyInvalid {
                field: NetworkKeyField::Secret,
                source,
            }
        })?;
        let owner =
            parse_public_key(&config.owner).map_err(|source| NodeError::NetworkKeyInvalid {
                field: NetworkKeyField::Owner,
                source,
            })?;
        Ok(Self {
            keys: NetworkKeys::derive(&secret),
            owner,
            config,
            keeping: keeping.into(),
        })
    }

    /// The topic id, mac key and gate key derived from the network secret.
    #[must_use]
    pub const fn keys(&self) -> &NetworkKeys {
        &self.keys
    }

    /// The owner key that certifies every host.
    pub(crate) const fn owner(&self) -> iroh::PublicKey {
        self.owner
    }

    /// The known hosts of the configuration, kept where it is.
    pub(crate) fn into_known_hosts(self) -> KnownHosts {
        KnownHosts::new(self.config, self.keeping)
    }
}

/// The side effects the node runs on, initialized by the composition root.
#[derive(Clone)]
pub struct NodeEffects {
    /// Milliseconds since the Unix epoch by this machine's clock.
    pub clock: Clock,
    /// The monotonic clock every timed arm of the presence loop is measured on, the runtime's own in production.
    pub monotonic: MonotonicClock,
    /// A cryptographically secure source of 16 random bytes: the nonce of each probe and the id of each message.
    pub fill_probe_nonce: ProbeNonceSource,
    /// The run record, written to standard error by the command-line layer; it must not block.
    pub report: RunRecord,
    /// The inbox socket that started with the process.
    pub inbox: Arc<InboxSocket>,
    /// Where the files that arrive are kept.
    pub received_files: ReceivedFiles,
    /// What answers at a relay's URL, `relay_check_as_a_member` in production; the node gives it the bound of a look.
    pub probe_relay: RelayCheck,
    /// The command that checks the node's network, as a person types it.
    pub doctor: DoctorCommand,
    /// What the network's file is locked, read and written over with as the node keeps the hosts it learns.
    pub network_files: OperatingSystemFilesystem,
}

/// What a node has of the members kept on this machine, nothing where nothing here keeps any for it.
#[derive(Default)]
pub struct MembersHere {
    /// Reads the keys of the network's members kept here, for a node that meets the others by dialing them; none for a node that meets them through hosts.
    pub read_registry_keys: Option<ReadRegistryKeys>,
    /// What keeps the members this node meets past its end, none for a node that forgets them then.
    pub keeper: Option<Keeper>,
}

/// A running member: joined to the topic, serving the direct protocol, keeping its peer table by spec 3.8, and rebinding when it falls deaf.
pub struct Node {
    pub(super) state: Arc<NodeState>,
    pub(super) client: Arc<DirectClient>,
    pub(super) fill_random_bytes: ProbeNonceSource,
    own_handle: LocalHandle,
    known_hosts: Arc<KnownHosts>,
    network_files: OperatingSystemFilesystem,
    report: RunRecord,
    keeps_to_this_machine: bool,
    presence_loop: RunningLoop,
    kept_members: Option<KeptMembersOfARunningNode>,
}

/// The members met that go to the keeper as long as the node runs and once more as it stops.
struct KeptMembersOfARunningNode {
    members: Arc<KeptMembers>,
    handing_over: RunningLoop,
}

/// The task of a loop, which ends with its holder, so a start given up before the handle is assigned leaves no presence loop that would take the end of its topic for a failure.
struct RunningLoop(JoinHandle<()>);

impl RunningLoop {
    /// Ends the loop at its next wait.
    fn end(&self) {
        self.0.abort();
    }
}

impl Drop for RunningLoop {
    fn drop(&mut self) {
        self.end();
    }
}

impl Node {
    /// Starts the direct listener and the topic on the endpoint, then returns once the node has assigned its own effective handle.
    ///
    /// # Errors
    /// `NodeError` when a known host is malformed or the topic closes before the handle is assigned.
    pub async fn start(
        endpoint: NodeEndpoint,
        identity: Identity,
        network: Network,
        members_here: MembersHere,
        effects: NodeEffects,
    ) -> Result<Self, NodeError> {
        Self::start_showing(endpoint, identity, network, members_here, effects, None).await
    }

    /// Starts as `start` does, showing the others the linked card in place of the identity's public mapping for as long as the card has had a good text.
    ///
    /// # Errors
    /// `NodeError` as `start` gives it, and none for a card that is refused.
    pub async fn start_showing(
        endpoint: NodeEndpoint,
        identity: Identity,
        network: Network,
        members_here: MembersHere,
        effects: NodeEffects,
        card: Option<LinkedCard>,
    ) -> Result<Self, NodeError> {
        let DirectParts {
            client,
            state,
            from_hosts,
        } = direct_parts_of(&endpoint, &identity, &network.keys, &effects);
        if let Some(card) = card {
            state.own_public().link(card);
        }
        let fill_random_bytes = Arc::clone(&effects.fill_probe_nonce);
        let report = Arc::clone(&effects.report);
        let network_files = effects.network_files;
        let keeps_to_this_machine = endpoint.is_on_loopback_alone();
        let kept_members = members_here.keeper.map(|keeper| {
            let members = Arc::new(KeptMembers::unread(
                Arc::clone(&state),
                keeper,
                Arc::clone(&effects.monotonic),
                Arc::clone(&report),
            ));
            KeptMembersOfARunningNode {
                handing_over: RunningLoop(tokio::spawn(Arc::clone(&members).read_then_hand_over())),
                members,
            }
        });
        let (presence_loop, own_handle) = PresenceLoop::join(
            endpoint,
            identity,
            network,
            members_here.read_registry_keys,
            effects,
            DirectParts {
                client: Arc::clone(&client),
                state: Arc::clone(&state),
                from_hosts,
            },
        )
        .await?;
        let known_hosts = Arc::clone(&presence_loop.known_hosts);
        let presence_loop = RunningLoop(tokio::spawn(Box::new(presence_loop).run()));
        let own_handle = own_handle
            .await
            .map_err(|_closed| NodeError::TopicClosedBeforeHandle)?;
        Ok(Self {
            state,
            client,
            fill_random_bytes,
            own_handle,
            known_hosts,
            network_files,
            report,
            keeps_to_this_machine,
            presence_loop,
            kept_members,
        })
    }

    /// The effective handle this node assigned itself at init.
    #[must_use]
    pub const fn own_handle(&self) -> &LocalHandle {
        &self.own_handle
    }

    /// Whether no connection of this node leaves this machine, as in a network that named no host when the node started.
    pub(crate) const fn keeps_to_this_machine(&self) -> bool {
        self.keeps_to_this_machine
    }

    /// Every other member this node knows now.
    #[must_use]
    pub(crate) fn peers(&self) -> Vec<Peer> {
        let now_ms = self.state.now_ms();
        self.state
            .rows
            .read(|table| table.peers(now_ms).cloned().collect())
    }

    /// The member met that was last heard under the name, with what it last said of itself, none for a name no member met had.
    #[must_use]
    pub fn member_met(&self, name: &str) -> Option<MetMember> {
        let now_ms = self.state.now_ms();
        self.state
            .rows
            .change(|table| table.member_met(name, now_ms))
    }

    /// The members away as `PeerTable::members_away` chooses them, the last heard first.
    #[must_use]
    pub fn members_away(&self) -> Vec<MetMember> {
        let now_ms = self.state.now_ms();
        self.state.rows.change(|table| table.members_away(now_ms))
    }

    /// Shows the others the linked card from now on.
    pub fn show_card(&self, card: LinkedCard) {
        self.state.show_card(card);
    }

    /// Looks at the file linked as this node's card, so that a new state of it goes out as soon as it may, and waits for the look's end within its bound.
    pub(super) async fn look_at_card(&self, clock: &dyn MonotonicTime) {
        let linked = self.state.own_public().linked();
        if let Some(card) = linked {
            card.look_within_bound(clock).await;
        }
    }

    /// Why the file linked as this node's card is no card as it stands, none while it is one or none is linked.
    #[must_use]
    pub fn card_refusal(&self) -> Option<CardRefused> {
        self.state.own_public().card_refusal()
    }

    /// Whether this node has met no member since its start and no host answers it now, by the relays it is connected to and its gossip neighbors.
    pub(crate) fn has_met_nobody_and_no_host_answers(&self) -> bool {
        let is_connected_to_a_relay = || {
            self.client.endpoint().is_some_and(|endpoint| {
                endpoint
                    .home_relay_status()
                    .get()
                    .iter()
                    .any(RelayStatus::is_connected)
            })
        };
        !self.state.rows.has_listed_a_member()
            && !self.state.may_hold_a_neighbor.load(Ordering::SeqCst)
            && !is_connected_to_a_relay()
    }

    /// Whether this node has left the network for good because a session that joined after it holds its key.
    #[must_use]
    pub fn is_superseded(&self) -> bool {
        self.state.is_superseded()
    }

    /// Ends once this node is a member no more, whether it stops or has left the network to a session that joined after it, holding nothing of the node meanwhile.
    pub(crate) fn membership_ended(&self) -> impl Future<Output = ()> + Send + use<> {
        let ending = Arc::clone(&self.state.ending);
        async move {
            ending.wait().await;
        }
    }

    /// The peer table of this node and the direct exchanges its tests read.
    #[cfg(test)]
    pub(crate) fn rows(&self) -> &PeerRows {
        &self.state.rows
    }

    /// How the path of the connection the next send to the card would use reaches it, none when no open one with a selected path is held.
    #[must_use]
    pub(crate) fn held_path_kind(&self, card: &wire::WirePublicKey) -> Option<LocationKind> {
        endpoint_id(card).and_then(|id| self.client.held_path_kind(id))
    }

    /// Starts refusing Messages and ignoring Probes and Introduces, and hands the stop to the presence loop, which sends the Departure unless a later session of the key was heard; returns whether it did, which a node that has left the network to another session does not.
    pub(super) fn start_stopping(&self) -> bool {
        self.state.start_stopping()
    }

    /// Waits until a session that joined after this one is heard under its key once this one stops, or not at all when it left to such a session.
    pub(super) async fn successor_heard(&self) {
        self.state.successor_heard().await;
    }

    /// Notes that the departure wait has ended, so a Departure still held goes out no more.
    pub(super) fn end_departure_wait(&self) {
        self.state.end_departure_wait();
    }

    /// Drops every direct connection the client holds, whether or not its card is in the table, waiting for no dial.
    pub(super) fn drop_held_connections(&self) {
        self.client.drop_all_held_connections();
    }

    /// Ends the presence loop, which would take the end of its topic for a failure, then closes the node's endpoint, so each peer learns that every connection of this process is over, giving the close up once the clock reads the bound past its reading now.
    pub(super) async fn close_connections(&self, bound: Duration, clock: &dyn MonotonicTime) {
        self.presence_loop.end();
        if let Some(endpoint) = self.client.endpoint() {
            endpoint.close_within(bound, clock).await;
        }
    }

    /// Hands the keeper the members met that it has not taken yet, once more and for the last time, and nothing where none keeps them.
    pub(super) async fn hand_over_members_met(&self) {
        if let Some(kept) = &self.kept_members {
            kept.handing_over.end();
            kept.members.hand_over_for_the_last_time().await;
        }
    }

    /// Has the network configuration kept anew when a held host record is newer than the kept one, and records what that did.
    pub(super) async fn rewrite_configuration_if_newer(&self, clock: &MonotonicClock) {
        let rewrite = self
            .known_hosts
            .save_if_newer_than_kept(
                self.state.now_ms(),
                SavesWith {
                    files: &self.network_files,
                    monotonic: clock,
                    report: &self.report,
                },
            )
            .await;
        (self.report)(ProcessEvent::ConfigurationRewriteDecided(rewrite).into());
    }
}

/// The direct client and the shared state of a node, with the receiver through which its direct server hands effects to the loop.
struct DirectParts {
    client: Arc<DirectClient>,
    state: Arc<NodeState>,
    from_hosts: mpsc::UnboundedReceiver<LoopEvent>,
}

/// The direct client, the shared state and the effects receiver of a node on the endpoint.
fn direct_parts_of(
    endpoint: &NodeEndpoint,
    identity: &Identity,
    keys: &NetworkKeys,
    effects: &NodeEffects,
) -> DirectParts {
    let client = Arc::new(DirectClient::new(
        endpoint.endpoint().clone(),
        keys.clone(),
        ClientTimeouts::SPEC,
        endpoint.held_connections(),
    ));
    let (to_loop, from_hosts) = mpsc::unbounded_channel();
    let state = Arc::new(NodeState::new(
        identity,
        Arc::clone(&client),
        effects,
        to_loop,
        endpoint.held_connections(),
    ));
    DirectParts {
        client,
        state,
        from_hosts,
    }
}

/// Serves the direct protocol and a fresh gossip instance on the endpoint, returning the router that shuts both down with the endpoint, and the gossip.
pub fn serve<H: DirectHost + Clone>(
    endpoint: &NodeEndpoint,
    keys: &NetworkKeys,
    host: &H,
) -> (StartedRouter, Gossip) {
    let gossip = endpoint.endpoint().spawn_gossip();
    let router = endpoint.endpoint().start_router(|protocols| {
        protocols
            .accept(
                DIRECT_ALPN,
                DirectServer::new(keys.clone(), host.clone(), endpoint),
            )
            .accept(GOSSIP_ALPN, gossip.clone())
    });
    (router, gossip)
}

/// Each change of the endpoint's own address.
fn own_address_changes(endpoint: &BoundEndpoint) -> Changes<EndpointAddr> {
    Box::pin(endpoint.watch_addr().stream_updates_only())
}

/// Each change of the endpoint's home relays and their connection status.
fn home_relay_changes(endpoint: &BoundEndpoint) -> Changes<Vec<RelayStatus>> {
    Box::pin(endpoint.home_relay_status().stream_updates_only())
}

/// What the direct server and the presence loop share: the public half of the identity, the peer table, this node's address and the inbox.
pub(super) struct NodeState {
    own_card: wire::WirePublicKey,
    own_public: Mutex<OwnPublic>,
    joined_ms: u64,
    card_linked: Notify,
    own_handle: OnceLock<LocalHandle>,
    client: Arc<DirectClient>,
    inbox: Arc<InboxSocket>,
    received_files: ReceivedFiles,
    report: RunRecord,
    attached: Attached,
    clock: Clock,
    to_loop: mpsc::UnboundedSender<LoopEvent>,
    ending: Arc<SetOnce<Ending>>,
    rows: PeerRows,
    may_hold_a_neighbor: AtomicBool,
    taken_transfers: TakenTransfers,
}

/// A stop once begun, whether its departure wait has ended, so that no wait ends before a stop begins, and whether a session that joined after this one was heard under its key since.
struct Stop {
    departure_wait_over: AtomicBool,
    successor_heard: SetOnce<()>,
}

impl Stop {
    /// A stop that has just begun, whose departure wait has not ended.
    fn just_begun() -> Self {
        Self {
            departure_wait_over: AtomicBool::new(false),
            successor_heard: SetOnce::new(),
        }
    }
}

/// Why a node is a member no more, for good: whichever of the two came first.
enum Ending {
    Stopping(Stop),
    /// It left the network to a session that joined after it under its key.
    Superseded,
}

impl NodeState {
    /// The shared state of a node that holds the identity's card, reading its address from the endpoint the client dials from and closing connections through that endpoint's register.
    fn new(
        identity: &Identity,
        client: Arc<DirectClient>,
        effects: &NodeEffects,
        to_loop: mpsc::UnboundedSender<LoopEvent>,
        held_connections: HeldConnections,
    ) -> Self {
        let own_card = wire::WirePublicKey::from(identity.card_key.public());
        Self {
            own_card,
            own_public: Mutex::new(OwnPublic::of_card_file(identity.public.clone())),
            joined_ms: (effects.clock)(),
            card_linked: Notify::new(),
            own_handle: OnceLock::new(),
            client,
            inbox: Arc::clone(&effects.inbox),
            received_files: effects.received_files.clone(),
            report: Arc::clone(&effects.report),
            attached: effects.inbox.attached(),
            clock: Arc::clone(&effects.clock),
            to_loop,
            ending: Arc::default(),
            rows: PeerRows::new(own_card, held_connections, Arc::clone(&effects.report)),
            may_hold_a_neighbor: AtomicBool::new(false),
            taken_transfers: TakenTransfers::default(),
        }
    }

    /// Milliseconds since the Unix epoch by the clock the composition root handed in.
    pub(super) fn now_ms(&self) -> u64 {
        (self.clock)()
    }

    /// How many words of its cards this node has taken, for a request that leaves now.
    pub(super) fn words_taken(&self) -> WordsTaken {
        self.rows.words_taken()
    }

    /// Sets the peer Unreachable after a send to it failed, unless a word of it was taken since the send began, and hands the announcement of that to the presence loop.
    pub(super) fn contact_failed(
        &self,
        card: wire::WirePublicKey,
        words_taken_at_send: WordsTaken,
    ) {
        let now_ms = self.now_ms();
        let effects = self.rows.change(|table| {
            table.direct_contact_failed(card, now_ms, FailedContactKind::Send, words_taken_at_send)
        });
        self.hand_to_loop(LoopEvent::Effects { effects });
    }

    /// Has the presence loop probe the peer from the endpoint that stands once any rebind under way has ended, for a send that this node's rebind may have failed.
    pub(super) fn probe_after_own_rebind(&self, card: wire::WirePublicKey) {
        self.hand_to_loop(LoopEvent::Effects {
            effects: vec![Effect::SendProbe(card)],
        });
    }

    /// Sets the peer Online after a send to it was acknowledged.
    pub(super) fn contact_succeeded(&self, card: wire::WirePublicKey) {
        let now_ms = self.now_ms();
        self.rows
            .change(|table| table.direct_contact_succeeded(card, now_ms, ContactSucceeded::Send));
    }

    /// Whether the request failed as unreachable once a stop has begun, whatever ended it, which tells nothing of the peer.
    pub(super) fn is_unreachable_in_a_stop(&self, failure: &DirectError) -> bool {
        *failure == DirectError::Unreachable && self.stop().is_some()
    }

    /// The full current address of this node's endpoint, or its last while a rebind has bound no fresh one, within the caps of spec 3.6.
    fn own_addr(&self) -> Addr {
        self.client.own_address()
    }

    /// Unless this node has left the network to another session before, starts refusing Messages and ignoring Probes and Introduces, ends the wait of every request for a connection, and hands the stop to the presence loop, which sends the Departure unless a later session of the key was heard; returns whether it stops.
    fn start_stopping(&self) -> bool {
        drop(self.ending.set(Ending::Stopping(Stop::just_begun())));
        if self.is_superseded() {
            return false;
        }
        self.client.wind_down();
        self.hand_to_loop(LoopEvent::Depart {
            stopped_at_ms: self.now_ms(),
        });
        true
    }

    /// The stop, once one has begun.
    fn stop(&self) -> Option<&Stop> {
        match self.ending.get() {
            Some(Ending::Stopping(stop)) => Some(stop),
            Some(Ending::Superseded) | None => None,
        }
    }

    /// Whether this node has left the network to a session that joined after it under its key.
    fn is_superseded(&self) -> bool {
        matches!(self.ending.get(), Some(Ending::Superseded))
    }

    /// Counts as one that has left for good and ends the wait of every request for a connection from now on, or tells the stop that began before that a successor was heard; returns whether this node leaves.
    fn give_way_to_the_successor(&self) -> bool {
        drop(self.ending.set(Ending::Superseded));
        self.note_the_successor_of_a_stop();
        let leaves = self.is_superseded();
        if leaves {
            self.client.wind_down();
        }
        leaves
    }

    /// Notes, once a stop has begun, that a session which joined after this one speaks under its key.
    fn note_the_successor_of_a_stop(&self) {
        if let Some(stop) = self.stop() {
            drop(stop.successor_heard.set(()));
        }
    }

    /// Waits until this node is a member no more and a session that joined after it has been heard under its key since.
    async fn successor_heard(&self) {
        match self.ending.wait().await {
            Ending::Stopping(stop) => {
                stop.successor_heard.wait().await;
            }
            Ending::Superseded => {}
        }
    }

    /// Waits until this node is a member no more, or not at all once it is none.
    async fn membership_ended(&self) {
        self.ending.wait().await;
    }

    /// Notes that the stop's departure wait has ended, when a stop has begun.
    fn end_departure_wait(&self) {
        if let Some(stop) = self.stop() {
            stop.departure_wait_over.store(true, Ordering::SeqCst);
        }
    }

    /// Whether the stop's departure wait has ended, after which no Departure goes out.
    fn is_departure_wait_over(&self) -> bool {
        self.stop()
            .is_some_and(|stop| stop.departure_wait_over.load(Ordering::SeqCst))
    }

    /// Hands an event to the presence loop, which is gone only once the node is.
    fn hand_to_loop(&self, event: LoopEvent) {
        drop(self.to_loop.send(event));
    }

    /// Applies what stands on a validated Message or file to the table and returns the handle this node names its sender by, or none when its announced handle does not match.
    fn take_envelope(
        &self,
        sender: wire::WirePublicKey,
        message: Envelope<'_>,
        now_ms: u64,
    ) -> Option<LocalHandle> {
        announced_sender_handle(message)?;
        let (effects, from) = self.rows.change(|table| {
            let Operated { value, changes } = table.receive_message(sender, message, now_ms);
            let from = table.handle_of(sender, now_ms);
            Operated {
                value: (value, from),
                changes,
            }
        });
        self.hand_to_loop(LoopEvent::Effects { effects });
        from
    }

    /// Writes the file of the transfer on a thread of its own, so that no other request waits for the disk, and then tells the inbox of it as of a message from its sender and records what else of it was left, or records why it could not be written.
    async fn keep_and_tell(
        &self,
        from: LocalHandle,
        transfer: MessageId,
        sent_at: u64,
        name: FileName,
        contents: Vec<u8>,
    ) -> Result<(), AckRefusal> {
        let files = self.received_files.clone();
        let kept = spawn_blocking(move || files.keep(transfer, &name, &contents))
            .await
            .unwrap_or_else(|unfinished| Err(unfinished.into()));
        match kept {
            Ok(KeptFile { path, leftover }) => {
                if let Some(leftover) = leftover {
                    (self.report)(InboxEvent::FileLeftBehind { transfer, leftover }.into());
                }
                let _attached = self.inbox.publish(ReceivedMessage {
                    id: transfer,
                    body: line_of_a_file(&from, &path),
                    from: from.as_str().to_owned(),
                    sent_at,
                    received_at: self.now_ms(),
                });
                Ok(())
            }
            Err(cause) => {
                (self.report)(InboxEvent::FileNotWritten { transfer, cause }.into());
                Err(AckRefusal::NotWritten)
            }
        }
    }
}

/// The one line by which a member learns of a file that arrived, where a message's text stands.
fn line_of_a_file(from: &LocalHandle, path: &Path) -> String {
    format!("{} sent you a file: {}", from.as_str(), path.display())
}

impl DirectHost for Arc<NodeState> {
    fn is_stopping(&self) -> bool {
        self.stop().is_some()
    }

    fn own_card(&self) -> Option<wire::WirePublicKey> {
        Some(self.own_card)
    }

    fn is_attached(&self) -> bool {
        self.attached.is_attached()
    }

    fn receive_message(&self, sender: wire::WirePublicKey, message: Message) -> bool {
        let now_ms = self.now_ms();
        let Some(from) = self.take_envelope(sender, Envelope::from(&message), now_ms) else {
            return self.is_attached();
        };
        let taking = self.taken_transfers.taking_of(sender, message.id, now_ms);
        if taking.set(Ok(())).is_err() {
            return self.is_attached();
        }
        self.inbox.publish(ReceivedMessage {
            id: message.id,
            from: from.as_str().to_owned(),
            body: message.body,
            sent_at: message.sent_at,
            received_at: now_ms,
        })
    }

    async fn receive_file(
        &self,
        sender: wire::WirePublicKey,
        file: SentFile,
    ) -> Result<bool, AckRefusal> {
        let now_ms = self.now_ms();
        let name =
            FileName::try_from(file.name.as_str()).map_err(|_no_name| AckRefusal::Refused)?;
        let from = self
            .take_envelope(sender, Envelope::from(&file), now_ms)
            .ok_or(AckRefusal::Refused)?;
        let taking = self.taken_transfers.taking_of(sender, file.id, now_ms);
        let taken = taking
            .get_or_init(|| self.keep_and_tell(from, file.id, file.sent_at, name, file.contents))
            .await;
        (*taken).map(|()| self.is_attached())
    }

    fn has_arrived(&self, sender: wire::WirePublicKey, transfer: MessageId) -> bool {
        self.taken_transfers.has(sender, transfer)
    }

    fn receive_introduce(&self, sender: wire::WirePublicKey, introduce: Introduce) -> IntroduceAck {
        let now_ms = self.now_ms();
        let effects = self
            .rows
            .change(|table| table.receive_introduce(sender, &introduce, now_ms));
        self.hand_to_loop(LoopEvent::Effects { effects });
        IntroduceAck::from(self.introduction())
    }
}

impl NodeState {
    /// The public facts this node announces now, the time it joined among them, as the bytes Presence carries.
    fn public(&self) -> Vec<u8> {
        self.own_public()
            .mapping()
            .json_of_a_session(self.joined_ms)
    }

    /// What this node says of itself, locked for one operation.
    fn own_public(&self) -> MutexGuard<'_, OwnPublic> {
        self.own_public
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Links the card in place of any linked before and wakes the loop to announce it.
    fn show_card(&self, card: LinkedCard) {
        self.own_public().link(card);
        self.card_linked.notify_one();
    }

    /// This node's introduction: the effective handle once assigned, the public mapping, the attached flag and the address.
    fn introduction(&self) -> Introduce {
        Introduce {
            v: Version::CURRENT,
            handle: self
                .own_handle
                .get()
                .map(|handle| handle.as_str().to_owned()),
            public: self.public(),
            attached: self.attached.is_attached(),
            addr: self.own_addr(),
            mac: ZERO_MAC,
        }
    }
}

/// The node's requester for the requests of one wake of its loop, handing each answer back to the loop but for a request the stop ended.
struct LoopRequests {
    state: Arc<NodeState>,
}

impl LoopRequests {
    /// Owes a Presence where an Introduce that ended told what this node says no more, since its receiver may have taken it after the Presence that told the change.
    fn owe_what_changed_since(&self, told: &Introduce) {
        if *told != self.state.introduction() {
            self.state.hand_to_loop(LoopEvent::Effects {
                effects: vec![Effect::AnnounceSelf],
            });
        }
    }
}

impl DirectRequester for LoopRequests {
    fn is_stopping(&self) -> bool {
        self.state.is_stopping()
    }

    fn introduction(&self) -> Introduce {
        self.state.introduction()
    }

    fn words_taken(&self) -> WordsTaken {
        self.state.words_taken()
    }

    fn holds_a_later_session(&self, card: wire::WirePublicKey) -> bool {
        self.state
            .rows
            .holds_a_later_session(card, self.state.now_ms())
    }

    fn hand_answer(&self, answer: DirectAnswer) {
        if let DirectAnswer::Introduce {
            told: Some(told), ..
        } = &answer
        {
            self.owe_what_changed_since(told);
        }
        if !answer
            .failure()
            .is_some_and(|failure| self.state.is_unreachable_in_a_stop(failure))
        {
            self.state.hand_to_loop(LoopEvent::Answered { answer });
        }
    }
}

/// What reaches the presence loop from the direct server and from the requests it spawned.
enum LoopEvent {
    Depart { stopped_at_ms: u64 },
    Effects { effects: Vec<Effect> },
    Answered { answer: DirectAnswer },
}

/// Whom a member asks next whether it lives.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AskedNext {
    /// The next in the round of all it lists, one a turn.
    InTurn,
    /// The next of those who stayed silent when all were asked to announce themselves.
    SilentToTheAsk,
}

/// The cards still to be asked whether they live, only ever in an order drawn from the random source, so that members which ask together do not all ask the same one first.
struct ShuffledCards(Vec<wire::WirePublicKey>);

impl ShuffledCards {
    /// No cards.
    const fn none() -> Self {
        Self(Vec::new())
    }

    /// The cards in an order drawn from the random source.
    fn drawn(
        mut cards: Vec<wire::WirePublicKey>,
        fill_random_bytes: &(dyn Fn(&mut Nonce) + Send + Sync),
    ) -> Self {
        cards.sort_by_cached_key(|_card| {
            let mut drawn = Nonce::default();
            fill_random_bytes(&mut drawn);
            drawn
        });
        Self(cards)
    }
}

/// The order in which a member asks those it lists whether they live, so that one who died is found whoever its gossip neighbors were: one a turn in a round shuffled anew at its end, and, after an ask to all, each who stayed silent.
struct LifeQuestions {
    asked_next: AskedNext,
    due: Instant,
    /// How many words were taken when the last turn began or all were asked: who told something since lives.
    heard_since: WordsTaken,
    left_in_the_round: ShuffledCards,
}

impl LifeQuestions {
    /// The questions of a member that has met nobody yet, the first a turn from now.
    fn starting_at(now: Instant, words_taken: WordsTaken) -> Self {
        Self {
            asked_next: AskedNext::InTurn,
            due: later_by(now, TURN_INTERVAL),
            heard_since: words_taken,
            left_in_the_round: ShuffledCards::none(),
        }
    }

    /// Goes on with the round a turn from now.
    fn begin_a_turn(&mut self, now: Instant, words_taken: WordsTaken) {
        self.asked_next = AskedNext::InTurn;
        self.due = later_by(now, TURN_INTERVAL);
        self.heard_since = words_taken;
    }

    /// Has each of those listed asked who stays silent to the ask that goes to all now, which takes the place of the round under way.
    fn ask_the_silent_among(
        &mut self,
        listed: ShuffledCards,
        now: Instant,
        words_taken: WordsTaken,
    ) {
        self.asked_next = AskedNext::SilentToTheAsk;
        self.due = later_by(now, ASK_ANSWERED_WITHIN);
        self.heard_since = words_taken;
        self.left_in_the_round = listed;
    }

    /// Takes the next one left in the round that is to be asked, passing over every other for this round.
    fn next_left(
        &mut self,
        is_to_be_asked: impl Fn(wire::WirePublicKey) -> bool,
    ) -> Option<wire::WirePublicKey> {
        std::iter::from_fn(|| self.left_in_the_round.0.pop()).find(|card| is_to_be_asked(*card))
    }

    /// Takes the one to be asked now, if any: the next silent to the ask, or, once none is, one a turn that was silent since the last and is no neighbor, whose link tells its end, from a new round where none is left in this one.
    fn take_next(
        &mut self,
        now: Instant,
        words_taken: WordsTaken,
        is_silent_since: impl Fn(wire::WirePublicKey, WordsTaken) -> bool,
        is_neighbor: impl Fn(wire::WirePublicKey) -> bool,
        new_round: impl FnOnce() -> ShuffledCards,
    ) -> Option<wire::WirePublicKey> {
        let heard_since = self.heard_since;
        match self.asked_next {
            AskedNext::SilentToTheAsk => {
                let next = self.next_left(|card| is_silent_since(card, heard_since));
                if next.is_some() {
                    self.due = later_by(now, NEXT_SILENT_AFTER);
                } else {
                    self.begin_a_turn(now, words_taken);
                }
                next
            }
            AskedNext::InTurn => {
                self.begin_a_turn(now, words_taken);
                let is_to_be_asked =
                    |card| !is_neighbor(card) && is_silent_since(card, heard_since);
                self.next_left(is_to_be_asked).or_else(|| {
                    self.left_in_the_round = new_round();
                    self.next_left(is_to_be_asked)
                })
            }
        }
    }
}

/// Whether the presence loop still watches the inbox's attached flag, which it stops doing once the inbox is gone.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InboxWatch {
    Watching,
    Gone,
}

/// Whether the Departure of a stop waits for the topic's first neighbor, because the topic may have had none when the stop was taken, and the seq it takes when it goes.
enum DepartureHold {
    Released,
    UntilFirstNeighbor { seq: u64 },
}

/// What woke the presence loop.
enum Wake {
    Topic(Option<Result<GossipEvent, GossipError>>),
    Loop(LoopEvent),
    AttachedChanged,
    InboxGone,
    OwnAddressChanged,
    HomeRelaysChanged(Vec<RelayStatus>),
    ObserverWaitOver,
    ReannounceDue,
    RelayLossDue,
    RelayLookDue,
    RelayLookEnded(RelayWord),
    RebindDue(RebindCause),
    LookEnded(EndedLook),
    MemberJoinDue,
    SnapshotDue,
    CardLookDue,
    CardLookEnded,
    CardLinked,
    RegistryRoundDue,
    RoundNews(RoundNews),
    OtherSessionAskDue,
    HeldDepartureDue,
    LifeQuestionDue,
}

/// What becomes of a wake while the topic has brought an event the loop has not taken: it is taken first, or after every such event, or it is dropped, since it comes again if it is still due then.
enum BesideAWaitingTopicEvent {
    GoesFirst,
    GivesWay,
    ComesDueAnew,
}

impl Wake {
    /// What becomes of the wake beside a waiting topic event, which goes before a rebind, the end of its look, the answer of a failed request, a Departure and a question whether somebody lives, each judged by when somebody was last heard or by who is a neighbor.
    fn beside_a_waiting_topic_event(&self) -> BesideAWaitingTopicEvent {
        match self {
            Self::RebindDue(_) | Self::HeldDepartureDue | Self::LifeQuestionDue => {
                BesideAWaitingTopicEvent::ComesDueAnew
            }
            Self::LookEnded(_) | Self::Loop(LoopEvent::Depart { .. }) => {
                BesideAWaitingTopicEvent::GivesWay
            }
            Self::Loop(LoopEvent::Answered { answer }) if answer.failure().is_some() => {
                BesideAWaitingTopicEvent::GivesWay
            }
            Self::Topic(_)
            | Self::Loop(LoopEvent::Effects { .. } | LoopEvent::Answered { .. })
            | Self::AttachedChanged
            | Self::InboxGone
            | Self::OwnAddressChanged
            | Self::HomeRelaysChanged(_)
            | Self::ObserverWaitOver
            | Self::ReannounceDue
            | Self::RelayLossDue
            | Self::RelayLookDue
            | Self::RelayLookEnded(_)
            | Self::MemberJoinDue
            | Self::SnapshotDue
            | Self::CardLookDue
            | Self::CardLookEnded
            | Self::CardLinked
            | Self::RegistryRoundDue
            | Self::RoundNews(_)
            | Self::OtherSessionAskDue => BesideAWaitingTopicEvent::GoesFirst,
        }
    }
}

/// The one task that owns the topic and performs every effect of the events/actions table of spec 3.8, the rebind included.
struct PresenceLoop {
    state: Arc<NodeState>,
    card_key: SecretKey,
    endpoint: NodeEndpoint,
    router: StartedRouter,
    gossip: Gossip,
    keys: NetworkKeys,
    owner: iroh::PublicKey,
    client: Arc<DirectClient>,
    topic: NetworkTopic,
    wake_that_gave_way: Option<Wake>,
    from_hosts: mpsc::UnboundedReceiver<LoopEvent>,
    attached: Attached,
    inbox: InboxWatch,
    own_addresses: Changes<EndpointAddr>,
    relay_statuses: Changes<Vec<RelayStatus>>,
    requested_handle: AnnouncedHandle,
    init: Init,
    announcer: Announcer,
    card_pace: CardPace,
    heard_requests: HeardPresenceRequests,
    doubled_key: DoubledKey,
    request_seqs: RequestSeqs,
    relay_loss: RelayLossWatch,
    relay_looks: RelayLooks,
    known_hosts: Arc<KnownHosts>,
    network_files: OperatingSystemFilesystem,
    neighbors: GossipNeighbors,
    unjudged: BTreeSet<EndpointId>,
    rebinding: Rebinding,
    registry_meeting: Option<MemberMeeting>,
    life_questions: LifeQuestions,
    departure_hold: DepartureHold,
    fill_probe_nonce: ProbeNonceSource,
    monotonic: MonotonicClock,
    report: RunRecord,
    doctor: DoctorCommand,
    snapshot_due: Instant,
}

impl PresenceLoop {
    /// Serves the endpoint and joins the topic through the known hosts, returning the loop and the receiver of the handle its init assigns, or a `NodeError` when a known host is malformed or the topic cannot be joined.
    async fn join(
        endpoint: NodeEndpoint,
        identity: Identity,
        network: Network,
        read_registry_keys: Option<ReadRegistryKeys>,
        effects: NodeEffects,
        DirectParts {
            client,
            state,
            from_hosts,
        }: DirectParts,
    ) -> Result<(Self, oneshot::Receiver<LocalHandle>), NodeError> {
        let hosts = known_host_addresses(&network.config)?;
        let seeded = seed_lookup_with_known_hosts(&endpoint, &hosts);
        let (router, gossip) = serve(&endpoint, &network.keys, &state);
        let subscribed = effects.monotonic.now();
        let silent_since = effects.monotonic.world_now();
        let topic = NetworkTopic::join(
            &gossip,
            network.keys.clone(),
            network.owner,
            hosts.iter().map(|host| host.id).collect(),
            Arc::clone(&effects.monotonic),
        )
        .await
        .map_err(NodeError::Topic)?;
        let (assigned, own_handle) = oneshot::channel();
        let own_addresses = own_address_changes(endpoint.endpoint());
        let relay_statuses = home_relay_changes(endpoint.endpoint());
        let registry_meeting = read_registry_keys.map(|read_registry_keys| {
            MemberMeeting::starting_with(RegistryMeeting::starting_at(
                subscribed,
                read_registry_keys,
                network.keys.clone(),
                network.owner,
            ))
        });
        let doubled_key =
            DoubledKey::unheard_of(state.own_card, &state.public(), &state.own_addr());
        let life_questions = LifeQuestions::starting_at(subscribed, state.words_taken());
        let presence_loop = Self {
            state,
            card_key: identity.card_key,
            endpoint,
            router,
            gossip,
            keys: network.keys,
            owner: network.owner,
            client,
            topic,
            from_hosts,
            attached: effects.inbox.attached(),
            inbox: InboxWatch::Watching,
            own_addresses,
            relay_statuses,
            requested_handle: identity.requested_handle,
            init: Init::AwaitingJoin(PendingHandle::new(assigned)),
            announcer: Announcer::default(),
            card_pace: CardPace::starting_at(subscribed),
            heard_requests: HeardPresenceRequests::default(),
            doubled_key,
            request_seqs: RequestSeqs::default(),
            relay_loss: RelayLossWatch::default(),
            relay_looks: RelayLooks::default(),
            known_hosts: Arc::new(KnownHosts::new(network.config, network.keeping)),
            network_files: effects.network_files,
            neighbors: GossipNeighbors::default(),
            unjudged: BTreeSet::new(),
            rebinding: Rebinding::new(silent_since, effects.probe_relay),
            registry_meeting,
            life_questions,
            departure_hold: DepartureHold::Released,
            wake_that_gave_way: None,
            fill_probe_nonce: effects.fill_probe_nonce,
            monotonic: effects.monotonic,
            report: effects.report,
            doctor: effects.doctor,
            snapshot_due: subscribed,
        };
        for card in seeded {
            presence_loop.record_lookup_of(&card);
        }
        Ok((presence_loop, own_handle))
    }

    /// Records the counters at start, then handles every wake until the topic closes.
    async fn run(mut self: Box<Self>) {
        self.record_state(SnapshotMoment::Start);
        loop {
            self.state
                .may_hold_a_neighbor
                .store(self.neighbors.may_hold_one(), Ordering::SeqCst);
            self.probe_the_unjudged().await;
            let wake = self.next_wake().await;
            match self.take(wake).await {
                ControlFlow::Continue(presence_loop) => self = presence_loop,
                ControlFlow::Break(()) => return,
            }
        }
    }

    /// Waits for the next wake, each that gives way to a waiting topic event coming after everything the topic has brought already.
    async fn next_wake(&mut self) -> Wake {
        let wake = match self.wake_that_gave_way.take() {
            Some(wake) => wake,
            None => self.next_event_or_deadline().await,
        };
        match wake.beside_a_waiting_topic_event() {
            BesideAWaitingTopicEvent::GoesFirst => wake,
            BesideAWaitingTopicEvent::ComesDueAnew => {
                self.waiting_topic_event().await.unwrap_or(wake)
            }
            BesideAWaitingTopicEvent::GivesWay => match self.waiting_topic_event().await {
                Some(brought) => {
                    self.wake_that_gave_way = Some(wake);
                    brought
                }
                None => wake,
            },
        }
    }

    /// The event the topic has brought and the loop has not taken, none when none waits.
    async fn waiting_topic_event(&mut self) -> Option<Wake> {
        tokio::select! {
            biased;
            event = next_recorded_gossip_event(
                &mut self.topic,
                Some((&self.state.rows, &*self.state.clock)),
                &*self.report,
            ) => Some(Wake::Topic(event)),
            () = std::future::ready(()) => None,
        }
    }

    /// Waits for the next event, change or deadline.
    async fn next_event_or_deadline(&mut self) -> Wake {
        let observer_wait_over = match &self.init {
            Init::ObserverWait { until, .. } => Some(*until),
            Init::AwaitingJoin { .. } | Init::Done => None,
        };
        let relay_loss_due = self.relay_loss.next_deadline();
        let relay_look_due = self.relay_look_due();
        let next_rebind = self.next_rebind();
        let member_join_due = self.rebinding.next_ask();
        let registry_round_due = self.registry_round_due();
        let linked_card = self.state.own_public().linked();
        let card_look_due = linked_card.is_some().then(|| self.card_pace.look_due());
        let other_session_ask_due = self.doubled_key.ask_due();
        let is_held_departure_due = self.is_held_departure_due();
        let life_question_due = self.may_ask_who_lives().then_some(self.life_questions.due);
        tokio::select! {
            event = next_recorded_gossip_event(
                &mut self.topic,
                Some((&self.state.rows, &*self.state.clock)),
                &*self.report,
            ) => Wake::Topic(event),
            Some(event) = self.from_hosts.recv() => Wake::Loop(event),
            changed = self.attached.changed(), if self.inbox == InboxWatch::Watching => match changed {
                Ok(_) => Wake::AttachedChanged,
                Err(_) => Wake::InboxGone,
            },
            Some(_) = self.own_addresses.next() => Wake::OwnAddressChanged,
            Some(statuses) = self.relay_statuses.next() => Wake::HomeRelaysChanged(statuses),
            () = deadline_reached(&*self.monotonic, observer_wait_over) => Wake::ObserverWaitOver,
            () = deadline_reached(&*self.monotonic, self.announcer.put_off_until()) => Wake::ReannounceDue,
            () = deadline_reached(&*self.monotonic, relay_loss_due) => Wake::RelayLossDue,
            () = deadline_reached(&*self.monotonic, relay_look_due) => Wake::RelayLookDue,
            word = self.relay_looks.next_ended() => Wake::RelayLookEnded(word),
            cause = rebind_cause_once_due(&*self.monotonic, next_rebind) => Wake::RebindDue(cause),
            look = self.rebinding.look_ended() => Wake::LookEnded(look),
            () = deadline_reached(&*self.monotonic, member_join_due) => Wake::MemberJoinDue,
            () = self.monotonic.reached(self.snapshot_due) => Wake::SnapshotDue,
            () = deadline_reached(&*self.monotonic, card_look_due) => Wake::CardLookDue,
            () = look_ended(linked_card.as_ref()) => Wake::CardLookEnded,
            () = self.state.card_linked.notified() => Wake::CardLinked,
            () = deadline_reached(&*self.monotonic, registry_round_due) => Wake::RegistryRoundDue,
            () = deadline_reached(&*self.monotonic, other_session_ask_due) => Wake::OtherSessionAskDue,
            () = std::future::ready(()), if is_held_departure_due => Wake::HeldDepartureDue,
            () = deadline_reached(&*self.monotonic, life_question_due) => Wake::LifeQuestionDue,
            news = news_of_the_round(self.registry_meeting.as_mut().map(|meeting| &mut meeting.rounds)) => Wake::RoundNews(news),
        }
    }

    /// Acts on one wake and goes on as the loop it leaves, stopping once the topic has closed or a rebind left no endpoint or topic.
    async fn take(mut self: Box<Self>, wake: Wake) -> ControlFlow<(), Box<Self>> {
        match wake {
            Wake::Topic(None) => {
                (self.report)(crate::event::GossipEvent::TopicClosed.into());
                return ControlFlow::Break(());
            }
            Wake::Topic(Some(Err(failure))) => {
                match &failure {
                    GossipError::Lagged => {
                        self.neighbors.topic_lagged();
                        self.bring_the_registry_round_forward();
                    }
                    GossipError::Seal(_) | GossipError::Topic(_) => {}
                }
                (self.report)(crate::event::GossipEvent::TopicFailed(failure).into());
            }
            Wake::Topic(Some(Ok(event))) => {
                self.take_gossip_event(event).await;
                if self.state.is_superseded() {
                    return ControlFlow::Break(());
                }
            }
            Wake::Loop(event) => self.take_loop_event(event).await,
            Wake::AttachedChanged => self.announce_presence().await,
            Wake::InboxGone => self.inbox = InboxWatch::Gone,
            Wake::OwnAddressChanged => {
                self.known_hosts.own_address_changed(self.monotonic.now());
                self.reconsider_announcement().await;
            }
            Wake::HomeRelaysChanged(statuses) => {
                self.endpoint.record_home_relays(&statuses);
                self.relay_loss
                    .observe(&home_relays(&statuses), self.monotonic.now());
                self.reconsider_announcement().await;
            }
            Wake::ObserverWaitOver => self.advance_init(InitEvent::ObserverWaitOver).await,
            Wake::ReannounceDue => {
                self.announcer.end_put_off();
                self.reconsider_announcement().await;
            }
            Wake::RelayLossDue => self.take_lost_relays().await,
            Wake::RelayLookDue => self.begin_due_relay_looks(),
            Wake::RelayLookEnded(word) => self.take_the_word_of_a_look(word).await,
            Wake::RebindDue(cause) => return self.rebind(cause).await,
            Wake::LookEnded(look) => return self.take_look(look).await,
            Wake::MemberJoinDue => self.ask_members_to_join().await,
            Wake::SnapshotDue => self.record_state(SnapshotMoment::Interval),
            Wake::CardLookDue => self.begin_look_at_card().await,
            Wake::CardLookEnded | Wake::CardLinked => self.announce_a_new_card().await,
            Wake::RegistryRoundDue => self.start_registry_round(),
            Wake::RoundNews(news) => self.take_round_news(news).await,
            Wake::OtherSessionAskDue => {
                self.doubled_key.asked();
                self.request_presence().await;
            }
            Wake::HeldDepartureDue => self.broadcast_held_departure().await,
            Wake::LifeQuestionDue => self.ask_whether_the_next_lives().await,
        }
        ControlFlow::Continue(self)
    }

    /// Applies the rows of spec 3.8 a topic event triggers: join, join timeout, neighbor up or down, payload.
    async fn take_gossip_event(&mut self, event: GossipEvent) {
        let now_ms = self.state.now_ms();
        match event {
            GossipEvent::Joined => self.take_joined().await,
            GossipEvent::JoinTimedOut => self.take_join_timeout().await,
            GossipEvent::NeighborUp(node) => {
                let was_cut_off = self.neighbors.up(node);
                if was_cut_off {
                    self.catch_up_after_a_separation().await;
                }
                self.introduce_to_met(node).await;
            }
            GossipEvent::NeighborDown(node) => {
                self.neighbors.down(node);
                self.forget_meeting(node);
                self.bring_the_registry_round_forward();
                let effects = self.state.rows.take_neighbor_down(node, now_ms);
                self.perform(effects).await;
            }
            GossipEvent::Payload(payload) => {
                self.rebinding.heard(&payload, self.monotonic.world_now());
                let heard = self.doubled_key.hears(&payload, self.monotonic.now());
                self.take_payload(*payload, now_ms).await;
                self.act_on_another_session(heard).await;
            }
        }
    }

    /// Leaves the network to a successor that lives, ends a stop's farewell at a successor's word, and shows this session to one that gives way to it.
    async fn act_on_another_session(&mut self, heard: HeardOfAnother) {
        match heard {
            HeardOfAnother::ALivingSuccessor(successor) => {
                if self.state.give_way_to_the_successor() {
                    self.leave_to(successor).await;
                }
            }
            HeardOfAnother::ASuccessorsWord => self.state.note_the_successor_of_a_stop(),
            HeardOfAnother::GivingWay => self.owe_presence(OwedTo::EarlierSession).await,
            HeardOfAnother::Nothing => {}
        }
    }

    /// Leaves the network to the successor without a Departure, which would be the successor's: assigns the handle an unfinished start waits for, records the leaving, and closes every connection with the endpoint.
    async fn leave_to(&mut self, successor: LivingSuccessor) {
        (self.report)(
            ProcessEvent::Superseded {
                joined_ms: self.state.joined_ms,
                successor_joined_ms: successor.joined_ms,
                heard_over: successor.heard_over,
            }
            .into(),
        );
        match std::mem::replace(&mut self.init, Init::Done) {
            Init::AwaitingJoin(pending) | Init::ObserverWait { pending, .. } => {
                let (assigned, _held_introduces) = pending.into_parts();
                self.assign_own_handle(assigned);
            }
            Init::Done => {}
        }
        self.client.drop_all_held_connections();
        self.close_endpoint().await;
    }

    /// Asks every member to announce itself at every join, then starts the observer wait at the first join, announces at every later join, and starts the member join wait after a rebind's.
    async fn take_joined(&mut self) {
        self.rebinding.joined(self.monotonic.now());
        self.known_hosts.listen_from(self.monotonic.world_now());
        self.request_presence().await;
        self.advance_init(InitEvent::Joined {
            at: self.monotonic.now(),
        })
        .await;
    }

    /// Broadcasts a request that every member announce itself, signed by this node's card with a seq above its last request's, after which each it lists that stays silent is asked whether it lives, unless this node is stopping.
    async fn request_presence(&mut self) {
        if self.state.is_stopping() {
            return;
        }
        let now_ms = self.state.now_ms();
        self.life_questions.ask_the_silent_among(
            ShuffledCards::drawn(self.state.rows.cards_here(now_ms), &*self.fill_probe_nonce),
            self.monotonic.now(),
            self.state.rows.everybody_is_asked(),
        );
        let seq = self.request_seqs.advance(now_ms);
        self.broadcast(presence_request(self.state.own_card, seq))
            .await;
    }

    /// Whether this member may ask another whether it lives: it neither stops nor has left to a later session of its key, and no rebind is about to take its endpoint.
    fn may_ask_who_lives(&self) -> bool {
        self.state.ending.get().is_none() && !self.is_rebind_due()
    }

    /// Probes the next member to be asked whether it lives, if one is.
    async fn ask_whether_the_next_lives(&mut self) {
        if !self.may_ask_who_lives() {
            return;
        }
        let now_ms = self.state.now_ms();
        let rows = &self.state.rows;
        let next = self.life_questions.take_next(
            self.monotonic.now(),
            rows.words_taken(),
            |card, since| rows.read(|table| table.is_here_and_silent_since(card, since, now_ms)),
            |card| {
                endpoint_id(&card).is_some_and(|node| self.neighbors.hold_since_the_last_lag(node))
            },
            || ShuffledCards::drawn(rows.cards_here(now_ms), &*self.fill_probe_nonce),
        );
        self.perform(next.map(Effect::SendProbe).into_iter().collect())
            .await;
    }

    /// Asks every member to announce itself and announces this one, once this node is one again with a part of the network that neither its last ask nor its last Presence reached.
    async fn catch_up_after_a_separation(&mut self) {
        self.request_presence().await;
        self.announce_presence().await;
    }

    /// Assigns the handle against the table as it stands when the first join gains no neighbor, and has a join that gains none end in a rebind when this member may rebind then.
    async fn take_join_timeout(&mut self) {
        if self.may_rebind() {
            self.rebinding.join_timed_out(self.monotonic.world_now());
        }
        self.advance_init(InitEvent::JoinTimedOut).await;
    }

    /// Moves init on by the event and does what that step asks: assigns the handle, announces, or both in that order, then sends the Introduces init held.
    async fn advance_init(&mut self, event: InitEvent) {
        let (init, action) = std::mem::replace(&mut self.init, Init::Done).after(event);
        self.init = init;
        match action {
            None => {}
            Some(InitAction::Announce) => self.announce_presence().await,
            Some(InitAction::AssignHandle(pending)) => {
                let (assigned, held_introduces) = pending.into_parts();
                self.assign_own_handle(assigned);
                self.introduce_to(held_introduces);
            }
            Some(InitAction::AssignHandleThenAnnounce(pending)) => {
                let (assigned, held_introduces) = pending.into_parts();
                self.assign_own_handle(assigned);
                self.announce_presence().await;
                self.introduce_to(held_introduces);
            }
        }
    }

    /// Introduces this node to the cards in their order, in one task.
    fn introduce_to(&self, cards: Vec<wire::WirePublicKey>) {
        self.send_requests(
            cards
                .into_iter()
                .map(DirectRequest::SendIntroduce)
                .collect(),
        );
    }

    /// Sends the direct requests in their order, in one task.
    fn send_requests(&self, requests: Vec<DirectRequest>) {
        #[cfg(test)]
        self.state
            .rows
            .note_direct_exchanges(requests.iter().filter_map(DirectRequest::made));
        let requester = LoopRequests {
            state: Arc::clone(&self.state),
        };
        send_in_background(requester, &self.client, requests);
    }

    /// Assigns this node's effective handle against the table and hands it to init.
    fn assign_own_handle(&self, assigned: oneshot::Sender<LocalHandle>) {
        let now_ms = self.state.now_ms();
        let own_handle = self
            .state
            .rows
            .change(|table| table.assign_own_handle(&self.requested_handle, now_ms));
        drop(self.state.own_handle.set(own_handle.clone()));
        drop(assigned.send(own_handle));
    }

    /// Applies the row of spec 3.8 for a verified payload: Presence, Departure, Unreachable or Infrastructure, answering a Departure of this node's own card, which another session of it sent, with a Presence, since the others now list the card as gone.
    async fn take_payload(&mut self, payload: OpenedPayload, now_ms: u64) {
        match payload {
            OpenedPayload::Presence(presence) => {
                let effects = self.state.rows.take_presence(&presence, now_ms);
                self.perform(effects).await;
            }
            OpenedPayload::Departure(departure) => {
                let effects = self.state.rows.take_departure(&departure, now_ms);
                self.perform(effects).await;
                if departure.card == self.state.own_card {
                    self.announcer
                        .heard_departure_of_another_session(departure.seq);
                    self.announce_presence().await;
                }
            }
            OpenedPayload::Unreachable(report) if report.card == self.state.own_card => {
                let admitted = rumor_admission(report.ts, self.announcer.last_seq(), now_ms);
                self.record_admission(report.facts(), admitted, now_ms);
                if admitted.is_ok() {
                    self.announce_presence().await;
                }
            }
            OpenedPayload::Unreachable(report) => {
                self.state.rows.take_unreachable(&report, now_ms);
            }
            OpenedPayload::Infrastructure(record) => {
                let ends_a_silence = self.known_hosts.take_infrastructure(
                    &record,
                    now_ms,
                    &self.endpoint,
                    &SavesWith {
                        files: &self.network_files,
                        monotonic: &self.monotonic,
                        report: &self.report,
                    },
                );
                self.have_the_relay_map_follow_the_hosts().await;
                if ends_a_silence {
                    self.catch_up_after_a_separation().await;
                }
            }
            OpenedPayload::PresenceRequest(request) => {
                self.answer_presence_request(&request, now_ms).await;
            }
        }
    }

    /// Owes a Presence for a request within the announcement max age and above its requester's last seq, recording whether the request was taken.
    async fn answer_presence_request(&mut self, request: &PresenceRequest, now_ms: u64) {
        let admitted = self.heard_requests.admit(request, now_ms);
        self.record_admission(request.facts(), admitted, now_ms);
        if admitted.is_ok() {
            self.owe_presence(OwedTo::Askers).await;
        }
    }

    /// Records what the lookup entry of `card` now holds, naming the card by the handle the table holds for it: how many direct addresses and whether a relay, never where.
    fn record_lookup_of(&self, card: &wire::WirePublicKey) {
        let now_ms = self.state.now_ms();
        let handle = self.state.rows.read(|table| table.handle_of(*card, now_ms));
        if let Some(event) = lookup_replaced_event(&self.endpoint, card, handle) {
            (self.report)(event);
        }
    }

    /// Records whether a received payload was taken or dropped by the rule named, naming its signer by the handle the table holds for it, if any.
    fn record_admission(
        &self,
        facts: PayloadFacts,
        admission: Result<(), PayloadDropRule>,
        now_ms: u64,
    ) {
        (self.report)(named_admission_record(
            Some((&self.state.rows, now_ms)),
            facts,
            admission.err(),
        ));
    }

    /// Applies the effects the direct server handed over and the answer of each request this node sent.
    async fn take_loop_event(&mut self, event: LoopEvent) {
        let now_ms = self.state.now_ms();
        match event {
            LoopEvent::Depart { stopped_at_ms } => self.depart(stopped_at_ms).await,
            LoopEvent::Effects { effects } => self.perform(effects).await,
            LoopEvent::Answered { answer } => {
                if answer.failure().is_some() && self.is_rebind_due() {
                    self.leave_unjudged(&answer);
                    return;
                }
                #[cfg(test)]
                let answered = answer.answered();
                if let Some(record) = answer.failure_record() {
                    (self.report)(record);
                }
                if let DirectAnswer::Introduce {
                    card,
                    answer: Err(_),
                    ..
                } = &answer
                    && let Some(node) = endpoint_id(card)
                {
                    self.forget_meeting(node);
                }
                let effects = self.state.rows.take_direct_answer(answer, now_ms);
                self.perform(effects).await;
                #[cfg(test)]
                self.state.rows.note_direct_exchanges([answered]);
            }
        }
    }

    /// Leaves it open whether the peer of a failed request is there, until a probe tells once no rebind is due, and hands the loop the question that awaited the end of a failed one.
    fn leave_unjudged(&mut self, failed: &DirectAnswer) {
        self.unjudged.extend(endpoint_id(failed.card()));
        let effects = self
            .state
            .rows
            .take_unjudged_failure(failed, self.state.now_ms());
        if !effects.is_empty() {
            self.state.hand_to_loop(LoopEvent::Effects { effects });
        }
        #[cfg(test)]
        self.state.rows.note_direct_exchanges([failed.answered()]);
    }

    /// Probes each node whose failed request or lost neighborhood a rebind kept this member from judging, once no rebind is due.
    async fn probe_the_unjudged(&mut self) {
        if self.is_rebind_due() {
            return;
        }
        let now_ms = self.state.now_ms();
        for node in std::mem::take(&mut self.unjudged) {
            let effects = self.state.rows.take_neighbor_down(node, now_ms);
            self.perform(effects).await;
        }
    }

    /// Performs the effects: lookup and broadcast here, direct requests in one task in their order, each Introduce held while init has not assigned the handle.
    async fn perform(&mut self, effects: Vec<Effect>) {
        let mut requests = Vec::new();
        for effect in effects {
            match effect {
                Effect::ReplaceLookupEntry { card, addr } => {
                    replace_lookup_entry(&self.endpoint, &card, &addr);
                    self.record_lookup_of(&card);
                }
                Effect::BroadcastUnreachable(card) => self.broadcast_unreachable(card).await,
                Effect::RequestPresence => self.request_presence().await,
                Effect::AnnounceSelf => self.owe_presence(OwedTo::CardThatLostSight).await,
                Effect::DropHeldConnection(card) => {
                    requests.push(DirectRequest::DropHeldConnection(card));
                }
                Effect::SendIntroduce(card) => requests.extend(
                    self.init
                        .introduce_now_or_hold(card)
                        .map(DirectRequest::SendIntroduce),
                ),
                Effect::SendProbe(card) => {
                    let mut nonce = Nonce::default();
                    (self.fill_probe_nonce)(&mut nonce);
                    requests.push(DirectRequest::SendProbe(card, nonce));
                }
            }
        }
        self.send_requests(requests);
    }

    /// Ends every look under way and dials no card of the registry any more, says that this session departs, or ends the farewell at once where a later session of its key was heard, since the card stays, and records the stop's counters.
    async fn depart(&mut self, stopped_at_ms: u64) {
        self.registry_meeting = None;
        self.rebinding.end_look();
        self.relay_looks = RelayLooks::default();
        if self.doubled_key.has_heard_a_later_one() {
            self.state.note_the_successor_of_a_stop();
        } else {
            self.say_departure(stopped_at_ms).await;
        }
        self.record_state(SnapshotMoment::Stop);
    }

    /// Broadcasts the Departure, its seq from the moment the stop was taken, when the topic may hold a neighbor, and holds it for the first neighbor otherwise.
    async fn say_departure(&mut self, stopped_at_ms: u64) {
        let seq = self.announcer.next_seq(stopped_at_ms);
        if self.neighbors.may_hold_one() {
            self.broadcast_departure(seq).await;
        } else {
            self.departure_hold = DepartureHold::UntilFirstNeighbor { seq };
        }
    }

    /// Whether the topic may hold a neighbor for the Departure a stop held back, before the departure wait is over.
    fn is_held_departure_due(&self) -> bool {
        match self.departure_hold {
            DepartureHold::UntilFirstNeighbor { .. } => {
                self.neighbors.may_hold_one() && !self.state.is_departure_wait_over()
            }
            DepartureHold::Released => false,
        }
    }

    /// Broadcasts the Departure the stop held for the topic's first neighbor, once.
    async fn broadcast_held_departure(&mut self) {
        match std::mem::replace(&mut self.departure_hold, DepartureHold::Released) {
            DepartureHold::UntilFirstNeighbor { seq } => self.broadcast_departure(seq).await,
            DepartureHold::Released => {}
        }
    }

    /// Broadcasts this node's Departure with the seq.
    async fn broadcast_departure(&mut self, seq: u64) {
        self.broadcast(Payload::Departure(Departure {
            v: Version::CURRENT,
            card: self.state.own_card,
            seq,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        }))
        .await;
    }

    /// Records the socket and gossip counters at the moment, and takes the next snapshot the state snapshot interval later.
    fn record_state(&mut self, moment: SnapshotMoment) {
        self.snapshot_due = snapshot_due_after(self.monotonic.now());
        record_counters(
            moment,
            self.endpoint.endpoint(),
            &self.gossip,
            &*self.report,
        );
    }

    /// Begins a look at the linked card's file, whose end wakes the loop, or announces what the looks before found where one is still under way.
    async fn begin_look_at_card(&mut self) {
        self.card_pace.looked(self.monotonic.now());
        let linked_card = self.state.own_public().linked();
        if linked_card.and_then(|card| card.begin_look()).is_none() {
            self.announce_a_new_card().await;
        }
    }

    /// Whether the linked card has a state that has not gone out yet and may go out now.
    fn has_a_card_to_let_out(&self) -> bool {
        self.card_pace.lets_a_new_card_out(self.monotonic.now())
            && self.state.own_public().holds_a_new_card()
    }

    /// Announces a new state of the linked card once it may go out, and leaves it to the next look until then.
    async fn announce_a_new_card(&mut self) {
        if self.has_a_card_to_let_out() {
            self.announce_presence().await;
        }
    }

    /// Lets a new state of the linked card into what this node says of itself, once it may go out.
    fn let_a_new_card_out(&mut self) {
        if self.has_a_card_to_let_out() {
            self.state.own_public().let_the_card_out();
            self.card_pace.went_out(self.monotonic.now());
        }
    }

    /// Broadcasts this node's Presence with the next seq, once its handle is assigned and before any Departure.
    async fn announce_presence(&mut self) {
        let Some(own_handle) = self.state.own_handle.get().cloned() else {
            return;
        };
        if self.state.is_stopping() {
            return;
        }
        self.let_a_new_card_out();
        let addr = self.state.own_addr();
        let seq = self.announcer.next_seq(self.state.now_ms());
        let presence = Payload::Presence(Presence {
            v: Version::CURRENT,
            card: self.state.own_card,
            handle: own_handle.as_str().to_owned(),
            public: self.state.public(),
            attached: self.state.attached.is_attached(),
            addr: addr.clone(),
            seq,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        });
        self.announcer.record(seq, addr, self.monotonic.now());
        self.broadcast(presence).await;
    }

    /// Broadcasts that the card is unreachable, as observed now by this node.
    async fn broadcast_unreachable(&mut self, card: wire::WirePublicKey) {
        let report = Payload::Unreachable(Unreachable {
            v: Version::CURRENT,
            card,
            reporter: self.state.own_card,
            ts: self.state.now_ms(),
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        });
        self.broadcast(report).await;
    }

    /// Signs and broadcasts the payload under the card key, recording its kind and stamp once sent and a failure otherwise.
    async fn broadcast(&mut self, payload: Payload) {
        self.doubled_key.sends(&payload, self.monotonic.now());
        broadcast_recording_outcome(&self.topic, &self.card_key, payload, &*self.report).await;
    }

    /// Owes a Presence, which goes out now or as soon as it falls due.
    async fn owe_presence(&mut self, to: OwedTo) {
        self.announcer.owe_presence(to, self.monotonic.now());
        self.reconsider_announcement().await;
    }

    /// Announces a changed address or a Presence owed now, or once it falls due.
    async fn reconsider_announcement(&mut self) {
        let now = self.monotonic.now();
        match self.announcer.reannounce_step(&self.state.own_addr(), now) {
            ReannounceStep::Unchanged => {}
            ReannounceStep::AnnounceNow => self.announce_presence().await,
            ReannounceStep::AnnounceAt(due) => self.put_off_announcement_until(due, now),
        }
    }

    /// Takes the re-announce wake to `due`, recording the put-off once, when it moves the wake.
    fn put_off_announcement_until(&mut self, due: Instant, now: Instant) {
        if self.announcer.put_off_to_telling_if_moved(due) {
            (self.report)(
                crate::event::GossipEvent::PresenceDeferred {
                    deferred_ms: milliseconds_between(now, due),
                }
                .into(),
            );
        }
    }

    /// Takes every home relay still disconnected the relay-loss wait after it was lost for down, which the relay map follows.
    async fn take_lost_relays(&mut self) {
        let statuses = self.endpoint.endpoint().home_relay_status().get();
        let now = self.monotonic.now();
        let lost = self.relay_loss.lost_relays(&home_relays(&statuses), now);
        self.judge_the_relays_by(lost);
        self.have_the_relay_map_follow_the_hosts().await;
    }

    /// Has the relay map hold the relay of every known host whose relay is in use, and no other.
    async fn have_the_relay_map_follow_the_hosts(&self) {
        self.endpoint
            .hold_relays_in_use(&self.known_hosts.relays())
            .await;
    }

    /// When a relay that is down is looked at next beside the loop, never while the look before a rebind asks every relay nor once a stop has begun.
    fn relay_look_due(&self) -> Option<Instant> {
        if self.state.is_stopping() || self.rebinding.is_looking() {
            None
        } else {
            self.known_hosts
                .next_look_due(|relay| self.relay_looks.is_looked_at(relay))
        }
    }
}

/// A request from the requester's card that every member announce itself, carrying the seq; the broadcast signs and macs it.
pub const fn presence_request(requester: wire::WirePublicKey, seq: u64) -> Payload {
    Payload::PresenceRequest(PresenceRequest {
        v: Version::CURRENT,
        requester,
        seq,
        mac: ZERO_MAC,
        sig: ZERO_SIGNATURE,
    })
}

/// The whole milliseconds from `earlier` to `later`, none when `later` is not after `earlier`.
fn milliseconds_between(earlier: Instant, later: Instant) -> u64 {
    u64::try_from(later.saturating_duration_since(earlier).as_millis()).unwrap_or(u64::MAX)
}

/// When a node of any kind next records its counters after `now`, so its events file is written at least every state snapshot interval.
pub fn snapshot_due_after(now: Instant) -> Instant {
    later_by(now, STATE_SNAPSHOT_INTERVAL)
}

/// Records the counters iroh keeps for the endpoint's socket and for the gossip at the moment.
pub fn record_counters(
    moment: SnapshotMoment,
    endpoint: &BoundEndpoint,
    gossip: &Gossip,
    report: &(dyn Fn(Event) + Send + Sync),
) {
    let snapshot = CounterSnapshot::read(moment, endpoint.socket_metrics(), gossip.metrics());
    report(crate::event::StateEvent::Counters(snapshot).into());
}

/// Waits until a look at the linked card's file has ended, or forever when none is linked.
async fn look_ended(linked_card: Option<&LinkedCard>) {
    match linked_card {
        Some(card) => card.look_ended().await,
        None => std::future::pending().await,
    }
}

/// Waits until the world's time is at the instant the rebind is due and answers why, or forever when none is.
async fn rebind_cause_once_due(
    clock: &dyn MonotonicTime,
    next_rebind: Option<(WorldInstant, RebindCause)>,
) -> RebindCause {
    match next_rebind {
        Some((due, cause)) => {
            clock.world_reached(due).await;
            cause
        }
        None => std::future::pending().await,
    }
}

#[path = "gossip_neighbors.rs"]
mod gossip_neighbors;
#[path = "kept_members.rs"]
mod kept_members;
#[path = "rebind.rs"]
mod rebind;
#[path = "registry_meeting.rs"]
mod registry_meeting;

#[cfg(test)]
#[path = "presence_events_tests.rs"]
mod events_tests;

#[cfg(test)]
pub(super) mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::ffi::OsString;
    use std::num::NonZeroU64;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use iroh::endpoint::{Connection, RecvStream, SendStream, VarInt};
    use iroh::{EndpointId, RelayUrl, TransportAddr};
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::clock::{MILLIS_PER_SECOND, RuntimeClock, later_by};
    use crate::config::{Host, HostOrigin, NetworkConfig};
    use crate::crypto::{KEY_LEN, NetworkKeys, NetworkSecret};
    use crate::datagram_sender::came_from_one_of;
    use crate::dirs::{CardsDirectoryOverride, Directories, OperatingSystemFilesystem};
    use crate::event::{DirectEvent, Event};
    use crate::handle::AnnouncedHandle;
    use crate::inbox::socket::{InboxSocket, ProcessTable};
    use crate::keys::render_public_key;
    #[cfg(feature = "relay")]
    use crate::net::direct::tests::local_relay;
    use crate::net::direct::tests::{
        BUILT_PATH_ANSWERED_WITHIN, INTERVAL_MOMENT, INTERVAL_SNAPSHOT_WITHIN, PAYLOAD_ACCEPTED,
        SPEC_CONNECT_TIMEOUT, SPEC_DEAF_TIMEOUT, SPEC_PROBE_TIMEOUT, SPEC_STATE_SNAPSHOT_INTERVAL,
        STATE_COUNTERS, ScriptedServer, closed_within_the_documented_latency,
        connections_open_with, recorded_until_introduce_sent_to, register_recording_to,
        streams_taken_by, was_taken_at,
    };
    use crate::net::direct::{GONE_PROCESS_SILENCE, HEARING_SAMPLE_INTERVAL};
    use crate::net::endpoint::tests::fed_address_looked_up;
    use crate::net::endpoint::{NodeEndpoint, TransportRecord};
    use crate::net::gossip::tests::{SPEC_JOIN_TIMEOUT, event_where};
    use crate::net::placement::EndpointPlacement;
    use crate::net::way_to_relays::WayOut;
    use crate::node::direct_requests::{DirectContact, DirectOutcome};
    use crate::node::doubled_key::tests::SHOWN_AGAIN_AFTER;
    use crate::node::known_hosts::tests::opened_record;
    use crate::node::peer_rows::ANY_DIRECT_ANSWER_WITHIN;
    use crate::node::presence::registry_meeting::tests::{NEIGHBOR_WAIT, told_of};
    #[cfg(feature = "relay")]
    use crate::node::relay_loss::RelaySaying;
    #[cfg(feature = "relay")]
    use crate::node::relay_loss::tests::word_on;
    use crate::peers::Status;
    use crate::seeded_draws::Draws;
    use crate::session_keys::{KeyLocks, TakenKey};
    use crate::shown_card::tests::{
        CARD_NAME, CHANGED_AT, CHANGED_AT_AS_TOLD_HERE, CardDirectory, HeldDisk, test_zone,
        write_changed_at,
    };
    use crate::shown_card::{CardFault, CardOfAMember};
    use crate::test_clocks::{ShiftedClock, StandingClock};
    #[cfg(feature = "relay")]
    use crate::test_relays::RelayBehindAPort;
    use crate::test_relays::{answered_by, every_relay_answers};
    use crate::test_vanished::Vanished;
    use crate::test_waits::{
        LOOPBACK_ANY_PORT, OrFailTheTest, PROBE_NONCE, RecordedEvent, StandingDisk, TOPIC_JOINED,
        WaitMissed, answered_at_once, answered_within, events_kept, first_heard_from,
        first_waiting_from, found_within, next_recorded, next_recorded_described,
        next_recorded_meeting, record_dropping_every_event, recorded_events, recorded_until,
        run_with_one_blocking_thread, secret_key, short_id_field, unexpectedly_found_within,
        wall_clock_ms,
    };
    use crate::wire::{Infrastructure, SignatureBytes};
    use estafette_private_entry::remove_file_if_present;
    use estafette_trace::Variable;

    const NETWORK_SECRET: [u8; KEY_LEN] = [33; KEY_LEN];
    pub(in crate::node) const OWNER_SEED: u8 = 60;
    pub(in crate::node) const FIRST_SEED: u8 = 61;
    pub(in crate::node) const SECOND_SEED: u8 = 62;
    pub(in crate::node) const FIRST_HANDLE: &str = "amy";
    pub(in crate::node) const SECOND_HANDLE: &str = "bob";
    pub(in crate::node) const FIRST_PUBLIC: &[u8] = br#"{"role":"first"}"#;
    pub(in crate::node) const SECOND_PUBLIC: &[u8] = br#"{"role":"second"}"#;
    const UNREACHABLE_RELAY: &str = "https://relay.estafette.invalid/";
    const SPEC_JOIN_TIMEOUT_PLUS_OBSERVER_WAIT: Duration =
        SPEC_JOIN_TIMEOUT.saturating_add(SPEC_OBSERVER_WAIT);
    pub(in crate::node) const NETWORK_FILE_NAME: &str = "network.toml";
    const NOT_A_KEY: &str = "not a key";
    /// A third of the observer wait, the span in which a handle is assigned once the handed clock reads the wait.
    const ASSIGNED_ONCE_THE_CLOCK_READS_THE_WAIT_WITHIN: Duration = Duration::from_millis(1000);
    pub(in crate::node) const SPEC_OBSERVER_WAIT: Duration = Duration::from_millis(3000);
    #[cfg(feature = "relay")]
    const HOME_RELAY_STATUS_WITHIN: Duration = Duration::from_secs(10);
    #[cfg(feature = "relay")]
    const RELAY_LOSS_REMOVAL_SLACK: Duration = Duration::from_millis(1500);
    const NODE_TESTS_AT_ONCE_ON_GITHUBS_RUNNER: std::num::NonZeroUsize =
        std::num::NonZeroUsize::new(2).unwrap();
    const INBOX_FRAME_WAIT: Duration = Duration::from_secs(2);
    const MESSAGE_ID: crate::wire::MessageId = [
        0x01, 0x8f, 0x3a, 0x7c, 0x00, 0x00, 0x70, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x2a,
    ];
    const MESSAGE_ID_TEXT: &str = "018f3a7c-0000-7000-8000-00000000002a";
    const MESSAGE_SENT_AT: u64 = 1_700_000_123_456;
    const MESSAGE_BODY: &str = "a message before any presence";
    pub(in crate::node) const INTRODUCE_ROUND_TRIP: Duration = Duration::from_millis(1500);
    pub(in crate::node) const THIRD_SEED: u8 = 63;
    pub(in crate::node) const THIRD_HANDLE: &str = "cal";
    pub(in crate::node) const THIRD_PUBLIC: &[u8] = br#"{"role":"third"}"#;
    pub(in crate::node) const SECOND_EFFECTIVE_FIRST_HANDLE: &str = "amy-2";
    pub(in crate::node) const WITNESS_SEED: u8 = 70;
    pub(in crate::node) const WITNESS_PUBLIC: &[u8] = br#"{"role":"witness"}"#;
    /// The longest a witness takes for each step of its start: to bind its endpoint, to join the topic, to meet its neighbor there.
    const WITNESS_JOIN_WAIT: Duration = Duration::from_secs(8);
    pub(in crate::node) const MARKER_SEED: u8 = 80;
    pub(in crate::node) const SECOND_MARKER_SEED: u8 = 81;
    pub(in crate::node) const MARKER_HANDLE: &str = "mark";
    pub(in crate::node) const SECOND_EFFECTIVE_MARKER_HANDLE: &str = "mark-2";
    pub(in crate::node) const MARKER_PUBLIC: &[u8] = br#"{"role":"marker"}"#;
    pub(in crate::node) const REPLAYED_PUBLIC: &[u8] = br#"{"role":"replayed"}"#;
    pub(in crate::node) const PAYLOAD_WAIT: Duration = Duration::from_secs(3);
    pub(in crate::node) const MOVED_HOST_RELAY: &str =
        "https://relay-moved-host.estafette.invalid/";
    pub(in crate::node) const NOT_AN_ANNOUNCED_HANDLE: &str = "Bob";
    const LATER_MESSAGE_BODY: &str = "a message under the announced handle";
    const MISMATCHED_MESSAGE_BODY: &str = "a message under a handle that does not match";
    const IMPOSTOR_HANDLE: &str = "imp";
    pub(in crate::node) const HOST_SEED: u8 = 90;
    const REPLAY_DIRECT_ADDRESS: &str = "203.0.113.9:4433";
    const ADDRESS_GAINED_BY_THE_MOVE: &str = "203.0.113.11:4433";
    pub(in crate::node) const SECOND_HOST_SEED: u8 = 91;
    const THIRD_HOST_SEED: u8 = 92;
    pub(in crate::node) const HOST_RELAY: &str = "https://relay-host.estafette.invalid/";
    pub(in crate::node) const SECOND_HOST_RELAY: &str =
        "https://relay-second-host.estafette.invalid/";
    const THIRD_HOST_RELAY: &str = "https://relay-third-host.estafette.invalid/";
    const SPEC_HOST_ADDED_WITHIN: Duration = Duration::from_millis(1000);
    pub(in crate::node) const SPEC_INFRASTRUCTURE_RECORD_FUTURE_BOUND_SECONDS: u64 = 300;
    pub(in crate::node) const SPEC_ANNOUNCEMENT_MAX_AGE_MS: u64 = 300_000;
    pub(in crate::node) const FROZEN_CLOCK_MS: u64 = 1_800_000_000_000;
    const CLOCK_AFTER_MAX_AGE_MS: u64 = FROZEN_CLOCK_MS + 400_000;
    const STALE_RUMOR_TS: u64 = CLOCK_AFTER_MAX_AGE_MS - SPEC_ANNOUNCEMENT_MAX_AGE_MS - 1;
    const FRESH_RUMOR_TS: u64 = CLOCK_AFTER_MAX_AGE_MS - SPEC_ANNOUNCEMENT_MAX_AGE_MS;
    pub(in crate::node) const WITNESS_HANDLE: &str = "xen";
    /// How far a test moves a clock so that no deadline asked of it from then on is one asked before.
    const APART_FROM_EVERY_EARLIER_DEADLINE: Duration = Duration::from_millis(1);
    const SPEC_NEIGHBOR_DOWN_AND_PROBE_TIMEOUT: Duration = Duration::from_millis(5000);
    const TWO_UNREACHABLE_INTRODUCES_FAIL_WITHIN: Duration = SPEC_NEIGHBOR_DOWN_AND_PROBE_TIMEOUT
        .saturating_add(SPEC_NEIGHBOR_DOWN_AND_PROBE_TIMEOUT)
        .saturating_add(PAYLOAD_WAIT);
    const PROBE_ANSWERED_WAIT: Duration = Duration::from_secs(5);
    const AFTER_PROBE_ACK: Duration = Duration::from_millis(300);
    pub(in crate::node) const LOOKUP_REPLACED: &str = "peers.lookup_replaced";
    /// The records of its peer's lookup a member writes once it has taken the peer's Introduce and applied the ack to its own: one for each.
    const LOOKUP_RECORDS_OF_A_PEER_INTRODUCING_BOTH_WAYS: usize = 2;
    pub(in crate::node) const KIND: &str = "kind";
    pub(in crate::node) const PRESENCE_KIND: &str = "presence";
    pub(in crate::node) const PRESENCE_REQUEST_KIND: &str = "presence_request";
    pub(in crate::node) const PAYLOAD_DROPPED: &str = "gossip.payload_dropped";
    const RULE: &str = "rule";
    const NOT_ABOVE_REQUESTER_SEQ_RULE: &str = "not_above_requester_seq";
    const NOT_NEWER_THAN_HELD_RULE: &str = "not_newer_than_held";
    const NOT_NEWER_THAN_DEPARTURE_RULE: &str = "not_newer_than_departure";
    const FROM_OWN_CARD_RULE: &str = "from_own_card";
    pub(in crate::node) const DEPARTURE_KIND: &str = "departure";
    const OLDER_THAN_MAX_AGE_RULE: &str = "older_than_max_age";
    const AHEAD_OF_MAX_AGE_RULE: &str = "ahead_of_max_age";
    const PINNED_TEXT_CASES: u64 = 64;
    const RULES: [&str; 6] = [
        NOT_NEWER_THAN_HELD_RULE,
        NOT_NEWER_THAN_DEPARTURE_RULE,
        FROM_OWN_CARD_RULE,
        NOT_ABOVE_REQUESTER_SEQ_RULE,
        OLDER_THAN_MAX_AGE_RULE,
        AHEAD_OF_MAX_AGE_RULE,
    ];
    const KINDS: [&str; 2] = [PRESENCE_KIND, DEPARTURE_KIND];
    const SEQ_VALUES: NonZeroU64 = NonZeroU64::new(1 << 32).unwrap();
    /// One past the largest signer seed, so a drawn seq never equals a drawn seed.
    const FIRST_SEQ_ABOVE_EVERY_SIGNER_SEED: u64 = 256;
    pub(in crate::node) const PAYLOAD_BROADCAST: &str = "gossip.payload_broadcast";
    /// The span after a request or report that a test waits out to show that no answer comes.
    const ANSWER_WINDOW: Duration = Duration::from_millis(1000);
    pub(in crate::node) const UNREACHABLE_KIND: &str = "unreachable";
    pub(in crate::node) const PEER: &str = "peer";
    pub(in crate::node) const SEQ: &str = "seq";
    pub(in crate::node) const TS: &str = "ts";
    /// The event a member records when a peer becomes a gossip neighbor.
    pub(in crate::node) const NEIGHBOR_UP: &str = "gossip.neighbor_up";
    /// The event a member records when a gossip neighbor is gone.
    pub(in crate::node) const NEIGHBOR_DOWN: &str = "gossip.neighbor_down";
    pub(in crate::node) use super::rebind::tests::{
        PORT_AWAITED, REBOUND_MOMENT, moved_to_the_next_try, recorded_until_about,
    };
    pub(in crate::node) use crate::event::test_fixtures::{ENTRY_CREATED, RELAY_MAP_EDITED};
    /// The longest the member takes to record a peer a gossip neighbor once the peer joined the topic through it.
    const NEIGHBOR_UP_RECORDED_WITHIN: Duration = Duration::from_secs(5);

    const FIRST_REQUESTER_SEED: u8 = 72;
    const SECOND_REQUESTER_SEED: u8 = 73;
    const TWENTY_ASKERS: std::ops::Range<u8> = 120..140;
    /// How long after a Presence the next one goes out for whoever asked meanwhile, as point 11a of spec/each-host-is-known-by-itself.md rules it.
    pub(in crate::node) const HALF_A_SECOND_BETWEEN_ANSWERS: Duration = Duration::from_millis(500);
    const MORE_THAN_HALF_A_SECOND: Duration = Duration::from_millis(600);
    const REPLAYED_REQUEST_SEQ: u64 = FROZEN_CLOCK_MS - 1;
    const STALE_REQUEST_SEQ: u64 = FROZEN_CLOCK_MS - SPEC_ANNOUNCEMENT_MAX_AGE_MS - 1;
    const FAR_FUTURE_REQUEST_SEQ: u64 = FROZEN_CLOCK_MS + SPEC_ANNOUNCEMENT_MAX_AGE_MS + 1;
    const HELD_INTRODUCE_SENT_WITHIN: Duration =
        SPEC_JOIN_TIMEOUT_PLUS_OBSERVER_WAIT.saturating_add(INTRODUCE_ROUND_TRIP);
    const OWN_HANDLE_ASSIGNED: &str = "peers.own_handle_assigned";
    const SPEC_NEWCOMER_INTRODUCES_ITSELF_WITHIN_MS: u64 = 5000;
    /// How often a host broadcasts its record, as spec 3.14 gives it.
    pub(in crate::node) const SPEC_RECORD_INTERVAL: Duration = Duration::from_secs(5);
    pub(in crate::node) const TWO_RECORDS_OF_A_HOST: Duration =
        SPEC_RECORD_INTERVAL.saturating_mul(2);
    const JUST_LESS_THAN_TWO_RECORDS_OF_A_HOST: Duration =
        TWO_RECORDS_OF_A_HOST.saturating_sub(Duration::from_millis(1));
    /// How many stale seqs one exchange uses, so that no two exchanges share one.
    const STALE_SEQS_PER_EXCHANGE: u64 = 2;
    /// The seqs of four Presences of one card, with room between each two for the seq of a Departure.
    const SEQS_WITH_ROOM_FOR_A_DEPARTURE: [u64; 4] = [
        FROZEN_CLOCK_MS + 10,
        FROZEN_CLOCK_MS + 20,
        FROZEN_CLOCK_MS + 30,
        FROZEN_CLOCK_MS + 40,
    ];
    /// The third Presence of a member that joined and answered one return, all under one reading of its wall clock.
    const SEQ_OF_THE_PRESENCE_PUT_OFF: u64 = FROZEN_CLOCK_MS + 2;
    const CONTACT_FAILED: &str = "direct.contact_failed";
    const ENTRY_CHANGED: &str = "peers.entry_changed";

    fn network_secret() -> NetworkSecret {
        NetworkSecret::from_bytes(NETWORK_SECRET)
    }

    pub(in crate::node) fn keys() -> NetworkKeys {
        NetworkKeys::derive(&network_secret())
    }

    pub(in crate::node) fn card(seed: u8) -> crate::wire::WirePublicKey {
        crate::wire::WirePublicKey::from(secret_key(seed).public())
    }

    struct EveryProcessRuns;

    impl ProcessTable for EveryProcessRuns {
        fn is_known_to_run(&self, _process_id: u32) -> bool {
            true
        }
    }

    static NODE_TEST_SLOTS: std::sync::LazyLock<tokio::sync::Semaphore> =
        std::sync::LazyLock::new(|| {
            crate::test_slots::slots_of_this_machine(NODE_TESTS_AT_ONCE_ON_GITHUBS_RUNNER)
        });

    /// The directories of every member whose files stand beneath the root.
    fn directories_in(root: &Path) -> Directories {
        let base = root.to_owned();
        let environment = move |variable: Variable| match variable.name() {
            "XDG_CONFIG_HOME" => Some(base.join("c").into_os_string()),
            "XDG_DATA_HOME" => Some(base.join("d").into_os_string()),
            "XDG_RUNTIME_DIR" => Some(base.join("r").into_os_string()),
            _ => None::<OsString>,
        };
        Directories::establish(
            environment,
            &OperatingSystemFilesystem::of_this_process().unwrap(),
            CardsDirectoryOverride::Offered(None),
        )
        .unwrap()
    }

    /// The files that arrive at the members whose files stand beneath the root.
    fn received_files_in(root: &Path) -> ReceivedFiles {
        ReceivedFiles::in_runtime_directory(
            directories_in(root),
            OperatingSystemFilesystem::of_this_process().unwrap(),
        )
    }

    pub(in crate::node) struct Scratch {
        root: PathBuf,
        pub(super) directories: Directories,
        _slot: tokio::sync::SemaphorePermit<'static>,
    }

    impl Scratch {
        pub(in crate::node) async fn new(tag: &str) -> Self {
            let slot = NODE_TEST_SLOTS.acquire().await.unwrap();
            let root = crate::this_process_directory::fresh_directory_of_this_process_in(
                &std::env::temp_dir(),
                &format!("u20-{tag}"),
            )
            .unwrap();
            Self {
                directories: directories_in(&root),
                root,
                _slot: slot,
            }
        }

        pub(in crate::node) async fn locked_card(&self, seed: u8) -> (PathBuf, TakenKey) {
            let sidecar_path = self.root.join(format!("{seed}-sidecar"));
            crate::sidecar::create_card(
                &self.root.join(format!("{seed}-card.toml")),
                &sidecar_path,
                &"card".parse().unwrap(),
                [seed; KEY_LEN],
            )
            .unwrap();
            let held = crate::sidecar::claim(
                &sidecar_path,
                card(seed).as_bytes(),
                &crate::clock::RuntimeClock,
            )
            .await
            .unwrap();
            (sidecar_path, self.key_locks().taken_with(held).await)
        }

        /// The locks of this machine's keys, as every session here looks at them.
        pub(in crate::node) fn key_locks(&self) -> KeyLocks {
            KeyLocks::in_runtime_directory(self.directories.clone(), Arc::new(wall_clock_ms))
        }

        fn network_file(&self, seed: u8) -> PathBuf {
            self.root.join(format!("{seed}-{NETWORK_FILE_NAME}"))
        }

        fn inbox(&self, seed: u8) -> Arc<InboxSocket> {
            Arc::new(
                InboxSocket::start(
                    &self.directories,
                    u32::from(seed),
                    &EveryProcessRuns,
                    Arc::new(RuntimeClock),
                    |_failure| {},
                )
                .unwrap(),
            )
        }

        /// The inbox socket of the seed's member, its events handed to the record and its clients served by a runtime on a thread of its own, and the sender whose drop ends that thread.
        pub(in crate::node) fn inbox_served_apart(
            &self,
            seed: u8,
            record: impl Fn(crate::event::InboxEvent) + Send + Sync + 'static,
        ) -> (Arc<InboxSocket>, tokio::sync::oneshot::Sender<()>) {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let socket = {
                let _entered = runtime.enter();
                Arc::new(
                    InboxSocket::start(
                        &self.directories,
                        u32::from(seed),
                        &EveryProcessRuns,
                        Arc::new(RuntimeClock),
                        record,
                    )
                    .unwrap(),
                )
            };
            let (serving, ends) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || runtime.block_on(ends).unwrap_or_default());
            (socket, serving)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            crate::scratch_removal::remove_when_the_test_ends(&self.root);
        }
    }

    pub(in crate::node) async fn bind(seed: u8) -> NodeEndpoint {
        bind_holding(
            seed,
            crate::net::direct::tests::unrecorded_register(),
            EndpointPlacement::default(),
            WayOut::default(),
        )
        .await
    }

    /// Binds the endpoint of the seed where the placement says, with the way out, holding every connection its gate lets through in the register.
    pub(in crate::node) async fn bind_holding(
        seed: u8,
        connections: crate::net::direct::HeldConnections,
        placement: EndpointPlacement,
        way_out: WayOut,
    ) -> NodeEndpoint {
        bind_card_holding(secret_key(seed), seed, connections, placement, way_out).await
    }

    /// Binds an endpoint of the card, its gate nonces filled with the seed, holding its connections in the register.
    async fn bind_card_holding(
        card: SecretKey,
        nonce_seed: u8,
        connections: crate::net::direct::HeldConnections,
        placement: EndpointPlacement,
        way_out: WayOut,
    ) -> NodeEndpoint {
        NodeEndpoint::bind(
            card,
            *keys().gate_key(),
            way_out,
            move |nonce: &mut [u8; KEY_LEN]| *nonce = [nonce_seed; KEY_LEN],
            |_ignored| {},
            connections,
            placement,
        )
        .await
        .unwrap()
    }

    fn configured_host(seed: u8, relay: &str) -> Host {
        Host {
            id: crate::wire::WirePublicKey::from(secret_key(seed).public()),
            relay: relay.to_owned(),
            ts: None,
            origin: HostOrigin::Configured,
        }
    }

    pub(in crate::node) fn config_with_hosts(hosts: Vec<Host>) -> NetworkConfig {
        NetworkConfig {
            secret: data_encoding::HEXLOWER.encode(&NETWORK_SECRET),
            owner: render_public_key(&secret_key(OWNER_SEED).public()),
            hosts,
        }
    }

    pub(in crate::node) struct MemberPlan {
        seed: u8,
        card: SecretKey,
        handle: &'static str,
        public: &'static [u8],
        hosts: Vec<u8>,
        host_relays: BTreeMap<u8, String>,
        reachable: Vec<u8>,
        clock: Clock,
        monotonic: MonotonicClock,
        report: RunRecord,
        inbox: Option<Arc<InboxSocket>>,
        probe_relay: RelayCheck,
        read_registry_keys: Option<ReadRegistryKeys>,
        register: HeldConnections,
        placement: EndpointPlacement,
        way_out: WayOut,
        linked_card: Option<LinkedCard>,
        remove_temporary: fn(&Path) -> std::io::Result<()>,
    }

    impl MemberPlan {
        pub(in crate::node) fn new(seed: u8, handle: &'static str, public: &'static [u8]) -> Self {
            Self {
                seed,
                card: secret_key(seed),
                handle,
                public,
                hosts: Vec::new(),
                host_relays: BTreeMap::new(),
                reachable: Vec::new(),
                clock: Arc::new(wall_clock_ms),
                monotonic: Arc::new(RuntimeClock),
                report: record_dropping_every_event(),
                inbox: None,
                probe_relay: every_relay_answers(),
                read_registry_keys: None,
                register: HeldConnections::new(
                    Arc::new(RuntimeClock),
                    crate::net::direct::tests::dropping_transport(),
                ),
                placement: EndpointPlacement::default(),
                way_out: WayOut::default(),
                linked_card: None,
                remove_temporary: remove_file_if_present,
            }
        }

        /// The plan whose member takes the temporary name of a file that arrived away as told.
        fn removing_temporaries_by(
            self,
            remove_temporary: fn(&Path) -> std::io::Result<()>,
        ) -> Self {
            Self {
                remove_temporary,
                ..self
            }
        }

        /// The plan whose member links the card at its start.
        fn linking(self, card: LinkedCard) -> Self {
            Self {
                linked_card: Some(card),
                ..self
            }
        }

        pub(in crate::node) fn with_register(self, register: HeldConnections) -> Self {
            Self { register, ..self }
        }

        /// The plan whose member holds the card in place of its seed's.
        pub(in crate::node) fn holding(self, card: SecretKey) -> Self {
            Self { card, ..self }
        }

        /// Binds the endpoint of the plan's card where the plan places it.
        async fn bound(&self) -> NodeEndpoint {
            bind_card_holding(
                self.card.clone(),
                self.seed,
                self.register.clone(),
                self.placement.clone(),
                self.way_out.clone(),
            )
            .await
        }

        pub(in crate::node) fn placed(self, placement: EndpointPlacement) -> Self {
            Self { placement, ..self }
        }

        pub(in crate::node) fn going_out(self, way_out: WayOut) -> Self {
            Self { way_out, ..self }
        }

        pub(in crate::node) fn with_host_relays(self, hosts: &[(u8, &str)]) -> Self {
            Self {
                hosts: hosts.iter().map(|(seed, _)| *seed).collect(),
                host_relays: hosts
                    .iter()
                    .map(|(seed, relay)| (*seed, (*relay).to_owned()))
                    .collect(),
                ..self
            }
        }

        pub(in crate::node) fn with_relay_probe(self, probe_relay: RelayCheck) -> Self {
            Self {
                probe_relay,
                ..self
            }
        }

        /// The plan whose node meets the others by the cards whose keys the reader reads.
        pub(in crate::node) fn with_registry(self, read_registry_keys: ReadRegistryKeys) -> Self {
            Self {
                read_registry_keys: Some(read_registry_keys),
                ..self
            }
        }

        pub(in crate::node) fn with_report(self, report: RunRecord) -> Self {
            Self { report, ..self }
        }

        pub(in crate::node) fn with_inbox(self, inbox: Arc<InboxSocket>) -> Self {
            Self {
                inbox: Some(inbox),
                ..self
            }
        }

        pub(in crate::node) fn with_hosts(self, hosts: &[u8]) -> Self {
            Self {
                hosts: hosts.to_vec(),
                ..self
            }
        }

        pub(in crate::node) fn reaching(self, reachable: &[u8]) -> Self {
            Self {
                reachable: reachable.to_vec(),
                ..self
            }
        }
    }

    pub(in crate::node) struct Member {
        pub(in crate::node) node: Node,
        pub(in crate::node) endpoint: BoundEndpoint,
        pub(in crate::node) inbox_path: PathBuf,
        pub(in crate::node) config_path: PathBuf,
    }

    impl Member {
        /// Has the member owe everyone a Presence, as once what it says of itself has changed.
        pub(in crate::node) fn owes_a_presence(&self) {
            self.node.state.hand_to_loop(LoopEvent::Effects {
                effects: vec![Effect::AnnounceSelf],
            });
        }
    }

    pub(in crate::node) async fn start_members(
        scratch: &Scratch,
        plans: Vec<MemberPlan>,
    ) -> Vec<Member> {
        start_members_reaching(scratch, plans, &[]).await
    }

    pub(in crate::node) async fn start_members_reaching(
        scratch: &Scratch,
        plans: Vec<MemberPlan>,
        running: &[(u8, iroh::EndpointAddr)],
    ) -> Vec<Member> {
        let mut endpoints = Vec::new();
        for plan in &plans {
            endpoints.push(plan.bound().await);
        }
        let addresses: Vec<(u8, iroh::EndpointAddr)> = plans
            .iter()
            .zip(&endpoints)
            .map(|(plan, endpoint)| (plan.seed, endpoint.endpoint().addr()))
            .chain(running.iter().cloned())
            .collect();
        for (plan, endpoint) in plans.iter().zip(&endpoints) {
            for (seed, address) in &addresses {
                if plan.hosts.contains(seed) || plan.reachable.contains(seed) {
                    endpoint.replace_address(address.clone());
                }
            }
        }
        let starting: Vec<_> = plans
            .into_iter()
            .zip(endpoints)
            .map(|(plan, endpoint)| {
                let inbox = plan
                    .inbox
                    .clone()
                    .unwrap_or_else(|| scratch.inbox(plan.seed));
                let inbox_path = scratch.directories.inbox_socket_file(u32::from(plan.seed));
                let config_path = scratch.network_file(plan.seed);
                tokio::spawn(start_member(
                    plan,
                    endpoint,
                    (inbox, inbox_path),
                    config_path,
                ))
            })
            .collect();
        let mut members = Vec::new();
        for member in starting {
            members.push(member.await.unwrap());
        }
        members
    }

    async fn start_member(
        plan: MemberPlan,
        node_endpoint: NodeEndpoint,
        inbox: (Arc<InboxSocket>, PathBuf),
        config_path: PathBuf,
    ) -> Member {
        try_start_member(plan, node_endpoint, inbox, config_path)
            .await
            .unwrap()
    }

    async fn try_start_member(
        plan: MemberPlan,
        node_endpoint: NodeEndpoint,
        (inbox, inbox_path): (Arc<InboxSocket>, PathBuf),
        config_path: PathBuf,
    ) -> Result<Member, NodeError> {
        let endpoint = node_endpoint.endpoint().clone();
        let config = config_with_hosts(
            plan.hosts
                .iter()
                .map(|&seed| {
                    configured_host(
                        seed,
                        plan.host_relays
                            .get(&seed)
                            .map_or(UNREACHABLE_RELAY, String::as_str),
                    )
                })
                .collect(),
        );
        if config.validate(&config_path).is_ok() {
            config.write_over(&config_path);
        }
        let node = Node::start_showing(
            node_endpoint,
            Identity {
                card_key: plan.card,
                requested_handle: plan.handle.parse::<AnnouncedHandle>().unwrap(),
                public: PublicMapping::of(plan.public),
            },
            Network::new(config, config_path.clone()).unwrap(),
            MembersHere {
                read_registry_keys: plan.read_registry_keys,
                keeper: None,
            },
            NodeEffects {
                network_files: OperatingSystemFilesystem::of_this_process().unwrap(),
                clock: plan.clock,
                monotonic: plan.monotonic,
                fill_probe_nonce: Arc::new(|nonce: &mut crate::wire::Nonce| *nonce = PROBE_NONCE),
                report: plan.report,
                inbox,
                received_files: received_files_in(config_path.parent().unwrap())
                    .removing_temporaries_by(plan.remove_temporary),
                probe_relay: plan.probe_relay,
                doctor: crate::errors::tests::doctor_of_the_default_cards("network"),
            },
            plan.linked_card,
        )
        .await?;
        Ok(Member {
            node,
            endpoint,
            inbox_path,
            config_path,
        })
    }

    /// The longest a test waits for the first packet of a dial to reach the socket that answers none.
    const FIRST_PACKET_OF_A_DIAL_WITHIN: Duration = Duration::from_secs(3);

    /// A dial nobody answers, which holds the close of the endpoint it goes out from open for seconds.
    pub(in crate::node) struct UnansweredDial {
        pub(in crate::node) dial: tokio::task::JoinHandle<()>,
        _never_answers: tokio::net::UdpSocket,
    }

    impl UnansweredDial {
        /// Dials from the endpoint and returns once the dial's first packet has gone out.
        pub(in crate::node) async fn begun_from(endpoint: &BoundEndpoint) -> Self {
            Self::begun_by(endpoint.clone(), |dialing, nobody| async move {
                drop(dialing.connect(nobody, DIRECT_ALPN).await);
            })
            .await
        }

        /// Dials from the endpoint, whose close it holds open for minutes, over a round trip as long as the sleep of the machine, and returns once the dial's first packet has gone out.
        pub(in crate::node) async fn begun_over_a_sleep_from(
            endpoint: &BoundEndpoint,
            slept: Duration,
        ) -> Self {
            Self::begun_by(endpoint.clone(), move |dialing, nobody| async move {
                drop(dialing.connect_over_a_round_trip_of(slept, nobody).await);
            })
            .await
        }

        /// Has the closure dial an address that never answers and returns once the dial's first packet has gone out.
        async fn begun_by<Dialing: Future<Output = ()> + Send + 'static>(
            endpoint: BoundEndpoint,
            dial: impl FnOnce(BoundEndpoint, EndpointAddr) -> Dialing,
        ) -> Self {
            let never_answers = tokio::net::UdpSocket::bind(LOOPBACK_ANY_PORT)
                .await
                .unwrap();
            let nobody = EndpointAddr::from_parts(
                secret_key(MARKER_SEED).public(),
                [iroh::TransportAddr::Ip(never_answers.local_addr().unwrap())],
            );
            let dialed_from = endpoint.sockets_dialed_from();
            let dial = tokio::spawn(dial(endpoint, nobody));
            answered_within(
                FIRST_PACKET_OF_A_DIAL_WITHIN,
                "first packet of the dial nobody answers",
                first_heard_from(&never_answers, &dialed_from),
            )
            .await
            .or_fail_the_test();
            Self {
                dial,
                _never_answers: never_answers,
            }
        }
    }

    /// A member whose direct requests a clock the test moves times, dialing a card it lists at an address that answers nothing, and the witness that told it of that card.
    pub(in crate::node) struct DialingASilentPeer {
        pub(in crate::node) member: Member,
        pub(in crate::node) witness: Witness,
        pub(in crate::node) clock: StandingClock,
        never_answers: tokio::net::UdpSocket,
    }

    impl DialingASilentPeer {
        /// Starts the member reporting to the record, and returns once the first packet of its Introduce to the silent card has gone out.
        pub(in crate::node) async fn started(scratch: &Scratch, report: RunRecord) -> Self {
            let never_answers = tokio::net::UdpSocket::bind(LOOPBACK_ANY_PORT)
                .await
                .unwrap();
            let clock = StandingClock::standing_now();
            let (member, witness) = start_witnessed(
                scratch,
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_register(HeldConnections::new(
                        clock.monotonic(),
                        TransportRecord::new(
                            Arc::clone(&report),
                            crate::net::direct::tests::test_salt(),
                        ),
                    ))
                    .with_report(report),
                None,
            )
            .await;
            let dialing = Self {
                member,
                witness,
                clock,
                never_answers,
            };
            dialing.announce_the_silent_card().await;
            answered_within(
                FIRST_PACKET_OF_A_DIAL_WITHIN,
                "first packet of the Introduce to the silent card",
                first_heard_from(
                    &dialing.never_answers,
                    &dialing.member.endpoint.sockets_dialed_from(),
                ),
            )
            .await
            .or_fail_the_test();
            dialing
        }

        /// Has the witness broadcast the silent card's Presence of now, with the address that answers nothing.
        pub(in crate::node) async fn announce_the_silent_card(&self) {
            let silent_address = self.never_answers.local_addr().unwrap();
            self.witness
                .broadcast_as(
                    MARKER_SEED,
                    Payload::Presence(Presence {
                        addr: Addr::from_endpoint_report([], [silent_address]),
                        ..unattached_presence_of(
                            MARKER_SEED,
                            MARKER_HANDLE,
                            MARKER_PUBLIC,
                            wall_clock_ms(),
                        )
                    }),
                )
                .await;
        }

        /// Moves the clock through the connect timeout of the Introduce, and returns once the member holds the silent card Unreachable and dials it no more.
        pub(in crate::node) async fn past_its_introduce(self) -> Self {
            self.clock.move_forward(SPEC_CONNECT_TIMEOUT);
            status_within(
                &self.member,
                MARKER_SEED,
                "silent card held unreachable",
                |status| matches!(status, Status::Unreachable { .. }),
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test();
            self
        }

        /// Has the member, once its Introduce has failed, hold the silent card Online by a later Presence and probe it, as at the loss of that neighbor, and returns once the Probe waits for its dial.
        pub(in crate::node) async fn probing_it(self) -> Self {
            let probing = self.past_its_introduce().await;
            probing.announce_the_silent_card().await;
            status_within(
                &probing.member,
                MARKER_SEED,
                "silent card held online again",
                |status| status == Status::Online,
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test();
            probing
                .clock
                .move_forward(APART_FROM_EVERY_EARLIER_DEADLINE);
            probing.member.node.state.hand_to_loop(LoopEvent::Effects {
                effects: vec![Effect::SendProbe(card(MARKER_SEED))],
            });
            probing
                .clock
                .asked_to_wake(
                    "the timeout of the Probe to the silent card",
                    later_by(probing.clock.now(), SPEC_PROBE_TIMEOUT),
                )
                .await;
            probing
        }
    }

    /// The first pause after a dial that did not reach its card, as built.
    pub(in crate::node) const BUILT_FIRST_PAUSE_BETWEEN_DIALS: Duration = Duration::from_millis(20);

    /// A process of the second's card that takes each request of a member and answers none, reached by the member at one address alone, which a stranger that answers each dial under its own key has once the process ends, and the clock the test moves that times the member's direct requests.
    pub(in crate::node) struct ReplacedByAStranger {
        pub(in crate::node) clock: StandingClock,
        silent_process: StartedRouter,
        taken: ScriptedServer,
        members_register: HeldConnections,
        way: WayToOneOfTwo,
        dialed_the_stranger_from: Arc<Mutex<Vec<std::net::SocketAddr>>>,
    }

    impl ReplacedByAStranger {
        /// Starts the member reporting to the record and the silent process, and returns once the member holds a connection to it, on which its own Introduce is under way.
        pub(in crate::node) async fn beside_a_member(
            scratch: &Scratch,
            report: RunRecord,
        ) -> (Member, Self) {
            let clock = StandingClock::standing_now();
            let members_register = register_on(clock.monotonic(), record_dropping_every_event());
            let plan = MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_register(members_register.clone())
                .with_report(report);
            let members_endpoint =
                on_loopback_of(std::net::Ipv4Addr::LOCALHOST, plan.bound().await).await;
            let last = on_loopback_of(std::net::Ipv6Addr::LOCALHOST, bind(SECOND_SEED).await).await;
            let stranger =
                on_loopback_of(std::net::Ipv6Addr::LOCALHOST, bind(THIRD_SEED).await).await;
            let way = WayToOneOfTwo::between(
                members_endpoint.endpoint(),
                last.endpoint(),
                stranger.endpoint(),
            )
            .await;
            let inbox_path = scratch.directories.inbox_socket_file(u32::from(FIRST_SEED));
            let member = start_member(
                plan,
                members_endpoint,
                (scratch.inbox(FIRST_SEED), inbox_path),
                scratch.network_file(FIRST_SEED),
            )
            .await;
            last.replace_address(
                iroh::EndpointAddr::new(member.endpoint.id())
                    .with_ip_addr(way.address_of_the_member),
            );
            let taken = ScriptedServer::replying(None);
            let silent_process = last
                .endpoint()
                .start_router(|protocols| protocols.accept(DIRECT_ALPN, taken.clone()));
            DirectClient::new(
                last.endpoint().clone(),
                keys(),
                ClientTimeouts::SPEC,
                last.held_connections(),
            )
            .introduce(
                member.endpoint.id(),
                introduction_of_the_second(Addr::from_endpoint_report(
                    [],
                    [way.address_of_the_card],
                )),
            )
            .await
            .unwrap();
            streams_taken_by(&taken, 1).await;
            clock.move_forward(APART_FROM_EVERY_EARLIER_DEADLINE);
            let replaced = Self {
                clock,
                silent_process,
                taken,
                members_register,
                way,
                dialed_the_stranger_from: answering_every_dial(stranger),
            };
            (member, replaced)
        }

        /// Returns once the silent process has taken the Message sent over the connection the member holds to it.
        pub(in crate::node) async fn message_taken(&self) {
            streams_taken_by(&self.taken, 2).await;
        }

        /// Gives the address to the stranger, then ends the silent process, which no dial of the member reaches any more, and returns once the member knows its connections to it closed.
        pub(in crate::node) async fn end_the_silent_process(&self) {
            self.way.hand_over();
            self.silent_process.shut_down_within_bound().await.unwrap();
            found_within(
                ANY_DIRECT_ANSWER_WITHIN,
                "close of every connection to the silent process",
                async || {
                    connections_open_with(&self.members_register, card(SECOND_SEED))
                        .iter()
                        .all(|connection| connection.close_reason().is_some())
                        .then_some(())
                },
            )
            .await
            .or_fail_the_test();
        }

        /// Returns once the dial that a Message has just begun pauses since the stranger answered it.
        pub(in crate::node) async fn wait_until_the_dial_pauses_after_the_stranger(&self) {
            self.clock
                .asked_to_wake(
                    "the pause of a Message's dial that the stranger answered",
                    later_by(self.clock.now(), BUILT_FIRST_PAUSE_BETWEEN_DIALS),
                )
                .await;
        }

        /// How many dials that came to it by the way the stranger has answered.
        pub(in crate::node) fn dials_the_stranger_answered(&self) -> usize {
            let way_to_the_stranger = [self.way.address_the_second_is_reached_from];
            dials_noted_from(&way_to_the_stranger, &self.dialed_the_stranger_from)
        }
    }

    /// The node bound again on the loopback address of one family alone, so that a node on the other family reaches it by a way between them and no other.
    async fn on_loopback_of(
        address: impl Into<std::net::IpAddr>,
        node: NodeEndpoint,
    ) -> NodeEndpoint {
        node.bound_again_on((address.into(), 0).into(), IROHS_PATH_GIVEN_UP_AFTER)
            .await
    }

    /// The only way between a member, on IPv4, and the one of two nodes, both on IPv6, that the address the member dials belongs to: the first of them until it is handed over, the second from then on.
    struct WayToOneOfTwo {
        address_of_the_card: std::net::SocketAddr,
        address_of_the_member: std::net::SocketAddr,
        address_the_second_is_reached_from: std::net::SocketAddr,
        is_handed_over: Arc<AtomicBool>,
    }

    impl WayToOneOfTwo {
        /// The way that leads to the first of the two, and brings what either sends to the member.
        async fn between(
            member: &BoundEndpoint,
            first: &BoundEndpoint,
            second: &BoundEndpoint,
        ) -> Self {
            let [members, firsts, seconds] = [
                way_out_to(member).await,
                way_out_to(first).await,
                way_out_to(second).await,
            ];
            let way = Self {
                address_of_the_card: members.local_addr().unwrap(),
                address_of_the_member: firsts.local_addr().unwrap(),
                address_the_second_is_reached_from: seconds.local_addr().unwrap(),
                is_handed_over: Arc::new(AtomicBool::new(false)),
            };
            let is_handed_over = Arc::clone(&way.is_handed_over);
            tokio::spawn(async move {
                tokio::join!(
                    pass_on(&members, || {
                        Some(if is_handed_over.load(Ordering::SeqCst) {
                            &seconds
                        } else {
                            &firsts
                        })
                    }),
                    pass_on(&firsts, || Some(&members)),
                    pass_on(&seconds, || Some(&members)),
                )
            });
            way
        }

        /// Brings what the member sends to the second of the two alone from now on.
        fn hand_over(&self) {
            self.is_handed_over.store(true, Ordering::SeqCst);
        }
    }

    /// How many of the dials noted came from the port of one of the senders.
    pub(in crate::node) fn dials_noted_from(
        senders: &[std::net::SocketAddr],
        noted: &Mutex<Vec<std::net::SocketAddr>>,
    ) -> usize {
        noted
            .lock()
            .unwrap()
            .iter()
            .filter(|dialer| came_from_one_of(senders, **dialer))
            .count()
    }

    /// Has the stranger answer each dial that reaches it under its own key, and notes where each came from over IP.
    pub(in crate::node) fn answering_every_dial(
        stranger: NodeEndpoint,
    ) -> Arc<Mutex<Vec<std::net::SocketAddr>>> {
        let dialed_from = Arc::new(Mutex::new(Vec::new()));
        let noted = Arc::clone(&dialed_from);
        tokio::spawn(async move {
            while let Some(dial) = stranger.endpoint().accept().await {
                if let iroh::endpoint::IncomingAddr::Ip(dialer) = dial.remote_addr() {
                    noted.lock().unwrap().push(dialer);
                }
                if let Ok(answering) = dial.accept() {
                    drop(answering.await);
                }
            }
        });
        dialed_from
    }

    /// A member's presence loop, built as `Node::start` builds it and not yet running, on the endpoint and effects of the plan and the network file of its seed with no host.
    pub(super) async fn idle_presence_loop(
        scratch: &Scratch,
        plan: MemberPlan,
    ) -> Box<PresenceLoop> {
        let node_endpoint = plan.bound().await;
        idle_presence_loop_on(scratch, plan, node_endpoint).await
    }

    /// A member's presence loop, built as `idle_presence_loop` builds it, on the endpoint given.
    async fn idle_presence_loop_on(
        scratch: &Scratch,
        plan: MemberPlan,
        node_endpoint: NodeEndpoint,
    ) -> Box<PresenceLoop> {
        let network = Network::new(
            config_with_hosts(Vec::new()),
            scratch.network_file(plan.seed),
        )
        .unwrap();
        let identity = Identity {
            card_key: plan.card,
            requested_handle: plan.handle.parse::<AnnouncedHandle>().unwrap(),
            public: PublicMapping::of(plan.public),
        };
        let effects = NodeEffects {
            network_files: OperatingSystemFilesystem::of_this_process().unwrap(),
            clock: plan.clock,
            monotonic: plan.monotonic,
            fill_probe_nonce: Arc::new(|nonce: &mut crate::wire::Nonce| *nonce = PROBE_NONCE),
            report: plan.report,
            inbox: scratch.inbox(plan.seed),
            received_files: received_files_in(&scratch.root),
            probe_relay: plan.probe_relay,
            doctor: crate::errors::tests::doctor_of_the_default_cards("network"),
        };
        let direct = direct_parts_of(&node_endpoint, &identity, &network.keys, &effects);
        let (presence_loop, _own_handle) = PresenceLoop::join(
            node_endpoint,
            identity,
            network,
            plan.read_registry_keys,
            effects,
            direct,
        )
        .await
        .unwrap();
        Box::new(presence_loop)
    }

    /// The loop once it has taken the first wake the predicate holds for.
    pub(super) async fn taken_through(
        mut presence_loop: Box<PresenceLoop>,
        is_the_last: impl Fn(&Wake) -> bool,
    ) -> Box<PresenceLoop> {
        loop {
            let wake = presence_loop.next_wake().await;
            let was_the_last = is_the_last(&wake);
            let ControlFlow::Continue(after) = presence_loop.take(wake).await else {
                panic!("the loop stopped before it took the last wake asked for");
            };
            if was_the_last {
                return after;
            }
            presence_loop = after;
        }
    }

    /// The loop at the moment it has woken, before it has asked its topic for what waits there.
    pub(super) fn woken_by(mut presence_loop: Box<PresenceLoop>, wake: Wake) -> Box<PresenceLoop> {
        presence_loop.wake_that_gave_way = Some(wake);
        presence_loop
    }

    /// The wake the loop has ready at once, a kept one before every other, or none.
    pub(super) async fn wake_ready_at_once(presence_loop: &mut PresenceLoop) -> Option<Wake> {
        tokio::time::timeout(Duration::ZERO, presence_loop.next_wake())
            .await
            .ok()
    }

    /// A second reader of the loop's topic: gossip serves the loop's own reader first, so an event this one has read lies unread in the loop's.
    pub(super) async fn second_reader_of(presence_loop: &PresenceLoop) -> NetworkTopic {
        NetworkTopic::join(
            &presence_loop.gossip,
            presence_loop.keys.clone(),
            presence_loop.owner,
            Vec::new(),
            Arc::clone(&presence_loop.monotonic),
        )
        .await
        .unwrap()
    }

    /// Closes the witness, the loop's one neighbor, and waits until its end lies unread in the loop's topic.
    async fn end_of_the_neighbor_waits(presence_loop: &PresenceLoop, witness: &Witness) {
        let mut second_reader = second_reader_of(presence_loop).await;
        closed_within_the_documented_latency(witness.close()).await;
        event_where(&mut second_reader, |event| {
            matches!(event, GossipEvent::NeighborDown(_)).then_some(())
        })
        .await;
    }

    #[tokio::test]
    async fn spec_3_8_a_stop_taken_after_a_member_stood_still_holds_its_departure_when_its_last_neighbor_went_meanwhile()
     {
        let scratch = Scratch::new("still-stop").await;
        let presence_loop = idle_presence_loop(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
        )
        .await;
        let witness =
            Witness::joined_through(WITNESS_SEED, None, presence_loop.endpoint.endpoint()).await;
        let presence_loop = answered_within(
            NEIGHBOR_WAIT,
            "witness told as the loop's neighbor",
            Box::pin(told_of(presence_loop, secret_key(WITNESS_SEED).public())),
        )
        .await
        .or_fail_the_test();
        end_of_the_neighbor_waits(&presence_loop, &witness).await;

        let stopped = answered_within(
            PAYLOAD_WAIT,
            "stop taken by the loop",
            Box::pin(taken_through(
                woken_by(
                    presence_loop,
                    Wake::Loop(LoopEvent::Depart {
                        stopped_at_ms: wall_clock_ms(),
                    }),
                ),
                |wake| matches!(wake, Wake::Loop(LoopEvent::Depart { .. })),
            )),
        )
        .await
        .or_fail_the_test();

        assert!(
            matches!(
                stopped.departure_hold,
                DepartureHold::UntilFirstNeighbor { .. }
            ),
            "the Departure went out to a neighbor that had gone"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_departure_held_for_a_neighbor_is_held_on_when_that_neighbor_came_and_went_while_the_member_stood_still()
     {
        let scratch = Scratch::new("still-held").await;
        let presence_loop = idle_presence_loop(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
        )
        .await;
        presence_loop.state.hand_to_loop(LoopEvent::Depart {
            stopped_at_ms: wall_clock_ms(),
        });
        let stopped = answered_within(
            PAYLOAD_WAIT,
            "stop taken by the loop",
            Box::pin(taken_through(presence_loop, |wake| {
                matches!(wake, Wake::Loop(LoopEvent::Depart { .. }))
            })),
        )
        .await
        .or_fail_the_test();
        let witness =
            Witness::joined_through(WITNESS_SEED, None, stopped.endpoint.endpoint()).await;
        let stopped = answered_within(
            NEIGHBOR_WAIT,
            "witness told as the stopped loop's neighbor",
            Box::pin(told_of(stopped, secret_key(WITNESS_SEED).public())),
        )
        .await
        .or_fail_the_test();
        end_of_the_neighbor_waits(&stopped, &witness).await;

        let mut after_the_end = answered_within(
            PAYLOAD_WAIT,
            "end of the neighbor taken by the loop",
            Box::pin(taken_through(
                woken_by(stopped, Wake::HeldDepartureDue),
                |wake| matches!(wake, Wake::Topic(Some(Ok(GossipEvent::NeighborDown(_))))),
            )),
        )
        .await
        .or_fail_the_test();
        let next = wake_ready_at_once(&mut after_the_end).await;

        assert!(
            !matches!(next, Some(Wake::HeldDepartureDue)),
            "the held Departure would go out to nobody"
        );
        assert!(
            matches!(
                after_the_end.departure_hold,
                DepartureHold::UntilFirstNeighbor { .. }
            ),
            "the held Departure went out to a neighbor that had gone"
        );
        drop(scratch);
    }

    pub(in crate::node) async fn start_pair(scratch: &Scratch) -> (Member, Member) {
        start_pair_reporting_first(scratch, record_dropping_every_event()).await
    }

    async fn start_pair_reporting_first(scratch: &Scratch, report: RunRecord) -> (Member, Member) {
        let mut members = start_members(
            scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_hosts(&[SECOND_SEED])
                    .with_report(report),
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                    .with_hosts(&[FIRST_SEED]),
            ],
        )
        .await;
        let second = members.pop().unwrap();
        let first = members.pop().unwrap();
        (first, second)
    }

    pub(in crate::node) async fn listed_within(
        member: &Member,
        seed: u8,
        within: Duration,
    ) -> Result<Peer, WaitMissed> {
        let awaited = format!("entry for the card of seed {seed} listed");
        entry_meeting_within(member, seed, &awaited, |_listed| true, within).await
    }

    #[tokio::test]
    async fn spec_3_8_members_joined_through_their_known_hosts_list_each_other_online_after_init() {
        let scratch = Scratch::new("pair").await;
        let started = tokio::time::Instant::now();

        let (first, second) = start_pair(&scratch).await;

        assert!(started.elapsed() < SPEC_JOIN_TIMEOUT_PLUS_OBSERVER_WAIT);
        assert_eq!(first.node.own_handle().as_str(), FIRST_HANDLE);
        assert_eq!(second.node.own_handle().as_str(), SECOND_HANDLE);
        let seen_by_first = listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        let seen_by_second = listed_within(&second, FIRST_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        assert_eq!(seen_by_first.effective_handle.as_str(), SECOND_HANDLE);
        assert_eq!(seen_by_first.public.as_deref(), Some(SECOND_PUBLIC));
        assert_eq!(seen_by_first.status, Status::Online);
        assert_eq!(seen_by_second.effective_handle.as_str(), FIRST_HANDLE);
        assert_eq!(seen_by_second.public.as_deref(), Some(FIRST_PUBLIC));
        assert_eq!(seen_by_second.status, Status::Online);
        drop(scratch);
    }

    /// A client of the inbox socket that has sent its `since` line, as a bridge does.
    pub(in crate::node) async fn client_asking_for_every_frame(
        inbox_path: &Path,
    ) -> tokio::net::UnixStream {
        let mut client = tokio::net::UnixStream::connect(inbox_path).await.unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut client, b"{\"since\": 0}\n")
            .await
            .unwrap();
        client
    }

    /// A client of the member's inbox socket that the member counts as attached.
    pub(in crate::node) async fn attached_client(member: &Member) -> tokio::net::UnixStream {
        let client = client_asking_for_every_frame(&member.inbox_path).await;
        found_within(INBOX_FRAME_WAIT, "the attached inbox client", async || {
            member.node.state.is_attached().then_some(())
        })
        .await
        .or_fail_the_test();
        client
    }

    pub(in crate::node) async fn inbox_frames(
        member: &Member,
        count: usize,
    ) -> Vec<serde_json::Value> {
        inbox_frames_at(&member.inbox_path, count).await
    }

    /// The first frames of the inbox served at the path, as many as counted.
    pub(in crate::node) async fn inbox_frames_at(
        inbox_path: &Path,
        count: usize,
    ) -> Vec<serde_json::Value> {
        let client = client_asking_for_every_frame(inbox_path).await;
        let mut reader = tokio::io::BufReader::new(client);
        let mut frames = Vec::new();
        for _ in 0..count {
            let mut line = String::new();
            answered_within(
                INBOX_FRAME_WAIT,
                "an inbox frame line",
                tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line),
            )
            .await
            .or_fail_the_test()
            .unwrap();
            frames.push(serde_json::from_str(&line).unwrap());
        }
        frames
    }

    /// An id that no byte shares with the one every message of these tests bears unless it is given another.
    fn id_of_another_message() -> crate::wire::MessageId {
        MESSAGE_ID.map(|byte| !byte)
    }

    pub(in crate::node) fn message_to(seed: u8, handle: &str) -> Message {
        Message {
            v: Version::CURRENT,
            id: MESSAGE_ID,
            to: card(seed),
            handle: handle.to_owned(),
            attached: true,
            sent_at: MESSAGE_SENT_AT,
            body: MESSAGE_BODY.to_owned(),
            mac: ZERO_MAC,
        }
    }

    /// How long a file takes at most to reach a member on this machine: chosen, not measured.
    const FILE_ARRIVES_WITHIN: Duration = Duration::from_secs(10);

    const FILE_ID: MessageId = [6; 16];
    /// The id as a path has it.
    const FILE_ID_TEXT: &str = "06060606-0606-0606-0606-060606060606";

    /// A file for the first member as the second one announces it.
    fn file_for_the_first() -> SentFile {
        let message = message_to(FIRST_SEED, SECOND_HANDLE);
        SentFile {
            v: message.v,
            id: FILE_ID,
            to: message.to,
            handle: message.handle,
            attached: message.attached,
            sent_at: message.sent_at,
            name: "notes".to_owned(),
            contents: b"late".to_vec(),
            mac: message.mac,
        }
    }

    #[test]
    fn a_file_goes_to_a_member_point_9_a_member_answers_others_while_the_disk_holds_up_a_file() {
        run_with_one_blocking_thread(async {
            let scratch = Scratch::new("slow-disk").await;
            let mut members = start_members(
                &scratch,
                vec![
                    MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
                    MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                        .reaching(&[FIRST_SEED]),
                ],
            )
            .await;
            let second = members.pop().unwrap();
            let first = members.pop().unwrap();
            let receiver = first.endpoint.id();
            let sender = Arc::new(DirectClient::new(
                second.endpoint.clone(),
                keys(),
                ClientTimeouts::SPEC,
                crate::net::direct::tests::unrecorded_register(),
            ));
            let disk = StandingDisk::from_here_on();

            let sending = tokio::spawn({
                let sender = Arc::clone(&sender);
                async move {
                    sender
                        .send_transfer(
                            receiver,
                            crate::transfer::Transfer::File(file_for_the_first()),
                        )
                        .await
                }
            });
            found_within(FILE_ARRIVES_WITHIN, "the arrival of the file", async || {
                first
                    .node
                    .state
                    .has_arrived(card(SECOND_SEED), FILE_ID)
                    .then_some(())
            })
            .await
            .or_fail_the_test();
            let answered_meanwhile = sender
                .send_transfer(receiver, message_to(FIRST_SEED, SECOND_HANDLE))
                .await;
            let file_waited = !sending.is_finished();
            disk.goes_on().await;

            assert!(answered_meanwhile.is_ok_and(|ack| ack.accepted));
            assert!(file_waited);
            assert!(sending.await.unwrap().is_ok_and(|ack| ack.accepted));
            let bodies: Vec<serde_json::Value> = inbox_frames(&first, 2)
                .await
                .into_iter()
                .map(|frame| frame["body"].clone())
                .collect();
            assert_eq!(bodies[0], MESSAGE_BODY);
            assert!(
                bodies[1]
                    .as_str()
                    .is_some_and(|line| line.ends_with("/notes")),
                "{bodies:?}"
            );
            drop(scratch);
        });
    }

    #[test]
    fn a_file_goes_to_a_member_point_9_a_second_arrival_waits_for_the_disk_as_the_first_does_and_tells_nothing_of_its_own()
     {
        run_with_one_blocking_thread(async {
            let scratch = Scratch::new("slow-twice").await;
            let first = start_members(
                &scratch,
                vec![MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)],
            )
            .await
            .pop()
            .unwrap();
            let state = &first.node.state;
            let disk = StandingDisk::from_here_on();

            let mut arrivals = [(); 2]
                .map(|()| Box::pin(state.receive_file(card(SECOND_SEED), file_for_the_first())));
            for arrival in &mut arrivals {
                assert_eq!(answered_at_once(arrival).await, None);
            }
            disk.goes_on().await;
            for arrival in arrivals {
                assert_eq!(arrival.await, Ok(false));
            }

            state.receive_message(card(SECOND_SEED), message_to(FIRST_SEED, SECOND_HANDLE));
            let bodies: Vec<serde_json::Value> = inbox_frames(&first, 2)
                .await
                .into_iter()
                .map(|frame| frame["body"].clone())
                .collect();
            assert_eq!(bodies[1], MESSAGE_BODY, "one line of the file and no other");
            drop(scratch);
        });
    }

    #[tokio::test]
    async fn a_file_goes_to_a_member_point_6_a_runtime_directory_that_went_away_meanwhile_is_made_anew_for_its_user_alone()
     {
        let scratch = Scratch::new("runtime-gone").await;
        let files = received_files_in(&scratch.root);
        std::fs::remove_dir_all(scratch.directories.runtime_directory()).unwrap();

        let kept = files
            .keep(FILE_ID, &FileName::try_from("notes").unwrap(), b"late")
            .unwrap();

        for directory in kept.path.ancestors().skip(1).take(3) {
            let mode = std::fs::metadata(directory).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{directory:?}");
        }
        drop(scratch);
    }

    #[tokio::test]
    async fn a_file_goes_to_a_member_point_9_a_file_that_has_its_name_has_arrived_though_its_temporary_name_stays()
     {
        let scratch = Scratch::new("leftover").await;
        let (record, events) = events_kept();
        let first = start_members(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_report(record)
                    .removing_temporaries_by(|_temporary| {
                        Err(std::io::ErrorKind::PermissionDenied.into())
                    }),
            ],
        )
        .await
        .pop()
        .unwrap();
        let files = directories_in(&scratch.root).received_files_directory();
        let kept = files.join(FILE_ID_TEXT).join("notes");
        let left_behind = files.join(format!("{FILE_ID_TEXT}.0.tmp"));

        let taken = first
            .node
            .state
            .receive_file(card(SECOND_SEED), file_for_the_first())
            .await;

        assert_eq!(taken, Ok(false));
        assert_eq!(std::fs::read(&kept).unwrap(), b"late");
        assert_eq!(
            inbox_frames(&first, 1).await[0]["body"],
            format!("{SECOND_HANDLE} sent you a file: {}", kept.display())
        );
        let told: Vec<_> = events
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, _fields, line)| name.starts_with("inbox.") && line.is_some())
            .cloned()
            .collect();
        assert_eq!(
            told,
            [(
                "inbox.temporary_file_left_behind",
                vec![("message", serde_json::Value::from(FILE_ID_TEXT))],
                Some(format!(
                    "a file that a member sent was written, and {} was left behind: permission denied",
                    left_behind.display()
                ))
            )]
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn test_8_message_from_a_card_whose_presence_was_never_seen_is_accepted_and_lists_the_sender_online()
     {
        let scratch = Scratch::new("t8").await;
        let (record, mut recorded) = recorded_events();
        let mut members = start_members(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(record),
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC).reaching(&[FIRST_SEED]),
            ],
        )
        .await;
        let second = members.pop().unwrap();
        let first = members.pop().unwrap();
        assert_eq!(first.node.peers(), Vec::<Peer>::new());
        let sender = DirectClient::new(
            second.endpoint.clone(),
            keys(),
            ClientTimeouts::SPEC,
            crate::net::direct::tests::unrecorded_register(),
        );

        let message = message_to(FIRST_SEED, SECOND_HANDLE);
        let ack = sender
            .send_transfer(first.endpoint.id(), message)
            .await
            .unwrap();

        assert!(ack.accepted);
        let listed = listed_within(&first, SECOND_SEED, Duration::ZERO)
            .await
            .or_fail_the_test();
        assert_eq!(listed.effective_handle.as_str(), SECOND_HANDLE);
        assert_eq!(listed.status, Status::Online);
        assert!(listed.attached);
        let frame = inbox_frames(&first, 1).await.remove(0);
        assert_eq!(frame["from"], SECOND_HANDLE);
        assert_eq!(frame["body"], MESSAGE_BODY);
        assert_eq!(frame["id"], MESSAGE_ID_TEXT);
        assert_eq!(frame["sent_at"], MESSAGE_SENT_AT);
        for _ in 0..LOOKUP_RECORDS_OF_A_PEER_INTRODUCING_BOTH_WAYS {
            next_recorded_meeting(
                &mut recorded,
                LOOKUP_REPLACED,
                |fields| fields.contains(&(PEER, short_peer_id(SECOND_SEED))),
                INTRODUCE_ROUND_TRIP,
            )
            .await
            .or_fail_the_test();
        }
        let after_introduce = listed_within(&first, SECOND_SEED, Duration::ZERO)
            .await
            .or_fail_the_test();
        assert_eq!(after_introduce.status, Status::Online);
        assert_eq!(after_introduce.public.as_deref(), Some(SECOND_PUBLIC));
        drop(scratch);
    }

    struct WitnessHost {
        own_card: crate::wire::WirePublicKey,
        handle: Arc<Mutex<Option<&'static str>>>,
        addr: Addr,
        probes_answered: Arc<std::sync::atomic::AtomicUsize>,
        introductions: Introductions,
        before_the_next_ack: BeforeTheNextAck,
    }

    type Introductions =
        Arc<tokio::sync::watch::Sender<Vec<(crate::wire::WirePublicKey, Introduce)>>>;

    /// What a witness does once it has taken an Introduce and before it acknowledges it, once.
    type BeforeTheNextAck = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

    #[derive(Debug)]
    struct CountingConnections {
        server: DirectServer<WitnessHost>,
        connections: Arc<std::sync::atomic::AtomicUsize>,
        accepted: Arc<std::sync::Mutex<Vec<iroh::endpoint::Connection>>>,
    }

    impl iroh::protocol::ProtocolHandler for CountingConnections {
        async fn accept(
            &self,
            connection: iroh::endpoint::Connection,
        ) -> Result<(), iroh::protocol::AcceptError> {
            self.connections
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.accepted.lock().unwrap().push(connection.clone());
            self.server.accept(connection).await
        }
    }

    impl DirectHost for WitnessHost {
        fn is_stopping(&self) -> bool {
            false
        }

        fn own_card(&self) -> Option<crate::wire::WirePublicKey> {
            Some(self.own_card)
        }

        fn is_attached(&self) -> bool {
            self.probes_answered
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            false
        }

        fn receive_message(&self, _sender: crate::wire::WirePublicKey, _message: Message) -> bool {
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
            sender: crate::wire::WirePublicKey,
            introduce: Introduce,
        ) -> IntroduceAck {
            self.introductions
                .send_modify(|taken| taken.push((sender, introduce)));
            let before_this_ack = self.before_the_next_ack.lock().unwrap().take();
            if let Some(act) = before_this_ack {
                act();
            }
            IntroduceAck {
                v: Version::CURRENT,
                handle: self.handle.lock().unwrap().map(str::to_owned),
                public: WITNESS_PUBLIC.to_vec(),
                attached: false,
                addr: self.addr.clone(),
                mac: ZERO_MAC,
            }
        }
    }

    pub(in crate::node) struct Witness {
        gossip: Gossip,
        topic: NetworkTopic,
        handle: Arc<Mutex<Option<&'static str>>>,
        probes_answered: Arc<std::sync::atomic::AtomicUsize>,
        introductions: Introductions,
        before_the_next_ack: BeforeTheNextAck,
        direct_connections: Arc<std::sync::atomic::AtomicUsize>,
        pub(in crate::node) accepted: Arc<std::sync::Mutex<Vec<iroh::endpoint::Connection>>>,
        node_endpoint: NodeEndpoint,
        router: StartedRouter,
    }

    impl Witness {
        pub(in crate::node) async fn joined_through(
            seed: u8,
            handle: Option<&'static str>,
            through: &BoundEndpoint,
        ) -> Self {
            let node_endpoint = answered_within(
                WITNESS_JOIN_WAIT,
                "endpoint bound for the witness",
                Box::pin(bind(seed)),
            )
            .await
            .or_fail_the_test();
            Self::joined_on(node_endpoint, handle, through).await
        }

        /// The witness holding the card on 127.0.0.1 alone, where a member of a network without a host dials that card.
        pub(in crate::node) async fn joined_on_loopback(
            card: SecretKey,
            handle: Option<&'static str>,
            through: &BoundEndpoint,
        ) -> Self {
            let node_endpoint = answered_within(
                WITNESS_JOIN_WAIT,
                "endpoint bound for the witness",
                Box::pin(bind_card_holding(
                    card,
                    WITNESS_SEED,
                    crate::net::direct::tests::unrecorded_register(),
                    EndpointPlacement::OnLoopbackAlone,
                    WayOut::default(),
                )),
            )
            .await
            .or_fail_the_test();
            Self::joined_on(node_endpoint, handle, through).await
        }

        /// The witness on the endpoint, answering direct requests under the handle and on the topic through the other node.
        async fn joined_on(
            node_endpoint: NodeEndpoint,
            handle: Option<&'static str>,
            through: &BoundEndpoint,
        ) -> Self {
            node_endpoint.replace_address(through.addr());
            let handle = Arc::new(Mutex::new(handle));
            let gossip = node_endpoint.endpoint().spawn_gossip();
            let probes_answered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let introductions = Introductions::default();
            let before_the_next_ack = BeforeTheNextAck::default();
            let host = WitnessHost {
                own_card: node_endpoint.endpoint().id().into(),
                handle: Arc::clone(&handle),
                addr: node_endpoint.endpoint().wire_addr(),
                probes_answered: Arc::clone(&probes_answered),
                introductions: Arc::clone(&introductions),
                before_the_next_ack: Arc::clone(&before_the_next_ack),
            };
            let direct_connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let accepted = Arc::new(std::sync::Mutex::new(Vec::new()));
            let counting = CountingConnections {
                server: DirectServer::new(keys(), host, &node_endpoint),
                connections: Arc::clone(&direct_connections),
                accepted: Arc::clone(&accepted),
            };
            let router = node_endpoint.endpoint().start_router(|protocols| {
                protocols
                    .accept(DIRECT_ALPN, counting)
                    .accept(GOSSIP_ALPN, gossip.clone())
            });
            let mut topic = answered_within(
                WITNESS_JOIN_WAIT,
                "topic subscribed to by the witness",
                NetworkTopic::join(
                    &gossip,
                    keys(),
                    secret_key(OWNER_SEED).public(),
                    vec![through.id()],
                    Arc::new(RuntimeClock),
                ),
            )
            .await
            .or_fail_the_test()
            .unwrap();
            answered_within(WITNESS_JOIN_WAIT, "the witness's join", async {
                while topic.next_event().await.unwrap().unwrap() != GossipEvent::Joined {}
            })
            .await
            .or_fail_the_test();
            Self {
                gossip,
                topic,
                handle,
                probes_answered,
                introductions,
                before_the_next_ack,
                direct_connections,
                accepted,
                node_endpoint,
                router,
            }
        }

        /// Has the witness, already on the topic, join it through another node too.
        pub(in crate::node) async fn joins_through(&self, other: &BoundEndpoint) {
            self.node_endpoint.replace_address(other.addr());
            NetworkTopic::join(
                &self.gossip,
                keys(),
                secret_key(OWNER_SEED).public(),
                vec![other.id()],
                Arc::new(RuntimeClock),
            )
            .await
            .unwrap();
        }

        /// Waits until the witness's own topic tells of the seed's node as a neighbor, from when on the witness's broadcasts reach it.
        pub(in crate::node) async fn neighbored_by(&mut self, seed: u8) {
            let node = secret_key(seed).public();
            answered_within(
                WITNESS_JOIN_WAIT,
                "the member as a neighbor of the witness",
                async {
                    while self.topic.next_event().await.unwrap().unwrap()
                        != GossipEvent::NeighborUp(node)
                    {}
                },
            )
            .await
            .or_fail_the_test();
        }

        /// Waits until the witness's own topic tells that the seed's node is its neighbor no more.
        pub(in crate::node) async fn loses_the_neighbor(&mut self, seed: u8) {
            let node = secret_key(seed).public();
            answered_within(
                WITNESS_JOIN_WAIT,
                "the loss of the member as a neighbor of the witness",
                async {
                    while self.topic.next_event().await.unwrap().unwrap()
                        != GossipEvent::NeighborDown(node)
                    {}
                },
            )
            .await
            .or_fail_the_test();
        }

        /// Answers every later Introduce under the handle.
        pub(in crate::node) fn takes_the_handle(&self, handle: &'static str) {
            *self.handle.lock().unwrap() = Some(handle);
        }

        /// The witness's endpoint.
        pub(in crate::node) const fn endpoint(&self) -> &BoundEndpoint {
            self.node_endpoint.endpoint()
        }

        /// The address the witness's endpoint is reached at.
        pub(in crate::node) fn address(&self) -> iroh::EndpointAddr {
            self.node_endpoint.endpoint().addr()
        }

        /// The first Introduce the witness took from the card of the seed, waiting for one within the wait.
        pub(in crate::node) async fn first_introduce_from(
            &self,
            seed: u8,
            within: Duration,
        ) -> Result<Introduce, WaitMissed> {
            let missed = || {
                WaitMissed::new(
                    &format!("Introduce from the card of seed {seed} taken by the witness"),
                    within,
                )
            };
            let from_the_card = |(sender, _introduce): &(crate::wire::WirePublicKey, Introduce)| {
                *sender == card(seed)
            };
            let mut taken = self.introductions.subscribe();
            let taken = tokio::time::timeout(
                within,
                taken.wait_for(|taken| taken.iter().any(from_the_card)),
            )
            .await
            .map_err(|_elapsed| missed())?
            .map_err(|_closed| missed())?;
            taken
                .iter()
                .find(|entry| from_the_card(entry))
                .map(|(_sender, introduce)| introduce.clone())
                .ok_or_else(missed)
        }

        /// How many Introduces the witness has taken from the card of the seed.
        pub(in crate::node) fn introduces_taken_from(&self, seed: u8) -> usize {
            self.introductions
                .borrow()
                .iter()
                .filter(|(sender, _introduce)| *sender == card(seed))
                .count()
        }

        /// Closes the witness's endpoint, so it leaves the topic and answers no direct request.
        pub(in crate::node) async fn close(&self) {
            self.router.shut_down_within_bound().await.unwrap();
        }

        /// Leaves the topic while the returned router still answers direct requests and gossip connections, the returned gossip being on no topic.
        pub(in crate::node) fn off_the_topic(self) -> (Gossip, StartedRouter) {
            (self.gossip, self.router)
        }

        /// Leaves the topic while the returned router still answers direct requests.
        pub(in crate::node) fn leave_topic(self) -> StartedRouter {
            self.router
        }

        pub(in crate::node) async fn broadcast_as(&self, signer_seed: u8, payload: Payload) {
            self.broadcast_signed_by(&secret_key(signer_seed), payload)
                .await;
        }

        /// Broadcasts the payload signed by the card.
        pub(in crate::node) async fn broadcast_signed_by(
            &self,
            signer: &SecretKey,
            payload: Payload,
        ) {
            self.topic.broadcast(signer, payload).await.unwrap();
        }

        /// Broadcasts the witness's own Presence with the address it is reached at, so a member hearing it holds the witness Online with that address.
        pub(in crate::node) async fn announce_itself(&self, seed: u8, handle: &str) {
            self.broadcast_as(
                seed,
                Payload::Presence(Presence {
                    v: Version::CURRENT,
                    card: card(seed),
                    handle: handle.to_owned(),
                    public: WITNESS_PUBLIC.to_vec(),
                    attached: false,
                    addr: self.node_endpoint.endpoint().wire_addr(),
                    seq: wall_clock_ms(),
                    mac: ZERO_MAC,
                    sig: ZERO_SIGNATURE,
                }),
            )
            .await;
        }

        /// Broadcasts a Presence of the marker card, which no member has met.
        pub(in crate::node) async fn broadcast_marker(&self, marker_seed: u8) {
            self.broadcast_as(
                marker_seed,
                presence_of(marker_seed, MARKER_HANDLE, MARKER_PUBLIC, wall_clock_ms()),
            )
            .await;
        }

        /// Broadcasts the bytes on the topic as they are, sealed or not.
        pub(in crate::node) async fn broadcast_bytes(&self, bytes: Vec<u8>) {
            self.topic.broadcast_bytes(bytes).await.unwrap();
        }

        /// The seqs of the Presences of the card of the seed that the witness's topic holds ready to read, taking each.
        pub(in crate::node) async fn ready_presence_seqs_of(&mut self, seed: u8) -> Vec<u64> {
            let mut seqs = Vec::new();
            while let Ok(Some(event)) =
                tokio::time::timeout(Duration::ZERO, self.topic.next_event()).await
            {
                if let Ok(GossipEvent::Payload(payload)) = event
                    && let Payload::Presence(presence) = Payload::from(*payload)
                    && presence.card == card(seed)
                {
                    seqs.push(presence.seq);
                }
            }
            seqs
        }

        pub(in crate::node) async fn payload_where(
            &mut self,
            within: Duration,
            mut pick: impl FnMut(&Payload) -> bool + Send,
        ) -> Result<Payload, WaitMissed> {
            tokio::time::timeout(within, async {
                loop {
                    if let Some(Ok(GossipEvent::Payload(payload))) = self.topic.next_event().await {
                        let payload = Payload::from(*payload);
                        if pick(&payload) {
                            return payload;
                        }
                    }
                }
            })
            .await
            .map_err(|_elapsed| {
                WaitMissed::new("payload the witness's pick accepts on its topic", within)
            })
        }
    }

    fn presence_of(seed: u8, handle: &str, public: &[u8], seq: u64) -> Payload {
        Payload::Presence(unattached_presence_of(seed, handle, public, seq))
    }

    /// The address of a card that names the unreachable relay and no direct address.
    fn at_the_unreachable_relay() -> Addr {
        Addr::from_endpoint_report([UNREACHABLE_RELAY.to_owned()], [])
    }

    /// The Presence of the seed's card while no client is attached to its inbox.
    fn unattached_presence_of(seed: u8, handle: &str, public: &[u8], seq: u64) -> Presence {
        Presence {
            v: Version::CURRENT,
            card: card(seed),
            handle: handle.to_owned(),
            public: public.to_vec(),
            attached: false,
            addr: at_the_unreachable_relay(),
            seq,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        }
    }

    async fn marker_reaches(member: &Member, witness: &Witness, marker_seed: u8) {
        witness.broadcast_marker(marker_seed).await;
        listed_within(member, marker_seed, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
    }

    pub(in crate::node) async fn start_third_through_second(
        scratch: &Scratch,
        second: &Member,
        third_handle: &'static str,
    ) -> Member {
        let mut third = start_members_reaching(
            scratch,
            vec![
                MemberPlan::new(THIRD_SEED, third_handle, THIRD_PUBLIC).with_hosts(&[SECOND_SEED]),
            ],
            &[(SECOND_SEED, second.endpoint.addr())],
        )
        .await;
        third.pop().unwrap()
    }

    #[tokio::test]
    async fn test_19_a_member_sees_a_third_member_joined_through_another_within_the_observer_wait()
    {
        let scratch = Scratch::new("t19").await;
        let (first, second) = start_pair(&scratch).await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();

        let _third = start_third_through_second(&scratch, &second, THIRD_HANDLE).await;
        let third_presence_sent = tokio::time::Instant::now();
        let seen = listed_within(&first, THIRD_SEED, SPEC_OBSERVER_WAIT).await;

        assert!(third_presence_sent.elapsed() <= SPEC_OBSERVER_WAIT);
        let seen = seen.expect("the entry of THIRD_SEED listed at first within SPEC_OBSERVER_WAIT");
        assert_eq!(seen.effective_handle.as_str(), THIRD_HANDLE);
        assert_eq!(seen.public.as_deref(), Some(THIRD_PUBLIC));
        assert_eq!(seen.status, Status::Online);
        drop(scratch);
    }

    #[tokio::test]
    async fn test_7_a_second_member_requesting_a_taken_handle_assigns_itself_h_2_at_init_and_every_node_agrees()
     {
        let scratch = Scratch::new("t7").await;
        let (first, second) = start_pair(&scratch).await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();

        let third = start_third_through_second(&scratch, &second, FIRST_HANDLE).await;

        assert_eq!(
            third.node.own_handle().as_str(),
            SECOND_EFFECTIVE_FIRST_HANDLE
        );
        let at_first = listed_within(&first, THIRD_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        let at_second = listed_within(&second, THIRD_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        assert_eq!(
            at_first.effective_handle.as_str(),
            SECOND_EFFECTIVE_FIRST_HANDLE
        );
        assert_eq!(
            at_second.effective_handle.as_str(),
            SECOND_EFFECTIVE_FIRST_HANDLE
        );
        drop(scratch);
    }

    pub(in crate::node) async fn status_within(
        member: &Member,
        seed: u8,
        awaited: &str,
        wanted: impl Fn(Status) -> bool + Send + Sync,
        within: Duration,
    ) -> Result<Peer, WaitMissed> {
        entry_meeting_within(member, seed, awaited, |peer| wanted(peer.status), within).await
    }

    const LATE_DEPARTURE_SEQ_AFTER_START_MS: u64 = 10_000;
    const LATE_DEPARTURE_ARRIVAL_AFTER_SEQ_MS: u64 = 20_000;

    pub(in crate::node) fn departure_of(seed: u8, seq: u64) -> Payload {
        Payload::Departure(crate::wire::Departure {
            v: Version::CURRENT,
            card: card(seed),
            seq,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    /// A member's loop at the placement, not yet running, that took the record of its first host.
    pub(super) async fn member_that_learned_a_host(
        scratch: &Scratch,
        placement: EndpointPlacement,
    ) -> Box<PresenceLoop> {
        let mut member = idle_presence_loop(
            scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .placed(placement)
                .with_clock(frozen_clock(FROZEN_CLOCK_MS)),
        )
        .await;
        let record = opened_record(HOST_SEED, HOST_RELAY, FROZEN_CLOCK_MS / MILLIS_PER_SECOND);
        member.take_payload(record.unwrap(), FROZEN_CLOCK_MS).await;
        member
    }

    /// Whether a member at the placement holds the relay of a host in its relay map once it has taken that host's record.
    async fn takes_the_relay_of_a_host_it_learns(tag: &str, placement: EndpointPlacement) -> bool {
        let scratch = Scratch::new(tag).await;
        let member = member_that_learned_a_host(&scratch, placement).await;
        let takes = member.endpoint.relay_map().contains(&relay_url(HOST_RELAY));
        drop(scratch);
        takes
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_1_a_member_on_loopback_takes_no_relay_of_a_host_it_learns_and_one_on_every_address_does()
     {
        let on_loopback = EndpointPlacement::OnLoopbackAlone;
        let on_every_address = EndpointPlacement::default();

        assert!(!takes_the_relay_of_a_host_it_learns("loopback", on_loopback).await);
        assert!(takes_the_relay_of_a_host_it_learns("every", on_every_address).await);
    }

    #[tokio::test]
    async fn test_20_a_replayed_earlier_presence_changes_nothing_and_after_departure_leaves_the_member_gone()
     {
        let scratch = Scratch::new("t20").await;
        let earlier_session_seq = wall_clock_ms();
        let (record, mut recorded) = recorded_events();
        let (first, second) = start_pair_reporting_first(&scratch, record).await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        let witness = Witness::joined_through(WITNESS_SEED, None, &first.endpoint).await;

        witness
            .broadcast_as(
                SECOND_SEED,
                presence_of(
                    SECOND_SEED,
                    SECOND_HANDLE,
                    REPLAYED_PUBLIC,
                    earlier_session_seq,
                ),
            )
            .await;
        recorded_payload_dropped_by(
            &mut recorded,
            NOT_NEWER_THAN_HELD_RULE,
            (PRESENCE_KIND, SECOND_SEED, earlier_session_seq),
        )
        .await;
        let after_replay = listed_within(&first, SECOND_SEED, Duration::ZERO)
            .await
            .or_fail_the_test();
        assert_eq!(after_replay.public.as_deref(), Some(SECOND_PUBLIC));
        assert_eq!(after_replay.status, Status::Online);
        drop(second);

        witness
            .broadcast_as(SECOND_SEED, departure_of(SECOND_SEED, wall_clock_ms()))
            .await;
        status_within(
            &first,
            SECOND_SEED,
            "second member listed as gone by the first",
            |status| matches!(status, Status::Gone { .. }),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        witness
            .broadcast_as(
                SECOND_SEED,
                presence_of(
                    SECOND_SEED,
                    SECOND_HANDLE,
                    REPLAYED_PUBLIC,
                    earlier_session_seq + 1,
                ),
            )
            .await;
        recorded_payload_dropped_by(
            &mut recorded,
            NOT_NEWER_THAN_HELD_RULE,
            (PRESENCE_KIND, SECOND_SEED, earlier_session_seq + 1),
        )
        .await;

        let after_departure = listed_within(&first, SECOND_SEED, Duration::ZERO)
            .await
            .or_fail_the_test();
        assert!(matches!(after_departure.status, Status::Gone { .. }));
        assert_eq!(after_departure.public.as_deref(), Some(SECOND_PUBLIC));
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_receiver_takes_a_departure_that_reaches_it_twenty_seconds_after_its_seq_and_refuses_the_presences_below_it()
     {
        let scratch = Scratch::new("late-departure").await;
        let started_ms = wall_clock_ms();
        let (clock, reading) = settable_clock(started_ms);
        let (record, mut recorded) = recorded_events();
        let mut members = start_members(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_hosts(&[SECOND_SEED])
                    .with_clock(clock)
                    .with_report(record),
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                    .with_hosts(&[FIRST_SEED]),
            ],
        )
        .await;
        members.pop().unwrap();
        let first = members.pop().unwrap();
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        let witness = Witness::joined_through(WITNESS_SEED, None, &first.endpoint).await;
        let departure_seq = started_ms.saturating_add(LATE_DEPARTURE_SEQ_AFTER_START_MS);
        reading.store(
            departure_seq.saturating_add(LATE_DEPARTURE_ARRIVAL_AFTER_SEQ_MS),
            std::sync::atomic::Ordering::SeqCst,
        );

        witness
            .broadcast_as(SECOND_SEED, departure_of(SECOND_SEED, departure_seq))
            .await;
        status_within(
            &first,
            SECOND_SEED,
            "second member listed as gone by the first",
            |status| matches!(status, Status::Gone { .. }),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        witness
            .broadcast_as(
                SECOND_SEED,
                presence_of(
                    SECOND_SEED,
                    SECOND_HANDLE,
                    REPLAYED_PUBLIC,
                    departure_seq.saturating_sub(1),
                ),
            )
            .await;
        recorded_payload_dropped_by(
            &mut recorded,
            NOT_NEWER_THAN_HELD_RULE,
            (PRESENCE_KIND, SECOND_SEED, departure_seq.saturating_sub(1)),
        )
        .await;

        let after_the_presence = listed_within(&first, SECOND_SEED, Duration::ZERO)
            .await
            .or_fail_the_test();
        assert!(matches!(after_the_presence.status, Status::Gone { .. }));
        assert_eq!(after_the_presence.public.as_deref(), Some(SECOND_PUBLIC));

        witness
            .broadcast_as(THIRD_SEED, departure_of(THIRD_SEED, departure_seq))
            .await;
        recorded_payload_taken(&mut recorded, (DEPARTURE_KIND, THIRD_SEED, departure_seq)).await;
        witness
            .broadcast_as(
                THIRD_SEED,
                presence_of(
                    THIRD_SEED,
                    SECOND_HANDLE,
                    REPLAYED_PUBLIC,
                    departure_seq.saturating_sub(1),
                ),
            )
            .await;
        recorded_payload_dropped_by(
            &mut recorded,
            NOT_NEWER_THAN_DEPARTURE_RULE,
            (PRESENCE_KIND, THIRD_SEED, departure_seq.saturating_sub(1)),
        )
        .await;
        let unheld_card_after_its_departure =
            listed_within(&first, THIRD_SEED, Duration::ZERO).await;
        assert!(
            unheld_card_after_its_departure.is_err(),
            "a card the receiver held no entry for was listed after a Presence below its late Departure: {unheld_card_after_its_departure:?}"
        );
        drop(scratch);
    }

    pub(in crate::node) async fn spawn_member(
        scratch: &Scratch,
        plan: MemberPlan,
    ) -> (BoundEndpoint, JoinHandle<Member>) {
        let node_endpoint = plan.bound().await;
        let endpoint = node_endpoint.endpoint().clone();
        let inbox = plan
            .inbox
            .clone()
            .unwrap_or_else(|| scratch.inbox(plan.seed));
        let inbox_path = scratch.directories.inbox_socket_file(u32::from(plan.seed));
        let config_path = scratch.network_file(plan.seed);
        let starting = tokio::spawn(start_member(
            plan,
            node_endpoint,
            (inbox, inbox_path),
            config_path,
        ));
        (endpoint, starting)
    }

    pub(in crate::node) async fn start_witnessed(
        scratch: &Scratch,
        plan: MemberPlan,
        witness_handle: Option<&'static str>,
    ) -> (Member, Witness) {
        let (endpoint, starting) = spawn_member(scratch, plan).await;
        let witness = Witness::joined_through(WITNESS_SEED, witness_handle, &endpoint).await;
        (starting.await.unwrap(), witness)
    }

    pub(in crate::node) fn frozen_clock(milliseconds: u64) -> Clock {
        Arc::new(move || milliseconds)
    }

    pub(in crate::node) fn settable_clock(
        start_ms: u64,
    ) -> (Clock, Arc<std::sync::atomic::AtomicU64>) {
        let reading = Arc::new(std::sync::atomic::AtomicU64::new(start_ms));
        let read = Arc::clone(&reading);
        (
            Arc::new(move || read.load(std::sync::atomic::Ordering::SeqCst)),
            reading,
        )
    }

    impl MemberPlan {
        pub(in crate::node) fn with_clock(self, clock: Clock) -> Self {
            Self { clock, ..self }
        }

        pub(in crate::node) fn with_monotonic(self, monotonic: MonotonicClock) -> Self {
            Self { monotonic, ..self }
        }
    }

    fn replayed_infrastructure_of(host_seed: u8, relay: &str, ts: u64) -> Payload {
        let Payload::Infrastructure(record) = infrastructure_of(host_seed, relay, ts) else {
            panic!("infrastructure_of builds an infrastructure record");
        };
        Payload::Infrastructure(Infrastructure {
            addr: Addr::from_endpoint_report(
                [relay.to_owned()],
                [REPLAY_DIRECT_ADDRESS.parse().unwrap()],
            ),
            ..record
        })
    }

    pub(in crate::node) fn infrastructure_of(host_seed: u8, relay: &str, ts: u64) -> Payload {
        Payload::Infrastructure(Infrastructure {
            v: Version::CURRENT,
            host: card(host_seed),
            relay: crate::wire::WireRelayUrl::try_from(relay.to_owned()).unwrap(),
            addr: Addr::from_endpoint_report([relay.to_owned()], []),
            ts,
            cert: SignatureBytes(
                crate::crypto::sign_host_certificate(
                    &secret_key(OWNER_SEED),
                    &secret_key(host_seed).public(),
                )
                .to_bytes(),
            ),
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    pub(in crate::node) fn relay_url(text: &str) -> RelayUrl {
        text.parse().unwrap()
    }

    pub(in crate::node) fn saved_host(
        config_path: &std::path::Path,
        host_seed: u8,
    ) -> Option<Host> {
        let id = crate::wire::WirePublicKey::from(secret_key(host_seed).public());
        NetworkConfig::load(config_path)
            .ok()?
            .hosts
            .into_iter()
            .find(|host| host.id == id)
    }

    pub(in crate::node) async fn host_saved_within(
        config_path: &std::path::Path,
        host_seed: u8,
        within: Duration,
    ) -> Result<Host, WaitMissed> {
        let awaited = format!("host of seed {host_seed} in the network file");
        found_within(within, &awaited, async || {
            saved_host(config_path, host_seed)
        })
        .await
    }

    /// The entry the endpoint's address lookup was fed for the seed's card, none for a card never fed or a closed endpoint.
    pub(in crate::node) async fn lookup_entry(
        endpoint: &BoundEndpoint,
        seed: u8,
    ) -> Option<iroh::EndpointAddr> {
        let lookups = endpoint.address_lookup().ok()?;
        fed_address_looked_up(lookups, secret_key(seed).public()).await
    }

    pub(in crate::node) async fn relay_map_holds(endpoint: &BoundEndpoint, relay: &str) -> bool {
        let removed = endpoint
            .remove_relay_past_the_guard(&relay_url(relay))
            .await;
        if let Some(entry) = &removed {
            endpoint
                .insert_relay_past_the_guard(relay_url(relay), Arc::clone(entry))
                .await;
        }
        removed.is_some()
    }

    /// Waits until the relay map of the member holds the relay, which it gains once the record that names it is saved.
    async fn relay_in_the_map_within(member: &Member, relay: &str, within: Duration) {
        found_within(within, "relay of a host in the relay map", async || {
            relay_map_holds(&member.endpoint, relay).await.then_some(())
        })
        .await
        .or_fail_the_test();
    }

    #[tokio::test]
    async fn test_22_a_host_added_while_members_run_is_in_the_relay_map_lookup_and_configuration_within_1000_ms()
     {
        let scratch = Scratch::new("t22").await;
        let (member, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
            None,
        )
        .await;
        let record_ts = wall_clock_ms() / 1000;

        witness
            .broadcast_as(
                HOST_SEED,
                infrastructure_of(HOST_SEED, HOST_RELAY, record_ts),
            )
            .await;
        let saved = host_saved_within(&member.config_path, HOST_SEED, SPEC_HOST_ADDED_WITHIN)
            .await
            .or_fail_the_test();
        assert_eq!(saved.relay, HOST_RELAY);
        assert_eq!(saved.ts, Some(record_ts));
        assert!(matches!(saved.origin, HostOrigin::Learned { .. }));
        relay_in_the_map_within(&member, HOST_RELAY, SPEC_HOST_ADDED_WITHIN).await;
        let looked_up = lookup_entry(&member.endpoint, HOST_SEED).await.unwrap();
        assert_eq!(
            looked_up.relay_urls().cloned().collect::<Vec<_>>(),
            vec![relay_url(HOST_RELAY)]
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn test_27_a_replayed_host_record_not_newer_than_the_last_accepted_is_dropped_and_a_newer_one_accepted()
     {
        let scratch = Scratch::new("t27").await;
        let (member, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
            None,
        )
        .await;
        let record_ts = wall_clock_ms() / 1000;
        witness
            .broadcast_as(
                HOST_SEED,
                infrastructure_of(HOST_SEED, HOST_RELAY, record_ts),
            )
            .await;
        host_saved_within(&member.config_path, HOST_SEED, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();

        witness
            .broadcast_as(
                HOST_SEED,
                replayed_infrastructure_of(HOST_SEED, MOVED_HOST_RELAY, record_ts),
            )
            .await;
        witness
            .broadcast_as(
                HOST_SEED,
                replayed_infrastructure_of(HOST_SEED, MOVED_HOST_RELAY, record_ts - 1),
            )
            .await;
        witness
            .broadcast_as(
                SECOND_HOST_SEED,
                infrastructure_of(SECOND_HOST_SEED, SECOND_HOST_RELAY, record_ts),
            )
            .await;
        host_saved_within(&member.config_path, SECOND_HOST_SEED, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
        assert!(relay_map_holds(&member.endpoint, HOST_RELAY).await);
        assert!(!relay_map_holds(&member.endpoint, MOVED_HOST_RELAY).await);
        assert_eq!(
            saved_host(&member.config_path, HOST_SEED).unwrap().ts,
            Some(record_ts)
        );

        witness
            .broadcast_as(
                HOST_SEED,
                infrastructure_of(HOST_SEED, MOVED_HOST_RELAY, record_ts + 1),
            )
            .await;
        witness
            .broadcast_as(
                THIRD_HOST_SEED,
                infrastructure_of(THIRD_HOST_SEED, THIRD_HOST_RELAY, record_ts),
            )
            .await;
        host_saved_within(&member.config_path, THIRD_HOST_SEED, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
        assert!(!relay_map_holds(&member.endpoint, HOST_RELAY).await);
        assert!(relay_map_holds(&member.endpoint, MOVED_HOST_RELAY).await);
        assert_eq!(
            saved_host(&member.config_path, HOST_SEED).unwrap().ts,
            Some(record_ts + 1)
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_14_a_host_record_more_than_300_s_ahead_of_this_clock_is_dropped_and_one_300_s_ahead_accepted()
     {
        let scratch = Scratch::new("bound").await;
        let (member, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_clock(frozen_clock(FROZEN_CLOCK_MS)),
            None,
        )
        .await;
        let latest_accepted_ts =
            FROZEN_CLOCK_MS / 1000 + SPEC_INFRASTRUCTURE_RECORD_FUTURE_BOUND_SECONDS;

        witness
            .broadcast_as(
                HOST_SEED,
                infrastructure_of(HOST_SEED, HOST_RELAY, latest_accepted_ts + 1),
            )
            .await;
        witness
            .broadcast_as(
                SECOND_HOST_SEED,
                infrastructure_of(SECOND_HOST_SEED, SECOND_HOST_RELAY, latest_accepted_ts),
            )
            .await;
        host_saved_within(&member.config_path, SECOND_HOST_SEED, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();

        assert!(saved_host(&member.config_path, HOST_SEED).is_none());
        relay_in_the_map_within(&member, SECOND_HOST_RELAY, SPEC_HOST_ADDED_WITHIN).await;
        assert!(!relay_map_holds(&member.endpoint, HOST_RELAY).await);
        drop(scratch);
    }

    pub(in crate::node) fn presence_from(seed: u8) -> impl FnMut(&Payload) -> bool {
        move |payload| matches!(payload, Payload::Presence(presence) if presence.card == card(seed))
    }

    pub(in crate::node) fn presence_request_by(seed: u8) -> impl FnMut(&Payload) -> bool {
        move |payload| matches!(payload, Payload::PresenceRequest(request) if request.requester == card(seed))
    }

    fn presence_fields(payload: Result<Payload, WaitMissed>) -> (u64, bool) {
        let Payload::Presence(presence) = payload.or_fail_the_test() else {
            panic!("a presence was expected");
        };
        (presence.seq, presence.attached)
    }

    pub(in crate::node) fn presence_request_from(requester_seed: u8, seq: u64) -> Payload {
        Payload::PresenceRequest(crate::wire::PresenceRequest {
            v: Version::CURRENT,
            requester: card(requester_seed),
            seq,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    /// Every event the member recorded before it dropped a presence request by the rule, failing when it drops none within the wait for a payload.
    async fn recorded_until_request_dropped_by(
        recorded: &mut UnboundedReceiver<RecordedEvent>,
        rule: &str,
    ) -> Vec<RecordedEvent> {
        recorded_until(
            recorded,
            PAYLOAD_DROPPED,
            |fields| {
                fields.contains(&(KIND, serde_json::Value::from(PRESENCE_REQUEST_KIND)))
                    && fields.contains(&(RULE, serde_json::Value::from(rule)))
            },
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test()
        .0
    }

    /// Every event the member recorded before it took a presence request of the requester, failing when it takes none within the wait for a payload.
    async fn recorded_until_request_taken_from(
        recorded: &mut UnboundedReceiver<RecordedEvent>,
        requester_seed: u8,
    ) -> Vec<RecordedEvent> {
        recorded_until(
            recorded,
            PAYLOAD_ACCEPTED,
            |fields| {
                fields.contains(&(KIND, serde_json::Value::from(PRESENCE_REQUEST_KIND)))
                    && fields.contains(&(PEER, short_peer_id(requester_seed)))
            },
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test()
        .0
    }

    /// Every event the member recorded before it judged an Unreachable report about itself stamped `ts`, under the record's name, failing when it judges none so within the wait for a payload.
    async fn recorded_until_report_judged(
        recorded: &mut UnboundedReceiver<RecordedEvent>,
        record_name: &str,
        ts: u64,
    ) -> Vec<RecordedEvent> {
        recorded_until(
            recorded,
            record_name,
            |fields| {
                fields.contains(&(KIND, serde_json::Value::from(UNREACHABLE_KIND)))
                    && fields.contains(&(TS, serde_json::Value::from(ts)))
            },
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test()
        .0
    }

    /// Whether the fields name a payload of the kind, signed by the card of the seed and stamped with the seq.
    pub(in crate::node) fn names_payload(
        fields: &crate::event::EventFields,
        kind: &str,
        signer_seed: u8,
        seq: u64,
    ) -> bool {
        fields.contains(&(KIND, serde_json::Value::from(kind)))
            && fields.contains(&(PEER, short_peer_id(signer_seed)))
            && fields.contains(&(SEQ, serde_json::Value::from(seq)))
    }

    /// How a failed wait names the payload it awaited: its kind, its signer's seed and its seq.
    fn payload_awaited(kind: &str, signer_seed: u8, seq: u64) -> String {
        format!("payload of kind {kind} signed by the card of seed {signer_seed} with seq {seq}")
    }

    /// Waits until the member drops the payload of the kind, signed by the card of the seed and stamped with the seq, by the rule, failing naming that payload and the rule when it records no such drop within the wait for a payload.
    async fn recorded_payload_dropped_by(
        recorded: &mut UnboundedReceiver<RecordedEvent>,
        rule: &str,
        (kind, signer_seed, seq): (&str, u8, u64),
    ) {
        let description = format!(
            "of the {} by rule {rule}",
            payload_awaited(kind, signer_seed, seq)
        );
        next_recorded_described(
            recorded,
            PAYLOAD_DROPPED,
            &description,
            |fields| {
                names_payload(fields, kind, signer_seed, seq)
                    && fields.contains(&(RULE, serde_json::Value::from(rule)))
            },
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
    }

    /// Waits until the member takes the payload of the kind, signed by the card of the seed and stamped with the seq, failing naming that payload when it records no such taking within the wait for a payload.
    async fn recorded_payload_taken(
        recorded: &mut UnboundedReceiver<RecordedEvent>,
        (kind, signer_seed, seq): (&str, u8, u64),
    ) {
        let description = format!("of the {}", payload_awaited(kind, signer_seed, seq));
        next_recorded_described(
            recorded,
            PAYLOAD_ACCEPTED,
            &description,
            |fields| names_payload(fields, kind, signer_seed, seq),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
    }

    /// The whole message a task panicked with, failing the test when the task did not panic with formatted text.
    async fn panic_message_of(task: impl Future<Output = ()> + Send + 'static) -> String {
        let panic = tokio::spawn(task)
            .await
            .expect_err("the wait did not panic");
        *panic
            .into_panic()
            .downcast::<String>()
            .expect("the wait panicked without formatted text")
    }

    /// A signer seed and a seq that differ, both drawn from the case's draws.
    fn drawn_signer_seed_and_seq(draws: &mut Draws) -> (u8, u64) {
        let signer_seed = draws.byte();
        let seq = draws
            .below(SEQ_VALUES)
            .saturating_add(FIRST_SEQ_ABOVE_EVERY_SIGNER_SEED);
        (signer_seed, seq)
    }

    #[tokio::test]
    async fn a_missed_wait_for_a_dropped_payload_names_its_kind_signer_seq_and_rule() {
        for case in 0..PINNED_TEXT_CASES {
            let mut draws = Draws::seeded(case);
            let (signer_seed, seq) = drawn_signer_seed_and_seq(&mut draws);
            let kind = draws.pick(&KINDS);
            let rule = draws.pick(&RULES);
            let (record, mut recorded) = recorded_events();
            drop(record);

            let message = panic_message_of(async move {
                recorded_payload_dropped_by(&mut recorded, rule, (kind, signer_seed, seq)).await;
            })
            .await;

            assert_eq!(
                message,
                format!(
                    "the run record closed before any gossip.payload_dropped of the payload of kind {kind} signed by the card of seed {signer_seed} with seq {seq} by rule {rule}; seen []"
                ),
                "case {case}"
            );
        }
    }

    #[tokio::test]
    async fn a_missed_wait_for_a_taken_payload_names_its_kind_signer_and_seq() {
        for case in 0..PINNED_TEXT_CASES {
            let mut draws = Draws::seeded(case);
            let (signer_seed, seq) = drawn_signer_seed_and_seq(&mut draws);
            let kind = draws.pick(&KINDS);
            let (record, mut recorded) = recorded_events();
            drop(record);

            let message = panic_message_of(async move {
                recorded_payload_taken(&mut recorded, (kind, signer_seed, seq)).await;
            })
            .await;

            assert_eq!(
                message,
                format!(
                    "the run record closed before any gossip.payload_accepted of the payload of kind {kind} signed by the card of seed {signer_seed} with seq {seq}; seen []"
                ),
                "case {case}"
            );
        }
    }

    /// Every event the member recorded before its broadcast of the Presence carrying the seq, failing when it records none within the wait for a payload.
    async fn recorded_until_presence_broadcast(
        recorded: &mut UnboundedReceiver<RecordedEvent>,
        seq: u64,
    ) -> Vec<RecordedEvent> {
        recorded_until(
            recorded,
            PAYLOAD_BROADCAST,
            |fields| *fields == presence_broadcast_with(seq),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test()
        .0
    }

    /// Introduces the node on the endpoint to the member under the handle, as reached at the address.
    async fn introduced_at(
        node: &BoundEndpoint,
        handle: Option<&str>,
        addr: Addr,
        member: &BoundEndpoint,
    ) {
        DirectClient::new(
            node.clone(),
            keys(),
            ClientTimeouts::SPEC,
            crate::net::direct::tests::unrecorded_register(),
        )
        .introduce(
            member.id(),
            Introduce {
                v: Version::CURRENT,
                handle: handle.map(str::to_owned),
                public: WITNESS_PUBLIC.to_vec(),
                attached: false,
                addr,
                mac: ZERO_MAC,
            },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn spec_d20_a_member_announces_itself_at_once_and_then_once_an_interval_to_cards_it_has_long_listed_that_introduce_themselves_and_not_to_a_newcomer()
     {
        let scratch = Scratch::new("lost-sight").await;
        let (wall_clock, reading) = settable_clock(FROZEN_CLOCK_MS);
        let clock = StandingClock::standing_an_hour_ahead();
        let (member_endpoint, starting) = spawn_member(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_clock(wall_clock)
                .with_monotonic(clock.monotonic()),
        )
        .await;
        let mut witness =
            Witness::joined_through(WITNESS_SEED, Some(WITNESS_HANDLE), &member_endpoint).await;
        clock
            .moved_by_the_span_a_waiter_waits("the observer wait", SPEC_OBSERVER_WAIT)
            .await;
        let member = starting.await.unwrap();
        witness
            .broadcast_as(
                WITNESS_SEED,
                presence_of(
                    WITNESS_SEED,
                    WITNESS_HANDLE,
                    WITNESS_PUBLIC,
                    FROZEN_CLOCK_MS,
                ),
            )
            .await;
        witness_listed_online(&member).await;
        settled_direct_answers(&member, WITNESS_SEED, DirectContact::Introduce).await;
        drop(witness.ready_presence_seqs_of(FIRST_SEED).await);
        clock.move_forward(SPEC_REANNOUNCE_INTERVAL);
        let endpoint = witness.node_endpoint.endpoint().clone();
        let introduced_at_ms = async |now_ms: u64| {
            reading.store(now_ms, std::sync::atomic::Ordering::SeqCst);
            introduced_at(
                &endpoint,
                Some(WITNESS_HANDLE),
                endpoint.wire_addr(),
                &member_endpoint,
            )
            .await;
            now_ms
        };
        let mut announced_at = Vec::new();

        introduced_at_ms(FROZEN_CLOCK_MS).await;
        let newcomer =
            introduced_at_ms(FROZEN_CLOCK_MS + SPEC_NEWCOMER_INTRODUCES_ITSELF_WITHIN_MS - 1).await;
        let first_lost =
            introduced_at_ms(newcomer + SPEC_NEWCOMER_INTRODUCES_ITSELF_WITHIN_MS).await;
        announced_at.push(
            witness
                .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
                .await,
        );
        let lost_again =
            introduced_at_ms(first_lost + SPEC_NEWCOMER_INTRODUCES_ITSELF_WITHIN_MS).await;
        let last_lost =
            introduced_at_ms(lost_again + SPEC_NEWCOMER_INTRODUCES_ITSELF_WITHIN_MS).await;
        clock
            .moved_by_the_span_a_waiter_waits("the Presence put off", SPEC_REANNOUNCE_INTERVAL)
            .await;
        announced_at.push(
            witness
                .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
                .await,
        );

        let announced_at: Vec<u64> = announced_at
            .into_iter()
            .map(|presence| presence_fields(presence).0)
            .collect();
        assert_eq!(announced_at, [first_lost, last_lost]);
        drop(scratch);
    }

    /// How many Unreachable reports and how many Presences the member broadcast until it had taken the Presence the witness relays of the card and applied the answer of each Introduce that called for, known by its dropping the too old Presences the witness relays after it.
    async fn reports_and_presences_sent_for_a_relayed_presence(
        (member, events): (&Member, &mut UnboundedReceiver<RecordedEvent>),
        witness: &Witness,
        (seed, handle, seq, addr): (u8, &str, u64, Addr),
    ) -> [usize; 2] {
        let relayed = Presence {
            addr,
            ..unattached_presence_of(seed, handle, WITNESS_PUBLIC, seq)
        };
        witness.broadcast_as(seed, Payload::Presence(relayed)).await;
        let first_stale_seq = seq.saturating_sub(FROZEN_CLOCK_MS);
        let mut recorded = Vec::new();
        for stale_seq in [first_stale_seq, first_stale_seq.saturating_add(1)] {
            witness
                .broadcast_as(seed, presence_of(seed, handle, WITNESS_PUBLIC, stale_seq))
                .await;
            let (before, _dropped) = recorded_until(
                events,
                PAYLOAD_DROPPED,
                |fields| fields.contains(&(RULE, OLDER_THAN_MAX_AGE_RULE.into())),
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test();
            recorded.extend(before);
            settled_direct_answers(member, seed, DirectContact::Introduce).await;
        }
        [UNREACHABLE_KIND, PRESENCE_KIND].map(|kind| broadcasts_of(&recorded, kind).len())
    }

    /// A member whose own Presence is due at once from here on, its run record, the clock it stands on and the witness that is its neighbor.
    async fn member_that_may_announce_at_once(
        scratch: &Scratch,
    ) -> (
        Member,
        UnboundedReceiver<RecordedEvent>,
        StandingClock,
        Witness,
    ) {
        member_of_a_plan_that_may_announce_at_once(scratch, |plan| plan).await
    }

    /// The same of a member whose plan the test changes.
    async fn member_of_a_plan_that_may_announce_at_once(
        scratch: &Scratch,
        change: impl FnOnce(MemberPlan) -> MemberPlan,
    ) -> (
        Member,
        UnboundedReceiver<RecordedEvent>,
        StandingClock,
        Witness,
    ) {
        let clock = StandingClock::standing_an_hour_ahead();
        let (record, mut events) = recorded_events();
        let (endpoint, starting) = spawn_member(
            scratch,
            change(
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_clock(frozen_clock(FROZEN_CLOCK_MS))
                    .with_monotonic(clock.monotonic())
                    .with_report(record),
            ),
        )
        .await;
        let witness = Witness::joined_through(WITNESS_SEED, None, &endpoint).await;
        clock
            .moved_by_the_span_a_waiter_waits("the observer wait", SPEC_OBSERVER_WAIT)
            .await;
        let member = starting.await.unwrap();
        recorded_until_presence_broadcast(&mut events, FROZEN_CLOCK_MS).await;
        clock.move_forward(SPEC_REANNOUNCE_INTERVAL);
        (member, events, clock, witness)
    }

    #[tokio::test]
    async fn spec_d18_a_member_beside_a_card_it_cannot_reach_that_answers_unreachable_with_presence_says_so_once_and_then_sends_nothing()
     {
        let scratch = Scratch::new("no-endless-exchange").await;
        let (member, mut events, clock, witness) = member_that_may_announce_at_once(&scratch).await;

        let mut sent = Vec::new();
        for exchange in 1..=3 {
            let seq = FROZEN_CLOCK_MS.saturating_add(exchange * STALE_SEQS_PER_EXCHANGE);
            sent.push(
                reports_and_presences_sent_for_a_relayed_presence(
                    (&member, &mut events),
                    &witness,
                    (MARKER_SEED, MARKER_HANDLE, seq, at_the_unreachable_relay()),
                )
                .await,
            );
            clock.move_forward(SPEC_REANNOUNCE_INTERVAL);
        }

        assert_eq!(sent, [[1, 0], [0, 0], [0, 0]]);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_member_announces_itself_at_once_for_a_card_back_from_gone_and_once_an_interval_however_often_it_comes_back()
     {
        let scratch = Scratch::new("back-from-gone").await;
        let (member, mut events, clock, witness) = member_that_may_announce_at_once(&scratch).await;

        let mut sent = Vec::new();
        for return_seq in SEQS_WITH_ROOM_FOR_A_DEPARTURE {
            sent.push(
                reports_and_presences_sent_for_a_relayed_presence(
                    (&member, &mut events),
                    &witness,
                    (
                        MARKER_SEED,
                        MARKER_HANDLE,
                        return_seq,
                        at_the_unreachable_relay(),
                    ),
                )
                .await,
            );
            witness
                .broadcast_as(MARKER_SEED, departure_of(MARKER_SEED, return_seq + 1))
                .await;
        }
        assert_eq!(sent, [[1, 0], [0, 1], [0, 0], [0, 0]]);

        clock
            .moved_by_the_span_a_waiter_waits("the Presence put off", SPEC_REANNOUNCE_INTERVAL)
            .await;
        recorded_until_presence_broadcast(&mut events, SEQ_OF_THE_PRESENCE_PUT_OFF).await;
        clock.move_forward(SPEC_REANNOUNCE_INTERVAL);
        let after_the_interval = reports_and_presences_sent_for_a_relayed_presence(
            (&member, &mut events),
            &witness,
            (
                SECOND_MARKER_SEED,
                MARKER_HANDLE,
                FROZEN_CLOCK_MS,
                at_the_unreachable_relay(),
            ),
        )
        .await;

        assert_eq!(after_the_interval, [1, 0]);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_member_announces_itself_for_a_card_at_other_direct_addresses_and_not_again_at_the_same()
     {
        let scratch = Scratch::new("at-other-addresses").await;
        let (member, mut events, clock, witness) = member_that_may_announce_at_once(&scratch).await;
        let moved = Addr::from_endpoint_report(
            [UNREACHABLE_RELAY.to_owned()],
            [REPLAY_DIRECT_ADDRESS.parse().unwrap()],
        );

        let mut sent = Vec::new();
        for (seq, addr) in SEQS_WITH_ROOM_FOR_A_DEPARTURE.into_iter().zip([
            at_the_unreachable_relay(),
            moved.clone(),
            moved,
        ]) {
            sent.push(
                reports_and_presences_sent_for_a_relayed_presence(
                    (&member, &mut events),
                    &witness,
                    (MARKER_SEED, MARKER_HANDLE, seq, addr),
                )
                .await,
            );
            clock.move_forward(SPEC_REANNOUNCE_INTERVAL);
        }

        assert_eq!(sent, [[1, 0], [0, 1], [0, 0]]);
        drop(scratch);
    }

    /// How long a test looks for a question that is not to come.
    const NOBODY_ASKED_WITHIN: Duration = Duration::from_millis(500);
    /// How long a member that nobody could reach keeps its row.
    const AN_HOUR_MS: u64 = 3_600_000;
    /// What the name of every event of a rebind begins with.
    const REBIND_EVENTS_PREFIX: &str = "transport.rebind";

    /// How many presence requests and how many Presences the member broadcast from here until it had taken the record of the host with the ts.
    async fn requests_and_presences_sent_for_a_host_record(
        events: &mut UnboundedReceiver<RecordedEvent>,
        witness: &Witness,
        ts: u64,
    ) -> [usize; 2] {
        let before =
            recorded_until_a_record_was_taken(events, witness, (HOST_SEED, HOST_RELAY), ts).await;
        [PRESENCE_REQUEST_KIND, PRESENCE_KIND].map(|kind| broadcasts_of(&before, kind).len())
    }

    /// Every event the member recorded from here until it had taken the record of the host with the ts, known by its dropping the same host's older record that the witness relays after it.
    async fn recorded_until_a_record_was_taken(
        events: &mut UnboundedReceiver<RecordedEvent>,
        witness: &Witness,
        (host_seed, relay): (u8, &str),
        ts: u64,
    ) -> Vec<RecordedEvent> {
        for record_ts in [ts, ts.saturating_sub(1)] {
            witness
                .broadcast_as(host_seed, infrastructure_of(host_seed, relay, record_ts))
                .await;
        }
        let (before, _dropped) = recorded_until(
            events,
            PAYLOAD_DROPPED,
            |fields| fields.contains(&(TS, ts.saturating_sub(1).into())),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        before
    }

    /// Spec/each-host-is-known-by-itself.md, points 7 to 9: a member that hears one host all along while another is silent for 20 seconds asks no relay, begins no rebind and asks nobody, until the first record of the silent one, at which it asks everybody and announces itself once.
    #[tokio::test]
    async fn each_host_is_known_by_itself_9_a_member_asks_everybody_when_one_host_returns_though_another_was_heard_all_along()
     {
        let scratch = Scratch::new("one-host-returns").await;
        let relays_asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let asked = Arc::clone(&relays_asked);
        let (_member, mut events, clock, witness) =
            member_of_a_plan_that_may_announce_at_once(&scratch, |plan| {
                plan.with_relay_probe(answered_by(move |_relay| {
                    asked.fetch_add(1, Ordering::SeqCst);
                    std::future::ready(true)
                }))
            })
            .await;
        let steady = (HOST_SEED, HOST_RELAY);
        let returning = (SECOND_HOST_SEED, SECOND_HOST_RELAY);
        let first_ts = FROZEN_CLOCK_MS / MILLIS_PER_SECOND;

        let mut recorded = Vec::new();
        for ((since_the_last_record, host), ts) in [
            (Duration::ZERO, steady),
            (Duration::ZERO, returning),
            (SPEC_RECORD_INTERVAL, steady),
            (SPEC_RECORD_INTERVAL, steady),
            (SPEC_RECORD_INTERVAL, steady),
            (SPEC_RECORD_INTERVAL, steady),
            (Duration::ZERO, returning),
            (Duration::ZERO, steady),
        ]
        .into_iter()
        .zip((first_ts..).step_by(2))
        {
            clock.move_forward(since_the_last_record);
            recorded.push(recorded_until_a_record_was_taken(&mut events, &witness, host, ts).await);
        }

        assert_eq!(
            recorded
                .iter()
                .map(|before| [PRESENCE_REQUEST_KIND, PRESENCE_KIND]
                    .map(|kind| broadcasts_of(before, kind).len()))
                .collect::<Vec<_>>(),
            [
                [0, 0],
                [0, 0],
                [0, 0],
                [0, 0],
                [0, 0],
                [0, 0],
                [1, 1],
                [0, 0]
            ]
        );
        assert_eq!(relays_asked.load(Ordering::SeqCst), 0);
        let rebinds: Vec<&RecordedEvent> = recorded
            .iter()
            .flatten()
            .filter(|(name, _fields)| name.starts_with(REBIND_EVENTS_PREFIX))
            .collect();
        assert!(rebinds.is_empty(), "{rebinds:?}");
        drop(scratch);
    }

    /// Spec/each-host-is-known-by-itself.md, point 10: a member whose row ended while a host was away is asked by nobody at that host's return, though it could be reached, and its own Presence, which the return draws, has it listed again.
    #[tokio::test]
    async fn each_host_is_known_by_itself_10_a_member_whose_row_ended_in_the_cut_is_listed_again_by_its_own_presence_and_asked_by_nobody()
     {
        let scratch = Scratch::new("ended-in-the-cut").await;
        let (reads_the_wall_clock, reading) = settable_clock(FROZEN_CLOCK_MS);
        let (member, mut events, clock, witness) =
            member_of_a_plan_that_may_announce_at_once(&scratch, |plan| {
                plan.with_clock(reads_the_wall_clock)
            })
            .await;
        let returning = (SECOND_HOST_SEED, SECOND_HOST_RELAY);
        let first_ts = FROZEN_CLOCK_MS / MILLIS_PER_SECOND;
        recorded_until_a_record_was_taken(&mut events, &witness, returning, first_ts).await;
        let across =
            Witness::joined_through(MARKER_SEED, Some(MARKER_HANDLE), &member.endpoint).await;
        listed_within(&member, MARKER_SEED, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
        let asked =
            || across.introductions.borrow().len() + across.probes_answered.load(Ordering::SeqCst);
        let asked_again = async |before| {
            unexpectedly_found_within(NOBODY_ASKED_WITHIN, async || {
                (asked() > before).then_some(())
            })
            .await
        };
        let asked_as_they_met = found_within(
            PAYLOAD_WAIT,
            "end of the questions as they met",
            async || {
                let before = asked();
                asked_again(before).await.is_none().then_some(before)
            },
        )
        .await
        .or_fail_the_test();
        reading.fetch_add(MILLIS_PER_SECOND, Ordering::SeqCst);
        witness
            .broadcast_as(
                WITNESS_SEED,
                unreachable_about(
                    MARKER_SEED,
                    WITNESS_SEED,
                    FROZEN_CLOCK_MS + MILLIS_PER_SECOND,
                ),
            )
            .await;
        status_within(
            &member,
            MARKER_SEED,
            "member across the cut listed as unreachable",
            |status| matches!(status, Status::Unreachable { .. }),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        reading.fetch_add(AN_HOUR_MS, Ordering::SeqCst);
        assert_eq!(member.node.peers(), Vec::<Peer>::new());
        clock.move_forward(SPEC_RECORD_INTERVAL * 2);

        let at_the_return =
            recorded_until_a_record_was_taken(&mut events, &witness, returning, first_ts + 2).await;
        let asked_at_the_return = asked_again(asked_as_they_met).await;
        let listed_unasked = member.node.peers().len();
        witness
            .broadcast_as(
                MARKER_SEED,
                presence_of(
                    MARKER_SEED,
                    MARKER_HANDLE,
                    WITNESS_PUBLIC,
                    FROZEN_CLOCK_MS + 2 * AN_HOUR_MS,
                ),
            )
            .await;

        listed_within(&member, MARKER_SEED, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
        assert_eq!(
            broadcasts_of(&at_the_return, PRESENCE_REQUEST_KIND).len(),
            1
        );
        assert_eq!((asked_at_the_return, listed_unasked), (None, 0));
        drop(scratch);
    }

    /// Spec/each-host-is-known-by-itself.md, point 9: a member that has been on the topic for 10 seconds asks everybody and announces itself at the first record of a host it never heard, as one that started while the way to that host was gone.
    #[tokio::test]
    async fn each_host_is_known_by_itself_9_a_member_that_started_while_a_host_was_cut_off_asks_everybody_at_its_first_record()
     {
        let scratch = Scratch::new("started-in-the-cut").await;
        let (_member, mut events, clock, witness) =
            member_that_may_announce_at_once(&scratch).await;
        let first_ts = FROZEN_CLOCK_MS / MILLIS_PER_SECOND;
        for (ts, since_the_last_record) in (first_ts..).step_by(2).zip([
            Duration::ZERO,
            SPEC_RECORD_INTERVAL,
            SPEC_RECORD_INTERVAL,
        ]) {
            clock.move_forward(since_the_last_record);
            requests_and_presences_sent_for_a_host_record(&mut events, &witness, ts).await;
        }

        let before = recorded_until_a_record_was_taken(
            &mut events,
            &witness,
            (SECOND_HOST_SEED, SECOND_HOST_RELAY),
            first_ts,
        )
        .await;

        assert_eq!(broadcasts_of(&before, PRESENCE_REQUEST_KIND).len(), 1);
        assert_eq!(broadcasts_of(&before, PRESENCE_KIND).len(), 1);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_d18_a_member_asks_for_presence_and_announces_itself_once_when_a_new_record_of_a_host_ends_a_silence_of_10_s_though_no_neighbor_came_or_went()
     {
        let scratch = Scratch::new("host-heard-again").await;
        let (_member, mut events, clock, witness) =
            member_that_may_announce_at_once(&scratch).await;
        let first_ts = FROZEN_CLOCK_MS / MILLIS_PER_SECOND;

        let mut sent = Vec::new();
        for (since_the_last_record, ts) in [
            (Duration::ZERO, first_ts),
            (SPEC_RECORD_INTERVAL, first_ts + 10),
            (SPEC_RECORD_INTERVAL * 2, first_ts + 20),
            (SPEC_RECORD_INTERVAL, first_ts + 30),
            (JUST_LESS_THAN_TWO_RECORDS_OF_A_HOST, first_ts + 40),
            (SPEC_RECORD_INTERVAL * 2, first_ts + 35),
            (Duration::ZERO, first_ts + 50),
        ] {
            clock.move_forward(since_the_last_record);
            sent.push(
                requests_and_presences_sent_for_a_host_record(&mut events, &witness, ts).await,
            );
        }

        assert_eq!(
            sent,
            [[0, 0], [0, 0], [1, 1], [0, 0], [0, 0], [0, 0], [1, 1]],
            "at the first record, one 5 s later, one 10 s later, two sooner than that, an old one 10 s later and a new one after it"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_d18_a_member_asks_for_presence_and_announces_itself_when_the_next_record_of_a_host_comes_10_s_later_by_a_sleep_of_its_machine_and_not_sooner()
     {
        let scratch = Scratch::new("host-after-a-nap").await;
        let (_member, mut events, clock, witness) =
            member_that_may_announce_at_once(&scratch).await;
        let first_ts = FROZEN_CLOCK_MS / MILLIS_PER_SECOND;

        let mut sent = Vec::new();
        for (slept, ts) in [
            (Duration::ZERO, first_ts),
            (JUST_LESS_THAN_TWO_RECORDS_OF_A_HOST, first_ts + 10),
            (SPEC_RECORD_INTERVAL * 2, first_ts + 20),
        ] {
            clock.sleep_through(slept);
            sent.push(
                requests_and_presences_sent_for_a_host_record(&mut events, &witness, ts).await,
            );
        }

        assert_eq!(
            sent,
            [[0, 0], [0, 0], [1, 1]],
            "at the first record, at one after the machine slept just short of 10 s, at one after it slept 10 s"
        );
        drop(scratch);
    }

    /// Waits until the member lists the witness online.
    async fn witness_listed_online(member: &Member) {
        status_within(
            member,
            WITNESS_SEED,
            "witness listed Online",
            |status| status == Status::Online,
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
    }

    #[tokio::test]
    async fn spec_d18_a_member_asks_for_presence_and_announces_itself_at_the_next_neighbor_once_its_last_one_went_and_not_beside_one()
     {
        let scratch = Scratch::new("cut-off").await;
        let (record, mut events) = recorded_events();
        let (member, first_neighbor) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(record),
            None,
        )
        .await;
        let second_neighbor =
            Witness::joined_through(SECOND_MARKER_SEED, None, &member.endpoint).await;
        first_neighbor.close().await;
        let mut beside_a_neighbor =
            recorded_until_about(&mut events, NEIGHBOR_DOWN, WITNESS_SEED).await;
        let last_neighbor =
            Witness::joined_through(SECOND_REQUESTER_SEED, None, &member.endpoint).await;
        for (neighbor, seed) in [
            (second_neighbor, SECOND_MARKER_SEED),
            (last_neighbor, SECOND_REQUESTER_SEED),
        ] {
            neighbor.close().await;
            beside_a_neighbor.extend(recorded_until_about(&mut events, NEIGHBOR_DOWN, seed).await);
        }

        let mut next_neighbor = Witness::joined_through(MARKER_SEED, None, &member.endpoint).await;

        for (awaited, heard) in [
            (
                "a presence request of the member",
                next_neighbor
                    .payload_where(PAYLOAD_WAIT, presence_request_by(FIRST_SEED))
                    .await,
            ),
            (
                "a Presence of the member",
                next_neighbor
                    .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
                    .await,
            ),
        ] {
            assert!(heard.is_ok(), "{awaited} at its next neighbor: {heard:?}");
        }
        let asked_beside_a_neighbor = broadcasts_of(&beside_a_neighbor, PRESENCE_REQUEST_KIND);
        assert_eq!(
            asked_beside_a_neighbor.len(),
            1,
            "besides the ask at the join: {asked_beside_a_neighbor:?}"
        );
        drop(scratch);
    }

    /// Every event the member recorded until it reported its topic joined and asked for presence at that join, by when it has read its clock for the join, failing by name when either does not come within the wait for a payload.
    pub(in crate::node) async fn joined_and_asked_for_presence(
        recorded: &mut UnboundedReceiver<RecordedEvent>,
    ) -> Vec<RecordedEvent> {
        let (mut before, _joined) =
            recorded_until(recorded, TOPIC_JOINED, |_fields| true, PAYLOAD_WAIT)
                .await
                .or_fail_the_test();
        let (before_the_ask, _asked) = recorded_until(
            recorded,
            PAYLOAD_BROADCAST,
            |fields| fields.contains(&(KIND, serde_json::Value::from(PRESENCE_REQUEST_KIND))),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        before.extend(before_the_ask);
        before
    }

    /// Every event the member recorded until its counters snapshot at the interval, which only the passing of the snapshot interval since its start produces, failing when none comes within the wait for it.
    async fn recorded_until_the_interval_snapshot(
        recorded: &mut UnboundedReceiver<RecordedEvent>,
    ) -> Vec<RecordedEvent> {
        recorded_until(
            recorded,
            STATE_COUNTERS,
            |fields| was_taken_at(fields, INTERVAL_MOMENT),
            INTERVAL_SNAPSHOT_WITHIN,
        )
        .await
        .or_fail_the_test()
        .0
    }

    /// The fields of each broadcast of a payload of the kind among the events, in order.
    pub(in crate::node) fn broadcasts_of(
        events: &[RecordedEvent],
        kind: &str,
    ) -> Vec<crate::event::EventFields> {
        events
            .iter()
            .filter(|(name, fields)| {
                *name == PAYLOAD_BROADCAST
                    && fields.contains(&(KIND, serde_json::Value::from(kind)))
            })
            .map(|(_name, fields)| fields.clone())
            .collect()
    }

    /// The fields the member records for its broadcast of a Presence carrying the seq.
    fn presence_broadcast_with(seq: u64) -> crate::event::EventFields {
        vec![
            (KIND, serde_json::Value::from(PRESENCE_KIND)),
            (SEQ, serde_json::Value::from(seq)),
        ]
    }

    /// The field the events name the seed's card by: the first bytes of its key in lowercase hex.
    pub(in crate::node) fn short_peer_id(seed: u8) -> serde_json::Value {
        short_id_field(&secret_key(seed).public())
    }

    /// The peers a member recorded as gossip neighbors, read without consuming any event of the member's run record.
    pub(in crate::node) struct NeighborsRecorded(
        tokio::sync::watch::Receiver<Vec<serde_json::Value>>,
    );

    impl NeighborsRecorded {
        /// Waits until the member recorded the seed's node a gossip neighbor, failing with that condition when the bound runs out.
        pub(in crate::node) async fn until_recorded(&mut self, seed: u8) {
            let peer = short_peer_id(seed);
            tokio::time::timeout(
                NEIGHBOR_UP_RECORDED_WITHIN,
                self.0.wait_for(|peers| peers.contains(&peer)),
            )
            .await
            .unwrap_or_else(|_elapsed| {
                panic!("no {NEIGHBOR_UP} of seed {seed} within {NEIGHBOR_UP_RECORDED_WITHIN:?}")
            })
            .unwrap_or_else(|_closed| {
                panic!("the run record closed before any {NEIGHBOR_UP} of seed {seed}")
            });
        }
    }

    /// A run record that hands every event to the report and notes each peer recorded a gossip neighbor, with the notes' reader.
    pub(in crate::node) fn noting_neighbors(report: RunRecord) -> (RunRecord, NeighborsRecorded) {
        let (noted, recorded) = tokio::sync::watch::channel(Vec::new());
        let record: RunRecord = Arc::new(move |event: Event| {
            if let Event::Gossip(crate::event::GossipEvent::NeighborUp(peer)) = &event {
                noted.send_modify(|peers| peers.push(serde_json::Value::from(peer.text())));
            }
            report(event);
        });
        (record, NeighborsRecorded(recorded))
    }

    /// Waits until the member's own address is the one the Presence announced, so no re-announce of a changed address is pending, failing with both addresses when it is not within the wait for a payload.
    async fn announced_address_still_held(member: &Member, announced: &Payload) {
        let Payload::Presence(presence) = announced else {
            panic!("the member's answer is no Presence: {announced:?}");
        };
        found_within(
            PAYLOAD_WAIT,
            "the member's address back at the one it announced",
            async || (member.node.state.own_addr() == presence.addr).then_some(()),
        )
        .await
        .unwrap_or_else(|missed| {
            panic!(
                "{missed}: it moved from {:?} to {:?}",
                presence.addr,
                member.node.state.own_addr()
            )
        });
    }

    async fn ask_for_presence(witness: &Witness, requester_seed: u8, seq: u64) {
        witness
            .broadcast_as(requester_seed, presence_request_from(requester_seed, seq))
            .await;
    }

    #[tokio::test]
    async fn spec_3_15_test_15_a_member_answers_a_presence_request_with_one_presence() {
        let scratch = Scratch::new("asked").await;
        let (record, mut recorded) = recorded_events();
        let (member, mut witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_clock(frozen_clock(FROZEN_CLOCK_MS))
                .with_report(record),
            None,
        )
        .await;
        witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await
            .expect("a Presence from the first member on the witness's topic");

        ask_for_presence(&witness, FIRST_REQUESTER_SEED, FROZEN_CLOCK_MS).await;
        let answer = witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await
            .expect("a Presence from the first member on the witness's topic");
        announced_address_still_held(&member, &answer).await;
        recorded_until_request_taken_from(&mut recorded, FIRST_REQUESTER_SEED).await;
        let asked = Instant::now();
        let after_the_request = recorded_until_the_interval_snapshot(&mut recorded).await;

        assert!(asked.elapsed() >= SPEC_REANNOUNCE_INTERVAL + ANSWER_WINDOW);
        assert_eq!(presence_fields(Ok(answer)), (FROZEN_CLOCK_MS + 1, false));
        assert_eq!(
            broadcasts_of(&after_the_request, PRESENCE_KIND),
            vec![presence_broadcast_with(FROZEN_CLOCK_MS + 1)],
            "the member sent other than one Presence for the request before its counters at the interval: {after_the_request:?}"
        );
        drop(scratch);
    }

    /// How many Presences the member broadcast from here until it had taken the presence request of the requester with the seq, known by its dropping the requester's older one that the witness relays after it.
    async fn presences_sent_until_request_taken(
        (events, witness): (&mut UnboundedReceiver<RecordedEvent>, &Witness),
        (requester_seed, seq): (u8, u64),
    ) -> usize {
        for asked_seq in [seq, seq.saturating_sub(1)] {
            ask_for_presence(witness, requester_seed, asked_seq).await;
        }
        let before = recorded_until_request_dropped_by(events, NOT_ABOVE_REQUESTER_SEQ_RULE).await;
        broadcasts_of(&before, PRESENCE_KIND).len()
    }

    #[tokio::test]
    async fn each_host_is_known_by_itself_11a_twenty_members_that_ask_within_one_half_second_are_answered_by_two_presences()
     {
        let scratch = Scratch::new("twenty-ask").await;
        let (_member, mut events, clock, witness) =
            member_that_may_announce_at_once(&scratch).await;

        let mut at_once = 0;
        for asker in TWENTY_ASKERS {
            at_once += presences_sent_until_request_taken(
                (&mut events, &witness),
                (asker, FROZEN_CLOCK_MS),
            )
            .await;
        }
        assert_eq!(at_once, 1, "Presences for twenty requests");
        clock
            .moved_by_the_span_a_waiter_waits(
                "the Presence owed to the askers",
                HALF_A_SECOND_BETWEEN_ANSWERS,
            )
            .await;
        recorded_until_presence_broadcast(&mut events, SEQ_OF_THE_PRESENCE_PUT_OFF).await;

        drop(scratch);
    }

    #[tokio::test]
    async fn each_host_is_known_by_itself_11a_a_member_that_asks_again_is_answered_at_once_600_ms_after_the_last_answer_and_sooner_once_the_half_second_ends()
     {
        let scratch = Scratch::new("asked-again").await;
        let (_member, mut events, clock, witness) =
            member_that_may_announce_at_once(&scratch).await;

        let mut at_once = Vec::new();
        for (since_the_last_request, seq) in [
            (Duration::ZERO, FROZEN_CLOCK_MS),
            (MORE_THAN_HALF_A_SECOND, FROZEN_CLOCK_MS + 2),
            (Duration::ZERO, FROZEN_CLOCK_MS + 4),
        ] {
            clock.move_forward(since_the_last_request);
            at_once.push(
                presences_sent_until_request_taken(
                    (&mut events, &witness),
                    (FIRST_REQUESTER_SEED, seq),
                )
                .await,
            );
        }
        clock
            .moved_by_the_span_a_waiter_waits(
                "the Presence owed to the asker",
                HALF_A_SECOND_BETWEEN_ANSWERS,
            )
            .await;
        recorded_until_presence_broadcast(&mut events, FROZEN_CLOCK_MS + 3).await;

        assert_eq!(at_once, [1, 1, 0]);
        drop(scratch);
    }

    /// A member that has answered one request and owes the asker of a second one a Presence, and nobody else, its run record, the clock it stands on and the witness that is its neighbor.
    async fn member_that_owes_an_asker(
        scratch: &Scratch,
    ) -> (
        Member,
        UnboundedReceiver<RecordedEvent>,
        StandingClock,
        Witness,
    ) {
        let (member, mut events, clock, witness) = member_that_may_announce_at_once(scratch).await;
        let mut at_once = Vec::new();
        for asker in [FIRST_REQUESTER_SEED, SECOND_REQUESTER_SEED] {
            at_once.push(
                presences_sent_until_request_taken(
                    (&mut events, &witness),
                    (asker, FROZEN_CLOCK_MS),
                )
                .await,
            );
        }
        assert_eq!(at_once, [1, 0]);
        settled_direct_answers(&member, WITNESS_SEED, DirectContact::Introduce).await;
        (member, events, clock, witness)
    }

    /// How many Presences the member broadcasts from here though nobody asks, once its clock has passed every instant at which one could be owed.
    async fn presences_still_owed(
        (events, witness): (&mut UnboundedReceiver<RecordedEvent>, &Witness),
        clock: &StandingClock,
    ) -> usize {
        clock.move_forward(SPEC_REANNOUNCE_INTERVAL);
        ask_for_presence(witness, FIRST_REQUESTER_SEED, REPLAYED_REQUEST_SEQ - 1).await;
        let before = recorded_until_request_dropped_by(events, NOT_ABOVE_REQUESTER_SEQ_RULE).await;
        broadcasts_of(&before, PRESENCE_KIND).len()
    }

    #[tokio::test]
    async fn each_host_is_known_by_itself_11a_a_presence_sent_as_a_client_attaches_serves_whoever_asked_before_it()
     {
        let scratch = Scratch::new("served-by-another").await;
        let (member, mut events, clock, witness) = member_that_owes_an_asker(&scratch).await;

        let _client = attached_client(&member).await;
        recorded_until_presence_broadcast(&mut events, SEQ_OF_THE_PRESENCE_PUT_OFF).await;

        assert_eq!(
            presences_still_owed((&mut events, &witness), &clock).await,
            0
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn each_host_is_known_by_itself_11a_one_presence_serves_an_asker_and_a_card_that_lost_sight_of_the_member_before_it()
     {
        let scratch = Scratch::new("serves-both").await;
        let (member, mut events, clock, witness) = member_that_may_announce_at_once(&scratch).await;
        presences_sent_until_request_taken(
            (&mut events, &witness),
            (FIRST_REQUESTER_SEED, FROZEN_CLOCK_MS),
        )
        .await;

        member.owes_a_presence();
        next_recorded(&mut events, PRESENCE_DEFERRED)
            .await
            .or_fail_the_test();
        let at_once = presences_sent_until_request_taken(
            (&mut events, &witness),
            (SECOND_REQUESTER_SEED, FROZEN_CLOCK_MS),
        )
        .await;
        clock
            .moved_by_the_span_a_waiter_waits(
                "the Presence owed to both",
                HALF_A_SECOND_BETWEEN_ANSWERS,
            )
            .await;
        recorded_until_presence_broadcast(&mut events, SEQ_OF_THE_PRESENCE_PUT_OFF).await;

        assert_eq!(at_once, 0);
        assert_eq!(
            presences_still_owed((&mut events, &witness), &clock).await,
            0
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn each_host_is_known_by_itself_11a_a_member_that_stops_sends_no_presence_it_owes_an_asker()
     {
        let scratch = Scratch::new("stops-owing").await;
        let (member, mut events, clock, witness) = member_that_owes_an_asker(&scratch).await;

        member.node.start_stopping();
        let before_the_departure = recorded_until(
            &mut events,
            PAYLOAD_BROADCAST,
            |fields| fields.contains(&(KIND, serde_json::Value::from(DEPARTURE_KIND))),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test()
        .0;

        assert_eq!(
            broadcasts_of(&before_the_departure, PRESENCE_KIND),
            Vec::<crate::event::EventFields>::new()
        );
        assert_eq!(
            presences_still_owed((&mut events, &witness), &clock).await,
            0
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_presence_request_replayed_below_its_requesters_last_seq_or_older_than_the_max_age_is_dropped()
     {
        let scratch = Scratch::new("asked-stale").await;
        let (record, mut recorded) = recorded_events();
        let (member, mut witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_clock(frozen_clock(FROZEN_CLOCK_MS))
                .with_report(record),
            None,
        )
        .await;
        witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await
            .expect("a Presence from the first member on the witness's topic");
        ask_for_presence(&witness, FIRST_REQUESTER_SEED, FROZEN_CLOCK_MS).await;
        let answered = witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await
            .expect("a Presence from the first member on the witness's topic");
        announced_address_still_held(&member, &answered).await;

        ask_for_presence(&witness, FIRST_REQUESTER_SEED, REPLAYED_REQUEST_SEQ).await;
        recorded_until_request_dropped_by(&mut recorded, NOT_ABOVE_REQUESTER_SEQ_RULE).await;
        announced_address_still_held(&member, &answered).await;
        ask_for_presence(&witness, SECOND_REQUESTER_SEED, STALE_REQUEST_SEQ).await;
        let mut after_replay =
            recorded_until_request_dropped_by(&mut recorded, OLDER_THAN_MAX_AGE_RULE).await;
        let stale_dropped = Instant::now();
        let after_stale = recorded_until_the_interval_snapshot(&mut recorded).await;
        let stale_window = stale_dropped.elapsed();
        after_replay.extend(after_stale.iter().cloned());
        ask_for_presence(&witness, SECOND_REQUESTER_SEED, FROZEN_CLOCK_MS).await;
        recorded_until_request_taken_from(&mut recorded, SECOND_REQUESTER_SEED).await;
        let after_fresh = witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await;

        assert!(stale_window >= ANSWER_WINDOW);
        assert_eq!(
            broadcasts_of(&after_replay, PRESENCE_KIND),
            Vec::<crate::event::EventFields>::new(),
            "the member answered the replayed request: {after_replay:?}"
        );
        assert_eq!(
            broadcasts_of(&after_stale, PRESENCE_KIND),
            Vec::<crate::event::EventFields>::new(),
            "the member answered the stale request: {after_stale:?}"
        );
        assert_eq!(presence_fields(after_fresh), (FROZEN_CLOCK_MS + 2, false));
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_presence_request_dated_past_the_max_age_ahead_is_dropped_and_blocks_no_later_request()
     {
        let scratch = Scratch::new("asked-future").await;
        let (record, mut recorded) = recorded_events();
        let (_member, mut witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_clock(frozen_clock(FROZEN_CLOCK_MS))
                .with_report(record),
            None,
        )
        .await;
        witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await
            .expect("a Presence from the first member on the witness's topic");

        ask_for_presence(&witness, FIRST_REQUESTER_SEED, FAR_FUTURE_REQUEST_SEQ).await;
        recorded_until_request_dropped_by(&mut recorded, AHEAD_OF_MAX_AGE_RULE).await;
        let dropped = Instant::now();
        let after_far_future = recorded_until_the_interval_snapshot(&mut recorded).await;
        let far_future_window = dropped.elapsed();
        ask_for_presence(&witness, FIRST_REQUESTER_SEED, FROZEN_CLOCK_MS).await;
        recorded_until_request_taken_from(&mut recorded, FIRST_REQUESTER_SEED).await;
        let after_fresh = witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await;

        assert!(far_future_window >= ANSWER_WINDOW);
        assert_eq!(
            broadcasts_of(&after_far_future, PRESENCE_KIND),
            Vec::<crate::event::EventFields>::new(),
            "the member answered a far-future request with a Presence before its counters at the interval: {after_far_future:?}"
        );
        assert_eq!(presence_fields(after_fresh), (FROZEN_CLOCK_MS + 1, false));
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_stopping_member_answers_a_presence_request_with_nothing() {
        let scratch = Scratch::new("asked-stopping").await;
        let (record, mut recorded) = recorded_events();
        let (member, mut witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_clock(frozen_clock(FROZEN_CLOCK_MS))
                .with_report(record),
            None,
        )
        .await;
        witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await
            .expect("a Presence from the first member on the witness's topic");
        member.node.start_stopping();
        witness
            .payload_where(PAYLOAD_WAIT, |payload| {
                matches!(payload, Payload::Departure(departure) if departure.card == card(FIRST_SEED))
            })
            .await
            .expect("a Departure from the first member on the witness's topic");

        ask_for_presence(&witness, FIRST_REQUESTER_SEED, FROZEN_CLOCK_MS).await;
        recorded_until_request_taken_from(&mut recorded, FIRST_REQUESTER_SEED).await;
        let asked = Instant::now();
        let after_the_request = recorded_until_the_interval_snapshot(&mut recorded).await;

        assert!(asked.elapsed() >= ANSWER_WINDOW);
        assert_eq!(
            broadcasts_of(&after_the_request, PRESENCE_KIND),
            Vec::<crate::event::EventFields>::new(),
            "the stopping member answered the request: {after_the_request:?}"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_presence_carries_seq_max_of_now_and_last_plus_one_and_each_attach_or_detach_announces()
     {
        let scratch = Scratch::new("seq").await;
        let (member, mut witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_clock(frozen_clock(FROZEN_CLOCK_MS)),
            None,
        )
        .await;
        let first = witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await;

        let client = client_asking_for_every_frame(&member.inbox_path).await;
        let on_attach = witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await;
        drop(client);
        let on_detach = witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await;

        assert_eq!(presence_fields(first), (FROZEN_CLOCK_MS, false));
        assert_eq!(presence_fields(on_attach), (FROZEN_CLOCK_MS + 1, true));
        assert_eq!(presence_fields(on_detach), (FROZEN_CLOCK_MS + 2, false));
        drop(scratch);
    }

    #[tokio::test]
    async fn session_handed_decision_18_a_look_at_the_inbox_socket_tells_the_network_nothing() {
        let scratch = Scratch::new("look").await;
        let (member, mut witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_clock(frozen_clock(FROZEN_CLOCK_MS)),
            None,
        )
        .await;
        let first = witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await;

        let _look_held_open = tokio::net::UnixStream::connect(&member.inbox_path)
            .await
            .unwrap();
        let client = client_asking_for_every_frame(&member.inbox_path).await;
        let on_attach = witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await;
        drop(client);
        let on_detach = witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await;

        assert_eq!(presence_fields(first), (FROZEN_CLOCK_MS, false));
        assert_eq!(presence_fields(on_attach), (FROZEN_CLOCK_MS + 1, true));
        assert_eq!(presence_fields(on_detach), (FROZEN_CLOCK_MS + 2, false));
        drop(scratch);
    }

    pub(in crate::node) fn unreachable_about(seed: u8, reporter_seed: u8, ts: u64) -> Payload {
        Payload::Unreachable(Unreachable {
            v: Version::CURRENT,
            card: card(seed),
            reporter: card(reporter_seed),
            ts,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    #[tokio::test]
    async fn spec_3_8_an_unreachable_report_about_this_node_is_answered_with_presence_unless_stale_or_below_its_last_seq()
     {
        let scratch = Scratch::new("rumor").await;
        let (record, mut recorded) = recorded_events();
        let (clock, reading) = settable_clock(FROZEN_CLOCK_MS);
        let (_member, mut witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_clock(clock)
                .with_report(record),
            None,
        )
        .await;
        witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await
            .expect("a Presence from the first member on the witness's topic");
        recorded_until_presence_broadcast(&mut recorded, FROZEN_CLOCK_MS).await;

        witness
            .broadcast_as(
                WITNESS_SEED,
                unreachable_about(FIRST_SEED, WITNESS_SEED, FROZEN_CLOCK_MS - 1),
            )
            .await;
        let mut after_the_first_presence =
            recorded_until_report_judged(&mut recorded, PAYLOAD_DROPPED, FROZEN_CLOCK_MS - 1).await;
        reading.store(CLOCK_AFTER_MAX_AGE_MS, std::sync::atomic::Ordering::SeqCst);
        witness
            .broadcast_as(
                WITNESS_SEED,
                unreachable_about(FIRST_SEED, WITNESS_SEED, STALE_RUMOR_TS),
            )
            .await;
        after_the_first_presence.extend(
            recorded_until_report_judged(&mut recorded, PAYLOAD_DROPPED, STALE_RUMOR_TS).await,
        );
        witness
            .broadcast_as(
                WITNESS_SEED,
                unreachable_about(FIRST_SEED, WITNESS_SEED, FRESH_RUMOR_TS),
            )
            .await;
        after_the_first_presence.extend(
            recorded_until_report_judged(&mut recorded, PAYLOAD_ACCEPTED, FRESH_RUMOR_TS).await,
        );
        let answered = Instant::now();
        let answer = witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await;
        after_the_first_presence.extend(recorded_until_the_interval_snapshot(&mut recorded).await);

        assert!(answered.elapsed() >= ANSWER_WINDOW);
        assert_eq!(presence_fields(answer), (CLOCK_AFTER_MAX_AGE_MS, false));
        assert_eq!(
            broadcasts_of(&after_the_first_presence, PRESENCE_KIND),
            vec![presence_broadcast_with(CLOCK_AFTER_MAX_AGE_MS)],
            "the member sent other than one Presence for the three reports before its counters at the interval: {after_the_first_presence:?}"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_an_unreachable_report_about_a_peer_sets_it_unreachable() {
        let scratch = Scratch::new("peer-rumor").await;
        let (record, mut recorded) = recorded_events();
        let (member, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(record),
            Some(WITNESS_HANDLE),
        )
        .await;
        witness
            .broadcast_as(
                WITNESS_SEED,
                presence_of(
                    WITNESS_SEED,
                    WITNESS_HANDLE,
                    WITNESS_PUBLIC,
                    wall_clock_ms(),
                ),
            )
            .await;
        status_within(
            &member,
            WITNESS_SEED,
            "witness listed online by the member",
            |status| status == Status::Online,
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        settled_direct_answers(&member, WITNESS_SEED, DirectContact::Introduce).await;
        next_recorded_meeting(
            &mut recorded,
            PAYLOAD_ACCEPTED,
            |fields| fields.contains(&(KIND, serde_json::Value::from(PRESENCE_KIND))),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();

        witness
            .broadcast_as(
                MARKER_SEED,
                unreachable_about(WITNESS_SEED, MARKER_SEED, wall_clock_ms()),
            )
            .await;

        status_within(
            &member,
            WITNESS_SEED,
            "witness listed as unreachable by the member",
            |status| matches!(status, Status::Unreachable { .. }),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        drop(scratch);
    }

    fn unreachable_report(
        payload: Result<Payload, WaitMissed>,
    ) -> (crate::wire::WirePublicKey, crate::wire::WirePublicKey) {
        let Payload::Unreachable(report) = payload.or_fail_the_test() else {
            panic!("an unreachable report was expected");
        };
        (report.card, report.reporter)
    }

    #[tokio::test]
    async fn test_5_logic_a_neighbor_down_whose_probe_fails_is_set_unreachable_and_announced() {
        let scratch = Scratch::new("down").await;
        let (report, mut neighbors) = noting_neighbors(record_dropping_every_event());
        let (first, second) = start_pair_reporting_first(&scratch, report).await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        let mut witness = Witness::joined_through(WITNESS_SEED, None, &first.endpoint).await;
        neighbors.until_recorded(SECOND_SEED).await;
        let killed = tokio::time::Instant::now();

        drop(second.node);
        closed_within_the_documented_latency(second.endpoint.close()).await;
        let unreachable = status_within(
            &first,
            SECOND_SEED,
            "second member listed as unreachable by the first",
            |status| matches!(status, Status::Unreachable { .. }),
            SPEC_NEIGHBOR_DOWN_AND_PROBE_TIMEOUT,
        )
        .await;
        let announced = witness
            .payload_where(PAYLOAD_WAIT, |payload| {
                matches!(payload, Payload::Unreachable(_))
            })
            .await;

        unreachable.or_fail_the_test();
        assert!(killed.elapsed() < SPEC_NEIGHBOR_DOWN_AND_PROBE_TIMEOUT + PAYLOAD_WAIT);
        assert_eq!(
            unreachable_report(announced),
            (card(SECOND_SEED), card(FIRST_SEED))
        );
        drop(scratch);
    }

    /// The time from one turn of a member to ask another it lists whether it lives to the next, as `spec/a-dead-member-leaves-every-list.md` gives it.
    pub(in crate::node) const SPEC_TURN_INTERVAL: Duration = Duration::from_secs(60);
    /// How long after an ask to all a member first asks one that stayed silent whether it lives, as built.
    const BUILT_ASK_ANSWERED_WITHIN: Duration = Duration::from_secs(5);
    /// The longest a Probe may take, after which a member asks the next one that stayed silent, as built.
    const BUILT_NEXT_SILENT_AFTER: Duration = SPEC_PROBE_TIMEOUT;
    /// How a wait names the timeout of a Probe that the member made.
    const TIMEOUT_OF_THE_PROBE: &str = "the timeout of the Probe";

    /// A member on a clock the test moves, whose only gossip neighbor is a witness that no list holds and that relays it the Presences of others.
    struct MemberApart {
        member: Member,
        events: UnboundedReceiver<RecordedEvent>,
        clock: StandingClock,
        wall_clock: Arc<std::sync::atomic::AtomicU64>,
        witness: Witness,
        next_snapshot: Instant,
        next_turn: Instant,
    }

    impl MemberApart {
        /// Starts the member and returns once the ask at its join has run out with nobody listed.
        async fn started(scratch: &Scratch) -> Self {
            Self::joined(scratch).await.met_by_nobody().await
        }

        /// As `started`, a member whose requests time out by the clock the test moves too.
        async fn started_with_timeouts_on_its_clock(scratch: &Scratch) -> Self {
            let clock = StandingClock::standing_an_hour_ahead();
            let register = HeldConnections::new(
                clock.monotonic(),
                crate::net::direct::tests::dropping_transport(),
            );
            Self::joined_on(scratch, clock, register)
                .await
                .met_by_nobody()
                .await
        }

        /// Returns once the ask at the join has run out with nobody listed.
        async fn met_by_nobody(mut self) -> Self {
            self.take_the_next_turn(SPEC_TURN_INTERVAL).await;
            self
        }

        /// Starts the member and returns once it has joined.
        async fn joined(scratch: &Scratch) -> Self {
            Self::joined_on(
                scratch,
                StandingClock::standing_an_hour_ahead(),
                crate::net::direct::tests::unrecorded_register(),
            )
            .await
        }

        /// Starts the member on the clock, its connections in the register, and returns once it has joined.
        async fn joined_on(
            scratch: &Scratch,
            clock: StandingClock,
            register: HeldConnections,
        ) -> Self {
            let (reads_the_wall_clock, wall_clock) = settable_clock(wall_clock_ms());
            let (record, events) = recorded_events();
            let (endpoint, starting) = spawn_member(
                scratch,
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_clock(reads_the_wall_clock)
                    .with_monotonic(clock.monotonic())
                    .with_register(register)
                    .with_report(record),
            )
            .await;
            let witness = Witness::joined_through(WITNESS_SEED, None, &endpoint).await;
            let joined = clock.now();
            clock
                .moved_by_the_span_a_waiter_waits("the observer wait", SPEC_OBSERVER_WAIT)
                .await;
            let member = starting.await.unwrap();
            Self {
                member,
                events,
                clock,
                wall_clock,
                witness,
                next_snapshot: later_by(joined, SPEC_STATE_SNAPSHOT_INTERVAL),
                next_turn: later_by(joined, BUILT_ASK_ANSWERED_WITHIN),
            }
        }

        /// Has the witness relay a Presence as the other member sends it, and returns once each of the two has introduced itself to the other, after which neither has more to say.
        async fn meets(&self, other: &Member, seed: u8, handle: &str) {
            let relayed = Presence {
                addr: other.node.state.own_addr(),
                ..unattached_presence_of(seed, handle, &other.node.state.public(), wall_clock_ms())
            };
            self.witness
                .broadcast_as(seed, Payload::Presence(relayed))
                .await;
            for (asks, asked_seed) in [(&self.member, seed), (other, FIRST_SEED)] {
                direct_answer_after(
                    asks,
                    asked_seed,
                    DirectContact::Introduce,
                    0,
                    DirectOutcome::Acknowledged,
                    PAYLOAD_WAIT,
                )
                .await;
            }
        }

        /// A gossip neighbor that the member lists, returned once it has answered the Introduce of a new neighbor and that of a card newly listed, after which it says nothing.
        async fn neighbor_listed(&self) -> Witness {
            let neighbor =
                Witness::joined_through(MARKER_SEED, Some(MARKER_HANDLE), &self.member.endpoint)
                    .await;
            direct_answer_after(
                &self.member,
                MARKER_SEED,
                DirectContact::Introduce,
                1,
                DirectOutcome::Acknowledged,
                PAYLOAD_WAIT,
            )
            .await;
            neighbor
        }

        /// Moves the clock to when the member next asks who lives and returns once it has asked and waits for the time after that, the span given later.
        async fn take_the_next_turn(&mut self, until_the_one_after: Duration) {
            self.pass_to(self.next_turn).await;
            self.wait_for_a_turn_after(until_the_one_after).await;
        }

        /// Returns once the member waits to ask who lives the span from now.
        async fn wait_for_a_turn_after(&mut self, span: Duration) {
            self.next_turn = later_by(self.clock.now(), span);
            self.clock
                .asked_to_wake("the turn after the next", self.next_turn)
                .await;
        }

        /// Moves the clock by the span that a request of the member waits, once it waits.
        async fn run_out(&mut self, request: &str, span: Duration) {
            let ends_at = later_by(self.clock.now(), span);
            self.clock.asked_to_wake(request, ends_at).await;
            self.pass_to(ends_at).await;
        }

        /// Moves the clock to the instant by way of each snapshot before it.
        async fn pass_to(&mut self, instant: Instant) {
            while self.next_snapshot < instant {
                self.move_to(self.next_snapshot);
                self.next_snapshot = later_by(self.next_snapshot, SPEC_STATE_SNAPSHOT_INTERVAL);
                self.clock
                    .asked_to_wake("the snapshot after the next", self.next_snapshot)
                    .await;
            }
            self.move_to(instant);
        }

        /// Moves the clock to the instant.
        fn move_to(&self, instant: Instant) {
            self.clock
                .move_forward(instant.saturating_duration_since(self.clock.now()));
        }

        /// Has the member ask everybody to announce themselves, and returns once it waits for those who stay silent.
        async fn ask_everybody(&mut self) {
            self.member.node.state.hand_to_loop(LoopEvent::Effects {
                effects: vec![Effect::RequestPresence],
            });
            self.wait_for_a_turn_after(BUILT_ASK_ANSWERED_WITHIN).await;
        }

        /// How often the member has asked the card of each seed whether it lives.
        fn probes_made<const SEEDS: usize>(&self, seeds: [u8; SEEDS]) -> [usize; SEEDS] {
            seeds.map(|seed| {
                self.member
                    .node
                    .rows()
                    .exchanges_with(card(seed), DirectContact::Probe)
                    .0
            })
        }

        /// The names of those the member lists as here.
        fn names_here(&self) -> Vec<String> {
            self.member
                .node
                .peers()
                .into_iter()
                .filter(|peer| peer.status == Status::Online)
                .map(|peer| peer.effective_handle.as_str().to_owned())
                .collect()
        }
    }

    /// The second and the third member, each the other's only gossip neighbor.
    async fn two_beside_each_other(scratch: &Scratch) -> [Member; 2] {
        let members = start_members(
            scratch,
            vec![
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                    .with_hosts(&[THIRD_SEED]),
                MemberPlan::new(THIRD_SEED, THIRD_HANDLE, THIRD_PUBLIC).with_hosts(&[SECOND_SEED]),
            ],
        )
        .await;
        members.try_into().ok().unwrap()
    }

    /// Ends the member's process without a word to anybody.
    async fn killed(member: Member) {
        drop(member.node);
        closed_within_the_documented_latency(member.endpoint.close()).await;
    }

    #[tokio::test]
    async fn a_dead_member_1_two_that_end_by_a_kill_at_once_their_only_neighbors_each_other_leave_a_thirds_list_by_its_third_turn()
     {
        let scratch = Scratch::new("ended-together").await;
        let mut apart = MemberApart::started(&scratch).await;
        let [second, third] = two_beside_each_other(&scratch).await;
        apart.meets(&second, SECOND_SEED, SECOND_HANDLE).await;
        apart.meets(&third, THIRD_SEED, THIRD_HANDLE).await;
        assert_eq!(apart.names_here().len(), 2);

        tokio::join!(killed(second), killed(third));
        for _turn in 0..3 {
            apart.take_the_next_turn(SPEC_TURN_INTERVAL).await;
        }
        for seed in [SECOND_SEED, THIRD_SEED] {
            settled_direct_answers(&apart.member, seed, DirectContact::Probe).await;
        }

        assert_eq!(apart.names_here(), Vec::<String>::new());
        let mut told_of = BTreeSet::new();
        while told_of.len() < 2 {
            let told = apart
                .witness
                .payload_where(PAYLOAD_WAIT, |payload| {
                    matches!(payload, Payload::Unreachable(_))
                })
                .await;
            told_of.insert(unreachable_report(told).0);
        }
        assert_eq!(
            told_of,
            BTreeSet::from([card(SECOND_SEED), card(THIRD_SEED)])
        );
        drop(scratch);
    }

    /// The members a turn is drawn for in a property test, the most of them.
    const MOST_ROWS_OF_A_ROUND: NonZeroU64 = NonZeroU64::new(12).unwrap();
    /// How many turns pass before one member falls silent in a property test, the most of them.
    const MOST_TURNS_BEFORE_A_SILENCE: NonZeroU64 = NonZeroU64::new(40).unwrap();
    const ROUND_CASES: u64 = 500;

    #[test]
    fn a_dead_member_1_whoever_falls_silent_is_asked_within_two_rounds_and_a_round_asks_each_silent_one_once()
     {
        let words_taken = crate::peers::PeerTable::new(card(FIRST_SEED)).words_taken();
        for case in 0..ROUND_CASES {
            let mut draws = Draws::seeded(case);
            let rows = u8::try_from(1 + draws.below(MOST_ROWS_OF_A_ROUND)).unwrap();
            let listed: Vec<_> = (1..=rows).map(card).collect();
            let mut order = Draws::seeded(draws.below(SEQ_VALUES));
            let new_round = Mutex::new(move |cards| {
                let order = Mutex::new(&mut order);
                ShuffledCards::drawn(cards, &|drawn| {
                    drawn.fill_with(|| order.lock().unwrap().byte());
                })
            });
            let silent = card(1);
            let falls_silent_at = draws.below(MOST_TURNS_BEFORE_A_SILENCE);
            let now = Instant::now();
            let mut questions = LifeQuestions::starting_at(now, words_taken);

            let mut turns_until_asked = 0;
            for turn in 0.. {
                let heard: BTreeSet<_> = listed
                    .iter()
                    .copied()
                    .filter(|card| {
                        (turn < falls_silent_at || *card != silent) && draws.pick(&[true, false])
                    })
                    .collect();
                let asked = questions.take_next(
                    now,
                    words_taken,
                    |card, _since| !heard.contains(&card),
                    |_card| false,
                    || new_round.lock().unwrap()(listed.clone()),
                );
                if turn >= falls_silent_at {
                    turns_until_asked += 1;
                    if asked == Some(silent) {
                        break;
                    }
                }
                assert!(turns_until_asked < 2 * usize::from(rows), "case {case}");
            }

            let mut questions = LifeQuestions::starting_at(now, words_taken);
            let one_round: BTreeSet<_> = (0..rows)
                .filter_map(|_turn| {
                    questions.take_next(
                        now,
                        words_taken,
                        |_card, _since| true,
                        |_card| false,
                        || new_round.lock().unwrap()(listed.clone()),
                    )
                })
                .collect();
            assert_eq!(one_round, listed.iter().copied().collect(), "case {case}");
        }
    }

    #[test]
    fn a_dead_member_1_each_round_asks_all_in_an_order_of_its_own() {
        const ROWS: u8 = 12;
        let words_taken = crate::peers::PeerTable::new(card(FIRST_SEED)).words_taken();
        let listed: Vec<_> = (1..=ROWS).map(card).collect();
        let order = Mutex::new(Draws::seeded(0));
        let now = Instant::now();
        let mut questions = LifeQuestions::starting_at(now, words_taken);

        let mut asked_in_a_round = || -> Vec<_> {
            (0..ROWS)
                .map(|_turn| {
                    questions
                        .take_next(
                            now,
                            words_taken,
                            |_card, _since| true,
                            |_card| false,
                            || {
                                ShuffledCards::drawn(listed.clone(), &|drawn| {
                                    drawn.fill_with(|| order.lock().unwrap().byte());
                                })
                            },
                        )
                        .unwrap()
                })
                .collect()
        };
        let rounds = [asked_in_a_round(), asked_in_a_round()];

        assert_ne!(rounds[0], rounds[1]);
        for round in rounds {
            assert_ne!(round, listed);
            assert_eq!(
                round.into_iter().collect::<BTreeSet<_>>(),
                listed.iter().copied().collect()
            );
        }
    }

    /// The seeds of the cards that a loop lists in a test and that say nothing.
    const SILENT_SEEDS: std::ops::RangeInclusive<u8> = 31..=38;

    /// A loop, not yet running, that lists the card of each silent seed and draws its orders from the numbers of the seed given.
    async fn loop_listing_the_silent(
        scratch: &Scratch,
        plan: MemberPlan,
        order_seed: u64,
    ) -> Box<PresenceLoop> {
        let mut presence_loop = idle_presence_loop(scratch, plan).await;
        let order = Mutex::new(Draws::seeded(order_seed));
        presence_loop.fill_probe_nonce = Arc::new(move |drawn: &mut Nonce| {
            drawn.fill_with(|| order.lock().unwrap().byte());
        });
        for seed in SILENT_SEEDS {
            let now_ms = presence_loop.state.now_ms();
            let presence = unattached_presence_of(
                seed,
                &format!("silent-{seed}"),
                WITNESS_PUBLIC,
                wall_clock_ms(),
            );
            drop(presence_loop.state.rows.take_presence(&presence, now_ms));
        }
        presence_loop
    }

    /// The silent seeds in the order in which the loop asks them whether they live from now on, as many turns as they are.
    async fn silent_seeds_as_asked(presence_loop: &mut PresenceLoop) -> Vec<u8> {
        let mut asked = Vec::new();
        for _turn in SILENT_SEEDS {
            presence_loop.ask_whether_the_next_lives().await;
            let newly_asked: Vec<u8> = SILENT_SEEDS
                .filter(|seed| !asked.contains(seed))
                .filter(|seed| {
                    let rows = &presence_loop.state.rows;
                    rows.exchanges_with(card(*seed), DirectContact::Probe).0 > 0
                })
                .collect();
            asked.extend(newly_asked);
        }
        asked
    }

    #[tokio::test]
    async fn a_dead_member_3_two_members_that_ask_everybody_together_ask_the_silent_in_orders_of_their_own()
     {
        let scratch = Scratch::new("ask-together").await;
        let mut orders = Vec::new();
        for (plan, order_seed) in [
            (MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC), 1),
            (
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC),
                2,
            ),
        ] {
            let mut presence_loop = loop_listing_the_silent(&scratch, plan, order_seed).await;
            presence_loop.request_presence().await;
            orders.push(silent_seeds_as_asked(&mut presence_loop).await);
        }

        assert_ne!(orders[0][0], orders[1][0], "{orders:?}");
        for order in orders {
            assert_eq!(
                order.into_iter().collect::<BTreeSet<_>>(),
                SILENT_SEEDS.collect()
            );
        }
        drop(scratch);
    }

    #[tokio::test]
    async fn a_dead_member_1_a_neighbor_told_of_before_the_topic_lagged_is_asked_in_turn_and_one_told_of_since_is_not()
     {
        let scratch = Scratch::new("lagged-neighbor").await;
        let mut presence_loop = loop_listing_the_silent(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
            0,
        )
        .await;
        for seed in SILENT_SEEDS {
            presence_loop.neighbors.up(secret_key(seed).public());
        }
        presence_loop.ask_whether_the_next_lives().await;

        let asked_beside_them = silent_seeds_as_asked(&mut presence_loop).await;
        presence_loop.neighbors.topic_lagged();
        let still_told_of = *SILENT_SEEDS.start();
        presence_loop
            .neighbors
            .up(secret_key(still_told_of).public());
        let mut asked_after_the_lag = silent_seeds_as_asked(&mut presence_loop).await;
        asked_after_the_lag.sort_unstable();

        assert_eq!(asked_beside_them, Vec::<u8>::new());
        assert_eq!(
            asked_after_the_lag,
            SILENT_SEEDS.skip(1).collect::<Vec<_>>()
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn a_dead_member_1_a_neighbor_and_one_heard_within_the_minute_cost_no_probe_and_one_silent_for_it_costs_one()
     {
        let scratch = Scratch::new("turn-costs").await;
        let mut apart = MemberApart::started(&scratch).await;
        let [second, _third] = two_beside_each_other(&scratch).await;
        apart.meets(&second, SECOND_SEED, SECOND_HANDLE).await;
        let _neighbor = apart.neighbor_listed().await;

        let mut probes_of_each_after_each_turn = Vec::new();
        for _turn in 0..4 {
            apart.take_the_next_turn(SPEC_TURN_INTERVAL).await;
            settled_direct_answers(&apart.member, SECOND_SEED, DirectContact::Probe).await;
            probes_of_each_after_each_turn.push(apart.probes_made([SECOND_SEED, MARKER_SEED]));
        }

        assert_eq!(
            probes_of_each_after_each_turn,
            [[0, 0], [1, 0], [1, 0], [2, 0]],
            "of a member no neighbor, heard as it was met and as it answers, and of a neighbor"
        );
        assert_eq!(apart.names_here().len(), 2);
        drop(scratch);
    }

    #[tokio::test]
    async fn a_dead_member_3_after_an_ask_to_all_each_silent_one_is_asked_one_at_a_time_and_one_that_spoke_is_not()
     {
        let scratch = Scratch::new("silent-to-the-ask").await;
        let mut apart = MemberApart::started(&scratch).await;
        let [second, third] = two_beside_each_other(&scratch).await;
        apart.meets(&second, SECOND_SEED, SECOND_HANDLE).await;
        apart.meets(&third, THIRD_SEED, THIRD_HANDLE).await;
        let neighbor = apart.neighbor_listed().await;
        killed(second).await;
        let seeds = [SECOND_SEED, THIRD_SEED, MARKER_SEED];

        apart.ask_everybody().await;
        apart.meets(&third, THIRD_SEED, THIRD_HANDLE).await;
        apart.clock.sleep_through(LONGER_THAN_ANY_SILENCE);
        let asked_by_the_sleep = unexpectedly_found_within(ANSWER_WINDOW, async || {
            (apart.probes_made(seeds) != [0; 3]).then(|| apart.probes_made(seeds))
        })
        .await;
        let mut probes_made = Vec::new();
        for until_the_next in [
            BUILT_NEXT_SILENT_AFTER,
            BUILT_NEXT_SILENT_AFTER,
            SPEC_TURN_INTERVAL,
        ] {
            apart.take_the_next_turn(until_the_next).await;
            probes_made.push(apart.probes_made(seeds).iter().sum::<usize>());
        }
        settled_direct_answers(&apart.member, SECOND_SEED, DirectContact::Probe).await;

        assert_eq!(asked_by_the_sleep, None);
        assert_eq!(probes_made, [1, 2, 2]);
        assert_eq!(apart.probes_made(seeds), [1, 0, 1]);
        assert_eq!(apart.names_here().len(), 2);
        drop(neighbor);
        drop(scratch);
    }

    #[tokio::test]
    async fn a_dead_member_1_a_sleep_of_the_machine_brings_no_turn_forward() {
        let scratch = Scratch::new("turn-asleep-between").await;
        let mut apart = MemberApart::started(&scratch).await;
        let [second, _third] = two_beside_each_other(&scratch).await;
        apart.meets(&second, SECOND_SEED, SECOND_HANDLE).await;
        apart.take_the_next_turn(SPEC_TURN_INTERVAL).await;

        apart.clock.sleep_through(LONGER_THAN_ANY_SILENCE);
        let asked_by_the_sleep = unexpectedly_found_within(ANSWER_WINDOW, async || {
            (apart.probes_made([SECOND_SEED]) != [0]).then_some(())
        })
        .await;
        apart.take_the_next_turn(SPEC_TURN_INTERVAL).await;

        assert_eq!(asked_by_the_sleep, None);
        assert_eq!(apart.probes_made([SECOND_SEED]), [1]);
        drop(scratch);
    }

    /// How long the held session of a key tells nothing before the word of an earlier one makes a member ask which of them lives.
    const SPEC_SILENT_BESIDE_ANOTHER_FOR_MS: u64 = 2500;
    const LATER_JOINED_AFTER_MS: u64 = 60_000;
    /// What the card of a session says that was killed.
    const CARD_OF_THE_KILLED: &[u8] = br#"{"role":"killed"}"#;

    /// The session of the second member that lives, met by a member that then heard of a later one of its key, which stands where the living one does.
    struct LivingBesideALater {
        apart: MemberApart,
        living: Member,
        last_seq: u64,
    }

    impl LivingBesideALater {
        /// Has the member meet the living session and then hear the first Presence of the later one.
        async fn heard(scratch: &Scratch) -> Self {
            let apart = MemberApart::joined(scratch).await;
            let [living, _other] = two_beside_each_other(scratch).await;
            apart.meets(&living, SECOND_SEED, SECOND_HANDLE).await;
            let mut beside = Self {
                apart,
                living,
                last_seq: wall_clock_ms(),
            };
            beside.the_later_speaks().await;
            beside
        }

        /// Has the member hear a Presence of the second member's key with the public facts, returning once it has acted on it, as it has when it takes the witness's request sent behind, and applied the answers to what it asked.
        async fn heard_a_presence_that_tells(&mut self, public: Vec<u8>) {
            self.last_seq = self.last_seq.saturating_add(1);
            let presence = Presence {
                addr: self.living.endpoint.wire_addr(),
                ..unattached_presence_of(SECOND_SEED, SECOND_HANDLE, &public, self.last_seq)
            };
            self.apart
                .witness
                .broadcast_as(SECOND_SEED, Payload::Presence(presence))
                .await;
            self.apart
                .witness
                .broadcast_as(
                    WITNESS_SEED,
                    presence_request_from(WITNESS_SEED, self.last_seq),
                )
                .await;
            recorded_payload_taken(
                &mut self.apart.events,
                (PRESENCE_REQUEST_KIND, WITNESS_SEED, self.last_seq),
            )
            .await;
            settled_direct_answers(&self.apart.member, SECOND_SEED, DirectContact::Introduce).await;
        }

        /// Has the member hear the later session.
        async fn the_later_speaks(&mut self) {
            let joined_ms = self
                .living
                .node
                .state
                .joined_ms
                .saturating_add(LATER_JOINED_AFTER_MS);
            self.heard_a_presence_that_tells(
                PublicMapping::of(CARD_OF_THE_KILLED).json_of_a_session(joined_ms),
            )
            .await;
        }

        /// Has the member hear the living session.
        async fn the_living_speaks(&mut self) {
            let joined_ms = self.living.node.state.joined_ms;
            self.heard_a_presence_that_tells(
                PublicMapping::of(SECOND_PUBLIC).json_of_a_session(joined_ms),
            )
            .await;
        }

        /// Lets the time pass by the member's wall clock.
        fn passes(&self, span_ms: u64) {
            self.apart
                .wall_clock
                .fetch_add(span_ms, std::sync::atomic::Ordering::SeqCst);
        }

        /// The card the member shows of the key.
        fn shown(&self) -> Option<Vec<u8>> {
            self.apart
                .member
                .node
                .peers()
                .into_iter()
                .find(|peer| peer.card == card(SECOND_SEED))
                .and_then(|peer| peer.public)
        }
    }

    #[tokio::test]
    async fn a_dead_member_8_a_killed_later_session_does_not_hide_the_card_of_the_earlier_one_that_lives()
     {
        let scratch = Scratch::new("later-was-killed").await;
        let mut beside = LivingBesideALater::heard(&scratch).await;
        assert_eq!(beside.shown().as_deref(), Some(CARD_OF_THE_KILLED));

        beside.passes(SPEC_SILENT_BESIDE_ANOTHER_FOR_MS);
        beside.the_living_speaks().await;

        assert_eq!(beside.shown().as_deref(), Some(SECOND_PUBLIC));
        drop(scratch);
    }

    #[tokio::test]
    async fn a_dead_member_8_beside_a_later_session_that_lives_the_row_changes_over_once_for_each_of_its_presences()
     {
        let scratch = Scratch::new("both-live").await;
        let mut beside = LivingBesideALater::heard(&scratch).await;

        for _presence_of_the_later in 0..3 {
            beside.the_living_speaks().await;
            assert_eq!(
                beside.shown().as_deref(),
                Some(CARD_OF_THE_KILLED),
                "changed over to the earlier before the later was silent"
            );
            beside.passes(SPEC_SILENT_BESIDE_ANOTHER_FOR_MS);
            for _word_of_the_living in 0..2 {
                beside.the_living_speaks().await;
                assert_eq!(beside.shown().as_deref(), Some(SECOND_PUBLIC));
            }
            beside.the_later_speaks().await;
            assert_eq!(beside.shown().as_deref(), Some(CARD_OF_THE_KILLED));
        }
        drop(scratch);
    }

    #[tokio::test]
    async fn a_dead_member_4_a_living_member_this_one_alone_cannot_reach_is_told_of_once_in_ten_turns_and_again_once_it_dies()
     {
        let scratch = Scratch::new("unreached-alone").await;
        let mut apart = MemberApart::started_with_timeouts_on_its_clock(&scratch).await;
        let answers_nothing = tokio::net::UdpSocket::bind(LOOPBACK_ANY_PORT)
            .await
            .unwrap();
        let silent_address = answers_nothing.local_addr().unwrap();
        let mut seq = wall_clock_ms();
        let mut spoken = || {
            seq += 1;
            let presence = Presence {
                addr: Addr::from_endpoint_report([], [silent_address]),
                ..unattached_presence_of(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC, seq)
            };
            (seq, Payload::Presence(presence))
        };
        let (_seq, met) = spoken();
        apart.witness.broadcast_as(SECOND_SEED, met).await;
        apart
            .run_out("the connect timeout of the Introduce", SPEC_CONNECT_TIMEOUT)
            .await;
        status_within(
            &apart.member,
            SECOND_SEED,
            "member that this one cannot reach listed as unreachable",
            |status| matches!(status, Status::Unreachable { .. }),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        let (seq, heard_that_it_was_told_of) = spoken();
        apart
            .witness
            .broadcast_as(SECOND_SEED, heard_that_it_was_told_of)
            .await;
        recorded_payload_taken(&mut apart.events, (PRESENCE_KIND, SECOND_SEED, seq)).await;
        next_recorded_meeting(
            &mut apart.events,
            ENTRY_CHANGED,
            |_back_on_the_list| true,
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        apart.take_the_next_turn(SPEC_TURN_INTERVAL).await;

        let mut since_it_was_told_of = Vec::new();
        for _turn in 0..10 {
            apart.take_the_next_turn(SPEC_TURN_INTERVAL).await;
            apart
                .run_out(TIMEOUT_OF_THE_PROBE, SPEC_PROBE_TIMEOUT)
                .await;
            apart.wait_for_a_turn_after(BUILT_ASK_ANSWERED_WITHIN).await;
            let (seq, presence) = spoken();
            apart.witness.broadcast_as(SECOND_SEED, presence).await;
            let (before, _taken) = recorded_until(
                &mut apart.events,
                PAYLOAD_ACCEPTED,
                |fields| fields.contains(&(SEQ, seq.into())),
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test();
            since_it_was_told_of.extend(before);
            apart.take_the_next_turn(SPEC_TURN_INTERVAL).await;
        }

        assert_eq!(apart.probes_made([SECOND_SEED]), [10]);
        let changes = |events: &[RecordedEvent]| {
            events
                .iter()
                .filter(|(name, _fields)| *name == ENTRY_CHANGED)
                .count()
        };
        assert_eq!(
            broadcasts_of(&since_it_was_told_of, UNREACHABLE_KIND).len(),
            0
        );
        assert_eq!(changes(&since_it_was_told_of), 0);
        assert_eq!(
            broadcasts_of(&since_it_was_told_of, PRESENCE_KIND).len(),
            10,
            "announcements of the member that asked everybody at each of its ten failed Probes"
        );
        assert_eq!(apart.names_here(), [SECOND_HANDLE]);

        apart.take_the_next_turn(SPEC_TURN_INTERVAL).await;
        apart
            .run_out(TIMEOUT_OF_THE_PROBE, SPEC_PROBE_TIMEOUT)
            .await;
        apart.wait_for_a_turn_after(BUILT_ASK_ANSWERED_WITHIN).await;
        apart.take_the_next_turn(BUILT_NEXT_SILENT_AFTER).await;
        apart
            .run_out(TIMEOUT_OF_THE_PROBE, SPEC_PROBE_TIMEOUT)
            .await;
        settled_direct_answers(&apart.member, SECOND_SEED, DirectContact::Probe).await;

        assert_eq!(apart.names_here(), Vec::<String>::new());
        drop(answers_nothing);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_neighbor_down_whose_probe_is_acknowledged_stays_online_on_the_connection_the_introduce_ack_came_on()
     {
        let scratch = Scratch::new("probe-ack").await;
        let (record, mut recorded) = recorded_events();
        let (report, mut neighbors) = noting_neighbors(record);
        let (member, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(report),
            Some(WITNESS_HANDLE),
        )
        .await;
        status_within(
            &member,
            WITNESS_SEED,
            "witness listed online by the member",
            |status| status == Status::Online,
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        neighbors.until_recorded(WITNESS_SEED).await;
        settled_direct_answers(&member, WITNESS_SEED, DirectContact::Introduce).await;
        let probe_answers_before =
            settled_direct_answers(&member, WITNESS_SEED, DirectContact::Probe).await;
        marker_reaches(&member, &witness, MARKER_SEED).await;
        let probes_before = witness
            .probes_answered
            .load(std::sync::atomic::Ordering::SeqCst);
        let neighbor_downs_before_the_shutdown =
            crate::net::direct::tests::recorded_so_far(&mut recorded)
                .iter()
                .filter(|(name, _fields)| *name == NEIGHBOR_DOWN)
                .count();
        assert_eq!(
            neighbor_downs_before_the_shutdown, 0,
            "a probe made for an earlier neighbor-down could answer the wait for this one"
        );

        witness.gossip.shutdown().await.unwrap();
        found_within(
            PROBE_ANSWERED_WAIT,
            "probe answered by the witness",
            async || {
                (witness
                    .probes_answered
                    .load(std::sync::atomic::Ordering::SeqCst)
                    != probes_before)
                    .then_some(())
            },
        )
        .await
        .or_fail_the_test();
        direct_answer_after(
            &member,
            WITNESS_SEED,
            DirectContact::Probe,
            probe_answers_before,
            DirectOutcome::Acknowledged,
            AFTER_PROBE_ACK,
        )
        .await;

        let after = listed_within(&member, WITNESS_SEED, Duration::ZERO)
            .await
            .or_fail_the_test();
        assert_eq!(after.status, Status::Online);
        assert_eq!(after.effective_handle.as_str(), WITNESS_HANDLE);
        assert_eq!(
            witness
                .direct_connections
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_an_introduce_that_fails_sets_the_peer_unreachable_and_announces_it() {
        let scratch = Scratch::new("intro-fail").await;
        let (member, mut witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
            None,
        )
        .await;

        witness
            .broadcast_as(
                MARKER_SEED,
                presence_of(MARKER_SEED, MARKER_HANDLE, MARKER_PUBLIC, wall_clock_ms()),
            )
            .await;
        let announced = witness
            .payload_where(
                SPEC_NEIGHBOR_DOWN_AND_PROBE_TIMEOUT + PAYLOAD_WAIT,
                |payload| matches!(payload, Payload::Unreachable(_)),
            )
            .await;

        assert_eq!(
            unreachable_report(announced),
            (card(MARKER_SEED), card(FIRST_SEED))
        );
        let listed = listed_within(&member, MARKER_SEED, Duration::ZERO)
            .await
            .or_fail_the_test();
        assert!(
            matches!(listed.status, Status::Unreachable { .. }),
            "{:?}",
            listed.status
        );
        drop(scratch);
    }

    fn recorded_contact_failures() -> (
        RunRecord,
        mpsc::UnboundedReceiver<(EndpointId, DirectError)>,
    ) {
        let (failed, failures) = mpsc::unbounded_channel();
        let report: RunRecord = Arc::new(move |record| {
            if let Event::Direct(DirectEvent::ContactFailed { peer, reason }) = record {
                drop(failed.send((peer, reason)));
            }
        });
        (report, failures)
    }

    /// Discards every item already waiting in the receiver.
    fn discard_waiting<Item>(receiver: &mut mpsc::UnboundedReceiver<Item>) {
        while receiver.try_recv().is_ok() {}
    }

    #[tokio::test]
    async fn observability_decision_9_an_introduce_that_fails_is_recorded_naming_the_node_and_why()
    {
        let scratch = Scratch::new("intro-fail-record").await;
        let (report, mut failures) = recorded_contact_failures();
        let (_member, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(report),
            None,
        )
        .await;

        witness
            .broadcast_as(
                MARKER_SEED,
                presence_of(MARKER_SEED, MARKER_HANDLE, MARKER_PUBLIC, wall_clock_ms()),
            )
            .await;
        let recorded = answered_within(
            SPEC_NEIGHBOR_DOWN_AND_PROBE_TIMEOUT + PAYLOAD_WAIT,
            "contact failure recorded for the Introduce to the unreachable marker",
            failures.recv(),
        )
        .await
        .or_fail_the_test();

        assert_eq!(
            recorded,
            Some((secret_key(MARKER_SEED).public(), DirectError::Unreachable))
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn observability_decision_9_a_probe_that_fails_is_recorded_naming_the_node() {
        let scratch = Scratch::new("probe-fail-record").await;
        let (report, mut failures) = recorded_contact_failures();
        let (report, mut neighbors) = noting_neighbors(report);
        let (member, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(report),
            Some(WITNESS_HANDLE),
        )
        .await;
        status_within(
            &member,
            WITNESS_SEED,
            "witness listed online by the member",
            |status| status == Status::Online,
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        settled_direct_answers(&member, WITNESS_SEED, DirectContact::Introduce).await;
        settled_direct_answers(&member, WITNESS_SEED, DirectContact::Probe).await;
        discard_waiting(&mut failures);

        neighbors.until_recorded(WITNESS_SEED).await;
        closed_within_the_documented_latency(witness.close()).await;
        let recorded = answered_within(
            SPEC_NEIGHBOR_DOWN_AND_PROBE_TIMEOUT + PAYLOAD_WAIT,
            "contact failure recorded for the Probe to the closed witness",
            failures.recv(),
        )
        .await
        .or_fail_the_test()
        .map(|(peer, _reason)| peer);

        assert_eq!(recorded, Some(secret_key(WITNESS_SEED).public()));
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_join_without_a_neighbor_assigns_the_handle_at_the_join_timeout_and_a_later_join_announces()
     {
        let scratch = Scratch::new("late").await;
        let started = tokio::time::Instant::now();
        let lonely = start_members(
            &scratch,
            vec![MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)],
        )
        .await
        .pop()
        .unwrap();
        let init_took = started.elapsed();

        let mut witness = Witness::joined_through(WITNESS_SEED, None, &lonely.endpoint).await;
        witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await
            .expect("a Presence from the first member on the witness's topic");

        assert!(init_took >= SPEC_JOIN_TIMEOUT);
        assert!(init_took < SPEC_JOIN_TIMEOUT + SPEC_OBSERVER_WAIT);
        assert_eq!(lonely.node.own_handle().as_str(), FIRST_HANDLE);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_member_whose_first_join_gained_no_neighbor_asks_every_member_to_announce_itself_at_its_later_join()
     {
        let scratch = Scratch::new("late-ask").await;
        let lonely = start_members(
            &scratch,
            vec![MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)],
        )
        .await
        .pop()
        .unwrap();

        let mut witness = Witness::joined_through(WITNESS_SEED, None, &lonely.endpoint).await;
        witness
            .payload_where(PAYLOAD_WAIT, presence_request_by(FIRST_SEED))
            .await
            .expect("a presence request by the first member on the witness's topic");
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_stopping_member_whose_topic_joins_asks_no_member_to_announce_itself() {
        let scratch = Scratch::new("stopping-ask").await;
        let (record, mut recorded) = recorded_events();
        let lonely = start_members(
            &scratch,
            vec![MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(record)],
        )
        .await
        .pop()
        .unwrap();
        lonely.node.start_stopping();

        let _witness = Witness::joined_through(WITNESS_SEED, None, &lonely.endpoint).await;
        recorded_until(&mut recorded, TOPIC_JOINED, |_fields| true, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
        let joined = Instant::now();
        let after_the_join = recorded_until_the_interval_snapshot(&mut recorded).await;

        assert!(joined.elapsed() >= PAYLOAD_WAIT);
        assert_eq!(
            broadcasts_of(&after_the_join, PRESENCE_REQUEST_KIND),
            Vec::<crate::event::EventFields>::new(),
            "the stopping member sent a presence request once its topic joined: {after_the_join:?}"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_joining_member_asks_announces_and_introduces_itself_to_its_gossip_neighbor_under_its_assigned_handle_alone()
     {
        let scratch = Scratch::new("held-introduce").await;
        let first = start_members(
            &scratch,
            vec![MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)],
        )
        .await
        .pop()
        .unwrap();
        let mut witness =
            Witness::joined_through(WITNESS_SEED, Some(WITNESS_HANDLE), &first.endpoint).await;

        let _joining = start_members_reaching(
            &scratch,
            vec![
                MemberPlan::new(SECOND_SEED, FIRST_HANDLE, SECOND_PUBLIC)
                    .with_hosts(&[WITNESS_SEED]),
            ],
            &[(WITNESS_SEED, witness.address())],
        )
        .await;
        witness
            .payload_where(PAYLOAD_WAIT, presence_request_by(SECOND_SEED))
            .await
            .expect("a presence request by the second member on the witness's topic");
        witness
            .payload_where(PAYLOAD_WAIT, presence_from(SECOND_SEED))
            .await
            .expect("a Presence from the second member on the witness's topic");
        let first_introduce = witness
            .first_introduce_from(SECOND_SEED, PAYLOAD_WAIT)
            .await;

        assert_eq!(
            first_introduce.or_fail_the_test().handle,
            Some(SECOND_EFFECTIVE_FIRST_HANDLE.to_owned())
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_joining_member_whose_gossip_neighbor_announces_itself_before_the_handle_introduces_itself_to_it_once()
     {
        let scratch = Scratch::new("held-once").await;
        let first = start_members(
            &scratch,
            vec![MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)],
        )
        .await
        .pop()
        .unwrap();
        let mut witness =
            Witness::joined_through(WITNESS_SEED, Some(WITNESS_HANDLE), &first.endpoint).await;
        let witness_address = witness.address();
        let witness_presence = Payload::Presence(Presence {
            v: Version::CURRENT,
            card: card(WITNESS_SEED),
            handle: WITNESS_HANDLE.to_owned(),
            public: WITNESS_PUBLIC.to_vec(),
            attached: false,
            addr: witness.node_endpoint.endpoint().wire_addr(),
            seq: wall_clock_ms(),
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        });
        let (report, mut events) = recorded_events();
        let running = [(WITNESS_SEED, witness_address)];

        let (_joining, ()) = tokio::join!(
            start_members_reaching(
                &scratch,
                vec![
                    MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                        .with_hosts(&[WITNESS_SEED])
                        .with_report(report),
                ],
                &running,
            ),
            async {
                witness
                    .payload_where(PAYLOAD_WAIT, presence_request_by(SECOND_SEED))
                    .await
                    .expect("a presence request by the second member on the witness's topic");
                witness.broadcast_as(WITNESS_SEED, witness_presence).await;
                next_recorded_meeting(
                    &mut events,
                    PAYLOAD_ACCEPTED,
                    |fields| {
                        fields.contains(&(KIND, serde_json::Value::from(PRESENCE_KIND)))
                            && fields.contains(&(PEER, short_peer_id(WITNESS_SEED)))
                    },
                    PAYLOAD_WAIT,
                )
                .await
                .or_fail_the_test();
                witness
                    .broadcast_as(
                        MARKER_SEED,
                        presence_of(MARKER_SEED, MARKER_HANDLE, MARKER_PUBLIC, wall_clock_ms()),
                    )
                    .await;
                witness
                    .broadcast_as(
                        SECOND_MARKER_SEED,
                        presence_of(
                            SECOND_MARKER_SEED,
                            MARKER_HANDLE,
                            MARKER_PUBLIC,
                            wall_clock_ms(),
                        ),
                    )
                    .await;
            }
        );
        next_recorded_meeting(
            &mut events,
            CONTACT_FAILED,
            |fields| fields.contains(&(PEER, short_peer_id(SECOND_MARKER_SEED))),
            TWO_UNREACHABLE_INTRODUCES_FAIL_WITHIN,
        )
        .await
        .or_fail_the_test();

        assert_eq!(witness.introduces_taken_from(SECOND_SEED), 1);
        drop(scratch);
    }

    #[tokio::test]
    async fn observability_decision_9_a_joining_member_records_the_introduce_it_held_as_sent_after_its_handle_is_assigned()
     {
        let scratch = Scratch::new("held-introduce-sent").await;
        let first = start_members(
            &scratch,
            vec![MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)],
        )
        .await
        .pop()
        .unwrap();
        let witness =
            Witness::joined_through(WITNESS_SEED, Some(WITNESS_HANDLE), &first.endpoint).await;
        let (record, mut events) = recorded_events();

        let _joining = start_members_reaching(
            &scratch,
            vec![
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                    .with_hosts(&[WITNESS_SEED])
                    .with_report(Arc::clone(&record))
                    .with_register(HeldConnections::new(
                        Arc::new(RuntimeClock),
                        crate::net::endpoint::TransportRecord::new(
                            record,
                            crate::net::direct::tests::test_salt(),
                        ),
                    )),
            ],
            &[(WITNESS_SEED, witness.address())],
        )
        .await;
        let (recorded_before, sent) =
            recorded_names_until_introduce_sent_to(&mut events, WITNESS_SEED).await;

        assert!(
            recorded_before.contains(&OWN_HANDLE_ASSIGNED),
            "the held introduce is sent after {OWN_HANDLE_ASSIGNED}: {recorded_before:?}"
        );
        assert_eq!(
            crate::net::direct::tests::field(&sent, "outcome"),
            Some(&serde_json::Value::from("acknowledged"))
        );
        assert_eq!(
            crate::net::direct::tests::field(&sent, "connection_source"),
            Some(&serde_json::Value::from("dialed"))
        );
        drop(scratch);
    }

    /// The names of the events recorded before this node's next sent Introduce to the card of the seed, within the bound, and that event's fields.
    async fn recorded_names_until_introduce_sent_to(
        events: &mut tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        seed: u8,
    ) -> (Vec<&'static str>, crate::event::EventFields) {
        let (before, sent) = recorded_until_introduce_sent_to(
            events,
            &short_peer_id(seed),
            |_fields| true,
            HELD_INTRODUCE_SENT_WITHIN,
        )
        .await;
        (
            before.into_iter().map(|(name, _fields)| name).collect(),
            sent,
        )
    }

    #[tokio::test]
    async fn spec_3_8_each_known_host_without_an_address_gets_its_relay_and_a_fed_address_is_kept()
    {
        let scratch = Scratch::new("seed").await;
        let mut members = start_members(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_hosts(&[SECOND_SEED, HOST_SEED]),
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                    .with_hosts(&[FIRST_SEED]),
            ],
        )
        .await;
        let _second = members.pop().unwrap();
        let first = members.pop().unwrap();

        let unfed_host = lookup_entry(&first.endpoint, HOST_SEED).await.unwrap();
        let fed_host = lookup_entry(&first.endpoint, SECOND_SEED).await.unwrap();

        assert_eq!(
            unfed_host.relay_urls().cloned().collect::<Vec<_>>(),
            vec![relay_url(UNREACHABLE_RELAY)]
        );
        assert_eq!(unfed_host.ip_addrs().count(), 0);
        assert!(fed_host.ip_addrs().count() > 0);
        drop(scratch);
    }

    pub(in crate::node) const PROPERTY_CASES: u64 = 500;
    const SPEC_REANNOUNCE_INTERVAL_MILLIS: u64 = 2000;
    pub(in crate::node) const SPEC_REANNOUNCE_INTERVAL: Duration =
        Duration::from_millis(SPEC_REANNOUNCE_INTERVAL_MILLIS);
    pub(in crate::node) const SPEC_RELAY_LOSS_WAIT: Duration = Duration::from_millis(500);
    pub(in crate::node) const RELAY_POOL: [&str; 3] = [
        "https://relay-a.estafette.invalid/",
        "https://relay-b.estafette.invalid/",
        "https://relay-c.estafette.invalid/",
    ];
    const DIRECT_POOL: [&str; 2] = ["192.0.2.1:4433", "198.51.100.2:4433"];
    pub(in crate::node) const LARGEST_STEP_MS: NonZeroU64 = NonZeroU64::new(700).unwrap();
    const STEPS_UNTIL_NOW: NonZeroU64 = NonZeroU64::new(3 * LARGEST_STEP_MS.get() + 1).unwrap();

    fn drawn_addr(draws: &mut Draws) -> Addr {
        let relay = draws.pick(&RELAY_POOL);
        let direct = draws.pick(&DIRECT_POOL);
        Addr::from_endpoint_report([relay.to_owned()], [direct.parse().unwrap()])
    }

    #[test]
    fn spec_3_8_a_changed_address_is_announced_no_sooner_than_the_reannounce_interval_and_at_its_end_if_it_still_differs()
     {
        let origin = Instant::now();
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let mut announcer = Announcer::default();
            let unannounced = drawn_addr(&mut draws);
            assert_eq!(
                announcer.reannounce_step(&unannounced, origin),
                ReannounceStep::Unchanged
            );
            let last_announced_addr = drawn_addr(&mut draws);
            let announced_at = origin + Duration::from_millis(draws.below(LARGEST_STEP_MS));
            announcer.record(1, last_announced_addr.clone(), announced_at);
            let current = drawn_addr(&mut draws);
            let now = announced_at + Duration::from_millis(draws.below(STEPS_UNTIL_NOW));
            let interval_over = announced_at + SPEC_REANNOUNCE_INTERVAL;

            let step = announcer.reannounce_step(&current, now);

            let expected = if current == last_announced_addr {
                ReannounceStep::Unchanged
            } else if now >= interval_over {
                ReannounceStep::AnnounceNow
            } else {
                ReannounceStep::AnnounceAt(interval_over)
            };
            assert_eq!(step, expected, "case {case}");
            if let ReannounceStep::AnnounceAt(due) = step {
                assert_eq!(
                    announcer.reannounce_step(&current, due),
                    ReannounceStep::AnnounceNow
                );
                assert_eq!(
                    announcer.reannounce_step(&last_announced_addr, due),
                    ReannounceStep::Unchanged
                );
            }
        }
    }

    /// Whom a Presence can be owed, with how long after the last one it goes out for each.
    const OWED_TO_EACH: [(OwedTo, Duration); 3] = [
        (OwedTo::Askers, HALF_A_SECOND_BETWEEN_ANSWERS),
        (OwedTo::CardThatLostSight, SPEC_REANNOUNCE_INTERVAL),
        (OwedTo::EarlierSession, SHOWN_AGAIN_AFTER),
    ];

    #[test]
    fn spec_d20_a_presence_owed_to_several_goes_out_once_though_the_address_stands_when_the_first_of_them_is_due()
     {
        let origin = Instant::now();
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let mut announcer = Announcer::default();
            let address = drawn_addr(&mut draws);
            announcer.record(1, address.clone(), origin);
            let owed_to = [draws.pick(&OWED_TO_EACH), draws.pick(&OWED_TO_EACH)];
            let due = origin + owed_to[0].1.min(owed_to[1].1);
            let now = origin + Duration::from_millis(draws.below(STEPS_UNTIL_NOW));

            for (to, _span) in owed_to {
                announcer.owe_presence(to, now);
            }
            let owed = announcer.reannounce_step(&address, now);
            announcer.record(2, address.clone(), now);
            let settled = announcer.reannounce_step(&address, now + SPEC_REANNOUNCE_INTERVAL);

            let expected = if now >= due {
                ReannounceStep::AnnounceNow
            } else {
                ReannounceStep::AnnounceAt(due)
            };
            assert_eq!(
                (owed, settled),
                (expected, ReannounceStep::Unchanged),
                "case {case}: {owed_to:?}"
            );
        }
    }

    #[test]
    fn spec_3_8_a_presence_sent_for_another_reason_ends_the_put_off_announcement() {
        let origin = Instant::now();
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let due = origin + Duration::from_millis(1 + draws.below(LARGEST_STEP_MS));
            let later_due = due + Duration::from_millis(1 + draws.below(LARGEST_STEP_MS));
            let mut announcer = Announcer::default();

            assert!(announcer.put_off_to_telling_if_moved(due), "case {case}");
            assert!(!announcer.put_off_to_telling_if_moved(due), "case {case}");
            assert!(
                announcer.put_off_to_telling_if_moved(later_due),
                "case {case}"
            );
            assert_eq!(announcer.put_off_until(), Some(later_due), "case {case}");
            announcer.record(1, drawn_addr(&mut draws), origin);

            assert_eq!(announcer.put_off_until(), None, "case {case}");
        }
    }

    #[tokio::test]
    async fn spec_3_1_a_message_whose_announced_handle_does_not_match_is_neither_queued_nor_listed()
    {
        let scratch = Scratch::new("bad-handle").await;
        let mut members = start_members(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC).reaching(&[FIRST_SEED]),
            ],
        )
        .await;
        let second = members.pop().unwrap();
        let first = members.pop().unwrap();
        let sender = DirectClient::new(
            second.endpoint.clone(),
            keys(),
            ClientTimeouts::SPEC,
            crate::net::direct::tests::unrecorded_register(),
        );

        let mismatched = Message {
            body: MISMATCHED_MESSAGE_BODY.to_owned(),
            ..message_to(FIRST_SEED, NOT_AN_ANNOUNCED_HANDLE)
        };
        sender
            .send_transfer(first.endpoint.id(), mismatched.clone())
            .await
            .unwrap();
        let listed_after_unknown_mismatch = first.node.peers();
        sender
            .send_transfer(first.endpoint.id(), message_to(FIRST_SEED, SECOND_HANDLE))
            .await
            .unwrap();
        sender
            .send_transfer(first.endpoint.id(), mismatched)
            .await
            .unwrap();
        sender
            .send_transfer(
                first.endpoint.id(),
                Message {
                    id: id_of_another_message(),
                    body: LATER_MESSAGE_BODY.to_owned(),
                    ..message_to(FIRST_SEED, SECOND_HANDLE)
                },
            )
            .await
            .unwrap();

        assert_eq!(listed_after_unknown_mismatch, Vec::<Peer>::new());
        let frames = inbox_frames(&first, 2).await;
        assert_eq!(frames[0]["body"], MESSAGE_BODY);
        assert_eq!(frames[1]["seq"], 2);
        assert_eq!(frames[1]["body"], LATER_MESSAGE_BODY);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_6_a_message_the_node_drops_for_its_announced_handle_is_acknowledged_refused() {
        let scratch = Scratch::new("bad-handle-ack").await;
        let mut members = start_members(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC).reaching(&[FIRST_SEED]),
            ],
        )
        .await;
        let second = members.pop().unwrap();
        let first = members.pop().unwrap();
        let sender = DirectClient::new(
            second.endpoint.clone(),
            keys(),
            ClientTimeouts::SPEC,
            crate::net::direct::tests::unrecorded_register(),
        );

        let ack = sender
            .send_transfer(
                first.endpoint.id(),
                message_to(FIRST_SEED, NOT_AN_ANNOUNCED_HANDLE),
            )
            .await
            .unwrap();

        assert_eq!(
            ack,
            crate::wire::MessageAck {
                v: Version::CURRENT,
                id: MESSAGE_ID,
                accepted: false,
                attached: false,
                reason: Some(crate::errors::ErrorCode::Refused.code().to_owned()),
            }
        );
        assert_eq!(first.node.peers(), Vec::<Peer>::new());
        drop(scratch);
    }

    pub(in crate::node) const DUPLICATE_KEY_PUBLIC: &[u8] = br#"{"role":"first","role":"second"}"#;
    pub(in crate::node) const INTEGER_PAST_64_BITS_PUBLIC: &[u8] = br#"{"a":18446744073709551616}"#;

    #[tokio::test]
    async fn spec_3_5_an_introduce_whose_public_no_card_sends_changes_nothing_at_the_node() {
        let scratch = Scratch::new("introduce-public").await;
        let mut members = start_members(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC).reaching(&[FIRST_SEED]),
            ],
        )
        .await;
        let second = members.pop().unwrap();
        let first = members.pop().unwrap();
        let introducing = DirectClient::new(
            second.endpoint.clone(),
            keys(),
            ClientTimeouts::SPEC,
            crate::net::direct::tests::unrecorded_register(),
        );

        for public in [DUPLICATE_KEY_PUBLIC, INTEGER_PAST_64_BITS_PUBLIC] {
            let introduced = introducing
                .introduce(
                    first.endpoint.id(),
                    Introduce {
                        v: Version::CURRENT,
                        handle: Some(SECOND_HANDLE.to_owned()),
                        public: public.to_vec(),
                        attached: true,
                        addr: second.endpoint.wire_addr(),
                        mac: ZERO_MAC,
                    },
                )
                .await;

            assert_eq!(
                introduced,
                Err(DirectError::Refused),
                "{}",
                String::from_utf8_lossy(public)
            );
            assert_eq!(first.node.peers(), Vec::<Peer>::new());
        }
        drop(scratch);
    }

    fn public_nested(depth: usize) -> Vec<u8> {
        format!("{}1{}", r#"{"a":"#.repeat(depth), "}".repeat(depth)).into_bytes()
    }

    #[tokio::test]
    async fn spec_3_5_a_public_nested_at_the_deepest_bound_a_card_allows_is_received_and_one_deeper_is_not()
     {
        let scratch = Scratch::new("introduce-nesting").await;
        let mut members = start_members(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC).reaching(&[FIRST_SEED]),
            ],
        )
        .await;
        let second = members.pop().unwrap();
        let first = members.pop().unwrap();
        let introducing = DirectClient::new(
            second.endpoint.clone(),
            keys(),
            ClientTimeouts::SPEC,
            crate::net::direct::tests::unrecorded_register(),
        );
        let introduction_carrying = |public: Vec<u8>| Introduce {
            v: Version::CURRENT,
            handle: Some(SECOND_HANDLE.to_owned()),
            public,
            attached: true,
            addr: second.endpoint.wire_addr(),
            mac: ZERO_MAC,
        };
        let at_bound = format!(
            "handle: {SECOND_HANDLE}\npublic_key: abc\npublic: {}1{}\n",
            "{a: ".repeat(crate::card::PUBLIC_DEEPEST_NESTING),
            "}".repeat(crate::card::PUBLIC_DEEPEST_NESTING)
        )
        .parse::<crate::card::Card>()
        .unwrap()
        .into_public()
        .json();

        let one_deeper = introducing
            .introduce(
                first.endpoint.id(),
                introduction_carrying(public_nested(crate::card::PUBLIC_DEEPEST_NESTING + 1)),
            )
            .await;
        let deepest_allowed = introducing
            .introduce(first.endpoint.id(), introduction_carrying(at_bound.clone()))
            .await;

        assert_eq!(one_deeper, Err(DirectError::Refused));
        assert_eq!(
            deepest_allowed.map(|answer| answer.handle),
            Ok(Some(FIRST_HANDLE.to_owned()))
        );
        let listed = listed_within(&first, SECOND_SEED, Duration::ZERO)
            .await
            .or_fail_the_test();
        assert_eq!(listed.public, Some(at_bound));
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_presence_and_departure_for_this_nodes_own_card_are_ignored() {
        let scratch = Scratch::new("own-card").await;
        let (record, mut recorded) = recorded_events();
        let (member, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(record),
            None,
        )
        .await;
        let presence_seq = wall_clock_ms();
        let departure_seq = wall_clock_ms();

        witness
            .broadcast_as(
                FIRST_SEED,
                presence_of(FIRST_SEED, IMPOSTOR_HANDLE, REPLAYED_PUBLIC, presence_seq),
            )
            .await;
        recorded_payload_dropped_by(
            &mut recorded,
            FROM_OWN_CARD_RULE,
            (PRESENCE_KIND, FIRST_SEED, presence_seq),
        )
        .await;
        witness
            .broadcast_as(FIRST_SEED, departure_of(FIRST_SEED, departure_seq))
            .await;
        recorded_payload_dropped_by(
            &mut recorded,
            FROM_OWN_CARD_RULE,
            (DEPARTURE_KIND, FIRST_SEED, departure_seq),
        )
        .await;

        assert!(
            member
                .node
                .peers()
                .iter()
                .all(|peer| peer.card != card(FIRST_SEED))
        );
        assert_eq!(member.node.own_handle().as_str(), FIRST_HANDLE);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_an_unreachable_report_about_this_node_below_its_last_presence_seq_is_dropped()
    {
        let scratch = Scratch::new("rumor-seq").await;
        let (record, mut recorded) = recorded_events();
        let (_member, mut witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_clock(frozen_clock(FROZEN_CLOCK_MS))
                .with_report(record),
            None,
        )
        .await;
        witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await
            .expect("a Presence from the first member on the witness's topic");
        recorded_until_presence_broadcast(&mut recorded, FROZEN_CLOCK_MS).await;

        witness
            .broadcast_as(
                WITNESS_SEED,
                unreachable_about(FIRST_SEED, WITNESS_SEED, FROZEN_CLOCK_MS - 1),
            )
            .await;
        let mut after_the_first_presence =
            recorded_until_report_judged(&mut recorded, PAYLOAD_DROPPED, FROZEN_CLOCK_MS - 1).await;
        witness
            .broadcast_as(
                WITNESS_SEED,
                unreachable_about(FIRST_SEED, WITNESS_SEED, FROZEN_CLOCK_MS),
            )
            .await;
        after_the_first_presence.extend(
            recorded_until_report_judged(&mut recorded, PAYLOAD_ACCEPTED, FROZEN_CLOCK_MS).await,
        );
        let answered = Instant::now();
        let answer = witness
            .payload_where(PAYLOAD_WAIT, presence_from(FIRST_SEED))
            .await;
        after_the_first_presence.extend(recorded_until_the_interval_snapshot(&mut recorded).await);

        assert!(answered.elapsed() >= ANSWER_WINDOW);
        assert_eq!(presence_fields(answer), (FROZEN_CLOCK_MS + 1, false));
        assert_eq!(
            broadcasts_of(&after_the_first_presence, PRESENCE_KIND),
            vec![presence_broadcast_with(FROZEN_CLOCK_MS + 1)],
            "the member sent other than one Presence for the two reports before its counters at the interval: {after_the_first_presence:?}"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_newer_record_of_a_known_host_is_held_whole_so_the_next_save_keeps_its_relay()
     {
        let scratch = Scratch::new("relay-move").await;
        let (member, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
            None,
        )
        .await;
        let record_ts = wall_clock_ms() / 1000;
        witness
            .broadcast_as(
                HOST_SEED,
                infrastructure_of(HOST_SEED, HOST_RELAY, record_ts),
            )
            .await;
        host_saved_within(&member.config_path, HOST_SEED, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();

        witness
            .broadcast_as(
                HOST_SEED,
                infrastructure_of(HOST_SEED, MOVED_HOST_RELAY, record_ts + 1),
            )
            .await;
        witness
            .broadcast_as(
                SECOND_HOST_SEED,
                infrastructure_of(SECOND_HOST_SEED, SECOND_HOST_RELAY, record_ts),
            )
            .await;
        host_saved_within(&member.config_path, SECOND_HOST_SEED, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();

        let saved = saved_host(&member.config_path, HOST_SEED).unwrap();
        assert_eq!(saved.relay, MOVED_HOST_RELAY);
        assert_eq!(saved.ts, Some(record_ts + 1));
        drop(scratch);
    }

    #[test]
    fn spec_3_3_a_network_whose_secret_or_owner_is_not_a_key_is_refused_naming_the_field() {
        let unhexed_secret = NetworkConfig {
            secret: NOT_A_KEY.to_owned(),
            ..config_with_hosts(Vec::new())
        };
        let unhexed_owner = NetworkConfig {
            owner: NOT_A_KEY.to_owned(),
            ..config_with_hosts(Vec::new())
        };

        let secret_refusal = Network::new(unhexed_secret, PathBuf::new()).err();
        let owner_refusal = Network::new(unhexed_owner, PathBuf::new()).err();
        let accepted = Network::new(config_with_hosts(Vec::new()), PathBuf::new()).unwrap();

        assert!(matches!(
            secret_refusal,
            Some(NodeError::NetworkKeyInvalid {
                field: NetworkKeyField::Secret,
                ..
            })
        ));
        assert!(matches!(
            owner_refusal,
            Some(NodeError::NetworkKeyInvalid {
                field: NetworkKeyField::Owner,
                ..
            })
        ));
        assert_eq!(accepted.keys(), &keys());
    }

    const PLAIN_HTTP_HOST_RELAY: &str = "http://relay-plain.estafette.invalid/";

    /// The refusal text of a member whose start was given a known host with `relay`, and the text a host whose relay does not parse gets.
    async fn start_refusal_of_a_host_with_relay(name: &str, relay: &str) -> (String, String) {
        let scratch = Scratch::new(name).await;
        let refusal = try_start_member(
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_host_relays(&[(HOST_SEED, relay)]),
            bind(FIRST_SEED).await,
            (
                scratch.inbox(FIRST_SEED),
                scratch.directories.inbox_socket_file(u32::from(FIRST_SEED)),
            ),
            scratch.network_file(FIRST_SEED),
        )
        .await
        .err()
        .unwrap()
        .to_string();
        let host_id =
            crate::keys::render_key_bytes(configured_host(HOST_SEED, relay).id.as_bytes());
        drop(scratch);
        (refusal, known_host_refusal_text(&host_id))
    }

    fn known_host_refusal_text(host_id: &str) -> String {
        format!(
            "known host {host_id} needs a node id of 64 lowercase hexadecimal characters and a relay of an https URL of at most 128 bytes"
        )
    }

    #[tokio::test]
    async fn spec_d51_a_member_start_given_a_known_host_with_a_plain_http_relay_is_refused_as_an_unparsed_relay()
     {
        let (refusal, expected) =
            start_refusal_of_a_host_with_relay("start-http", PLAIN_HTTP_HOST_RELAY).await;

        assert_eq!(refusal, expected);
    }

    #[tokio::test]
    async fn spec_3_8_a_member_start_given_a_known_host_with_an_over_length_relay_is_refused_as_an_unparsed_relay()
     {
        let over_length_relay =
            format!("https://{}/", "r".repeat(crate::wire::MAX_RELAY_URL_BYTES));

        let (refusal, expected) =
            start_refusal_of_a_host_with_relay("start-long", &over_length_relay).await;

        assert_eq!(refusal, expected);
    }

    #[tokio::test]
    async fn spec_3_8_the_observer_wait_runs_on_the_monotonic_clock_the_composition_root_hands_in()
    {
        let scratch = Scratch::new("monotonic").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let started = clock.now();
        let (first_record, mut first_events) = recorded_events();
        let (second_record, mut second_events) = recorded_events();

        let (_members, before_the_wait) = tokio::join!(
            start_members(
                &scratch,
                vec![
                    MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                        .with_hosts(&[SECOND_SEED])
                        .with_monotonic(clock.monotonic())
                        .with_report(first_record),
                    MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                        .with_hosts(&[FIRST_SEED])
                        .with_monotonic(clock.monotonic())
                        .with_report(second_record),
                ],
            ),
            async {
                let mut before_the_wait = joined_and_asked_for_presence(&mut first_events).await;
                before_the_wait.extend(joined_and_asked_for_presence(&mut second_events).await);
                clock
                    .asked_exactly(
                        "a member's observer wait",
                        &BTreeSet::from([
                            later_by(started, SPEC_OBSERVER_WAIT),
                            later_by(started, SPEC_JOIN_TIMEOUT),
                            later_by(started, SPEC_DEAF_TIMEOUT),
                            later_by(started, SPEC_STATE_SNAPSHOT_INTERVAL),
                        ]),
                    )
                    .await;
                for events in [&mut first_events, &mut second_events] {
                    before_the_wait.extend(std::iter::from_fn(|| events.try_recv().ok()));
                }
                clock.move_forward(SPEC_OBSERVER_WAIT);
                for events in [&mut first_events, &mut second_events] {
                    next_recorded_meeting(
                        events,
                        OWN_HANDLE_ASSIGNED,
                        |_fields| true,
                        ASSIGNED_ONCE_THE_CLOCK_READS_THE_WAIT_WITHIN,
                    )
                    .await
                    .or_fail_the_test();
                }
                before_the_wait
            }
        );

        let assigned_before_the_wait: Vec<&RecordedEvent> = before_the_wait
            .iter()
            .filter(|(name, _fields)| *name == OWN_HANDLE_ASSIGNED)
            .collect();
        assert!(
            assigned_before_the_wait.is_empty(),
            "{assigned_before_the_wait:?}"
        );
        drop(scratch);
    }

    #[cfg(feature = "relay")]
    async fn wait_until_home_relay_is(
        endpoint: &BoundEndpoint,
        awaited: impl Fn(&RelayStatus) -> bool + Send + Sync,
        awaited_state: &str,
    ) {
        let mut statuses = endpoint.home_relay_status().stream();
        let reached = tokio::time::timeout(HOME_RELAY_STATUS_WITHIN, async {
            while let Some(current) = statuses.next().await {
                if current.iter().any(&awaited) {
                    return true;
                }
            }
            false
        })
        .await;
        assert!(
            matches!(reached, Ok(true)),
            "the home relay never became {awaited_state}"
        );
    }

    #[cfg(feature = "relay")]
    async fn wait_until_home_relay_connected(endpoint: &BoundEndpoint) {
        wait_until_home_relay_is(endpoint, RelayStatus::is_connected, "connected").await;
    }

    #[cfg(feature = "relay")]
    async fn wait_until_home_relay_disconnected(endpoint: &BoundEndpoint) {
        wait_until_home_relay_is(endpoint, |status| !status.is_connected(), "disconnected").await;
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn spec_3_8_a_home_relay_lost_for_the_relay_loss_wait_leaves_the_relay_map() {
        let scratch = Scratch::new("relay-loss").await;
        let (relay, relay_address) = local_relay().await;
        let endpoint = NodeEndpoint::bind(
            secret_key(FIRST_SEED),
            *keys().gate_key(),
            crate::net::way_to_relays::WayOut {
                relays: vec![relay_address.clone()],
                way_to_relays: Arc::default(),
            },
            move |nonce: &mut [u8; KEY_LEN]| *nonce = [FIRST_SEED; KEY_LEN],
            |_ignored| {},
            crate::net::direct::tests::unrecorded_register(),
            crate::net::placement::EndpointPlacement::default(),
        )
        .await
        .unwrap();
        let relay_map = endpoint.relay_map();
        let member = start_member(
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
            endpoint,
            (
                scratch.inbox(FIRST_SEED),
                scratch.directories.inbox_socket_file(u32::from(FIRST_SEED)),
            ),
            scratch.network_file(FIRST_SEED),
        )
        .await;
        wait_until_home_relay_connected(&member.endpoint).await;

        relay.shutdown().await.unwrap();
        wait_until_home_relay_disconnected(&member.endpoint).await;
        found_within(
            SPEC_RELAY_LOSS_WAIT + RELAY_LOSS_REMOVAL_SLACK,
            "lost home relay removed from the relay map",
            async || (!relay_map.contains(&relay_address)).then_some(()),
        )
        .await
        .or_fail_the_test();

        assert!(
            member
                .endpoint
                .remove_relay_past_the_guard(&relay_address)
                .await
                .is_none()
        );
        drop(scratch);
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn spec_3_8_a_relay_is_removed_naming_the_known_host_that_owns_it_and_no_host_when_none_does()
     {
        for case in 0..RELAY_REMOVAL_CASES {
            let mut draws = crate::seeded_draws::Draws::seeded(case);
            let host_count =
                RELAY_REMOVAL_FEWEST_HOSTS + draws.below(RELAY_REMOVAL_HOST_COUNT_CHOICES);
            let first_removed = draws.below(NonZeroU64::new(host_count).unwrap());
            let owned: Vec<(u8, String)> = (0..host_count)
                .map(|index| {
                    (
                        RELAY_REMOVAL_FIRST_HOST_SEED + u8::try_from(index).unwrap(),
                        format!("https://relay-{case}-{index}.estafette.invalid/"),
                    )
                })
                .collect();
            let unowned = format!("https://relay-{case}-unowned.estafette.invalid/");
            let relays: Vec<RelayUrl> = owned
                .iter()
                .map(|(_seed, relay)| relay.as_str())
                .chain([unowned.as_str()])
                .map(relay_url)
                .collect();
            let scratch = Scratch::new(&format!("loss-names-host-{case}")).await;
            let (record, mut events) = recorded_events();
            let endpoint = endpoint_recording_to(relays, &record).await;
            let mut presence_loop = idle_presence_loop_on(
                &scratch,
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_report(record),
                endpoint,
            )
            .await;
            presence_loop.known_hosts = Arc::new(KnownHosts::new(
                config_with_hosts(
                    owned
                        .iter()
                        .map(|(seed, relay)| configured_host(*seed, relay))
                        .collect(),
                ),
                PathBuf::new(),
            ));

            let removals_in_order =
                std::iter::once((unowned, None)).chain((0..owned.len()).map(|step| {
                    let (seed, relay) =
                        &owned[(usize::try_from(first_removed).unwrap() + step) % owned.len()];
                    (relay.clone(), Some(*seed))
                }));
            for (relay, owner_seed) in removals_in_order {
                let lost_now = word_on(
                    &relay_url(&relay),
                    RelaySaying::Lost,
                    presence_loop.monotonic.now(),
                );
                presence_loop.judge_the_relays_by(vec![lost_now]);
                presence_loop.have_the_relay_map_follow_the_hosts().await;
                let removal = next_recorded_meeting(
                    &mut events,
                    RELAY_MAP_EDITED,
                    |fields| fields.contains(&("edit", serde_json::Value::from("removed"))),
                    PAYLOAD_WAIT,
                )
                .await
                .or_fail_the_test();
                let named_host = removal
                    .iter()
                    .find(|(key, _value)| *key == "host")
                    .map(|(_key, value)| value.clone());
                let expected_host = owner_seed.map(|seed| {
                    serde_json::Value::from(
                        crate::event::ShortId::from(secret_key(seed).public()).text(),
                    )
                });
                assert_eq!(named_host, expected_host, "case {case}, relay {relay}");
            }
            drop(scratch);
        }
    }

    #[cfg(feature = "relay")]
    const RELAY_REMOVAL_CASES: u64 = 8;
    #[cfg(feature = "relay")]
    const RELAY_REMOVAL_FEWEST_HOSTS: u64 = 2;
    #[cfg(feature = "relay")]
    const RELAY_REMOVAL_HOST_COUNT_CHOICES: NonZeroU64 = NonZeroU64::new(3).unwrap();
    #[cfg(feature = "relay")]
    const RELAY_REMOVAL_FIRST_HOST_SEED: u8 = 100;
    #[cfg(feature = "relay")]
    pub(in crate::node) const HOME_RELAY: &str = "transport.home_relay";
    pub(in crate::node) const PRESENCE_DEFERRED: &str = "gossip.presence_deferred";
    /// The longest a member takes to announce once its handed clock reads the end of the reannounce interval.
    #[cfg(feature = "relay")]
    const ANNOUNCED_ONCE_THE_CLOCK_READS_IT_WITHIN: Duration = Duration::from_secs(5);

    /// The first seed's endpoint on the relays, its register on the runtime's clock handing its transport events to the record.
    #[cfg(feature = "relay")]
    async fn endpoint_recording_to(relays: Vec<RelayUrl>, record: &RunRecord) -> NodeEndpoint {
        NodeEndpoint::bind(
            secret_key(FIRST_SEED),
            *keys().gate_key(),
            crate::net::way_to_relays::WayOut {
                relays,
                way_to_relays: Arc::default(),
            },
            move |nonce: &mut [u8; KEY_LEN]| *nonce = [FIRST_SEED; KEY_LEN],
            |_ignored| {},
            HeldConnections::new(
                Arc::new(RuntimeClock),
                crate::net::endpoint::TransportRecord::new(
                    Arc::clone(record),
                    crate::net::direct::tests::test_salt(),
                ),
            ),
            crate::net::placement::EndpointPlacement::default(),
        )
        .await
        .unwrap()
    }

    /// A member alone on the standing clock, with the local relay it reached as its home relay before its init announced it, the relay map it dials through, and the events it records.
    #[cfg(feature = "relay")]
    struct MemberOnALocalRelay {
        member: Member,
        relay: iroh_relay::server::Server,
        relay_address: RelayUrl,
        relay_map: iroh::RelayMap,
        events: UnboundedReceiver<RecordedEvent>,
    }

    /// The deadlines a member alone on a standing clock with a local home relay holds once the clock has read the join timeout and the member took its relay for lost: the relay loss wait of the start, the join timeout, the relay loss wait now asked, and the snapshot.
    #[cfg(feature = "relay")]
    fn deadlines_of_a_member_on_a_local_relay(
        started: tokio::time::Instant,
        now: tokio::time::Instant,
    ) -> BTreeSet<tokio::time::Instant> {
        BTreeSet::from([
            later_by(started, SPEC_RELAY_LOSS_WAIT),
            later_by(started, SPEC_JOIN_TIMEOUT),
            later_by(now, SPEC_RELAY_LOSS_WAIT),
            later_by(started, SPEC_STATE_SNAPSHOT_INTERVAL),
        ])
    }

    /// The deadlines an announced member alone on a standing clock holds once its address changed: the join timeout, the relay loss wait now asked, the end of the reannounce interval, and the snapshot.
    #[cfg(feature = "relay")]
    fn deadlines_of_an_announced_member(
        started: tokio::time::Instant,
        now: tokio::time::Instant,
    ) -> BTreeSet<tokio::time::Instant> {
        BTreeSet::from([
            later_by(started, SPEC_JOIN_TIMEOUT),
            later_by(now, SPEC_RELAY_LOSS_WAIT),
            later_by(now, SPEC_REANNOUNCE_INTERVAL),
            later_by(started, SPEC_STATE_SNAPSHOT_INTERVAL),
        ])
    }

    /// Starts a member alone on the clock whose only relay is a local one, ending its init by moving the clock past the join timeout once the relay is its home relay.
    #[cfg(feature = "relay")]
    async fn member_on_a_local_relay(
        scratch: &Scratch,
        clock: &StandingClock,
    ) -> MemberOnALocalRelay {
        let (relay, relay_address) = local_relay().await;
        let (record, mut events) = recorded_events();
        let endpoint = endpoint_recording_to(vec![relay_address.clone()], &record).await;
        let relay_map = endpoint.relay_map();
        let (member, ()) = tokio::join!(
            start_member(
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_monotonic(clock.monotonic())
                    .with_report(record),
                endpoint,
                (
                    scratch.inbox(FIRST_SEED),
                    scratch.directories.inbox_socket_file(u32::from(FIRST_SEED)),
                ),
                scratch.network_file(FIRST_SEED),
            ),
            async {
                let before_connected = recorded_until(
                    &mut events,
                    HOME_RELAY,
                    |fields| fields.contains(&("connected", serde_json::Value::from(true))),
                    HOME_RELAY_STATUS_WITHIN,
                )
                .await
                .or_fail_the_test()
                .0;
                if !before_connected
                    .iter()
                    .any(|(name, _fields)| *name == STATE_COUNTERS)
                {
                    next_recorded_meeting(
                        &mut events,
                        STATE_COUNTERS,
                        |_fields| true,
                        PAYLOAD_WAIT,
                    )
                    .await
                    .or_fail_the_test();
                }
                clock.move_forward(SPEC_JOIN_TIMEOUT);
                next_recorded_meeting(
                    &mut events,
                    OWN_HANDLE_ASSIGNED,
                    |_fields| true,
                    PAYLOAD_WAIT,
                )
                .await
                .or_fail_the_test();
            }
        );
        MemberOnALocalRelay {
            member,
            relay,
            relay_address,
            relay_map,
            events,
        }
    }

    /// Every event the member recorded until it took its home relay for lost, by when it has read its clock for the loss, failing by name when that does not come within the wait for the status.
    #[cfg(feature = "relay")]
    async fn home_relay_taken_for_lost(
        events: &mut UnboundedReceiver<RecordedEvent>,
    ) -> Vec<RecordedEvent> {
        recorded_until(
            events,
            HOME_RELAY,
            |fields| fields.contains(&("connected", serde_json::Value::from(false))),
            HOME_RELAY_STATUS_WITHIN,
        )
        .await
        .or_fail_the_test()
        .0
    }

    /// Waits until the member's loop has taken the change its home relay made to its own address, which the loop reconsiders, holding that relay, in the same step that records the relay connected, failing by name when that record does not come within the wait for the status.
    #[cfg(feature = "relay")]
    async fn own_address_change_taken_by_the_loop(events: &mut UnboundedReceiver<RecordedEvent>) {
        next_recorded_meeting(
            events,
            HOME_RELAY,
            |fields| fields.contains(&("connected", serde_json::Value::from(true))),
            HOME_RELAY_STATUS_WITHIN,
        )
        .await
        .or_fail_the_test();
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn spec_3_8_a_lost_home_relay_leaves_the_relay_map_once_the_handed_clock_reads_the_relay_loss_wait()
     {
        let scratch = Scratch::new("loss-on-clock").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let started = clock.now();
        let MemberOnALocalRelay {
            member: _member,
            relay,
            relay_address,
            relay_map,
            mut events,
        } = member_on_a_local_relay(&scratch, &clock).await;

        relay.shutdown().await.unwrap();
        home_relay_taken_for_lost(&mut events).await;
        clock
            .asked_exactly(
                "the relay loss wait",
                &deadlines_of_a_member_on_a_local_relay(started, clock.now()),
            )
            .await;
        clock.move_forward(SPEC_RELAY_LOSS_WAIT);
        found_within(
            RELAY_LOSS_REMOVAL_SLACK,
            "lost home relay removed from the relay map after the clock read the relay loss wait",
            async || (!relay_map.contains(&relay_address)).then_some(()),
        )
        .await
        .or_fail_the_test();
        drop(scratch);
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn spec_3_8_a_home_relay_the_relay_loss_wait_removes_is_recorded_as_a_removal_at_its_salted_location()
     {
        use crate::net::endpoint::LocationHash;

        let scratch = Scratch::new("loss-record").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let started = clock.now();
        let MemberOnALocalRelay {
            member: _member,
            relay,
            relay_address,
            mut events,
            ..
        } = member_on_a_local_relay(&scratch, &clock).await;
        relay.shutdown().await.unwrap();
        home_relay_taken_for_lost(&mut events).await;
        clock
            .asked_exactly(
                "the relay loss wait",
                &deadlines_of_a_member_on_a_local_relay(started, clock.now()),
            )
            .await;

        clock.move_forward(SPEC_RELAY_LOSS_WAIT);
        let removal = next_recorded_meeting(
            &mut events,
            RELAY_MAP_EDITED,
            |_fields| true,
            RELAY_LOSS_REMOVAL_SLACK,
        )
        .await
        .or_fail_the_test();

        assert_eq!(
            removal,
            [
                ("edit", serde_json::Value::from("removed")),
                ("kind", serde_json::Value::from("relay")),
                (
                    "port",
                    serde_json::Value::from(relay_address.port_or_known_default())
                ),
                (
                    "location",
                    serde_json::Value::from(
                        LocationHash::of(
                            &crate::net::direct::tests::test_salt(),
                            relay_address.as_str()
                        )
                        .hex()
                    )
                ),
            ]
        );
        drop(scratch);
    }

    /// A member's run whose only host moved to another relay, which the relay map gained as it lost the one before, with every event the member recorded from its start to its drop.
    #[cfg(feature = "relay")]
    struct RelayMapGainedAndLostARelay {
        added_relay: RelayUrl,
        removed_relay: RelayUrl,
        events: Vec<RecordedEvent>,
    }

    /// Appends to `taken` every event recorded until the next of that name meeting the condition, that one included, failing by name when none comes within the wait.
    #[cfg(feature = "relay")]
    async fn take_until_recorded(
        events: &mut UnboundedReceiver<RecordedEvent>,
        taken: &mut Vec<RecordedEvent>,
        name: &'static str,
        meets: impl Fn(&crate::event::EventFields) -> bool + Send + Sync,
        within: Duration,
    ) {
        let (before, found) = recorded_until(events, name, meets, within)
            .await
            .or_fail_the_test();
        taken.extend(before);
        taken.push((name, found));
    }

    /// Runs a member connected to the relay of its only host until a witnessed record of that host has moved it to another relay.
    #[cfg(feature = "relay")]
    async fn relay_map_gaining_and_losing_a_relay(
        scratch: &Scratch,
    ) -> RelayMapGainedAndLostARelay {
        let relay = RelayBehindAPort::stalled().await;
        relay.answer();
        let removed_relay = relay_url(relay.url());
        let added_relay = relay_url(SECOND_HOST_RELAY);
        let (record, mut events) = recorded_events();
        let (member_endpoint, starting) = spawn_member(
            scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_host_relays(&[(HOST_SEED, relay.url())])
                .going_out(relay.way_out())
                .with_register(register_recording_to(Arc::clone(&record)))
                .with_report(record),
        )
        .await;
        let mut recorded = Vec::new();
        take_until_recorded(
            &mut events,
            &mut recorded,
            HOME_RELAY,
            |fields| fields.contains(&("connected", serde_json::Value::from(true))),
            HOME_RELAY_STATUS_WITHIN,
        )
        .await;
        let witness = Witness::joined_through(WITNESS_SEED, None, &member_endpoint).await;
        let member = starting.await.unwrap();
        witness
            .broadcast_as(
                HOST_SEED,
                infrastructure_of(
                    HOST_SEED,
                    added_relay.as_str(),
                    wall_clock_ms() / MILLIS_PER_SECOND,
                ),
            )
            .await;
        take_until_recorded(
            &mut events,
            &mut recorded,
            RELAY_MAP_EDITED,
            |fields| fields.contains(&("edit", serde_json::Value::from("removed"))),
            HOME_RELAY_STATUS_WITHIN,
        )
        .await;
        drop(member);
        recorded.extend(std::iter::from_fn(|| events.try_recv().ok()));
        RelayMapGainedAndLostARelay {
            added_relay,
            removed_relay,
            events: recorded,
        }
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn spec_3_8_a_removed_relay_no_known_host_owns_is_recorded_with_no_host() {
        let scratch = Scratch::new("loss-host").await;

        let RelayMapGainedAndLostARelay { events, .. } =
            relay_map_gaining_and_losing_a_relay(&scratch).await;

        let removal = events
            .iter()
            .rfind(|(name, _fields)| *name == RELAY_MAP_EDITED)
            .map(|(_name, fields)| fields.clone())
            .unwrap();
        assert!(
            removal.iter().all(|(key, _value)| *key != "host"),
            "{removal:?}"
        );
        drop(scratch);
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn observability_decision_6_no_event_of_a_run_that_adds_and_removes_a_relay_writes_the_relay_host_in_clear()
     {
        let scratch = Scratch::new("loss-clear").await;

        let RelayMapGainedAndLostARelay {
            added_relay,
            removed_relay,
            events,
        } = relay_map_gaining_and_losing_a_relay(&scratch).await;

        let edits: Vec<&serde_json::Value> = events
            .iter()
            .filter(|(name, _fields)| *name == RELAY_MAP_EDITED)
            .filter_map(|(_name, fields)| fields.iter().find(|(key, _value)| *key == "edit"))
            .map(|(_key, value)| value)
            .collect();
        assert_eq!(
            edits,
            [
                &serde_json::Value::from("added"),
                &serde_json::Value::from("removed")
            ]
        );
        for relay in [&added_relay, &removed_relay] {
            let host = relay.host_str().unwrap();
            let spellings = [host.to_owned(), host.to_uppercase(), relay.to_string()];
            for (name, fields) in &events {
                for spelling in &spellings {
                    assert!(
                        !format!("{fields:?}").contains(spelling.as_str()),
                        "{name} writes the relay host as {spelling} in clear: {fields:?}"
                    );
                }
            }
        }
        drop(scratch);
    }

    /// How often a member looks at its card's file, and the shortest time between two states of the card going out.
    const SPEC_CARD_INTERVAL: Duration = Duration::from_secs(10);

    /// The compact JSON a card of the first line alone travels as, written the seconds after the first.
    fn public_of_a_card(first_line: &str, seconds_later: u64) -> String {
        let written = CHANGED_AT_AS_TOLD_HERE.replace(
            ":49+",
            &format!(":{}+", 49_u64.saturating_add(seconds_later)),
        );
        format!(r#"{{"description":"{first_line}","written":"{written}"}}"#)
    }

    /// A member that links a card at its start, on a clock the test moves, and a witness that heard the Presence of its join.
    struct ShowingACard {
        member: Member,
        clock: StandingClock,
        witness: Witness,
        shown_at_the_join: String,
    }

    impl ShowingACard {
        /// Starts the member and returns once its first Presence reached the witness and its Introduce to the witness has ended, so that no change after it crosses that Introduce.
        async fn started(scratch: &Scratch, linked: Option<LinkedCard>) -> Self {
            let clock = StandingClock::standing_an_hour_ahead();
            let plan = MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_monotonic(clock.monotonic());
            let plan = match linked {
                Some(linked) => plan.linking(linked),
                None => plan,
            };
            let (endpoint, starting) = spawn_member(scratch, plan).await;
            let mut witness = Witness::joined_through(WITNESS_SEED, None, &endpoint).await;
            clock
                .moved_by_the_span_a_waiter_waits("the observer wait", SPEC_OBSERVER_WAIT)
                .await;
            let shown_at_the_join = shown_next(&mut witness).await;
            let member = starting.await.unwrap();
            witness
                .first_introduce_from(FIRST_SEED, INTRODUCED_WAIT)
                .await
                .or_fail_the_test();
            member
                .node
                .rows()
                .settled_direct_answers(card(WITNESS_SEED), DirectContact::Introduce)
                .await;
            Self {
                member,
                clock,
                witness,
                shown_at_the_join,
            }
        }
    }

    /// What the next Presence of the first member that reaches the witness shows of it.
    async fn shown_next(witness: &mut Witness) -> String {
        shown_by(
            &next_presence_of(witness, FIRST_SEED, PAYLOAD_WAIT)
                .await
                .public,
        )
    }

    /// What the public facts of a session show of its member, the time the session joined left out.
    fn shown_by(public: &[u8]) -> String {
        String::from_utf8(crate::payload::ToldPublicFacts::of(public).says).unwrap()
    }

    #[tokio::test]
    async fn doubled_key_decision_8_a_node_stops_or_is_superseded_by_whichever_came_first_and_never_both()
     {
        let scratch = Scratch::new("one-ending").await;
        let node =
            |seed| idle_presence_loop(&scratch, MemberPlan::new(seed, FIRST_HANDLE, FIRST_PUBLIC));
        let stopped_first = node(FIRST_SEED).await.state;
        let superseded_first = node(SECOND_SEED).await.state;

        assert!(stopped_first.start_stopping());
        assert!(!stopped_first.give_way_to_the_successor());
        assert!(superseded_first.give_way_to_the_successor());
        assert!(!superseded_first.start_stopping());

        assert!(stopped_first.is_stopping() && !stopped_first.is_superseded());
        assert!(superseded_first.is_superseded() && !superseded_first.is_stopping());
        for state in [stopped_first, superseded_first] {
            answered_within(
                PAYLOAD_WAIT,
                "successor heard by a node at its end",
                state.successor_heard(),
            )
            .await
            .or_fail_the_test();
        }
        drop(scratch);
    }

    #[tokio::test]
    async fn a_linked_card_goes_out_in_the_presence_of_the_join() {
        let scratch = Scratch::new("card-at-join").await;
        let directory = CardDirectory::new("at-join");
        let path = directory.file(CARD_NAME, "Anna", CHANGED_AT);
        let card = LinkedCard::good_at(path, test_zone(), &RuntimeClock)
            .await
            .unwrap();

        let showing = ShowingACard::started(&scratch, Some(card)).await;

        assert_eq!(showing.shown_at_the_join, public_of_a_card("Anna", 0));
        assert_eq!(showing.member.node.card_refusal(), None);
        drop(scratch);
    }

    /// The longest a start waits for the first look at a card's file.
    const SPEC_LOOK_ENDS_WITHIN: Duration = Duration::from_secs(5);
    /// The waiter a test expects to ask the clock to wake it for the next look at the card.
    const CARD_LOOK_WAITER: &str = "the next look at the card's file";

    /// The file of a card, and the text and time each change of it writes there.
    struct ChangingCard {
        path: PathBuf,
        _directory: CardDirectory,
    }

    impl ChangingCard {
        /// The card of the first line, in a directory of the test.
        fn written(tag: &str, first_line: &str) -> Self {
            let directory = CardDirectory::new(tag);
            Self {
                path: directory.file(CARD_NAME, first_line, CHANGED_AT),
                _directory: directory,
            }
        }

        /// The card as a member links it, good now.
        async fn linked(&self) -> LinkedCard {
            LinkedCard::good_at(self.path.clone(), test_zone(), &RuntimeClock)
                .await
                .unwrap()
        }

        /// The card as a member links it, reached by the disk.
        async fn linked_on(&self, disk: &HeldDisk) -> LinkedCard {
            LinkedCard::whatever_the_disk_holds_at(
                self.path.clone(),
                test_zone(),
                disk.reached_by_looks(),
                &RuntimeClock,
            )
            .await
        }

        /// Writes the bytes to the file, changed the seconds after the first time.
        fn changes_to(&self, text: impl AsRef<[u8]>, seconds_later: u64) {
            write_changed_at(
                &self.path,
                text,
                CHANGED_AT.saturating_add(Duration::from_secs(seconds_later)),
            );
        }
    }

    impl ShowingACard {
        /// Moves the clock to the next look at the card, once the member has asked to be woken for it.
        async fn next_look_comes(&self) {
            self.clock
                .moved_by_the_span_a_waiter_waits(CARD_LOOK_WAITER, SPEC_CARD_INTERVAL)
                .await;
        }

        /// Waits until the member has acted on the look that just came and asked to be woken for the one after it.
        async fn look_is_over(&self) {
            self.clock
                .asked_to_wake(
                    CARD_LOOK_WAITER,
                    later_by(self.clock.now(), SPEC_CARD_INTERVAL),
                )
                .await;
        }
    }

    #[tokio::test]
    async fn a_changed_card_goes_out_once_at_the_next_look_though_no_tool_is_called() {
        let scratch = Scratch::new("card-changes").await;
        let card = ChangingCard::written("changes", "Anna");
        let disk = HeldDisk::holding(false);
        let linked = card.linked_on(&disk).await;
        let mut showing = ShowingACard::started(&scratch, Some(linked.clone())).await;
        let mut witnessed = Vec::new();

        for (first_line, marker_seed) in [
            ("Anna, moved", MARKER_SEED),
            ("Anna, back", SECOND_MARKER_SEED),
        ] {
            card.changes_to(first_line, 1);
            marker_reaches(&showing.member, &showing.witness, marker_seed).await;
            showing.next_look_comes().await;
            witnessed.push(shown_next(&mut showing.witness).await);
            let looks_begun = disk.looks_begun();
            showing.next_look_comes().await;
            disk.over(looks_begun + 1, &linked).await;
        }

        assert_eq!(
            witnessed,
            [
                public_of_a_card("Anna, moved", 1),
                public_of_a_card("Anna, back", 1)
            ],
            "each state once, with none again at the look that found it unchanged"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn two_changes_of_a_card_within_10_seconds_go_out_as_one_and_a_presence_between_them_shows_the_card_that_is_out()
     {
        const A_WHILE: Duration = Duration::from_secs(3);
        let scratch = Scratch::new("card-pace").await;
        let card = ChangingCard::written("pace", "Anna");
        let mut showing = ShowingACard::started(&scratch, Some(card.linked().await)).await;
        let next_look = later_by(showing.clock.now(), SPEC_CARD_INTERVAL);
        showing
            .clock
            .asked_to_wake(CARD_LOOK_WAITER, next_look)
            .await;

        showing.clock.move_forward(A_WHILE);
        card.changes_to("Anna, first", 1);
        showing.member.node.look_at_card(&RuntimeClock).await;
        let _client = attached_client(&showing.member).await;
        assert_eq!(
            shown_next(&mut showing.witness).await,
            public_of_a_card("Anna", 0)
        );

        showing.clock.move_forward(A_WHILE);
        card.changes_to("Anna, second", 2);
        showing.member.node.look_at_card(&RuntimeClock).await;
        showing
            .clock
            .move_forward(next_look.duration_since(showing.clock.now()));
        assert_eq!(
            shown_next(&mut showing.witness).await,
            public_of_a_card("Anna, second", 2)
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn a_changed_card_goes_out_at_the_call_of_a_tool_once_10_seconds_have_passed_since_the_last()
     {
        const SOON_AFTER_A_LOOK: Duration = Duration::from_secs(1);
        let scratch = Scratch::new("card-at-call").await;
        let card = ChangingCard::written("at-call", "Anna");
        let disk = HeldDisk::holding(false);
        let linked = card.linked_on(&disk).await;
        let mut showing = ShowingACard::started(&scratch, Some(linked.clone())).await;
        let looks_begun = disk.looks_begun();
        showing.next_look_comes().await;
        disk.over(looks_begun + 1, &linked).await;
        showing.clock.move_forward(SOON_AFTER_A_LOOK);

        card.changes_to("Anna, moved", 1);
        showing.member.node.look_at_card(&RuntimeClock).await;

        assert_eq!(
            shown_next(&mut showing.witness).await,
            public_of_a_card("Anna, moved", 1)
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn the_last_good_card_stays_out_while_the_file_is_none_and_a_good_one_ends_the_refusal() {
        let scratch = Scratch::new("card-goes-bad").await;
        let card = ChangingCard::written("goes-bad", "Anna");
        let mut showing = ShowingACard::started(&scratch, Some(card.linked().await)).await;

        card.changes_to("\n", 1);
        showing.member.node.look_at_card(&RuntimeClock).await;
        assert_eq!(
            showing.member.node.card_refusal(),
            Some(CardRefused {
                path: card.path.clone(),
                fault: CardFault::Blank
            })
        );
        let _client = attached_client(&showing.member).await;
        assert_eq!(
            shown_next(&mut showing.witness).await,
            public_of_a_card("Anna", 0)
        );

        card.changes_to("Anna, back", 2);
        showing.next_look_comes().await;
        assert_eq!(
            shown_next(&mut showing.witness).await,
            public_of_a_card("Anna, back", 2)
        );
        assert_eq!(showing.member.node.card_refusal(), None);
        drop(scratch);
    }

    #[tokio::test]
    async fn a_member_whose_card_is_refused_at_its_start_joins_without_it_and_shows_it_once_it_is_good()
     {
        let scratch = Scratch::new("card-refused").await;
        let card = ChangingCard::written("refused", " ");
        let linked =
            LinkedCard::whatever_stands_at(card.path.clone(), test_zone(), &RuntimeClock).await;
        let mut showing = ShowingACard::started(&scratch, Some(linked)).await;
        assert_eq!(
            showing.shown_at_the_join.as_bytes(),
            FIRST_PUBLIC,
            "what the member says without a card"
        );
        assert_eq!(
            showing.member.node.card_refusal().unwrap().fault,
            CardFault::Blank
        );

        card.changes_to("Anna", 1);
        showing.member.node.look_at_card(&RuntimeClock).await;

        assert_eq!(
            shown_next(&mut showing.witness).await,
            public_of_a_card("Anna", 1)
        );
        assert_eq!(showing.member.node.card_refusal(), None);
        drop(scratch);
    }

    #[tokio::test]
    async fn a_look_that_does_not_end_keeps_the_member_from_nothing_and_its_late_end_is_taken() {
        let scratch = Scratch::new("card-held").await;
        let card = ChangingCard::written("held", "Anna");
        let disk = HeldDisk::holding(false);
        let mut showing = ShowingACard::started(&scratch, Some(card.linked_on(&disk).await)).await;
        assert_eq!(showing.shown_at_the_join, public_of_a_card("Anna", 0));
        let looks_before = disk.looks_begun();

        disk.hold(true);
        card.changes_to("Anna, moved", 1);
        showing.next_look_comes().await;
        disk.begun(looks_before + 1).await;

        let client = attached_client(&showing.member).await;
        assert_eq!(
            shown_next(&mut showing.witness).await,
            public_of_a_card("Anna", 0),
            "the member answers while the look is held"
        );
        marker_reaches(&showing.member, &showing.witness, MARKER_SEED).await;
        showing.member.node.look_at_card(&RuntimeClock).await;
        showing.next_look_comes().await;
        showing.look_is_over().await;
        assert_eq!(disk.looks_begun(), looks_before + 1, "one look at a time");
        assert_eq!(showing.member.node.card_refusal(), None);

        disk.hold(false);
        assert_eq!(
            shown_next(&mut showing.witness).await,
            public_of_a_card("Anna, moved", 1)
        );
        drop(client);
        drop(scratch);
    }

    #[tokio::test]
    async fn a_member_whose_card_was_not_read_in_time_joins_without_it_and_shows_it_once_the_look_ends()
     {
        let scratch = Scratch::new("card-late").await;
        let card = ChangingCard::written("late", "Anna");
        let disk = HeldDisk::holding(true);
        let clock = StandingClock::standing_an_hour_ahead();
        let (linked, ()) = tokio::join!(
            LinkedCard::whatever_the_disk_holds_at(
                card.path.clone(),
                test_zone(),
                disk.reached_by_looks(),
                &clock
            ),
            clock.moved_by_the_span_a_waiter_waits("the first look", SPEC_LOOK_ENDS_WITHIN),
        );

        let mut showing = ShowingACard::started(&scratch, Some(linked)).await;
        assert_eq!(showing.shown_at_the_join.as_bytes(), FIRST_PUBLIC);
        assert!(showing.member.node.card_refusal().is_some());

        disk.hold(false);
        assert_eq!(
            shown_next(&mut showing.witness).await,
            public_of_a_card("Anna", 0)
        );
        assert_eq!(showing.member.node.card_refusal(), None);
        drop(scratch);
    }

    #[tokio::test]
    async fn a_card_linked_to_a_member_that_is_here_goes_out_at_once() {
        let scratch = Scratch::new("card-linked-later").await;
        let card = ChangingCard::written("linked-later", "Anna");
        let mut showing = ShowingACard::started(&scratch, None).await;
        assert_eq!(showing.shown_at_the_join.as_bytes(), FIRST_PUBLIC);

        showing.member.node.show_card(card.linked().await);

        assert_eq!(
            shown_next(&mut showing.witness).await,
            public_of_a_card("Anna", 0)
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn a_card_linked_while_an_introduce_tells_what_was_before_it_goes_out_again_after_that_introduce()
     {
        for (tag, started_with) in [("first", None), ("another", Some("Anna, before"))] {
            let scratch = Scratch::new(&format!("card-crossed-{tag}")).await;
            let before = started_with
                .map(|first_line| ChangingCard::written(&format!("crossed-{tag}"), first_line));
            let linked_before = match &before {
                Some(card) => Some(card.linked().await),
                None => None,
            };
            let mut showing = ShowingACard::started(&scratch, linked_before).await;
            showing.clock.move_forward(SPEC_CARD_INTERVAL);
            let card = ChangingCard::written(&format!("crossing-{tag}"), "Anna");
            let linked = card.linked().await;
            let state = Arc::clone(&showing.member.node.state);
            *showing.witness.before_the_next_ack.lock().unwrap() = Some(Box::new(move || {
                state.show_card(linked);
            }));

            showing.member.node.state.hand_to_loop(LoopEvent::Effects {
                effects: vec![Effect::SendIntroduce(crate::node::presence::tests::card(
                    WITNESS_SEED,
                ))],
            });
            let at_once = shown_next(&mut showing.witness).await;
            let after_the_introduce = showing.presence_owed_since_the_introduce_ended().await;
            let after_the_introduce = shown_by(&after_the_introduce.public);

            assert_eq!(
                [at_once, after_the_introduce],
                [public_of_a_card("Anna", 0), public_of_a_card("Anna", 0)],
                "{tag}"
            );
            drop(scratch);
        }
    }

    /// A card whose session takes one Introduce, says nothing to it, and ends its connection when the test says so.
    struct SilentPeer {
        node_endpoint: NodeEndpoint,
        _router: StartedRouter,
        silence: Silence,
    }

    /// What a silent peer tells of the Introduce it took, and waits for before it ends the connection.
    #[derive(Debug, Clone, Default)]
    struct Silence {
        begun: Arc<Notify>,
        over: Arc<Notify>,
    }

    impl iroh::protocol::ProtocolHandler for Silence {
        async fn accept(
            &self,
            connection: iroh::endpoint::Connection,
        ) -> Result<(), iroh::protocol::AcceptError> {
            let (_answer, mut request) = connection.accept_bi().await?;
            request
                .read_to_end(wire::WIRE_LIMIT_BYTES)
                .await
                .map_err(iroh::protocol::AcceptError::from_err)?;
            self.begun.notify_one();
            self.over.notified().await;
            connection.close(0_u32.into(), &[]);
            Ok(())
        }
    }

    impl SilentPeer {
        /// The peer holding the card of the third seed.
        async fn listening() -> Self {
            let node_endpoint = bind(THIRD_SEED).await;
            let silence = Silence::default();
            let router = node_endpoint
                .endpoint()
                .start_router(|protocols| protocols.accept(DIRECT_ALPN, silence.clone()));
            Self {
                node_endpoint,
                _router: router,
                silence,
            }
        }

        /// Has the member introduce itself to this peer, and waits until the peer took that Introduce.
        async fn takes_an_introduce_of(&self, member: &Member) {
            member.node.state.hand_to_loop(LoopEvent::Effects {
                effects: vec![
                    Effect::ReplaceLookupEntry {
                        card: card(THIRD_SEED),
                        addr: self.node_endpoint.endpoint().wire_addr(),
                    },
                    Effect::SendIntroduce(card(THIRD_SEED)),
                ],
            });
            answered_within(
                INTRODUCED_WAIT,
                "Introduce taken by the silent peer",
                self.silence.begun.notified(),
            )
            .await
            .or_fail_the_test();
        }

        /// Ends the connection of the Introduce, so that it fails at the member.
        async fn fails_the_introduce_of(&self, member: &Member) {
            self.silence.over.notify_one();
            let rows = member.node.rows();
            rows.settled_direct_answers(card(THIRD_SEED), DirectContact::Introduce)
                .await;
            assert_eq!(
                rows.exchanges_with(card(THIRD_SEED), DirectContact::Introduce)
                    .1,
                [DirectOutcome::Failed]
            );
        }
    }

    impl ShowingACard {
        /// The next Presence of the member that reaches the witness once the pause between two of them is over.
        async fn presence_owed_since_the_introduce_ended(&mut self) -> Presence {
            self.clock
                .moved_by_the_span_a_waiter_waits(
                    "the Presence owed since the Introduce ended",
                    SPEC_REANNOUNCE_INTERVAL,
                )
                .await;
            next_presence_of(&mut self.witness, FIRST_SEED, PAYLOAD_WAIT).await
        }
    }

    /// The next Presence of the seed's card on the witness's topic.
    pub(in crate::node) async fn next_presence_of(
        witness: &mut Witness,
        seed: u8,
        within: Duration,
    ) -> Presence {
        match witness
            .payload_where(within, presence_from(seed))
            .await
            .or_fail_the_test()
        {
            Payload::Presence(presence) => presence,
            other => panic!("the pick took {other:?} for a Presence"),
        }
    }

    #[tokio::test]
    async fn a_card_linked_while_an_introduce_is_under_way_that_fails_goes_out_again_after_it() {
        let scratch = Scratch::new("card-crossed-failed").await;
        let mut showing = ShowingACard::started(&scratch, None).await;
        showing.clock.move_forward(SPEC_CARD_INTERVAL);
        let peer = SilentPeer::listening().await;
        let card = ChangingCard::written("crossed-failed", "Anna");

        peer.takes_an_introduce_of(&showing.member).await;
        showing.member.node.show_card(card.linked().await);
        let at_once = shown_next(&mut showing.witness).await;
        peer.fails_the_introduce_of(&showing.member).await;
        let after_the_introduce = showing.presence_owed_since_the_introduce_ended().await;

        let annas_card = public_of_a_card("Anna", 0);
        assert_eq!(at_once, annas_card);
        assert_eq!(shown_by(&after_the_introduce.public), annas_card);
        drop(scratch);
    }

    #[tokio::test]
    async fn a_client_that_attaches_while_an_introduce_is_under_way_is_told_of_again_after_it() {
        let scratch = Scratch::new("attached-crossed").await;
        let mut showing = ShowingACard::started(&scratch, None).await;
        showing.clock.move_forward(SPEC_REANNOUNCE_INTERVAL);
        let peer = SilentPeer::listening().await;

        peer.takes_an_introduce_of(&showing.member).await;
        let _client = attached_client(&showing.member).await;
        let at_once = next_presence_of(&mut showing.witness, FIRST_SEED, PAYLOAD_WAIT).await;
        peer.fails_the_introduce_of(&showing.member).await;
        let after_the_introduce = showing.presence_owed_since_the_introduce_ended().await;

        assert_eq!(
            [at_once.attached, after_the_introduce.attached],
            [true, true]
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn an_address_changed_while_an_introduce_tells_the_one_before_it_is_announced_after_that_introduce()
     {
        let scratch = Scratch::new("address-crossed").await;
        let mut showing = ShowingACard::started(&scratch, None).await;
        showing.clock.move_forward(SPEC_REANNOUNCE_INTERVAL);
        let moved_to = bind(THIRD_SEED).await;
        let endpoint = moved_to.endpoint().clone();
        let state = Arc::clone(&showing.member.node.state);
        *showing.witness.before_the_next_ack.lock().unwrap() =
            Some(Box::new(move || state.client.follow(endpoint)));

        showing.member.node.state.hand_to_loop(LoopEvent::Effects {
            effects: vec![Effect::SendIntroduce(card(WITNESS_SEED))],
        });

        let announced = next_presence_of(&mut showing.witness, FIRST_SEED, PAYLOAD_WAIT).await;
        assert_ne!(announced.addr, showing.member.endpoint.wire_addr());
        assert_eq!(announced.addr, showing.member.node.state.own_addr());
        drop(scratch);
    }

    #[tokio::test]
    async fn a_card_linked_by_a_member_alone_reaches_its_first_neighbor() {
        let scratch = Scratch::new("card-alone").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let (endpoint, starting) = spawn_member(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_monotonic(clock.monotonic()),
        )
        .await;
        clock
            .moved_by_the_span_a_waiter_waits("the join timeout", SPEC_JOIN_TIMEOUT)
            .await;
        let member = starting.await.unwrap();
        let card = ChangingCard::written("alone", "Anna");

        member.node.show_card(card.linked().await);
        clock
            .asked_to_wake(CARD_LOOK_WAITER, later_by(clock.now(), SPEC_CARD_INTERVAL))
            .await;
        let mut first_neighbor = Witness::joined_through(WITNESS_SEED, None, &endpoint).await;

        assert_eq!(
            shown_next(&mut first_neighbor).await,
            public_of_a_card("Anna", 0)
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn a_card_changed_while_the_last_neighbor_is_gone_reaches_the_next_one() {
        let scratch = Scratch::new("card-cut-off").await;
        let card = ChangingCard::written("cut-off", "Anna");
        let showing = ShowingACard::started(&scratch, Some(card.linked().await)).await;
        let state = &showing.member.node.state;
        showing.witness.close().await;
        found_within(PAYLOAD_WAIT, "the end of the last neighbor", async || {
            (!state.may_hold_a_neighbor.load(Ordering::SeqCst)).then_some(())
        })
        .await
        .or_fail_the_test();

        card.changes_to("Anna, moved", 1);
        showing.next_look_comes().await;
        let moved = public_of_a_card("Anna, moved", 1);
        found_within(PAYLOAD_WAIT, "the changed card let out", async || {
            (shown_by(&state.public()) == moved).then_some(())
        })
        .await
        .or_fail_the_test();
        let mut next_neighbor =
            Witness::joined_through(MARKER_SEED, None, &showing.member.endpoint).await;

        assert_eq!(shown_next(&mut next_neighbor).await, moved);
        drop(scratch);
    }

    #[tokio::test]
    async fn an_introduce_held_back_until_the_presence_of_a_new_card_was_taken_puts_no_old_card_back_spec_3_8()
     {
        let scratch = Scratch::new("introduce-held-back").await;
        let (reader, shows_a_card) = start_pair(&scratch).await;
        for (member, other) in [(&reader, SECOND_SEED), (&shows_a_card, FIRST_SEED)] {
            listed_within(member, other, SPEC_OBSERVER_WAIT)
                .await
                .or_fail_the_test();
            settled_direct_answers(member, other, DirectContact::Introduce).await;
        }
        let held_back = shows_a_card.node.state.introduction();
        let new_card = ChangingCard::written("held-back", "Anna");
        shows_a_card.node.show_card(new_card.linked().await);
        let shows_the_new_card = |peer: &Peer| {
            peer.public.as_deref().is_some_and(|public| {
                CardOfAMember::shown_by(public).description.as_deref() == Some("Anna")
            })
        };
        entry_meeting_within(
            &reader,
            SECOND_SEED,
            "the new card listed",
            shows_the_new_card,
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        let asked_before =
            settled_direct_answers(&reader, SECOND_SEED, DirectContact::Introduce).await;

        shows_a_card
            .node
            .client
            .introduce(endpoint_id(&card(FIRST_SEED)).unwrap(), held_back)
            .await
            .unwrap();

        let listed = listed_within(&reader, SECOND_SEED, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
        assert!(shows_the_new_card(&listed), "{listed:?}");
        direct_answer_after(
            &reader,
            SECOND_SEED,
            DirectContact::Introduce,
            asked_before,
            DirectOutcome::Acknowledged,
            PAYLOAD_WAIT,
        )
        .await;
        let listed = listed_within(&reader, SECOND_SEED, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
        assert!(shows_the_new_card(&listed), "{listed:?}");
        assert_eq!(listed.status, Status::Online);
        assert_eq!(
            settled_direct_answers(&reader, SECOND_SEED, DirectContact::Introduce).await,
            asked_before.saturating_add(1)
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn a_member_reads_the_card_of_one_that_is_here_and_of_one_that_left() {
        let scratch = Scratch::new("card-read").await;
        let card = ChangingCard::written("read", "# Anna\nsteel\n");
        let mut members = start_members(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_hosts(&[SECOND_SEED])
                    .linking(card.linked().await),
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                    .with_hosts(&[FIRST_SEED]),
            ],
        )
        .await;
        let reader = members.pop().unwrap().node;
        let shows_a_card = members.pop().unwrap().node;
        let annas_card = CardOfAMember {
            description: Some("Anna".to_owned()),
            card: Some("steel\n".to_owned()),
            written: Some(CHANGED_AT_AS_TOLD_HERE.to_owned()),
        };

        let here = found_within(PAYLOAD_WAIT, "the card of the member here", async || {
            reader
                .member_met(FIRST_HANDLE)
                .filter(|met| met.card != CardOfAMember::default())
        })
        .await
        .or_fail_the_test();
        assert_eq!(here.status, Status::Online);
        assert_eq!(here.card, annas_card);
        assert_eq!(reader.members_away(), vec![]);

        shows_a_card.start_stopping();

        let away = found_within(PAYLOAD_WAIT, "the member that left", async || {
            reader.members_away().pop()
        })
        .await
        .or_fail_the_test();
        assert_eq!(away.name.as_str(), FIRST_HANDLE);
        assert_eq!(away.status.wire_word(), "gone");
        assert_eq!(away.card, annas_card);
        assert_eq!(reader.member_met(FIRST_HANDLE), Some(away));
        assert_eq!(reader.member_met(THIRD_HANDLE), None);
        drop(scratch);
    }

    #[tokio::test]
    async fn the_call_of_a_tool_looks_at_the_card() {
        let scratch = Scratch::new("card-by-session").await;
        let card = ChangingCard::written("by-session", "Anna");
        let showing = ShowingACard::started(&scratch, Some(card.linked().await)).await;
        let (_sidecar, lock) = scratch.locked_card(FIRST_SEED).await;
        let session =
            crate::node::Session::new(record_dropping_every_event(), showing.clock.monotonic());
        let node = session
            .claim(FIRST_HANDLE.parse().unwrap(), showing.member.node, lock)
            .unwrap();
        card.changes_to("", 1);
        assert_eq!(node.card_refusal(), None);

        session.look_at_card().await;

        assert_eq!(node.card_refusal().unwrap().fault, CardFault::Blank);
        drop(scratch);
    }

    /// A member alone on the standing clock whose init is done and whose Presence went out once a client attached to its inbox, with the local relay it may gain and the events it records.
    #[cfg(feature = "relay")]
    struct AnnouncedMember {
        member: Member,
        _client: tokio::net::UnixStream,
        relay_address: RelayUrl,
        events: UnboundedReceiver<RecordedEvent>,
        _relay: iroh_relay::server::Server,
    }

    #[cfg(feature = "relay")]
    async fn member_announced_on_the_standing_clock(
        scratch: &Scratch,
        clock: &StandingClock,
    ) -> AnnouncedMember {
        let (relay, relay_address) = local_relay().await;
        let (record, mut events) = recorded_events();
        let endpoint = endpoint_recording_to(Vec::new(), &record).await;
        let (member, ()) = tokio::join!(
            start_member(
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_monotonic(clock.monotonic())
                    .with_report(record),
                endpoint,
                (
                    scratch.inbox(FIRST_SEED),
                    scratch.directories.inbox_socket_file(u32::from(FIRST_SEED)),
                ),
                scratch.network_file(FIRST_SEED),
            ),
            async {
                next_recorded_meeting(&mut events, STATE_COUNTERS, |_fields| true, PAYLOAD_WAIT)
                    .await
                    .or_fail_the_test();
                clock.move_forward(SPEC_JOIN_TIMEOUT);
                next_recorded_meeting(
                    &mut events,
                    OWN_HANDLE_ASSIGNED,
                    |_fields| true,
                    PAYLOAD_WAIT,
                )
                .await
                .or_fail_the_test();
            }
        );
        let client = client_asking_for_every_frame(&member.inbox_path).await;
        next_recorded_meeting(
            &mut events,
            PAYLOAD_BROADCAST,
            |fields| fields.contains(&(KIND, serde_json::Value::from(PRESENCE_KIND))),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        AnnouncedMember {
            member,
            _client: client,
            relay_address,
            events,
            _relay: relay,
        }
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn spec_3_8_an_address_changed_inside_the_reannounce_interval_is_announced_once_the_handed_clock_reads_its_end()
     {
        let scratch = Scratch::new("reannounce-on-clock").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let started = clock.now();
        let AnnouncedMember {
            member,
            relay_address,
            mut events,
            _client,
            _relay,
        } = member_announced_on_the_standing_clock(&scratch, &clock).await;
        member
            .endpoint
            .insert_relay_past_the_guard(
                relay_address.clone(),
                Arc::new(iroh::RelayConfig::from(relay_address)),
            )
            .await;
        own_address_change_taken_by_the_loop(&mut events).await;
        clock
            .asked_exactly(
                "the end of the reannounce interval",
                &deadlines_of_an_announced_member(started, clock.now()),
            )
            .await;
        let before_the_interval_ends: Vec<RecordedEvent> =
            std::iter::from_fn(|| events.try_recv().ok()).collect();

        clock.move_forward(SPEC_REANNOUNCE_INTERVAL);
        next_recorded_meeting(
            &mut events,
            PAYLOAD_BROADCAST,
            |fields| fields.contains(&(KIND, serde_json::Value::from(PRESENCE_KIND))),
            ANNOUNCED_ONCE_THE_CLOCK_READS_IT_WITHIN,
        )
        .await
        .or_fail_the_test();

        assert_eq!(
            broadcasts_of(&before_the_interval_ends, PRESENCE_KIND),
            Vec::<crate::event::EventFields>::new()
        );
        drop(scratch);
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn spec_3_8_an_announcement_put_off_by_the_reannounce_interval_is_recorded_once_with_the_milliseconds_it_is_put_off()
     {
        let scratch = Scratch::new("deferral-record").await;
        let clock = StandingClock::standing_an_hour_ahead();
        let started = clock.now();
        let AnnouncedMember {
            member,
            relay_address,
            mut events,
            _client,
            _relay,
        } = member_announced_on_the_standing_clock(&scratch, &clock).await;

        member
            .endpoint
            .insert_relay_past_the_guard(
                relay_address.clone(),
                Arc::new(iroh::RelayConfig::from(relay_address)),
            )
            .await;
        let first_deferral = next_recorded_meeting(
            &mut events,
            PRESENCE_DEFERRED,
            |_fields| true,
            HOME_RELAY_STATUS_WITHIN,
        )
        .await
        .or_fail_the_test();
        clock
            .asked_exactly(
                "the end of the reannounce interval",
                &deadlines_of_an_announced_member(started, clock.now()),
            )
            .await;
        clock.move_forward(SPEC_REANNOUNCE_INTERVAL);
        let (recorded_before_the_announcement, _announcement) = recorded_until(
            &mut events,
            PAYLOAD_BROADCAST,
            |fields| fields.contains(&(KIND, serde_json::Value::from(PRESENCE_KIND))),
            ANNOUNCED_ONCE_THE_CLOCK_READS_IT_WITHIN,
        )
        .await
        .or_fail_the_test();

        assert_eq!(
            first_deferral,
            [(
                "deferred_ms",
                serde_json::Value::from(SPEC_REANNOUNCE_INTERVAL_MILLIS)
            )]
        );
        assert_eq!(
            recorded_before_the_announcement
                .iter()
                .filter(|(name, _fields)| *name == PRESENCE_DEFERRED)
                .count(),
            0
        );
        drop(scratch);
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn observability_decision_9_the_home_relays_status_is_recorded_by_port_and_salted_hash_connected_then_lost()
     {
        use crate::net::direct::tests::test_salt;
        use crate::net::endpoint::LocationHash;
        use crate::test_waits::next_recorded;

        let scratch = Scratch::new("home-relay-record").await;
        let (relay, relay_address) = local_relay().await;
        let (record, mut events) = recorded_events();
        let endpoint = endpoint_recording_to(vec![relay_address.clone()], &record).await;
        let _member = start_member(
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
            endpoint,
            (
                scratch.inbox(FIRST_SEED),
                scratch.directories.inbox_socket_file(u32::from(FIRST_SEED)),
            ),
            scratch.network_file(FIRST_SEED),
        )
        .await;
        let home_relay = |connected: bool| {
            vec![
                ("kind", serde_json::Value::from("relay")),
                (
                    "port",
                    serde_json::Value::from(relay_address.port().unwrap()),
                ),
                (
                    "location",
                    serde_json::Value::from(
                        LocationHash::of(&test_salt(), relay_address.as_str()).hex(),
                    ),
                ),
                ("connected", serde_json::Value::from(connected)),
            ]
        };

        let mut connected = next_recorded(&mut events, "transport.home_relay")
            .await
            .or_fail_the_test();
        while connected != home_relay(true) {
            connected = next_recorded(&mut events, "transport.home_relay")
                .await
                .or_fail_the_test();
        }
        relay.shutdown().await.unwrap();
        let mut lost = next_recorded(&mut events, "transport.home_relay")
            .await
            .or_fail_the_test();
        while lost != home_relay(false) {
            lost = next_recorded(&mut events, "transport.home_relay")
                .await
                .or_fail_the_test();
        }

        assert_eq!(lost, home_relay(false));
        drop(scratch);
    }

    pub(in crate::node) const RESTARTED_SECOND_INBOX: u8 = 162;
    pub(in crate::node) const FIRST_TO_THE_RESTARTED_SECOND: &str = "amy to the restarted bob";
    const THE_RESTARTED_SECOND_TO_FIRST: &str = "the restarted bob to amy";
    const RESTARTED_LISTED_WAIT: Duration = Duration::from_secs(5);

    /// A member running on a runtime of its own, as a process does, until it vanishes.
    pub(in crate::node) struct MemberOnItsOwnRuntime {
        vanish: tokio::sync::oneshot::Sender<()>,
        vanished: tokio::task::JoinHandle<(tokio::runtime::Runtime, Member)>,
    }

    impl MemberOnItsOwnRuntime {
        /// Starts the member of the plan on a runtime of its own, joined through the running nodes, and returns once it has assigned its handle.
        pub(in crate::node) async fn start(
            scratch: &Scratch,
            plan: MemberPlan,
            running: Vec<(u8, iroh::EndpointAddr)>,
        ) -> Self {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let inbox = {
                let _on_its_own_runtime = runtime.enter();
                scratch.inbox(plan.seed)
            };
            let inbox_path = scratch.directories.inbox_socket_file(u32::from(plan.seed));
            let config_path = scratch.network_file(plan.seed);
            let (started, started_here) = tokio::sync::oneshot::channel();
            let (vanish, vanish_here) = tokio::sync::oneshot::channel::<()>();
            let vanished = tokio::task::spawn_blocking(move || {
                let member = runtime.block_on(async move {
                    let endpoint = bind(plan.seed).await;
                    for (_seed, address) in running {
                        endpoint.replace_address(address);
                    }
                    let member =
                        start_member(plan, endpoint, (inbox, inbox_path), config_path).await;
                    started.send(()).unwrap();
                    drop(vanish_here.await);
                    member
                });
                (runtime, member)
            });
            started_here.await.unwrap();
            Self { vanish, vanished }
        }

        /// Stops driving the member's runtime and returns it gone.
        pub(in crate::node) async fn vanish(self) -> Vanished<Member> {
            self.vanish.send(()).unwrap();
            let (runtime, held) = self.vanished.await.unwrap();
            Vanished { runtime, held }
        }
    }

    /// The member's entry for the card of the seed once it meets the condition, waited for without a sleep, or the awaited words and the bound when it does not within the wait.
    pub(in crate::node) async fn entry_meeting_within(
        member: &Member,
        seed: u8,
        awaited: &str,
        condition: impl Fn(&Peer) -> bool + Send + Sync,
        within: Duration,
    ) -> Result<Peer, WaitMissed> {
        found_within(within, awaited, async || {
            entry_held_now(member, seed).filter(|peer| condition(peer))
        })
        .await
        .map_err(|_missed| entry_wait_missed(awaited, &entry_held_now(member, seed), within))
    }

    /// The miss of a wait for a card's entry, naming what was awaited, the entry the member held instead and the bound.
    pub(in crate::node) fn entry_wait_missed(
        awaited: &str,
        entry_held: &impl std::fmt::Debug,
        within: Duration,
    ) -> WaitMissed {
        WaitMissed::new(
            &format!("{awaited}, the entry held being {entry_held:?},"),
            within,
        )
    }

    /// The member's entry for the card of the seed as it stands, or none when the member holds none.
    pub(in crate::node) fn entry_held_now(member: &Member, seed: u8) -> Option<Peer> {
        member
            .node
            .peers()
            .into_iter()
            .find(|peer| peer.card == card(seed))
    }

    /// As `PeerRows::settled_direct_answers`, of the member's requests to the seed's card.
    pub(in crate::node) async fn settled_direct_answers(
        member: &Member,
        seed: u8,
        kind: DirectContact,
    ) -> usize {
        member
            .node
            .rows()
            .settled_direct_answers(card(seed), kind)
            .await
    }

    /// Waits until the member applies an answer of the outcome to a request of the kind to the seed's card after its settled answers, failing with every answer it applied when none comes within the wait.
    pub(in crate::node) async fn direct_answer_after(
        member: &Member,
        seed: u8,
        kind: DirectContact,
        settled: usize,
        outcome: DirectOutcome,
        within: Duration,
    ) {
        let awaited = format!(
            "{outcome:?} answer to a {kind:?} to the card of seed {seed} after its {settled} settled answers"
        );
        let rows = member.node.rows();
        found_within(within, &awaited, async || {
            rows.exchanges_with(card(seed), kind)
                .1
                .iter()
                .skip(settled)
                .any(|answered| *answered == outcome)
                .then_some(())
        })
        .await
        .unwrap_or_else(|missed| {
            panic!(
                "{missed}; it applied {:?}",
                rows.exchanges_with(card(seed), kind).1
            )
        });
    }

    /// The ack of the one Introduce the loop has under way, not yet applied to its table, failing on any other event.
    async fn ack_not_yet_applied(presence_loop: &mut PresenceLoop) -> LoopEvent {
        let answered = answered_within(
            ANY_DIRECT_ANSWER_WITHIN,
            "answer to the Introduce under way",
            presence_loop.from_hosts.recv(),
        )
        .await
        .or_fail_the_test()
        .unwrap();
        assert!(
            matches!(
                answered,
                LoopEvent::Answered {
                    answer: DirectAnswer::Introduce { answer: Ok(_), .. }
                }
            ),
            "the Introduce under way was not acknowledged"
        );
        answered
    }

    /// The address and the attached flag the loop's table holds for the witness, and the address its endpoint dials the witness by.
    fn held_of_the_witness(presence_loop: &PresenceLoop) -> (Addr, bool, iroh::EndpointAddr) {
        let entry = presence_loop.state.rows.read(|table| {
            table
                .peers(wall_clock_ms())
                .find(|peer| peer.card == card(WITNESS_SEED))
                .cloned()
                .unwrap()
        });
        let dialed_by = presence_loop
            .endpoint
            .address_of(secret_key(WITNESS_SEED).public())
            .unwrap();
        (entry.addr.unwrap(), entry.attached, dialed_by)
    }

    #[tokio::test]
    async fn spec_3_8_a_presence_taken_while_an_introduce_awaits_its_ack_outlives_the_ack_and_a_later_ack_replaces_it()
     {
        let scratch = Scratch::new("overtaken-ack").await;
        let mut presence_loop = idle_presence_loop(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
        )
        .await;
        let witness = Witness::joined_through(
            WITNESS_SEED,
            Some(WITNESS_HANDLE),
            presence_loop.endpoint.endpoint(),
        )
        .await;
        presence_loop.endpoint.replace_address(witness.address());
        let addr_after_the_move = Addr::from_endpoint_report(
            [],
            witness
                .address()
                .ip_addrs()
                .copied()
                .chain([ADDRESS_GAINED_BY_THE_MOVE.parse().unwrap()]),
        );

        presence_loop.introduce_to(vec![card(WITNESS_SEED)]);
        witness
            .first_introduce_from(FIRST_SEED, INTRODUCED_WAIT)
            .await
            .or_fail_the_test();
        let moved_at_ms = wall_clock_ms();
        presence_loop
            .take_payload(
                OpenedPayload::Presence(Presence {
                    v: Version::CURRENT,
                    card: card(WITNESS_SEED),
                    handle: WITNESS_HANDLE.to_owned(),
                    public: WITNESS_PUBLIC.to_vec(),
                    attached: true,
                    addr: addr_after_the_move.clone(),
                    seq: moved_at_ms,
                    mac: ZERO_MAC,
                    sig: ZERO_SIGNATURE,
                }),
                moved_at_ms,
            )
            .await;
        let announced = held_of_the_witness(&presence_loop);
        let acked_before_the_move = ack_not_yet_applied(&mut presence_loop).await;
        presence_loop.take_loop_event(acked_before_the_move).await;

        assert_eq!(
            (&announced.0, announced.1),
            (&addr_after_the_move, true),
            "the Presence was not taken"
        );
        assert_eq!(held_of_the_witness(&presence_loop), announced);

        presence_loop.introduce_to(vec![card(WITNESS_SEED)]);
        let acked_after_the_presence = ack_not_yet_applied(&mut presence_loop).await;
        presence_loop
            .take_loop_event(acked_after_the_presence)
            .await;

        assert_eq!(
            held_of_the_witness(&presence_loop),
            (
                witness.node_endpoint.endpoint().wire_addr(),
                false,
                witness.address()
            )
        );
        drop(scratch);
    }

    const LONGER_THAN_ANY_SILENCE: Duration = Duration::from_secs(3600);
    const INTRODUCED_WAIT: Duration = Duration::from_secs(10);

    /// How many of the first Messages it accepts a closing peer never acknowledges: one, and the same one sent once more.
    const CLOSED_UPON: usize = 2;

    /// A peer holding the witness card that queues every Message it accepts and, at the first ones, has its register close every connection of the sender before the ack is written, as the rule closes a connection with a Message in flight.
    struct ClosingAtTheFirstMessages {
        addr: Addr,
        register: HeldConnections,
        register_clock: ShiftedClock,
        queued: Arc<Mutex<Vec<Message>>>,
        introductions: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl DirectHost for ClosingAtTheFirstMessages {
        fn is_stopping(&self) -> bool {
            false
        }

        fn own_card(&self) -> Option<crate::wire::WirePublicKey> {
            Some(card(WITNESS_SEED))
        }

        fn is_attached(&self) -> bool {
            false
        }

        fn receive_message(&self, sender: crate::wire::WirePublicKey, message: Message) -> bool {
            let queued = {
                let mut queued = self.queued.lock().unwrap();
                queued.push(message);
                queued.len()
            };
            if queued <= CLOSED_UPON {
                self.register.hear_what_reached(sender);
                self.register_clock.move_forward(LONGER_THAN_ANY_SILENCE);
                self.register.close_silent_of(sender);
                self.register_clock.move_back(LONGER_THAN_ANY_SILENCE);
            }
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
            self.introductions.fetch_add(1, Ordering::SeqCst);
            IntroduceAck {
                v: Version::CURRENT,
                handle: None,
                public: Vec::new(),
                attached: false,
                addr: self.addr.clone(),
                mac: ZERO_MAC,
            }
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_message_its_recipient_closes_the_connection_of_each_time_it_queues_it_comes_once_more_under_its_id_and_fails_at_its_sender_as_an_answer_lost()
     {
        let scratch = Scratch::new("cut").await;
        let register_clock = ShiftedClock::default();
        let queued = Arc::new(Mutex::new(Vec::new()));
        let introductions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let endpoint = bind_holding(
            WITNESS_SEED,
            HeldConnections::new(
                register_clock.monotonic(),
                crate::net::direct::tests::dropping_transport(),
            ),
            EndpointPlacement::default(),
            WayOut::default(),
        )
        .await;
        let first = start_members_reaching(
            &scratch,
            vec![MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).reaching(&[WITNESS_SEED])],
            &[(WITNESS_SEED, endpoint.endpoint().addr())],
        )
        .await
        .pop()
        .unwrap();
        endpoint.replace_address(first.endpoint.addr());
        let _router = endpoint.endpoint().start_router(|protocols| {
            protocols.accept(
                DIRECT_ALPN,
                DirectServer::new(
                    keys(),
                    ClosingAtTheFirstMessages {
                        addr: endpoint.endpoint().wire_addr(),
                        register: endpoint.held_connections(),
                        register_clock,
                        queued: Arc::clone(&queued),
                        introductions: Arc::clone(&introductions),
                    },
                    &endpoint,
                ),
            )
        });
        DirectClient::new(
            endpoint.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            crate::net::direct::tests::unrecorded_register(),
        )
        .send_transfer(first.endpoint.id(), message_to(FIRST_SEED, WITNESS_HANDLE))
        .await
        .unwrap();
        let introduced = tokio::time::timeout(INTRODUCED_WAIT, async {
            while introductions.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(
            introduced.is_ok(),
            "the first member did not introduce itself to the peer within {INTRODUCED_WAIT:?}"
        );

        let failed = tokio::time::timeout(
            ClientTimeouts::SPEC.ack,
            first.node.send(WITNESS_HANDLE, MESSAGE_BODY),
        )
        .await;
        let status_after_the_failure = entry_held_now(&first, WITNESS_SEED).map(|peer| peer.status);
        let resent = first.node.send(WITNESS_HANDLE, MESSAGE_BODY).await;
        let status_after_the_resend = entry_held_now(&first, WITNESS_SEED).map(|peer| peer.status);
        let queued = queued.lock().unwrap().clone();

        assert_eq!(
            failed.map(|sent| sent.map_err(crate::errors::ErrorCode::from)),
            Ok(Err(crate::errors::ErrorCode::AnswerLost))
        );
        assert!(
            matches!(status_after_the_failure, Some(Status::Unreachable { .. })),
            "{status_after_the_failure:?}"
        );
        assert!(
            matches!(resent, Ok(crate::node::Delivery { .. })),
            "{resent:?}"
        );
        assert_eq!(status_after_the_resend, Some(Status::Online));
        assert_eq!(
            queued
                .iter()
                .map(|message| message.body.as_str())
                .collect::<Vec<_>>(),
            vec![MESSAGE_BODY, MESSAGE_BODY, MESSAGE_BODY]
        );
        assert_eq!(queued[0].id, queued[1].id);
        assert_ne!(queued[1].id, queued[2].id);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_15_test_18_a_restarted_member_whose_introduce_comes_after_its_earlier_process_fell_silent_and_its_sender_exchange_messages_both_ways()
     {
        a_restarted_second_and_the_first_list_each_other_and_exchange_both_ways(
            "late-introduce",
            RestartTopic::OfThreeMembers,
        )
        .await;
    }

    #[tokio::test]
    async fn spec_3_15_test_18_a_member_restarted_into_a_topic_of_two_members_and_its_sender_list_each_other_online_and_exchange_messages_both_ways()
     {
        a_restarted_second_and_the_first_list_each_other_and_exchange_both_ways(
            "two-member-restart",
            RestartTopic::OfTwoMembers,
        )
        .await;
    }

    /// Starts the member of the plan on this runtime, its endpoint reaching the address, with its inbox and network file under the scratch index given.
    pub(in crate::node) async fn member_reaching(
        scratch: &Scratch,
        plan: MemberPlan,
        reaching: &iroh::EndpointAddr,
        files_index: u8,
    ) -> Member {
        member_reaching_all(scratch, plan, std::slice::from_ref(reaching), files_index).await
    }

    /// The member of the plan, which knows where each of the nodes is reached, its inbox and its network's file under the index.
    pub(in crate::node) async fn member_reaching_all(
        scratch: &Scratch,
        plan: MemberPlan,
        reaching: &[iroh::EndpointAddr],
        files_index: u8,
    ) -> Member {
        let endpoint = bind(plan.seed).await;
        for address in reaching {
            endpoint.replace_address(address.clone());
        }
        start_member(
            plan,
            endpoint,
            (
                scratch.inbox(files_index),
                scratch
                    .directories
                    .inbox_socket_file(u32::from(files_index)),
            ),
            scratch.network_file(files_index),
        )
        .await
    }

    /// The witness member that joins the first member before the restart, making the restarted member's topic one of three members.
    async fn witness_joined(scratch: &Scratch, first_address: &iroh::EndpointAddr) -> Member {
        member_reaching(
            scratch,
            MemberPlan::new(WITNESS_SEED, WITNESS_HANDLE, WITNESS_PUBLIC).with_hosts(&[FIRST_SEED]),
            first_address,
            WITNESS_SEED,
        )
        .await
    }

    /// The members of the topic the second member restarts into.
    enum RestartTopic {
        /// The first member and the restarted one alone.
        OfTwoMembers,
        /// Those two and a witness member that joined the first before the restart.
        OfThreeMembers,
    }

    /// The first member of the plan, the address it is reached at, and the second member joined through it on a runtime of its own.
    async fn first_and_a_second_on_its_own_runtime(
        scratch: &Scratch,
        plan: MemberPlan,
    ) -> (Member, iroh::EndpointAddr, MemberOnItsOwnRuntime) {
        let first_endpoint = plan.bound().await;
        let first_address = first_endpoint.endpoint().addr();
        let second = MemberOnItsOwnRuntime::start(
            scratch,
            MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC).with_hosts(&[FIRST_SEED]),
            vec![(FIRST_SEED, first_address.clone())],
        )
        .await;
        let first = start_member(
            plan,
            first_endpoint,
            (
                scratch.inbox(FIRST_SEED),
                scratch.directories.inbox_socket_file(u32::from(FIRST_SEED)),
            ),
            scratch.network_file(FIRST_SEED),
        )
        .await;
        (first, first_address, second)
    }

    /// Runs the second member, vanishes it, restarts it under its card into the topic given, and requires the first member and the restarted one to list each other online and deliver a message each way (spec 3.15 test 18).
    async fn a_restarted_second_and_the_first_list_each_other_and_exchange_both_ways(
        tag: &str,
        topic: RestartTopic,
    ) {
        let scratch = Scratch::new(tag).await;
        let (first, first_address, first_session) = first_and_a_second_on_its_own_runtime(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
        )
        .await;
        let listed_first_session = entry_meeting_within(
            &first,
            SECOND_SEED,
            "second member listed online by the first",
            |peer| peer.status == Status::Online,
            RESTARTED_LISTED_WAIT,
        )
        .await;
        let sent_to_the_first_session = first.node.send(SECOND_HANDLE, MESSAGE_BODY).await;

        let first_session = first_session.vanish().await;
        let vanished = tokio::time::Instant::now();
        let vanished_ms = wall_clock_ms();
        let _witness = match topic {
            RestartTopic::OfTwoMembers => None,
            RestartTopic::OfThreeMembers => Some(witness_joined(&scratch, &first_address).await),
        };
        let restarted = member_reaching(
            &scratch,
            MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC).with_hosts(&[FIRST_SEED]),
            &first_address,
            RESTARTED_SECOND_INBOX,
        )
        .await;
        let silent_for = vanished.elapsed();
        let listed_restarted = entry_meeting_within(
            &first,
            SECOND_SEED,
            "restarted second member listed online by the first",
            |peer| peer.status == Status::Online && peer.last_seen > vanished_ms,
            RESTARTED_LISTED_WAIT,
        )
        .await;
        let sent_to_the_restarted = first
            .node
            .send(SECOND_HANDLE, FIRST_TO_THE_RESTARTED_SECOND)
            .await;
        let listed_by_the_restarted = entry_meeting_within(
            &restarted,
            FIRST_SEED,
            "first member listed online by the restarted second",
            |peer| peer.status == Status::Online,
            RESTARTED_LISTED_WAIT,
        )
        .await;
        let sent_by_the_restarted = restarted
            .node
            .send(FIRST_HANDLE, THE_RESTARTED_SECOND_TO_FIRST)
            .await;

        listed_first_session.unwrap_or_else(|missed| {
            panic!("amy listing the first session of bob online: {missed}")
        });
        assert!(
            sent_to_the_first_session.is_ok(),
            "{sent_to_the_first_session:?}"
        );
        assert!(
            silent_for >= GONE_PROCESS_SILENCE.saturating_add(HEARING_SAMPLE_INTERVAL),
            "the first session was silent only {silent_for:?} when the restarted member announced itself, under the {GONE_PROCESS_SILENCE:?} close bound plus the {HEARING_SAMPLE_INTERVAL:?} sample that judges it"
        );
        listed_restarted
            .unwrap_or_else(|missed| panic!("amy listing the restarted bob online: {missed}"));
        assert!(sent_to_the_restarted.is_ok(), "{sent_to_the_restarted:?}");
        listed_by_the_restarted
            .unwrap_or_else(|missed| panic!("the restarted bob listing amy online: {missed}"));
        assert!(sent_by_the_restarted.is_ok(), "{sent_by_the_restarted:?}");
        let received_by_the_restarted = inbox_frames(&restarted, 1).await;
        let received_by_first = inbox_frames(&first, 1).await;
        assert_eq!(
            received_by_the_restarted[0]["body"],
            FIRST_TO_THE_RESTARTED_SECOND
        );
        assert_eq!(received_by_first[0]["body"], THE_RESTARTED_SECOND_TO_FIRST);
        first_session.forget().await;
        drop(scratch);
    }

    /// The longest a connection to a vanished process stays open: its idle timeout of 10 s from the last datagram, and as long again on a machine that runs other tests beside it.
    const TIMED_OUT_WITHIN: Duration = Duration::from_secs(20);

    /// A process of the second member's card that speaks the direct protocol alone, over one connection to each peer, and queues every Message.
    struct SpeakingDirectlyAsTheSecond {
        client: DirectClient,
        addr: Addr,
        queued: Arc<Mutex<Vec<Message>>>,
        router: StartedRouter,
    }

    /// The host of that process: it holds the second member's card and keeps what it is sent.
    struct QueueingAsTheSecond {
        addr: Addr,
        queued: Arc<Mutex<Vec<Message>>>,
    }

    impl DirectHost for QueueingAsTheSecond {
        fn is_stopping(&self) -> bool {
            false
        }

        fn own_card(&self) -> Option<crate::wire::WirePublicKey> {
            Some(card(SECOND_SEED))
        }

        fn is_attached(&self) -> bool {
            false
        }

        fn receive_message(&self, _sender: crate::wire::WirePublicKey, message: Message) -> bool {
            self.queued.lock().unwrap().push(message);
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
            let introduction = introduction_of_the_second(self.addr.clone());
            IntroduceAck {
                v: introduction.v,
                handle: introduction.handle,
                public: introduction.public,
                attached: introduction.attached,
                addr: introduction.addr,
                mac: ZERO_MAC,
            }
        }
    }

    /// The introduction of a process of the second member's card reached at the address.
    fn introduction_of_the_second(addr: Addr) -> Introduce {
        Introduce {
            v: Version::CURRENT,
            handle: Some(SECOND_HANDLE.to_owned()),
            public: SECOND_PUBLIC.to_vec(),
            attached: false,
            addr,
            mac: ZERO_MAC,
        }
    }

    impl SpeakingDirectlyAsTheSecond {
        /// The process at a port of its own, knowing where the peer is reached.
        async fn knowing(peer: &iroh::EndpointAddr) -> Self {
            let endpoint = bind(SECOND_SEED).await;
            let addr = endpoint.endpoint().wire_addr();
            Self::reached_at(addr, &endpoint, peer)
        }

        /// The process on the endpoint, which says that it is reached at the address, knowing where the peer is reached.
        fn reached_at(addr: Addr, endpoint: &NodeEndpoint, peer: &iroh::EndpointAddr) -> Self {
            endpoint.replace_address(peer.clone());
            let queued = Arc::new(Mutex::new(Vec::new()));
            let router = endpoint.endpoint().start_router(|protocols| {
                protocols.accept(
                    DIRECT_ALPN,
                    DirectServer::new(
                        keys(),
                        QueueingAsTheSecond {
                            addr: addr.clone(),
                            queued: Arc::clone(&queued),
                        },
                        endpoint,
                    ),
                )
            });
            Self {
                client: DirectClient::new(
                    endpoint.endpoint().clone(),
                    keys(),
                    ClientTimeouts::SPEC,
                    endpoint.held_connections(),
                ),
                addr,
                queued,
                router,
            }
        }

        /// Tells the peer who it is and where it is reached.
        async fn introduce_itself_to(&self, peer: EndpointId) {
            self.client
                .introduce(peer, introduction_of_the_second(self.addr.clone()))
                .await
                .unwrap();
        }

        /// Ends the process, closing its connections.
        async fn end(self) {
            self.router.shut_down_within_bound().await.unwrap();
        }

        /// The bodies of the messages it was sent, in order.
        fn bodies(&self) -> Vec<String> {
            self.queued
                .lock()
                .unwrap()
                .iter()
                .map(|message| message.body.clone())
                .collect()
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_message_sent_before_the_last_word_on_its_senders_inbox_leaves_the_attached_flag_and_a_later_one_sets_it()
     {
        let scratch = Scratch::new("late-message").await;
        let (first, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
            None,
        )
        .await;
        let second = SpeakingDirectlyAsTheSecond::knowing(&first.endpoint.addr()).await;
        second.introduce_itself_to(first.endpoint.id()).await;
        direct_answer_after(
            &first,
            SECOND_SEED,
            DirectContact::Introduce,
            0,
            DirectOutcome::Acknowledged,
            ANY_DIRECT_ANSWER_WITHIN,
        )
        .await;
        let (_made, answered) = first
            .node
            .rows()
            .exchanges_with(card(SECOND_SEED), DirectContact::Introduce);
        assert_eq!(answered, [DirectOutcome::Acknowledged]);
        let attached_at = wall_clock_ms();
        witness
            .broadcast_as(
                SECOND_SEED,
                Payload::Presence(Presence {
                    attached: true,
                    ..unattached_presence_of(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC, attached_at)
                }),
            )
            .await;
        entry_meeting_within(
            &first,
            SECOND_SEED,
            "second listed as attached by the first",
            |peer| peer.attached,
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();

        let mut listed_attached = Vec::new();
        for (sent_at, attached) in [
            (attached_at - 1, false),
            (attached_at, false),
            (attached_at + 2, true),
            (attached_at + 1, false),
            (attached_at + 3, false),
        ] {
            let message = Message {
                attached,
                sent_at,
                ..message_to(FIRST_SEED, SECOND_HANDLE)
            };
            let ack = second
                .client
                .send_transfer(first.endpoint.id(), message)
                .await
                .unwrap();
            assert!(ack.accepted);
            listed_attached.push(
                listed_within(&first, SECOND_SEED, Duration::ZERO)
                    .await
                    .or_fail_the_test()
                    .attached,
            );
        }

        assert_eq!(listed_attached, [true, false, true, true, false]);
        drop(scratch);
    }

    /// The most bytes of a datagram a test's socket reads, above every one iroh sends.
    pub const LARGEST_DATAGRAM_BYTES: usize = 2048;

    /// A port in front of a node that holds a dial back: it keeps what the dialer sends until the test opens it, then passes every datagram on both ways.
    struct HeldBackPort {
        address: std::net::SocketAddr,
        dialed: oneshot::Receiver<()>,
        open: oneshot::Sender<()>,
    }

    impl HeldBackPort {
        /// A port of 127.0.0.1 in front of the endpoint's own, which hears the dialer's sockets alone.
        async fn in_front_of(endpoint: &BoundEndpoint, dialers: Vec<std::net::SocketAddr>) -> Self {
            let node_port = endpoint
                .addr()
                .ip_addrs()
                .find(|address| address.is_ipv4())
                .map(std::net::SocketAddr::port)
                .unwrap();
            let to_the_dialer = tokio::net::UdpSocket::bind(LOOPBACK_ANY_PORT)
                .await
                .unwrap();
            let to_the_node = tokio::net::UdpSocket::bind(LOOPBACK_ANY_PORT)
                .await
                .unwrap();
            to_the_node
                .connect((std::net::Ipv4Addr::LOCALHOST, node_port))
                .await
                .unwrap();
            let address = to_the_dialer.local_addr().unwrap();
            let (tell_dialed, dialed) = oneshot::channel();
            let (open, opened) = oneshot::channel();
            tokio::spawn(async move {
                first_waiting_from(&to_the_dialer, &dialers).await;
                tell_dialed.send(()).unwrap();
                if opened.await.is_ok() {
                    pass_on_both_ways(&to_the_dialer, &dialers, &to_the_node).await;
                }
            });
            Self {
                address,
                dialed,
                open,
            }
        }
    }

    /// Passes each datagram of the dialer's sockets on to the node and each answer back to where the dialer last sent from.
    async fn pass_on_both_ways(
        to_the_dialer: &tokio::net::UdpSocket,
        dialers: &[std::net::SocketAddr],
        to_the_node: &tokio::net::UdpSocket,
    ) {
        let mut sent = [0; LARGEST_DATAGRAM_BYTES];
        let mut answered = [0; LARGEST_DATAGRAM_BYTES];
        let (first_length, mut dialer) = to_the_dialer.recv_from(&mut sent).await.unwrap();
        to_the_node.send(&sent[..first_length]).await.unwrap();
        loop {
            tokio::select! {
                from_the_dialer = to_the_dialer.recv_from(&mut sent) => {
                    let (length, sender) = from_the_dialer.unwrap();
                    if came_from_one_of(dialers, sender) {
                        dialer = sender;
                        to_the_node.send(&sent[..length]).await.unwrap();
                    }
                }
                from_the_node = to_the_node.recv(&mut answered) => {
                    let length = from_the_node.unwrap();
                    to_the_dialer.send_to(&answered[..length], dialer).await.unwrap();
                }
            }
        }
    }

    /// Whether the loop's table lists the card of the seed with a client attached to its inbox, and at which address, none when it lists no such card.
    fn told_fields_listed(presence_loop: &PresenceLoop, seed: u8) -> Option<(bool, Option<Addr>)> {
        presence_loop.state.rows.read(|table| {
            table
                .peers(wall_clock_ms())
                .find(|peer| peer.card == card(seed))
                .map(|peer| (peer.attached, peer.addr.clone()))
        })
    }

    #[tokio::test]
    async fn spec_3_8_an_introduce_whose_dial_a_newer_presence_of_its_sender_overtakes_leaves_what_that_presence_told()
     {
        let scratch = Scratch::new("late-introduce").await;
        let (sender, mut witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
            None,
        )
        .await;
        let mut receiver = idle_presence_loop(
            &scratch,
            MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC),
        )
        .await;
        let held_back = HeldBackPort::in_front_of(
            receiver.endpoint.endpoint(),
            sender.endpoint.sockets_dialed_from(),
        )
        .await;
        witness
            .broadcast_as(
                SECOND_SEED,
                Payload::Presence(Presence {
                    addr: Addr::from_endpoint_report([], [held_back.address]),
                    ..unattached_presence_of(
                        SECOND_SEED,
                        SECOND_HANDLE,
                        SECOND_PUBLIC,
                        wall_clock_ms(),
                    )
                }),
            )
            .await;
        answered_within(
            PAYLOAD_WAIT,
            "dial of the receiver by the sender's Introduce",
            held_back.dialed,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        let moved_to = bind(THIRD_SEED).await;
        sender.node.client.follow(moved_to.endpoint().clone());
        let _client = attached_client(&sender).await;
        let Payload::Presence(newer) = witness
            .payload_where(
                PAYLOAD_WAIT,
                |payload| matches!(payload, Payload::Presence(told) if told.card == card(FIRST_SEED) && told.attached),
            )
            .await
            .or_fail_the_test()
        else {
            panic!("the witness picks a Presence alone");
        };
        assert_ne!(newer.addr, sender.endpoint.wire_addr());
        let as_the_presence_told = Some((true, Some(newer.addr.clone())));
        receiver
            .take_payload(OpenedPayload::Presence(newer), wall_clock_ms())
            .await;
        assert_eq!(
            told_fields_listed(&receiver, FIRST_SEED),
            as_the_presence_told
        );
        held_back.open.send(()).unwrap();
        sender
            .node
            .rows()
            .settled_direct_answers(card(SECOND_SEED), DirectContact::Introduce)
            .await;

        let (_made, answered) = sender
            .node
            .rows()
            .exchanges_with(card(SECOND_SEED), DirectContact::Introduce);
        assert_eq!(answered, [DirectOutcome::Acknowledged]);
        assert_eq!(
            told_fields_listed(&receiver, FIRST_SEED),
            as_the_presence_told
        );
        drop(scratch);
    }

    /// A register on the clock whose transport events reach the record.
    fn register_on(clock: MonotonicClock, record: RunRecord) -> HeldConnections {
        HeldConnections::new(
            clock,
            TransportRecord::new(record, crate::net::direct::tests::test_salt()),
        )
    }

    /// The connections a member's record tells of, by the number each event names it by.
    #[derive(Default)]
    struct OpenConnections(BTreeSet<u64>);

    impl OpenConnections {
        /// Takes in one recorded event, which opens a connection, closes one or tells of neither.
        fn note(&mut self, (name, fields): &RecordedEvent) {
            let connection = || {
                crate::net::direct::tests::field(fields, "connection")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap()
            };
            match *name {
                "transport.connection_opened" => {
                    self.0.insert(connection());
                }
                "transport.connection_closed" => {
                    self.0.remove(&connection());
                }
                _ => {}
            }
        }

        /// Takes in every event recorded so far.
        fn note_all(&mut self, events: &mut UnboundedReceiver<RecordedEvent>) {
            while let Ok(event) = events.try_recv() {
                self.note(&event);
            }
        }

        /// Waits until none of the connections open at the call is open any more.
        async fn until_all_close(mut self, events: &mut UnboundedReceiver<RecordedEvent>) {
            let open_at_the_call = self.0.clone();
            answered_within(
                TIMED_OUT_WITHIN,
                "close of every connection to the vanished process",
                async {
                    while !self.0.is_disjoint(&open_at_the_call) {
                        self.note(&events.recv().await.unwrap());
                    }
                },
            )
            .await
            .or_fail_the_test();
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_message_reaches_a_card_whose_next_process_connected_before_the_connections_of_its_killed_one_timed_out()
     {
        let scratch = Scratch::new("timed-out").await;
        let (record, mut events) = recorded_events();
        let (first, first_address, killed) = first_and_a_second_on_its_own_runtime(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_register(register_recording_to(record)),
        )
        .await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        let probed_before = first
            .node
            .rows()
            .exchanges_with(card(SECOND_SEED), DirectContact::Probe)
            .1
            .len();
        let killed = killed.vanish().await;
        let mut to_the_killed = OpenConnections::default();
        to_the_killed.note_all(&mut events);
        let next = SpeakingDirectlyAsTheSecond::knowing(&first_address).await;
        next.client
            .probe(first.endpoint.id(), PROBE_NONCE)
            .await
            .unwrap();

        to_the_killed.until_all_close(&mut events).await;
        found_within(
            ANY_DIRECT_ANSWER_WITHIN,
            "end of the first member's probe of its lost neighbor",
            async || {
                (first
                    .node
                    .rows()
                    .exchanges_with(card(SECOND_SEED), DirectContact::Probe)
                    .1
                    .len()
                    > probed_before)
                    .then_some(())
            },
        )
        .await
        .or_fail_the_test();
        next.introduce_itself_to(first.endpoint.id()).await;
        let sent = first
            .node
            .send(SECOND_HANDLE, FIRST_TO_THE_RESTARTED_SECOND)
            .await;

        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(next.bodies(), [FIRST_TO_THE_RESTARTED_SECOND]);
        killed.forget().await;
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_message_reaches_a_card_whose_next_process_connected_before_its_last_one_closed_its_connections_without_a_departure()
     {
        let scratch = Scratch::new("no-departure").await;
        let (record, mut events) = recorded_events();
        let first = start_members(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_register(register_recording_to(record)),
            ],
        )
        .await
        .pop()
        .unwrap();
        let first_address = first.endpoint.addr();
        let last = SpeakingDirectlyAsTheSecond::knowing(&first_address).await;
        last.introduce_itself_to(first.endpoint.id()).await;
        let mut to_the_last = OpenConnections::default();
        to_the_last.note_all(&mut events);
        let next = SpeakingDirectlyAsTheSecond::knowing(&first_address).await;
        next.client
            .probe(first.endpoint.id(), PROBE_NONCE)
            .await
            .unwrap();

        last.end().await;
        to_the_last.until_all_close(&mut events).await;
        next.introduce_itself_to(first.endpoint.id()).await;
        let sent = first
            .node
            .send(SECOND_HANDLE, FIRST_TO_THE_RESTARTED_SECOND)
            .await;

        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(next.bodies(), [FIRST_TO_THE_RESTARTED_SECOND]);
        drop(scratch);
    }

    /// The second member of the card that was killed, started again into the first one's topic, once the first lists the new process and has answered its Introduce, with what the new process recorded.
    async fn second_started_again_and_introduced(
        scratch: &Scratch,
        first: &Member,
        first_address: &iroh::EndpointAddr,
        killed_ms: u64,
    ) -> (Member, UnboundedReceiver<RecordedEvent>) {
        let (record, recorded) = recorded_events();
        let restarted = member_reaching(
            scratch,
            MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                .with_hosts(&[FIRST_SEED])
                .with_report(record),
            first_address,
            RESTARTED_SECOND_INBOX,
        )
        .await;
        entry_meeting_within(
            first,
            SECOND_SEED,
            "restarted second member listed online by the first",
            |peer| peer.status == Status::Online && peer.last_seen > killed_ms,
            RESTARTED_LISTED_WAIT,
        )
        .await
        .or_fail_the_test();
        restarted
            .node
            .rows()
            .settled_direct_answers(card(FIRST_SEED), DirectContact::Introduce)
            .await;
        (restarted, recorded)
    }

    #[tokio::test]
    async fn spec_3_8_a_card_killed_and_started_again_keeps_its_only_neighbor_and_is_gone_there_once_it_stops()
     {
        let scratch = Scratch::new("keeps-neighbor").await;
        let (first, first_address, killed) = first_and_a_second_on_its_own_runtime(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
        )
        .await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        let killed = killed.vanish().await;
        let (restarted, mut recorded) =
            second_started_again_and_introduced(&scratch, &first, &first_address, wall_clock_ms())
                .await;

        restarted.node.start_stopping();
        let listed_after_the_stop = entry_meeting_within(
            &first,
            SECOND_SEED,
            "restarted second member gone at the first once it stopped",
            |peer| matches!(peer.status, Status::Gone { .. }),
            PAYLOAD_WAIT,
        )
        .await;
        let neighbors_lost = crate::net::direct::tests::recorded_so_far(&mut recorded)
            .into_iter()
            .filter(|(name, _)| *name == NEIGHBOR_DOWN)
            .count();

        listed_after_the_stop.or_fail_the_test();
        assert_eq!(neighbors_lost, 0);
        killed.forget().await;
        drop(scratch);
    }

    /// Has the first member send to the second until it holds a connection to it from one send to the next.
    async fn sent_until_a_connection_is_held(first: &Member) {
        found_within(
            RESTARTED_LISTED_WAIT,
            "connection held by the first member from one send to the next",
            async || {
                first.node.send(SECOND_HANDLE, MESSAGE_BODY).await.unwrap();
                first
                    .node
                    .held_path_kind(&card(SECOND_SEED))
                    .map(|_kind| ())
            },
        )
        .await
        .or_fail_the_test();
    }

    /// The body of the message that follows the one whose arrivals a test counts.
    const SENT_AFTERWARDS: &str = "amy to the restarted bob, afterwards";

    #[tokio::test]
    async fn spec_3_10_a_message_sent_to_a_killed_process_reaches_the_next_process_of_its_card_once()
     {
        let scratch = Scratch::new("sent-to-killed").await;
        let (first, first_address, killed) = first_and_a_second_on_its_own_runtime(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
        )
        .await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        sent_until_a_connection_is_held(&first).await;
        let killed = killed.vanish().await;

        let (sent, restarted) = tokio::join!(
            biased;
            first.node.send(SECOND_HANDLE, FIRST_TO_THE_RESTARTED_SECOND),
            member_reaching(
                &scratch,
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                    .with_hosts(&[FIRST_SEED]),
                &first_address,
                RESTARTED_SECOND_INBOX,
            ),
        );
        let sent_afterwards = first.node.send(SECOND_HANDLE, SENT_AFTERWARDS).await;

        assert!(sent.is_ok(), "{sent:?}");
        assert!(sent_afterwards.is_ok(), "{sent_afterwards:?}");
        let bodies: Vec<serde_json::Value> = inbox_frames(&restarted, 2)
            .await
            .iter()
            .map(|frame| frame["body"].clone())
            .collect();
        assert_eq!(bodies, [FIRST_TO_THE_RESTARTED_SECOND, SENT_AFTERWARDS]);
        killed.forget().await;
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_a_message_under_way_to_a_killed_process_costs_the_cards_next_process_no_neighbor()
     {
        let scratch = Scratch::new("under-way-kept").await;
        let (first, first_address, killed) = first_and_a_second_on_its_own_runtime(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
        )
        .await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        sent_until_a_connection_is_held(&first).await;
        let killed = killed.vanish().await;

        let (sent, (restarted, mut recorded)) = tokio::join!(
            biased;
            first.node.send(SECOND_HANDLE, FIRST_TO_THE_RESTARTED_SECOND),
            second_started_again_and_introduced(&scratch, &first, &first_address, wall_clock_ms()),
        );
        restarted.node.start_stopping();
        let listed_after_the_stop = entry_meeting_within(
            &first,
            SECOND_SEED,
            "restarted second member gone at the first once it stopped",
            |peer| matches!(peer.status, Status::Gone { .. }),
            PAYLOAD_WAIT,
        )
        .await;
        let neighbors_lost = crate::net::direct::tests::recorded_so_far(&mut recorded)
            .into_iter()
            .filter(|(name, _)| *name == NEIGHBOR_DOWN)
            .count();

        assert!(sent.is_ok(), "{sent:?}");
        listed_after_the_stop.or_fail_the_test();
        assert_eq!(neighbors_lost, 0);
        killed.forget().await;
        drop(scratch);
    }

    /// A direct client of the card of the seed that knows where the member is reached.
    pub(in crate::node) async fn client_of_the_card_reaching(
        seed: u8,
        member: &Member,
    ) -> DirectClient {
        let endpoint = bind(seed).await;
        endpoint.replace_address(member.endpoint.addr());
        DirectClient::new(
            endpoint.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            endpoint.held_connections(),
        )
    }

    #[tokio::test]
    async fn spec_3_10_a_message_sent_again_under_its_id_by_its_sender_is_accepted_and_queued_once()
    {
        let scratch = Scratch::new("queued-once").await;
        let first = start_members(
            &scratch,
            vec![MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)],
        )
        .await
        .pop()
        .unwrap();
        let sender = client_of_the_card_reaching(SECOND_SEED, &first).await;
        let another_sender = client_of_the_card_reaching(WITNESS_SEED, &first).await;
        let message = message_to(FIRST_SEED, SECOND_HANDLE);
        let sent_afterwards = Message {
            id: id_of_another_message(),
            body: SENT_AFTERWARDS.to_owned(),
            ..message.clone()
        };

        let mut accepted = Vec::new();
        for sent in [message.clone(), message, sent_afterwards] {
            accepted.push(
                sender
                    .send_transfer(first.endpoint.id(), sent)
                    .await
                    .unwrap()
                    .accepted,
            );
        }
        let accepted_of_another = another_sender
            .send_transfer(first.endpoint.id(), message_to(FIRST_SEED, WITNESS_HANDLE))
            .await
            .unwrap()
            .accepted;
        let queued: Vec<serde_json::Value> = inbox_frames(&first, 3)
            .await
            .iter()
            .map(|frame| serde_json::json!([frame["from"], frame["body"]]))
            .collect();

        assert_eq!(accepted, [true, true, true]);
        assert!(accepted_of_another);
        assert_eq!(
            queued,
            [
                serde_json::json!([SECOND_HANDLE, MESSAGE_BODY]),
                serde_json::json!([SECOND_HANDLE, SENT_AFTERWARDS]),
                serde_json::json!([WITNESS_HANDLE, MESSAGE_BODY]),
            ]
        );
        drop(scratch);
    }

    /// The longest a sender keeps a message under way: the 5 s of a dial and the 10 s of an acknowledgement (spec 3.14).
    const SPEC_UNDER_WAY: Duration = Duration::from_secs(15);
    /// How far apart the messages of a steady stream are sent.
    const SENT_EVERY: Duration = Duration::from_secs(1);
    /// How many messages the stream holds: enough for each one's repeat to come after others that followed it, whatever moment a receiver begins to forget at, and for the first to be forgotten while the others still come.
    const STREAMED_MESSAGES: u8 = 60;

    #[tokio::test]
    async fn spec_3_10_each_message_of_a_steady_stream_is_queued_once_while_its_sender_may_send_it_again_and_forgotten_afterwards()
     {
        let scratch = Scratch::new("forgotten-later").await;
        let (clock, reading) = settable_clock(wall_clock_ms());
        let first = start_members(
            &scratch,
            vec![MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_clock(clock)],
        )
        .await
        .pop()
        .unwrap();
        let sender = client_of_the_card_reaching(SECOND_SEED, &first).await;
        let send = async |number: u8| {
            let numbered = Message {
                id: [number; size_of::<wire::MessageId>()],
                body: number.to_string(),
                ..message_to(FIRST_SEED, SECOND_HANDLE)
            };
            let answered = sender.send_transfer(first.endpoint.id(), numbered).await;
            assert!(answered.unwrap().accepted);
        };
        let pass = |span: Duration| {
            reading.fetch_add(
                u64::try_from(span.as_millis()).unwrap(),
                std::sync::atomic::Ordering::SeqCst,
            );
        };
        let sent_before_a_repeat =
            u8::try_from(SPEC_UNDER_WAY.as_secs() / SENT_EVERY.as_secs()).unwrap();

        for number in 0..STREAMED_MESSAGES {
            if let Some(repeated) = number.checked_sub(sent_before_a_repeat) {
                send(repeated).await;
            }
            send(number).await;
            pass(SENT_EVERY);
        }
        send(0).await;

        let each_once_then_the_first_again: Vec<String> = (0..STREAMED_MESSAGES)
            .chain([0])
            .map(|number| number.to_string())
            .collect();
        let queued: Vec<String> = inbox_frames(&first, each_once_then_the_first_again.len())
            .await
            .iter()
            .map(|frame| frame["body"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(queued, each_once_then_the_first_again);
        drop(scratch);
    }

    /// How long iroh hears nothing on a direct path before it gives the path up.
    const IROHS_PATH_GIVEN_UP_AFTER: Duration = Duration::from_secs(15);

    /// The only way between two nodes, each on one address family alone, so that no datagram passes but by it and none that arrives while it is cut.
    struct OnlyWay {
        toward_the_second: std::net::SocketAddr,
        toward_the_first: std::net::SocketAddr,
        is_open: Arc<AtomicBool>,
        arrival_sockets: [std::net::UdpSocket; 2],
    }

    impl OnlyWay {
        /// The open way between the first node, on IPv4, and the second, on IPv6.
        async fn between(first: &BoundEndpoint, second: &BoundEndpoint) -> Self {
            let (from_the_first, arrivals_from_the_first) =
                with_a_second_handle(way_out_to(first).await);
            let (from_the_second, arrivals_from_the_second) =
                with_a_second_handle(way_out_to(second).await);
            let way = Self {
                toward_the_second: from_the_first.local_addr().unwrap(),
                toward_the_first: from_the_second.local_addr().unwrap(),
                is_open: Arc::new(AtomicBool::new(true)),
                arrival_sockets: [arrivals_from_the_first, arrivals_from_the_second],
            };
            let is_open = Arc::clone(&way.is_open);
            tokio::spawn(async move {
                let is_open = || is_open.load(Ordering::SeqCst);
                tokio::join!(
                    pass_on(&from_the_first, || is_open().then_some(&from_the_second)),
                    pass_on(&from_the_second, || is_open().then_some(&from_the_first)),
                )
            });
            way
        }

        /// Loses every datagram from now on.
        fn cut(&self) {
            self.is_open.store(false, Ordering::SeqCst);
        }

        /// Loses every datagram that arrived and is still waiting to be passed on, then passes each later one on again.
        fn mend(&self) {
            self.arrival_sockets.iter().for_each(lose_what_has_arrived);
            self.is_open.store(true, Ordering::SeqCst);
        }
    }

    /// The socket, and a second handle on it that reads what has arrived whether or not the runtime has been told of it.
    fn with_a_second_handle(
        socket: tokio::net::UdpSocket,
    ) -> (tokio::net::UdpSocket, std::net::UdpSocket) {
        let socket = socket.into_std().unwrap();
        let second_handle = socket.try_clone().unwrap();
        (
            tokio::net::UdpSocket::from_std(socket).unwrap(),
            second_handle,
        )
    }

    /// Reads every datagram waiting at the socket and passes none on.
    fn lose_what_has_arrived(socket: &std::net::UdpSocket) {
        let mut datagram = [0; LARGEST_DATAGRAM_BYTES];
        let ended = loop {
            if let Err(ended) = socket.recv(&mut datagram) {
                break ended;
            }
        };
        assert_eq!(ended.kind(), std::io::ErrorKind::WouldBlock, "{ended}");
    }

    /// A loopback socket that hears the node alone and sends to it alone.
    async fn way_out_to(node: &BoundEndpoint) -> tokio::net::UdpSocket {
        let node = node.bound_sockets()[0];
        let own = tokio::net::UdpSocket::bind((node.ip(), 0)).await.unwrap();
        own.connect(node).await.unwrap();
        own
    }

    /// Passes each datagram that comes from the one side on to the side the way leads to as it comes, and loses it while the way leads to none.
    async fn pass_on<'way>(
        from: &tokio::net::UdpSocket,
        leads_to: impl Fn() -> Option<&'way tokio::net::UdpSocket>,
    ) {
        let mut datagram = [0; LARGEST_DATAGRAM_BYTES];
        loop {
            let length = from.recv(&mut datagram).await.unwrap();
            if let Some(to) = leads_to() {
                to.send(&datagram[..length]).await.unwrap();
            }
        }
    }

    /// A started first member and a process of the second's card that reach each other by one way alone, the first holding the connection its next send to the second goes over, with what the first records.
    struct JoinedByOneWay {
        first: Member,
        firsts_register: HeldConnections,
        second: SpeakingDirectlyAsTheSecond,
        seconds_register: HeldConnections,
        way: OnlyWay,
        events: UnboundedReceiver<RecordedEvent>,
    }

    impl JoinedByOneWay {
        /// Starts both, the first's connections measured on the clock, the first giving up a path it hears nothing on for the span and having once dialed the second at the relays too, so that each connection it dials asks for a path by them.
        async fn started(
            scratch: &Scratch,
            clock: MonotonicClock,
            path_given_up_after: Duration,
            relays: &[RelayUrl],
        ) -> Self {
            let (record, events) = recorded_events();
            let plan = MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_register(register_on(clock, record));
            let firsts_endpoint = plan
                .bound()
                .await
                .bound_again_on(
                    (std::net::Ipv4Addr::LOCALHOST, 0).into(),
                    path_given_up_after,
                )
                .await;
            let seconds_endpoint = bind(SECOND_SEED)
                .await
                .bound_again_on(
                    (std::net::Ipv6Addr::LOCALHOST, 0).into(),
                    IROHS_PATH_GIVEN_UP_AFTER,
                )
                .await;
            let way =
                OnlyWay::between(firsts_endpoint.endpoint(), seconds_endpoint.endpoint()).await;
            let second = SpeakingDirectlyAsTheSecond::reached_at(
                Addr::from_endpoint_report([], [way.toward_the_second]),
                &seconds_endpoint,
                &iroh::EndpointAddr::new(firsts_endpoint.endpoint().id())
                    .with_ip_addr(way.toward_the_first),
            );
            let known_at = relays
                .iter()
                .cloned()
                .map(TransportAddr::Relay)
                .chain([TransportAddr::Ip(way.toward_the_second)]);
            let dialed_once = firsts_endpoint
                .endpoint()
                .connect(
                    iroh::EndpointAddr::from_parts(seconds_endpoint.endpoint().id(), known_at),
                    DIRECT_ALPN,
                )
                .await
                .unwrap();
            drop(dialed_once);
            let firsts_register = firsts_endpoint.held_connections();
            let inbox_path = scratch.directories.inbox_socket_file(u32::from(FIRST_SEED));
            let first = start_member(
                plan,
                firsts_endpoint,
                (scratch.inbox(FIRST_SEED), inbox_path),
                scratch.network_file(FIRST_SEED),
            )
            .await;
            second.introduce_itself_to(first.endpoint.id()).await;
            found_within(
                ANY_DIRECT_ANSWER_WITHIN,
                "connection held by the first to the second",
                async || {
                    let (_made, answered) = first
                        .node
                        .rows()
                        .exchanges_with(card(SECOND_SEED), DirectContact::Introduce);
                    (answered == [DirectOutcome::Acknowledged]).then_some(())
                },
            )
            .await
            .or_fail_the_test();
            Self {
                first,
                firsts_register,
                second,
                seconds_register: seconds_endpoint.held_connections(),
                way,
                events,
            }
        }

        /// Cuts the way until the connection the first holds to the second has no path left, and returns that connection.
        async fn cut_until_the_held_connection_has_no_path(&self) -> Connection {
            let held = connections_open_with(&self.firsts_register, card(SECOND_SEED))
                .into_iter()
                .find(|connection| connection.side().is_client())
                .unwrap();
            self.way.cut();
            found_within(
                PATH_GIVEN_UP_WITHIN,
                "held connection without an open path",
                async || held.paths().is_empty().then_some(()),
            )
            .await
            .or_fail_the_test();
            held
        }

        /// Has the second forget each connection the first dialed to it, of which the first learns nothing, as when the first slept past the connection's idle timeout.
        async fn second_forgets_what_the_first_dialed(&self) {
            self.way.cut();
            for connection in connections_open_with(&self.seconds_register, card(FIRST_SEED)) {
                if connection.side().is_server() {
                    let forgotten = connection.weak_handle();
                    connection.close(VarInt::from_u32(0), b"");
                    drop(connection);
                    found_within(
                        ANY_DIRECT_ANSWER_WITHIN,
                        "end of the second's own state of the connection",
                        async || forgotten.upgrade().is_none().then_some(()),
                    )
                    .await
                    .or_fail_the_test();
                }
            }
            self.way.mend();
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_message_sent_over_a_held_connection_its_receiver_has_forgotten_arrives_once()
     {
        let scratch = Scratch::new("forgotten").await;
        let mut joined = JoinedByOneWay::started(
            &scratch,
            Arc::new(RuntimeClock),
            IROHS_PATH_GIVEN_UP_AFTER,
            &[],
        )
        .await;
        joined.second_forgets_what_the_first_dialed().await;

        let sent = joined.first.node.send(SECOND_HANDLE, MESSAGE_BODY).await;

        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(joined.second.bodies(), [MESSAGE_BODY]);
        next_recorded_described(
            &mut joined.events,
            "transport.connection_closed",
            "that the second had forgotten",
            |fields| crate::net::direct::tests::field(fields, "side") == Some(&"peer_reset".into()),
            ANY_DIRECT_ANSWER_WITHIN,
        )
        .await
        .or_fail_the_test();
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_a_message_sent_again_goes_on_past_a_stranger_at_an_address_its_receiver_had_until_the_receivers_next_process_is_there()
     {
        let scratch = Scratch::new("stranger").await;
        let (first, replaced) =
            ReplacedByAStranger::beside_a_member(&scratch, record_dropping_every_event()).await;

        let (sent, next) = answered_within(
            ANY_DIRECT_ANSWER_WITHIN,
            "answer to a Message past a stranger",
            Box::pin(async {
                tokio::join!(first.node.send(SECOND_HANDLE, MESSAGE_BODY), async {
                    replaced.message_taken().await;
                    replaced.end_the_silent_process().await;
                    replaced
                        .wait_until_the_dial_pauses_after_the_stranger()
                        .await;
                    let next = SpeakingDirectlyAsTheSecond::knowing(&first.endpoint.addr()).await;
                    next.introduce_itself_to(first.endpoint.id()).await;
                    replaced.clock.move_forward(BUILT_FIRST_PAUSE_BETWEEN_DIALS);
                    next
                })
            }),
        )
        .await
        .or_fail_the_test();

        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(next.bodies(), [MESSAGE_BODY]);
        drop(scratch);
    }

    /// Waits until the first member records that a Probe of the second's card, or an Introduce to it, has failed as one that reached nobody.
    async fn contact_with_the_second_failed(events: &mut UnboundedReceiver<RecordedEvent>) {
        next_recorded_meeting(
            events,
            CONTACT_FAILED,
            |fields| {
                fields.contains(&(PEER, short_peer_id(SECOND_SEED)))
                    && fields.contains(&("error", UNREACHABLE_KIND.into()))
            },
            ANY_DIRECT_ANSWER_WITHIN,
        )
        .await
        .or_fail_the_test();
    }

    #[tokio::test]
    async fn spec_3_8_an_introduce_and_a_probe_that_a_stranger_answers_fail_at_once_and_go_on_past_nobody()
     {
        let scratch = Scratch::new("no-going-on").await;
        let (record, mut events) = recorded_events();
        let (first, replaced) = ReplacedByAStranger::beside_a_member(&scratch, record).await;
        replaced.end_the_silent_process().await;
        contact_with_the_second_failed(&mut events).await;

        for (dials, request) in [
            (1, Effect::SendIntroduce(card(SECOND_SEED))),
            (2, Effect::SendProbe(card(SECOND_SEED))),
        ] {
            first.node.state.hand_to_loop(LoopEvent::Effects {
                effects: vec![request],
            });
            contact_with_the_second_failed(&mut events).await;

            assert_eq!(replaced.dials_the_stranger_answered(), dials);
        }
        drop(scratch);
    }

    /// How long the first member hears nothing on a path before it gives the path up, so that a test need not wait as long as iroh does.
    const PATH_GIVEN_UP_AFTER: Duration = Duration::from_secs(1);
    /// The longest the first member takes to give a path up that it hears nothing on, above its idle timeout and below the 10 s after which the connection itself would end.
    const PATH_GIVEN_UP_WITHIN: Duration = Duration::from_secs(8);
    /// The longest a Message may take over a connection that has no path left, far less than the 10 s its acknowledgement is waited for.
    const SENT_PAST_A_LOST_PATH_WITHIN: Duration = Duration::from_secs(3);
    /// A relay that nothing answers at, so that a path by it is asked for and never opens.
    const RELAY_NOBODY_RUNS: &str = "https://nobody.invalid/";

    #[tokio::test]
    async fn spec_3_10_a_message_sent_over_a_held_connection_that_lost_its_only_path_and_did_not_close_arrives_once_in_far_less_than_the_ack_timeout()
     {
        let scratch = Scratch::new("pathless").await;
        let joined = JoinedByOneWay::started(
            &scratch,
            Arc::new(RuntimeClock),
            PATH_GIVEN_UP_AFTER,
            &[RELAY_NOBODY_RUNS.parse().unwrap()],
        )
        .await;
        let held = joined.cut_until_the_held_connection_has_no_path().await;
        joined.second_forgets_what_the_first_dialed().await;

        let sent = answered_within(
            SENT_PAST_A_LOST_PATH_WITHIN,
            "answer to a Message sent over a connection without a path",
            joined.first.node.send(SECOND_HANDLE, MESSAGE_BODY),
        )
        .await
        .or_fail_the_test();

        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(joined.second.bodies(), [MESSAGE_BODY]);
        assert_eq!(held.close_reason(), None);
        drop(scratch);
    }

    #[tokio::test]
    async fn a_file_goes_to_a_member_point_13_a_try_whose_connection_lost_its_only_path_meanwhile_is_recorded_with_the_way_it_had()
     {
        let scratch = Scratch::new("way-lost").await;
        let mut joined = JoinedByOneWay::started(
            &scratch,
            Arc::new(RuntimeClock),
            PATH_GIVEN_UP_AFTER,
            &[RELAY_NOBODY_RUNS.parse().unwrap()],
        )
        .await;

        let (sent, held) = answered_within(
            ANY_DIRECT_ANSWER_WITHIN,
            "answer to a Message whose connection lost its path",
            async {
                tokio::join!(joined.first.node.send(SECOND_HANDLE, MESSAGE_BODY), async {
                    let held = joined.cut_until_the_held_connection_has_no_path().await;
                    joined.second_forgets_what_the_first_dialed().await;
                    held
                })
            },
        )
        .await
        .or_fail_the_test();
        let first_try = next_recorded_meeting(
            &mut joined.events,
            "direct.request_sent",
            |fields| crate::net::direct::tests::field(fields, KIND) == Some(&"message".into()),
            ANY_DIRECT_ANSWER_WITHIN,
        )
        .await
        .or_fail_the_test();

        assert!(sent.is_ok(), "{sent:?}");
        assert!(held.paths().is_empty());
        assert_eq!(
            ["outcome", "way"]
                .map(|name| crate::net::direct::tests::field(&first_try, name).cloned()),
            [Some("failed".into()), Some("direct".into())]
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_a_message_whose_held_connection_finds_its_next_path_in_time_is_answered_over_it_and_not_sent_again()
     {
        let scratch = Scratch::new("next-path").await;
        let clock = StandingClock::standing_now();
        let mut joined = JoinedByOneWay::started(
            &scratch,
            clock.monotonic(),
            PATH_GIVEN_UP_AFTER,
            &[RELAY_NOBODY_RUNS.parse().unwrap()],
        )
        .await;
        let held = joined.cut_until_the_held_connection_has_no_path().await;
        clock.move_forward(APART_FROM_EVERY_EARLIER_DEADLINE);

        let (sent, ()) = answered_within(
            ANY_DIRECT_ANSWER_WITHIN,
            "answer to a Message held up by a connection without a path",
            async {
                tokio::join!(joined.first.node.send(SECOND_HANDLE, MESSAGE_BODY), async {
                    clock
                        .asked_to_wake(
                            "the next path of the held connection",
                            later_by(clock.now(), BUILT_PATH_ANSWERED_WITHIN),
                        )
                        .await;
                    joined.way.mend();
                })
            },
        )
        .await
        .or_fail_the_test();

        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(joined.second.bodies(), [MESSAGE_BODY]);
        let [_source, carried_by] = next_message_went_over(&mut joined.events).await;
        assert_eq!(carried_by, Some(held.stable_id().into()));
        drop(scratch);
    }

    /// The source and the connection that the first member next records a Message to have gone over.
    async fn next_message_went_over(
        events: &mut UnboundedReceiver<RecordedEvent>,
    ) -> [Option<serde_json::Value>; 2] {
        let request = next_recorded_described(
            events,
            "direct.request_sent",
            "that carried a Message",
            |fields| crate::net::direct::tests::field(fields, KIND) == Some(&"message".into()),
            ANY_DIRECT_ANSWER_WITHIN,
        )
        .await
        .or_fail_the_test();
        ["connection_source", "connection"]
            .map(|name| crate::net::direct::tests::field(&request, name).cloned())
    }

    /// How much later than a first Message a test calls the next one, so the two are given up apart.
    const CALLED_LATER_BY: Duration = Duration::from_millis(1);
    const BODY_CALLED_LATER: &str = "the later of two messages on a connection without a path";

    #[tokio::test]
    async fn spec_3_10_a_message_given_up_with_its_lost_path_leaves_held_the_connection_an_earlier_one_has_dialed_since_and_goes_over_it()
     {
        let scratch = Scratch::new("newer-one").await;
        let clock = StandingClock::standing_now();
        let mut joined = JoinedByOneWay::started(
            &scratch,
            clock.monotonic(),
            PATH_GIVEN_UP_AFTER,
            &[RELAY_NOBODY_RUNS.parse().unwrap()],
        )
        .await;
        let lost = joined.cut_until_the_held_connection_has_no_path().await;
        clock.move_forward(APART_FROM_EVERY_EARLIER_DEADLINE);
        let node = &joined.first.node;
        let earlier_given_up_at = later_by(clock.now(), BUILT_PATH_ANSWERED_WITHIN);
        let later_given_up_at = later_by(earlier_given_up_at, CALLED_LATER_BY);
        let earlier_answered = tokio::sync::Notify::new();

        let (earlier, later, ()) = answered_within(
            ANY_DIRECT_ANSWER_WITHIN,
            "answers to two Messages on a connection without a path",
            Box::pin(async {
                tokio::join!(
                    async {
                        let answer = node.send(SECOND_HANDLE, MESSAGE_BODY).await;
                        earlier_answered.notify_one();
                        answer
                    },
                    async {
                        clock
                            .asked_to_wake(
                                "the next path of the earlier Message",
                                earlier_given_up_at,
                            )
                            .await;
                        clock.move_forward(CALLED_LATER_BY);
                        node.send(SECOND_HANDLE, BODY_CALLED_LATER).await
                    },
                    async {
                        clock
                            .asked_to_wake("the next path of the later Message", later_given_up_at)
                            .await;
                        joined.second_forgets_what_the_first_dialed().await;
                        clock.move_forward(
                            earlier_given_up_at.saturating_duration_since(clock.now()),
                        );
                        answered_within(
                            ANY_DIRECT_ANSWER_WITHIN,
                            "answer to the earlier Message",
                            earlier_answered.notified(),
                        )
                        .await
                        .or_fail_the_test();
                        clock.move_forward(CALLED_LATER_BY);
                    }
                )
            }),
        )
        .await
        .or_fail_the_test();

        assert!(earlier.is_ok(), "{earlier:?}");
        assert!(later.is_ok(), "{later:?}");
        assert_eq!(joined.second.bodies(), [MESSAGE_BODY, BODY_CALLED_LATER]);
        assert_eq!(lost.close_reason(), None);
        let first_try = [Some("held".into()), Some(lost.stable_id().into())];
        assert_eq!(next_message_went_over(&mut joined.events).await, first_try);
        let [earlier_source, dialed] = next_message_went_over(&mut joined.events).await;
        assert_eq!(earlier_source, Some("dialed".into()));
        assert_eq!(next_message_went_over(&mut joined.events).await, first_try);
        assert_eq!(
            next_message_went_over(&mut joined.events).await,
            [Some("held".into()), dialed]
        );
        drop(scratch);
    }

    /// Moves the clock through the wait for the held connection's next path, then through the connect timeout of the second dial.
    async fn moved_until_the_second_dial_times_out(clock: &StandingClock) {
        for (waiter, span) in [
            (
                "the next path of the held connection",
                BUILT_PATH_ANSWERED_WITHIN,
            ),
            ("the second dial", ClientTimeouts::SPEC.connect),
        ] {
            clock.moved_by_the_span_a_waiter_waits(waiter, span).await;
        }
    }

    /// Opens streams on the connection until its peer grants no more, and keeps them, so that the next request on it waits for one.
    async fn every_stream_granted_on(connection: &Connection) -> Vec<(SendStream, RecvStream)> {
        let mut opened = Vec::new();
        loop {
            tokio::select! {
                biased;
                stream = connection.open_bi() => opened.push(stream.unwrap()),
                () = std::future::ready(()) => return opened,
            }
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_message_still_waiting_to_leave_by_a_connection_without_a_path_is_given_up_with_it_as_one_the_member_does_not_have()
     {
        let scratch = Scratch::new("not-left").await;
        let clock = StandingClock::standing_now();
        let joined = JoinedByOneWay::started(
            &scratch,
            clock.monotonic(),
            PATH_GIVEN_UP_AFTER,
            &[RELAY_NOBODY_RUNS.parse().unwrap()],
        )
        .await;
        let held = joined.cut_until_the_held_connection_has_no_path().await;
        let _streams = every_stream_granted_on(&held).await;
        clock.move_forward(APART_FROM_EVERY_EARLIER_DEADLINE);

        let (sent, ()) = answered_within(
            ANY_DIRECT_ANSWER_WITHIN,
            "answer to a Message that never left",
            async {
                tokio::join!(
                    joined.first.node.send(SECOND_HANDLE, MESSAGE_BODY),
                    moved_until_the_second_dial_times_out(&clock),
                )
            },
        )
        .await
        .or_fail_the_test();

        assert_eq!(
            sent.map_err(crate::errors::ErrorCode::from),
            Err(crate::errors::ErrorCode::Unreachable)
        );
        assert_eq!(held.close_reason(), None);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_a_message_left_without_a_path_whose_second_dial_reaches_nobody_is_told_as_one_the_member_may_have()
     {
        let scratch = Scratch::new("no-second-path").await;
        let clock = StandingClock::standing_now();
        let joined = JoinedByOneWay::started(
            &scratch,
            clock.monotonic(),
            PATH_GIVEN_UP_AFTER,
            &[RELAY_NOBODY_RUNS.parse().unwrap()],
        )
        .await;
        let _held = joined.cut_until_the_held_connection_has_no_path().await;
        clock.move_forward(APART_FROM_EVERY_EARLIER_DEADLINE);

        let (sent, ()) = answered_within(
            ANY_DIRECT_ANSWER_WITHIN,
            "answer to a Message whose second dial reaches nobody",
            async {
                tokio::join!(
                    joined.first.node.send(SECOND_HANDLE, MESSAGE_BODY),
                    moved_until_the_second_dial_times_out(&clock),
                )
            },
        )
        .await
        .or_fail_the_test();

        assert_eq!(
            sent.map_err(crate::errors::ErrorCode::from),
            Err(crate::errors::ErrorCode::AnswerLost)
        );
        assert_eq!(joined.second.bodies(), Vec::<String>::new());
        drop(scratch);
    }
}
