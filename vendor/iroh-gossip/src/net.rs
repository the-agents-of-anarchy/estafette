//! Networking for the `iroh-gossip` protocol

use std::{
    collections::{hash_map::Entry, BTreeSet, HashMap, HashSet, VecDeque},
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use bytes::Bytes;
use futures_concurrency::stream::{stream_group, StreamGroup};
use iroh::{
    endpoint::Connection,
    protocol::{AcceptError, ProtocolHandler},
    Endpoint, EndpointAddr, EndpointId, PublicKey, RelayUrl, Watcher,
};
use irpc::WithChannels;
use n0_error::{e, stack_error};
use n0_future::{
    task::{self, AbortOnDropHandle, JoinSet},
    time::Instant,
    Stream, StreamExt as _,
};
use rand::{rngs::StdRng, SeedableRng};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, error_span, trace, warn, Instrument};

use self::{
    address_lookup::GossipAddressLookup,
    util::{Made, RecvLoop, SendLoop, Timers},
};
use crate::{
    api::{self, Command, Event, GossipApi, RpcMessage},
    metrics::Metrics,
    proto::{self, HyparviewConfig, PeerData, PlumtreeConfig, Scope, TopicId},
};

mod address_lookup;
mod util;

/// ALPN protocol name
pub const GOSSIP_ALPN: &[u8] = b"/iroh-gossip/1";

/// Channel capacity for the send queue (one per connection)
const SEND_QUEUE_CAP: usize = 64;
/// Channel capacity for the ToActor message queue (single)
const TO_ACTOR_CAP: usize = 64;
/// Channel capacity for the InEvent message queue (single)
const IN_EVENT_CAP: usize = 1024;
/// Channel capacity for broadcast subscriber event queue (one per topic)
const TOPIC_EVENT_CAP: usize = 256;

/// Events emitted from the gossip protocol
pub type ProtoEvent = proto::Event<PublicKey>;
/// Commands for the gossip protocol
pub type ProtoCommand = proto::Command<PublicKey>;

type InEvent = proto::InEvent<PublicKey>;
type OutEvent = proto::OutEvent<PublicKey>;
type Timer = proto::Timer<PublicKey>;
type ProtoMessage = proto::Message<PublicKey>;

/// Publish and subscribe on gossiping topics.
///
/// Each topic is a separate broadcast tree with separate memberships.
///
/// A topic has to be joined before you can publish or subscribe on the topic.
/// To join the swarm for a topic, you have to know the [`PublicKey`] of at least one peer that also joined the topic.
///
/// Messages published on the swarm will be delivered to all peers that joined the swarm for that
/// topic. You will also be relaying (gossiping) messages published by other peers.
///
/// With the default settings, the protocol will maintain up to 5 peer connections per topic.
///
/// Even though the [`Gossip`] is created from a [`Endpoint`], it does not accept connections
/// itself. You should run an accept loop on the [`Endpoint`] yourself, check the ALPN protocol of incoming
/// connections, and if the ALPN protocol equals [`GOSSIP_ALPN`], forward the connection to the
/// gossip actor through [Self::handle_connection].
///
/// The gossip actor will, however, initiate new connections to other peers by itself.
#[derive(Debug, Clone)]
pub struct Gossip {
    pub(crate) inner: Arc<Inner>,
}

impl std::ops::Deref for Gossip {
    type Target = GossipApi;
    fn deref(&self) -> &Self::Target {
        &self.inner.api
    }
}

#[derive(Debug)]
enum LocalActorMessage {
    HandleConnection(Connection),
    Shutdown { reply: oneshot::Sender<()> },
}

#[allow(missing_docs)]
#[stack_error(derive, add_meta)]
#[non_exhaustive]
pub enum Error {
    ActorDropped {},
}

impl<T> From<mpsc::error::SendError<T>> for Error {
    fn from(_value: mpsc::error::SendError<T>) -> Self {
        e!(Error::ActorDropped)
    }
}
impl From<oneshot::error::RecvError> for Error {
    fn from(_value: oneshot::error::RecvError) -> Self {
        e!(Error::ActorDropped)
    }
}

#[derive(Debug)]
pub(crate) struct Inner {
    api: GossipApi,
    local_tx: mpsc::Sender<LocalActorMessage>,
    _actor_handle: AbortOnDropHandle<()>,
    max_message_size: usize,
    metrics: Arc<Metrics>,
}

impl ProtocolHandler for Gossip {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        self.handle_connection(connection)
            .await
            .map_err(AcceptError::from_err)?;
        Ok(())
    }

    async fn shutdown(&self) {
        if let Err(err) = self.shutdown().await {
            warn!("error while shutting down gossip: {err:#}");
        }
    }
}

/// Builder to configure and construct [`Gossip`].
#[derive(Debug, Clone)]
pub struct Builder {
    config: proto::Config,
    alpn: Option<Bytes>,
}

impl Builder {
    /// Sets the maximum message size in bytes.
    /// By default this is `4096` bytes.
    pub fn max_message_size(mut self, size: usize) -> Self {
        self.config.max_message_size = size;
        self
    }

    /// Set the membership configuration.
    pub fn membership_config(mut self, config: HyparviewConfig) -> Self {
        self.config.membership = config;
        self
    }

    /// Set the broadcast configuration.
    pub fn broadcast_config(mut self, config: PlumtreeConfig) -> Self {
        self.config.broadcast = config;
        self
    }

    /// Set the ALPN this gossip instance uses.
    ///
    /// It has to be the same for all peers in the network. If you set a custom ALPN,
    /// you have to use the same ALPN when registering the [`Gossip`] in on a iroh
    /// router with [`RouterBuilder::accept`].
    ///
    /// [`RouterBuilder::accept`]: iroh::protocol::RouterBuilder::accept
    pub fn alpn(mut self, alpn: impl AsRef<[u8]>) -> Self {
        self.alpn = Some(alpn.as_ref().to_vec().into());
        self
    }

    /// Spawn a gossip actor and get a handle for it
    pub fn spawn(self, endpoint: Endpoint) -> Gossip {
        let metrics = Arc::new(Metrics::default());
        let address_lookup = GossipAddressLookup::default();

        // `Endpoint::address_lookup` returns `Err` when the endpoint is closed.
        // In that case, the gossip actor will close too very soon for other reasons,
        // so it's fine if we only add our `GossipAddressLookup` for the non-closed
        // case. The alternative would be to return a `Result` from `spawn`,
        // but as long as this is the only direct error case, it seem unwarranted.
        if let Ok(endpoint_addr_lookup) = endpoint.address_lookup().as_ref() {
            endpoint_addr_lookup.add(address_lookup.clone());
        }
        let (actor, rpc_tx, local_tx) = Actor::new(
            endpoint,
            self.config,
            metrics.clone(),
            self.alpn,
            address_lookup,
        );
        let me = actor.endpoint.id().fmt_short();
        let max_message_size = actor.state.max_message_size();

        let actor_handle = task::spawn(actor.run().instrument(error_span!("gossip", %me)));

        let api = GossipApi::local(rpc_tx);

        Gossip {
            inner: Inner {
                api,
                local_tx,
                _actor_handle: AbortOnDropHandle::new(actor_handle),
                max_message_size,
                metrics,
            }
            .into(),
        }
    }
}

impl Gossip {
    /// Creates a default `Builder`, with the endpoint set.
    pub fn builder() -> Builder {
        Builder {
            config: Default::default(),
            alpn: None,
        }
    }

    /// Listen on a noq endpoint for incoming RPC connections.
    #[cfg(feature = "rpc")]
    pub async fn listen(self, endpoint: noq::Endpoint) {
        self.inner.api.listen(endpoint).await
    }

    /// Get the maximum message size configured for this gossip actor.
    pub fn max_message_size(&self) -> usize {
        self.inner.max_message_size
    }

    /// Handle an incoming [`Connection`].
    ///
    /// Make sure to check the ALPN protocol yourself before passing the connection.
    pub async fn handle_connection(&self, conn: Connection) -> Result<(), Error> {
        self.inner
            .local_tx
            .send(LocalActorMessage::HandleConnection(conn))
            .await?;
        Ok(())
    }

    /// Shutdown the gossip instance.
    ///
    /// This leaves all topics, sending `Disconnect` messages to peers, and then
    /// stops the gossip actor loop and drops all state and connections.
    pub async fn shutdown(&self) -> Result<(), Error> {
        let (reply, reply_rx) = oneshot::channel();
        self.inner
            .local_tx
            .send(LocalActorMessage::Shutdown { reply })
            .await?;
        reply_rx.await?;
        Ok(())
    }

    /// Returns the metrics tracked for this gossip instance.
    pub fn metrics(&self) -> &Arc<Metrics> {
        &self.inner.metrics
    }
}

/// Actor that sends and handles messages between the connection and main state loops
struct Actor {
    alpn: Bytes,
    /// Protocol state
    state: proto::State<PublicKey, StdRng>,
    /// The endpoint through which we dial peers
    endpoint: Endpoint,
    /// Dial machine to connect to peers
    dialer: Dialer,
    /// Input messages to the actor
    rpc_rx: mpsc::Receiver<RpcMessage>,
    local_rx: mpsc::Receiver<LocalActorMessage>,
    /// Sender for the state input (cloned into the connection loops)
    in_event_tx: mpsc::Sender<InEvent>,
    /// Input events to the state (emitted from the connection loops)
    in_event_rx: mpsc::Receiver<InEvent>,
    /// Queued timers
    timers: Timers<Timer>,
    /// Map of topics to their state.
    topics: HashMap<TopicId, TopicState>,
    /// Map of peers to their state.
    peers: HashMap<EndpointId, PeerState>,
    /// When the latest connection with each remote was made, kept until its last connection is gone.
    latest_made: HashMap<EndpointId, watch::Sender<Instant>>,
    /// Stream of commands from topic handles.
    command_rx: stream_group::Keyed<TopicCommandStream>,
    /// Internal queue of topic to close because all handles were dropped.
    quit_queue: VecDeque<TopicId>,
    /// Tasks for the connection loops, to keep track of panics.
    connection_tasks: JoinSet<(EndpointId, Connection, Result<(), ConnectionLoopError>)>,
    metrics: Arc<Metrics>,
    topic_event_forwarders: JoinSet<TopicId>,
    address_lookup: GossipAddressLookup,
}

impl Actor {
    fn new(
        endpoint: Endpoint,
        config: proto::Config,
        metrics: Arc<Metrics>,
        alpn: Option<Bytes>,
        address_lookup: GossipAddressLookup,
    ) -> (
        Self,
        mpsc::Sender<RpcMessage>,
        mpsc::Sender<LocalActorMessage>,
    ) {
        let peer_id = endpoint.id();
        let dialer = Dialer::new(endpoint.clone());
        let state = proto::State::new(
            peer_id,
            Default::default(),
            config,
            rand::rngs::StdRng::from_rng(&mut rand::rng()),
        );
        let (rpc_tx, rpc_rx) = mpsc::channel(TO_ACTOR_CAP);
        let (local_tx, local_rx) = mpsc::channel(16);
        let (in_event_tx, in_event_rx) = mpsc::channel(IN_EVENT_CAP);

        let actor = Actor {
            alpn: alpn.unwrap_or_else(|| GOSSIP_ALPN.to_vec().into()),
            endpoint,
            state,
            dialer,
            rpc_rx,
            in_event_rx,
            in_event_tx,
            timers: Timers::new(),
            command_rx: StreamGroup::new().keyed(),
            peers: Default::default(),
            latest_made: Default::default(),
            topics: Default::default(),
            quit_queue: Default::default(),
            connection_tasks: Default::default(),
            metrics,
            local_rx,
            topic_event_forwarders: Default::default(),
            address_lookup,
        };

        (actor, rpc_tx, local_tx)
    }

    pub async fn run(mut self) {
        let mut addr_update_stream = self.setup().await;

        let mut i = 0;
        while self.event_loop(&mut addr_update_stream, i).await {
            i += 1;
        }
    }

    /// Performs the initial actor setup to run the [`Actor::event_loop`].
    ///
    /// This updates our current address and return it. It also returns the home relay stream and
    /// direct addr stream.
    async fn setup(&mut self) -> impl Stream<Item = EndpointAddr> + Send + Unpin + use<> {
        let addr_update_stream = self.endpoint.watch_addr().stream();
        let initial_addr = self.endpoint.addr();
        self.handle_addr_update(initial_addr).await;
        addr_update_stream
    }

    /// One event loop processing step.
    ///
    /// None is returned when no further processing should be performed.
    async fn event_loop(
        &mut self,
        addr_updates: &mut (impl Stream<Item = EndpointAddr> + Send + Unpin),
        i: usize,
    ) -> bool {
        self.metrics.actor_tick_main.inc();
        tokio::select! {
            biased;
            conn = self.local_rx.recv() => {
                match conn {
                    Some(LocalActorMessage::Shutdown { reply }) => {
                        debug!("received shutdown message, quit all topics");
                        self.quit_queue.extend(self.topics.keys().copied());
                        self.process_quit_queue().await;
                        debug!("all topics quit, stop gossip actor");
                        reply.send(()).ok();
                        return false;
                    },
                    Some(LocalActorMessage::HandleConnection(conn)) => {
                        self.handle_connection(conn.remote_id(), ConnOrigin::Accept, conn);
                    }
                    None => {
                        debug!("all gossip handles dropped, stop gossip actor");
                        return false;
                    }
                }
            }
            msg = self.rpc_rx.recv() => {
                trace!(?i, "tick: to_actor_rx");
                self.metrics.actor_tick_rx.inc();
                match msg {
                    Some(msg) => {
                        self.handle_rpc_msg(msg, Instant::now()).await;
                    }
                    None => {
                        debug!("all gossip handles dropped, stop gossip actor");
                        return false;
                    }
                }
            },
            Some((key, (topic, command))) = self.command_rx.next(), if !self.command_rx.is_empty() => {
                trace!(?i, "tick: command_rx");
                self.handle_command(topic, key, command).await;
            },
            Some(new_address) = addr_updates.next() => {
                trace!(?i, "tick: new_address");
                self.metrics.actor_tick_endpoint.inc();
                self.handle_addr_update(new_address).await;
            }
            (peer_id, res) = self.dialer.next_conn() => {
                trace!(?i, "tick: dialer");
                self.metrics.actor_tick_dialer.inc();
                match res {
                    Some(Ok(conn)) => {
                        debug!(peer = %peer_id.fmt_short(), "dial successful");
                        self.metrics.actor_tick_dialer_success.inc();
                        self.handle_connection(peer_id, ConnOrigin::Dial, conn);
                    }
                    Some(Err(err)) => {
                        warn!(peer = %peer_id.fmt_short(), "dial failed: {err}");
                        self.metrics.actor_tick_dialer_failure.inc();
                        let peer_state = self.peers.get(&peer_id);
                        let is_active = matches!(peer_state, Some(PeerState::Active { .. }));
                        if !is_active {
                            self.peers.remove(&peer_id);
                            self.handle_in_event(InEvent::PeerDisconnected(peer_id), Instant::now())
                                .await;
                        }
                    }
                    None => {
                        warn!(peer = %peer_id.fmt_short(), "dial disconnected");
                        self.metrics.actor_tick_dialer_failure.inc();
                    }
                }
            }
            event = self.in_event_rx.recv() => {
                trace!(?i, "tick: in_event_rx");
                self.metrics.actor_tick_in_event_rx.inc();
                let event = event.expect("unreachable: in_event_tx is never dropped before receiver");
                self.handle_in_event(event, Instant::now()).await;
            }
            _ = self.timers.wait_next() => {
                trace!(?i, "tick: timers");
                self.metrics.actor_tick_timers.inc();
                let now = Instant::now();
                while let Some((_instant, timer)) = self.timers.pop_before(now) {
                    self.handle_in_event(InEvent::TimerExpired(timer), now).await;
                }
            }
            Some(res) = self.connection_tasks.join_next(), if !self.connection_tasks.is_empty() => {
                trace!(?i, "tick: connection_tasks");
                let (peer_id, conn, result) = res.expect("connection task panicked");
                self.handle_connection_task_finished(peer_id, conn, result).await;
            }
            Some(res) = self.topic_event_forwarders.join_next(), if !self.topic_event_forwarders.is_empty() => {
                let topic_id = res.expect("topic event forwarder panicked");
                if let Some(state) = self.topics.get_mut(&topic_id) {
                    if !state.still_needed() {
                        self.quit_queue.push_back(topic_id);
                        self.process_quit_queue().await;
                    }
                }
            }
        }

        true
    }

    async fn handle_addr_update(&mut self, endpoint_addr: EndpointAddr) {
        // let peer_data = our_peer_data(&self.endpoint, current_addresses);
        let peer_data = encode_peer_data(&endpoint_addr.into());
        self.handle_in_event(InEvent::UpdatePeerData(peer_data), Instant::now())
            .await
    }

    async fn handle_command(
        &mut self,
        topic: TopicId,
        key: stream_group::Key,
        command: Option<Command>,
    ) {
        debug!(?topic, ?key, ?command, "handle command");
        let Some(state) = self.topics.get_mut(&topic) else {
            // TODO: unreachable?
            warn!("received command for unknown topic");
            return;
        };
        match command {
            Some(command) => {
                let command = match command {
                    Command::Broadcast(message) => ProtoCommand::Broadcast(message, Scope::Swarm),
                    Command::BroadcastNeighbors(message) => {
                        ProtoCommand::Broadcast(message, Scope::Neighbors)
                    }
                    Command::JoinPeers(peers) => ProtoCommand::Join(peers),
                };
                self.handle_in_event(proto::InEvent::Command(topic, command), Instant::now())
                    .await;
            }
            None => {
                state.command_rx_keys.remove(&key);
                if !state.still_needed() {
                    self.quit_queue.push_back(topic);
                    self.process_quit_queue().await;
                }
            }
        }
    }

    fn handle_connection(&mut self, peer_id: EndpointId, origin: ConnOrigin, conn: Connection) {
        let (send_tx, send_rx) = mpsc::channel(SEND_QUEUE_CAP);
        let conn_id = conn.stable_id();

        let queue = match (self.peers.entry(peer_id), origin) {
            (Entry::Occupied(mut entry), origin) => {
                let last_messages = match origin {
                    ConnOrigin::Dial => entry.get_mut().take_queue_if_let_go(),
                    ConnOrigin::Accept => None,
                };
                match last_messages {
                    Some(queue) => {
                        entry.remove();
                        queue
                    }
                    None => entry.get_mut().accept_conn(send_tx, conn_id),
                }
            }
            (Entry::Vacant(_), ConnOrigin::Dial) => {
                debug!(peer = %peer_id.fmt_short(), "peer was let go of before the dial ended");
                conn.close(CLOSED_WITHOUT_USE.0.into(), CLOSED_WITHOUT_USE.1);
                return;
            }
            (Entry::Vacant(entry), ConnOrigin::Accept) => {
                entry.insert(PeerState::Active {
                    active_send_tx: send_tx,
                    active_conn_id: conn_id,
                    other_conns: Vec::new(),
                });
                Vec::new()
            }
        };

        let made = Made::just_now(
            self.latest_made
                .entry(peer_id)
                .or_insert_with(|| watch::Sender::new(Instant::now())),
        );
        let max_message_size = self.state.max_message_size();
        let recv_loop = RecvLoop::new(
            peer_id,
            conn.clone(),
            made,
            self.in_event_tx.clone(),
            max_message_size,
        );

        // Spawn a task for this connection
        self.connection_tasks.spawn(
            async move {
                let res = connection_loop(
                    conn.clone(),
                    origin,
                    recv_loop,
                    send_rx,
                    max_message_size,
                    queue,
                )
                .await;
                (peer_id, conn, res)
            }
            .instrument(error_span!("conn", peer = %peer_id.fmt_short())),
        );
    }

    #[tracing::instrument(name = "conn", skip_all, fields(peer = %peer_id.fmt_short()))]
    async fn handle_connection_task_finished(
        &mut self,
        peer_id: EndpointId,
        conn: Connection,
        task_result: Result<(), ConnectionLoopError>,
    ) {
        if self
            .latest_made
            .get(&peer_id)
            .is_some_and(watch::Sender::is_closed)
        {
            self.latest_made.remove(&peer_id);
        }
        if conn.close_reason().is_none() {
            conn.close(CLOSED_WITHOUT_USE.0.into(), CLOSED_WITHOUT_USE.1);
        }
        let reason = conn.close_reason().expect("just closed");
        let error = task_result.err();
        debug!(%reason, ?error, "connection closed");
        if let Some(PeerState::Active {
            active_conn_id,
            other_conns,
            ..
        }) = self.peers.get_mut(&peer_id)
        {
            if conn.stable_id() == *active_conn_id {
                debug!("active send connection closed, mark peer as disconnected");
                self.peers.remove(&peer_id);
                self.handle_in_event(InEvent::PeerDisconnected(peer_id), Instant::now())
                    .await;
            } else {
                other_conns.retain(|x| *x != conn.stable_id());
                debug!("remaining {} other connections", other_conns.len() + 1);
            }
        } else {
            debug!("peer already marked as disconnected");
        }
    }

    async fn handle_rpc_msg(&mut self, msg: RpcMessage, now: Instant) {
        trace!("handle to_actor  {msg:?}");
        match msg {
            RpcMessage::Join(msg) => {
                let WithChannels {
                    inner,
                    rx,
                    tx,
                    // TODO(frando): make use of span?
                    span: _,
                } = msg;
                let api::JoinRequest {
                    topic_id,
                    bootstrap,
                } = inner;
                let TopicState {
                    neighbors,
                    event_sender,
                    command_rx_keys,
                } = self.topics.entry(topic_id).or_default();
                let mut sender_dead = false;
                if !neighbors.is_empty() {
                    for neighbor in neighbors.iter() {
                        if let Err(_err) = tx.try_send(Event::NeighborUp(*neighbor)).await {
                            sender_dead = true;
                            break;
                        }
                    }
                }

                if !sender_dead {
                    let subscriber_fut = topic_subscriber_loop(tx, event_sender.subscribe());
                    let fut = async move {
                        subscriber_fut.await;
                        topic_id
                    };
                    self.topic_event_forwarders
                        .spawn(fut.instrument(tracing::Span::current()));
                }
                let command_rx = TopicCommandStream::new(topic_id, Box::pin(rx.into_stream()));
                let key = self.command_rx.insert(command_rx);
                command_rx_keys.insert(key);

                self.handle_in_event(
                    InEvent::Command(
                        topic_id,
                        ProtoCommand::Join(bootstrap.into_iter().collect()),
                    ),
                    now,
                )
                .await;
            }
        }
    }

    async fn handle_in_event(&mut self, event: InEvent, now: Instant) {
        self.handle_in_event_inner(event, now).await;
        self.process_quit_queue().await;
    }

    async fn process_quit_queue(&mut self) {
        while let Some(topic_id) = self.quit_queue.pop_front() {
            self.handle_in_event_inner(
                InEvent::Command(topic_id, ProtoCommand::Quit),
                Instant::now(),
            )
            .await;
            if self.topics.remove(&topic_id).is_some() {
                tracing::debug!(%topic_id, "publishers and subscribers gone; unsubscribing");
            }
        }
    }

    async fn handle_in_event_inner(&mut self, event: InEvent, now: Instant) {
        if matches!(event, InEvent::TimerExpired(_)) {
            trace!(?event, "handle in_event");
        } else {
            debug!(?event, "handle in_event");
        };
        let out = self.state.handle(event, now, Some(&self.metrics));
        for event in out {
            if matches!(event, OutEvent::ScheduleTimer(_, _)) {
                trace!(?event, "handle out_event");
            } else {
                debug!(?event, "handle out_event");
            };
            match event {
                OutEvent::SendMessage(peer_id, message) => {
                    let state = self.peers.entry(peer_id).or_default();
                    match state {
                        PeerState::Active { active_send_tx, .. } => {
                            if let Err(_err) = active_send_tx.send(message).await {
                                // Removing the peer is handled by the in_event PeerDisconnected sent
                                // in [`Self::handle_connection_task_finished`].
                                warn!(
                                    peer = %peer_id.fmt_short(),
                                    "failed to send: connection task send loop terminated",
                                );
                            }
                        }
                        PeerState::Pending { queue, once_sent } => {
                            if queue.is_empty() {
                                debug!(peer = %peer_id.fmt_short(), "start to dial");
                                self.dialer.queue_dial(peer_id, self.alpn.clone());
                            }
                            queue.push(message);
                            *once_sent = OnceSent::Keep;
                        }
                    }
                }
                OutEvent::EmitEvent(topic_id, event) => {
                    let Some(state) = self.topics.get_mut(&topic_id) else {
                        // TODO: unreachable?
                        warn!(?topic_id, "gossip state emitted event for unknown topic");
                        continue;
                    };
                    let TopicState {
                        neighbors,
                        event_sender,
                        ..
                    } = state;
                    match &event {
                        ProtoEvent::NeighborUp(neighbor) => {
                            neighbors.insert(*neighbor);
                        }
                        ProtoEvent::NeighborDown(neighbor) => {
                            neighbors.remove(neighbor);
                        }
                        _ => {}
                    }
                    event_sender.send(event).ok();
                    if !state.still_needed() {
                        self.quit_queue.push_back(topic_id);
                    }
                }
                OutEvent::ScheduleTimer(delay, timer) => {
                    self.timers.insert(now + delay, timer);
                }
                OutEvent::DisconnectPeer(peer_id) => {
                    debug!(peer=%peer_id.fmt_short(), "gossip state indicates disconnect: drop peer");
                    match self.peers.get_mut(&peer_id) {
                        Some(PeerState::Pending { once_sent, .. }) => *once_sent = OnceSent::LetGo,
                        Some(PeerState::Active { .. }) => {
                            self.peers.remove(&peer_id);
                        }
                        None => {}
                    }
                }
                OutEvent::PeerData(endpoint_id, data) => match decode_peer_data(&data) {
                    Err(err) => warn!("Failed to decode {data:?} from {endpoint_id}: {err}"),
                    Ok(info) => {
                        debug!(peer = ?endpoint_id, "add known addrs: {info:?}");
                        let mut endpoint_addr = EndpointAddr::new(endpoint_id);
                        for addr in info.direct_addresses {
                            endpoint_addr = endpoint_addr.with_ip_addr(addr);
                        }
                        if let Some(relay_url) = info.relay_url {
                            endpoint_addr = endpoint_addr.with_relay_url(relay_url);
                        }

                        self.address_lookup.add(endpoint_addr);
                    }
                },
            }
        }
    }
}

type ConnId = usize;

/// The code and the reason a connection that nobody uses any more is closed with.
const CLOSED_WITHOUT_USE: (u32, &[u8]) = (0, b"close from disconnect");

/// What becomes of a dialed connection once every message that waited for it was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnceSent {
    Keep,
    LetGo,
}

#[derive(Debug)]
enum PeerState {
    Pending {
        queue: Vec<ProtoMessage>,
        once_sent: OnceSent,
    },
    Active {
        active_send_tx: mpsc::Sender<ProtoMessage>,
        active_conn_id: ConnId,
        other_conns: Vec<ConnId>,
    },
}

impl PeerState {
    /// The messages that still wait for the dial to a peer let go of meanwhile, whose connection has no use past them.
    fn take_queue_if_let_go(&mut self) -> Option<Vec<ProtoMessage>> {
        match self {
            Self::Pending {
                queue,
                once_sent: OnceSent::LetGo,
            } => Some(std::mem::take(queue)),
            Self::Pending { .. } | Self::Active { .. } => None,
        }
    }

    fn accept_conn(
        &mut self,
        send_tx: mpsc::Sender<ProtoMessage>,
        conn_id: ConnId,
    ) -> Vec<ProtoMessage> {
        match self {
            PeerState::Pending { queue, .. } => {
                let queue = std::mem::take(queue);
                *self = PeerState::Active {
                    active_send_tx: send_tx,
                    active_conn_id: conn_id,
                    other_conns: Vec::new(),
                };
                queue
            }
            PeerState::Active {
                active_send_tx,
                active_conn_id,
                other_conns,
            } => {
                // We already have an active connection. We keep the old connection intact,
                // but only use the new connection for sending from now on.
                // By dropping the `send_tx` of the old connection, the send loop part of
                // the `connection_loop` of the old connection will terminate, which will also
                // notify the peer that the old connection may be dropped.
                other_conns.push(*active_conn_id);
                *active_send_tx = send_tx;
                *active_conn_id = conn_id;
                Vec::new()
            }
        }
    }
}

impl Default for PeerState {
    fn default() -> Self {
        PeerState::Pending {
            queue: Vec::new(),
            once_sent: OnceSent::Keep,
        }
    }
}

#[derive(Debug)]
struct TopicState {
    neighbors: BTreeSet<EndpointId>,
    event_sender: broadcast::Sender<ProtoEvent>,
    /// Keys identifying command receivers in [`Actor::command_rx`].
    ///
    /// This represents the receiver side of gossip's publish public API.
    command_rx_keys: HashSet<stream_group::Key>,
}

impl Default for TopicState {
    fn default() -> Self {
        let (event_sender, _) = broadcast::channel(TOPIC_EVENT_CAP);
        Self {
            neighbors: Default::default(),
            command_rx_keys: Default::default(),
            event_sender,
        }
    }
}

impl TopicState {
    /// Check if the topic still has any publisher or subscriber.
    fn still_needed(&self) -> bool {
        // Keep topic alive if either senders or receivers exist.
        // Using || prevents topic closure when senders are dropped while receivers listen.
        !self.command_rx_keys.is_empty() || self.event_sender.receiver_count() > 0
    }

    #[cfg(test)]
    fn joined(&self) -> bool {
        !self.neighbors.is_empty()
    }
}

/// Whether a connection is initiated by us (Dial) or by the remote peer (Accept)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnOrigin {
    Accept,
    Dial,
}

#[allow(missing_docs)]
#[stack_error(derive, add_meta, from_sources, std_sources)]
#[non_exhaustive]
enum ConnectionLoopError {
    #[error(transparent)]
    Write {
        source: self::util::WriteError,
    },
    #[error(transparent)]
    Read {
        source: self::util::ReadError,
    },
    #[error(transparent)]
    Connection {
        #[error(std_err)]
        source: iroh::endpoint::ConnectionError,
    },
    ActorDropped {},
}

impl<T> From<mpsc::error::SendError<T>> for ConnectionLoopError {
    fn from(_value: mpsc::error::SendError<T>) -> Self {
        e!(ConnectionLoopError::ActorDropped)
    }
}

async fn connection_loop(
    conn: Connection,
    origin: ConnOrigin,
    mut recv_loop: RecvLoop,
    send_rx: mpsc::Receiver<ProtoMessage>,
    max_message_size: usize,
    queue: Vec<ProtoMessage>,
) -> Result<(), ConnectionLoopError> {
    debug!(?origin, "connection established");

    let send_loop = SendLoop::new(conn, send_rx, max_message_size);

    let (sending, our_sending_ended) = oneshot::channel::<()>();
    let send_fut = async move {
        let sent = send_loop.run(queue).await;
        drop(sending);
        sent
    }
    .instrument(error_span!("send"));
    let recv_fut = recv_loop
        .run(async {
            our_sending_ended.await.ok();
        })
        .instrument(error_span!("recv"));

    let (send_res, recv_res) = tokio::join!(send_fut, recv_fut);
    send_res?;
    recv_res?;
    Ok(())
}

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
struct AddrInfo {
    relay_url: Option<RelayUrl>,
    direct_addresses: BTreeSet<SocketAddr>,
}

impl From<EndpointAddr> for AddrInfo {
    fn from(endpoint_addr: EndpointAddr) -> Self {
        Self {
            relay_url: endpoint_addr.relay_urls().next().cloned(),
            direct_addresses: endpoint_addr.ip_addrs().cloned().collect(),
        }
    }
}

fn encode_peer_data(info: &AddrInfo) -> PeerData {
    let bytes = postcard::to_stdvec(info).expect("serializing AddrInfo may not fail");
    PeerData::new(bytes)
}

fn decode_peer_data(peer_data: &PeerData) -> Result<AddrInfo, postcard::Error> {
    let bytes = peer_data.as_bytes();
    if bytes.is_empty() {
        return Ok(AddrInfo::default());
    }
    let info = postcard::from_bytes(bytes)?;
    Ok(info)
}

async fn topic_subscriber_loop(
    sender: irpc::channel::mpsc::Sender<Event>,
    mut topic_events: broadcast::Receiver<ProtoEvent>,
) {
    loop {
        tokio::select! {
           biased;
           msg = topic_events.recv() => {
               let event = match msg {
                   Err(broadcast::error::RecvError::Closed) => break,
                   Err(broadcast::error::RecvError::Lagged(_)) => Event::Lagged,
                   Ok(event) => event.into(),
               };
               if sender.send(event).await.is_err() {
                   break;
               }
           }
           _ = sender.closed() => break,
        }
    }
}

/// A stream of commands for a gossip subscription.
type BoxedCommandReceiver =
    n0_future::stream::Boxed<Result<Command, irpc::channel::mpsc::RecvError>>;

#[derive(derive_more::Debug)]
struct TopicCommandStream {
    topic_id: TopicId,
    #[debug("CommandStream")]
    stream: BoxedCommandReceiver,
    closed: bool,
}

impl TopicCommandStream {
    fn new(topic_id: TopicId, stream: BoxedCommandReceiver) -> Self {
        Self {
            topic_id,
            stream,
            closed: false,
        }
    }
}

impl Stream for TopicCommandStream {
    type Item = (TopicId, Option<Command>);
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.closed {
            return Poll::Ready(None);
        }
        match Pin::new(&mut self.stream).poll_next(cx) {
            Poll::Ready(Some(Ok(item))) => Poll::Ready(Some((self.topic_id, Some(item)))),
            Poll::Ready(None) | Poll::Ready(Some(Err(_))) => {
                self.closed = true;
                Poll::Ready(Some((self.topic_id, None)))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

#[derive(Debug)]
struct Dialer {
    endpoint: Endpoint,
    pending: JoinSet<(
        EndpointId,
        Option<Result<Connection, iroh::endpoint::ConnectError>>,
    )>,
    pending_dials: HashMap<EndpointId, CancellationToken>,
}

impl Dialer {
    /// Create a new dialer for a [`Endpoint`]
    fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            pending: Default::default(),
            pending_dials: Default::default(),
        }
    }

    /// Starts to dial a endpoint by [`EndpointId`].
    fn queue_dial(&mut self, endpoint_id: EndpointId, alpn: Bytes) {
        if self.is_pending(endpoint_id) {
            return;
        }
        let cancel = CancellationToken::new();
        self.pending_dials.insert(endpoint_id, cancel.clone());
        let endpoint = self.endpoint.clone();
        self.pending.spawn(
            async move {
                let res = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => None,
                    res = endpoint.connect(endpoint_id, &alpn) => Some(res),
                };
                (endpoint_id, res)
            }
            .instrument(tracing::Span::current()),
        );
    }

    /// Checks if a endpoint is currently being dialed.
    fn is_pending(&self, endpoint: EndpointId) -> bool {
        self.pending_dials.contains_key(&endpoint)
    }

    /// Waits for the next dial operation to complete.
    /// `None` means disconnected
    async fn next_conn(
        &mut self,
    ) -> (
        EndpointId,
        Option<Result<Connection, iroh::endpoint::ConnectError>>,
    ) {
        match self.pending_dials.is_empty() {
            false => {
                let (endpoint_id, res) = loop {
                    match self.pending.join_next().await {
                        Some(Ok((endpoint_id, res))) => {
                            self.pending_dials.remove(&endpoint_id);
                            break (endpoint_id, res);
                        }
                        Some(Err(e)) => {
                            error!("next conn error: {:?}", e);
                        }
                        None => {
                            error!("no more pending conns available");
                            std::future::pending().await
                        }
                    }
                };

                (endpoint_id, res)
            }
            true => std::future::pending().await,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{future::IntoFuture, time::Duration};

    use bytes::Bytes;
    use futures_concurrency::future::{Join, TryJoin};
    use iroh::{
        address_lookup::memory::MemoryLookup,
        endpoint::{presets, BindError},
        protocol::Router,
        tls::CaTlsConfig,
        RelayMap, RelayMode, SecretKey,
    };
    use n0_error::{AnyError, Result, StdResultExt};
    use n0_tracing_test::traced_test;
    use rand::{CryptoRng, RngExt};
    use tokio::{spawn, time::timeout};
    use tokio_util::sync::CancellationToken;
    use tracing::{info, instrument};

    use super::*;
    use crate::api::{ApiError, GossipReceiver, GossipSender};

    struct ManualActorLoop {
        actor: Actor,
        step: usize,
    }

    impl std::ops::Deref for ManualActorLoop {
        type Target = Actor;

        fn deref(&self) -> &Self::Target {
            &self.actor
        }
    }

    impl std::ops::DerefMut for ManualActorLoop {
        fn deref_mut(&mut self) -> &mut Self::Target {
            &mut self.actor
        }
    }

    type EndpointHandle = tokio::task::JoinHandle<Result<()>>;

    impl ManualActorLoop {
        #[instrument(skip_all, fields(me = %actor.endpoint.id().fmt_short()))]
        async fn new(mut actor: Actor) -> Self {
            let _ = actor.setup().await;
            Self { actor, step: 0 }
        }

        #[instrument(skip_all, fields(me = %self.endpoint.id().fmt_short()))]
        async fn step(&mut self) -> bool {
            let ManualActorLoop { actor, step } = self;
            *step += 1;
            // ignore updates that change our published address. This gives us better control over
            // events since the endpoint it no longer emitting changes
            let addr_update_stream = &mut n0_future::stream::pending();
            actor.event_loop(addr_update_stream, *step).await
        }

        async fn steps(&mut self, n: usize) {
            for _ in 0..n {
                self.step().await;
            }
        }

        async fn finish(mut self) {
            while self.step().await {}
        }
    }

    impl Gossip {
        /// Creates a testing gossip instance and its actor without spawning it.
        ///
        /// This creates the endpoint and spawns the endpoint loop as well. The handle for the
        /// endpoing task is returned along the gossip instance and actor. Since the actor is not
        /// actually spawned as [`Builder::spawn`] would, the gossip instance will have a
        /// handle to a dummy task instead.
        async fn t_new_with_actor(
            rng: &mut rand::rngs::ChaCha12Rng,
            config: proto::Config,
            relay_map: RelayMap,
            cancel: &CancellationToken,
        ) -> Result<(Self, Actor, EndpointHandle), BindError> {
            let endpoint = create_endpoint(rng, relay_map, None).await?;
            let metrics = Arc::new(Metrics::default());
            let address_lookup = GossipAddressLookup::default();
            endpoint
                .address_lookup()
                .expect("endpoint is not closed")
                .add(address_lookup.clone());

            let (actor, to_actor_tx, conn_tx) =
                Actor::new(endpoint, config, metrics.clone(), None, address_lookup);
            let max_message_size = actor.state.max_message_size();

            let _actor_handle = AbortOnDropHandle::new(task::spawn(n0_future::future::pending()));
            let gossip = Self {
                inner: Inner {
                    api: GossipApi::local(to_actor_tx),
                    local_tx: conn_tx,
                    _actor_handle,
                    max_message_size,
                    metrics,
                }
                .into(),
            };

            let endpoint_task = task::spawn(endpoint_loop(
                actor.endpoint.clone(),
                gossip.clone(),
                cancel.child_token(),
            ));

            Ok((gossip, actor, endpoint_task))
        }

        /// Crates a new testing gossip instance with the normal actor loop.
        async fn t_new(
            rng: &mut rand::rngs::ChaCha12Rng,
            config: proto::Config,
            relay_map: RelayMap,
            cancel: &CancellationToken,
        ) -> Result<(Self, Endpoint, EndpointHandle, impl Drop + use<>), BindError> {
            let (g, actor, ep_handle) =
                Gossip::t_new_with_actor(rng, config, relay_map, cancel).await?;
            let ep = actor.endpoint.clone();
            let me = ep.id().fmt_short();
            let actor_handle =
                task::spawn(actor.run().instrument(tracing::error_span!("gossip", %me)));
            Ok((g, ep, ep_handle, AbortOnDropHandle::new(actor_handle)))
        }
    }

    pub(crate) async fn create_endpoint(
        rng: &mut rand::rngs::ChaCha12Rng,
        relay_map: RelayMap,
        memory_lookup: Option<MemoryLookup>,
    ) -> Result<Endpoint, BindError> {
        let ep = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Custom(relay_map))
            .secret_key(SecretKey::from_bytes(&rng.random()))
            .alpns(vec![GOSSIP_ALPN.to_vec()])
            .ca_tls_config(CaTlsConfig::insecure_skip_verify())
            .bind()
            .await?;

        if let Some(memory_lookup) = memory_lookup {
            ep.address_lookup()
                .expect("endpoint is not closed")
                .add(memory_lookup);
        }
        ep.online().await;
        Ok(ep)
    }

    async fn endpoint_loop(
        endpoint: Endpoint,
        gossip: Gossip,
        cancel: CancellationToken,
    ) -> Result<()> {
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                incoming = endpoint.accept() => match incoming {
                    None => break,
                    Some(incoming) => {
                        let connecting = match incoming.accept() {
                            Ok(connecting) => connecting,
                            Err(err) => {
                                warn!("incoming connection failed: {err:#}");
                                // we can carry on in these cases:
                                // this can be caused by retransmitted datagrams
                                continue;
                            }
                        };
                        match connecting.await {
                            Ok(connection) => gossip.handle_connection(connection).await?,
                            Err(err) => warn!("incoming connection closed at once: {err:#}"),
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[tokio::test]
    #[traced_test]
    async fn gossip_net_smoke() {
        let mut rng = rand::rngs::ChaCha12Rng::seed_from_u64(1);
        let (relay_map, relay_url, _guard) = iroh::test_utils::run_relay_server().await.unwrap();

        let memory_lookup = MemoryLookup::new();

        let ep1 = create_endpoint(&mut rng, relay_map.clone(), Some(memory_lookup.clone()))
            .await
            .unwrap();
        let ep2 = create_endpoint(&mut rng, relay_map.clone(), Some(memory_lookup.clone()))
            .await
            .unwrap();
        let ep3 = create_endpoint(&mut rng, relay_map.clone(), Some(memory_lookup.clone()))
            .await
            .unwrap();

        let go1 = Gossip::builder().spawn(ep1.clone());
        let go2 = Gossip::builder().spawn(ep2.clone());
        let go3 = Gossip::builder().spawn(ep3.clone());
        debug!("peer1 {:?}", ep1.id());
        debug!("peer2 {:?}", ep2.id());
        debug!("peer3 {:?}", ep3.id());
        let pi1 = ep1.id();
        let pi2 = ep2.id();

        let cancel = CancellationToken::new();
        let tasks = [
            spawn(endpoint_loop(ep1.clone(), go1.clone(), cancel.clone())),
            spawn(endpoint_loop(ep2.clone(), go2.clone(), cancel.clone())),
            spawn(endpoint_loop(ep3.clone(), go3.clone(), cancel.clone())),
        ];

        debug!("----- adding peers  ----- ");
        let topic: TopicId = blake3::hash(b"foobar").into();

        let addr1 = EndpointAddr::new(pi1).with_relay_url(relay_url.clone());
        let addr2 = EndpointAddr::new(pi2).with_relay_url(relay_url);
        memory_lookup.add_endpoint_info(addr1.clone());
        memory_lookup.add_endpoint_info(addr2.clone());

        debug!("----- joining  ----- ");
        // join the topics and wait for the connection to succeed
        let [sub1, mut sub2, mut sub3] = [
            go1.subscribe_and_join(topic, vec![]),
            go2.subscribe_and_join(topic, vec![pi1]),
            go3.subscribe_and_join(topic, vec![pi2]),
        ]
        .try_join()
        .await
        .unwrap();

        let (sink1, _stream1) = sub1.split();

        let len = 2;

        // publish messages on endpoint1
        let pub1 = spawn(async move {
            for i in 0..len {
                let message = format!("hi{i}");
                info!("go1 broadcast: {message:?}");
                sink1.broadcast(message.into_bytes().into()).await.unwrap();
                tokio::time::sleep(Duration::from_micros(1)).await;
            }
        });

        // wait for messages on endpoint2
        let sub2 = spawn(async move {
            let mut recv = vec![];
            loop {
                let ev = sub2.next().await.unwrap().unwrap();
                info!("go2 event: {ev:?}");
                if let Event::Received(msg) = ev {
                    recv.push(msg.content);
                }
                if recv.len() == len {
                    return recv;
                }
            }
        });

        // wait for messages on endpoint3
        let sub3 = spawn(async move {
            let mut recv = vec![];
            loop {
                let ev = sub3.next().await.unwrap().unwrap();
                info!("go3 event: {ev:?}");
                if let Event::Received(msg) = ev {
                    recv.push(msg.content);
                }
                if recv.len() == len {
                    return recv;
                }
            }
        });

        timeout(Duration::from_secs(10), pub1)
            .await
            .unwrap()
            .unwrap();
        let recv2 = timeout(Duration::from_secs(10), sub2)
            .await
            .unwrap()
            .unwrap();
        let recv3 = timeout(Duration::from_secs(10), sub3)
            .await
            .unwrap()
            .unwrap();

        // We assert the received messages, but not their order.
        // While commonly they will be received in-order, for go3 it may happen
        // that the second message arrives before the first one, because it managed to
        // forward-join go1 before the second message is published.
        let expected: HashSet<Bytes> = (0..len)
            .map(|i| Bytes::from(format!("hi{i}").into_bytes()))
            .collect();
        assert_eq!(HashSet::from_iter(recv2), expected);
        assert_eq!(HashSet::from_iter(recv3), expected);

        cancel.cancel();
        for t in tasks {
            timeout(Duration::from_secs(10), t)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        }
    }

    /// Test that when a gossip topic is no longer needed it's actually unsubscribed.
    ///
    /// This test will:
    /// - Create two endpoints, the first using manual event loop.
    /// - Subscribe both endpoints to the same topic. The first endpoint will subscribe twice and connect
    ///   to the second endpoint. The second endpoint will subscribe without bootstrap.
    /// - Ensure that the first endpoint removes the subscription iff all topic handles have been
    ///   dropped
    // NOTE: this is a regression test.
    #[tokio::test]
    #[traced_test]
    async fn subscription_cleanup() -> Result {
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(1);
        let ct = CancellationToken::new();
        let (relay_map, relay_url, _guard) = iroh::test_utils::run_relay_server().await.unwrap();

        // create the first endpoint with a manual actor loop
        let (go1, actor, ep1_handle) =
            Gossip::t_new_with_actor(rng, Default::default(), relay_map.clone(), &ct).await?;
        let mut actor = ManualActorLoop::new(actor).await;

        // create the second endpoint with the usual actor loop
        let (go2, ep2, ep2_handle, _test_actor_handle) =
            Gossip::t_new(rng, Default::default(), relay_map, &ct).await?;

        let endpoint_id1 = actor.endpoint.id();
        let endpoint_id2 = ep2.id();
        tracing::info!(
            endpoint_1 = %endpoint_id1.fmt_short(),
            endpoint_2 = %endpoint_id2.fmt_short(),
            "endpoints ready"
        );

        let topic: TopicId = blake3::hash(b"subscription_cleanup").into();
        tracing::info!(%topic, "joining");

        // create the tasks for each gossip instance:
        // - second endpoint subscribes once without bootstrap and listens to events
        // - first endpoint subscribes twice with the second endpoint as bootstrap. This is done on command
        //   from the main task (this)

        // second endpoint
        let ct2 = ct.clone();
        let go2_task = async move {
            let (_pub_tx, mut sub_rx) = go2.subscribe_and_join(topic, vec![]).await?.split();

            let subscribe_fut = async {
                while let Some(ev) = sub_rx.try_next().await? {
                    match ev {
                        Event::Lagged => tracing::debug!("missed some messages :("),
                        Event::Received(_) => unreachable!("test does not send messages"),
                        other => tracing::debug!(?other, "gs event"),
                    }
                }

                tracing::debug!("subscribe stream ended");
                Ok::<_, AnyError>(())
            };

            tokio::select! {
                _ = ct2.cancelled() => Ok(()),
                res = subscribe_fut => res,
            }
        }
        .instrument(tracing::debug_span!("endpoint_2", %endpoint_id2));
        let go2_handle = task::spawn(go2_task);

        // first endpoint
        let addr2 = EndpointAddr::new(endpoint_id2).with_relay_url(relay_url);
        let memory_lookup = MemoryLookup::new();
        memory_lookup.add_endpoint_info(addr2);
        actor.endpoint.address_lookup()?.add(memory_lookup);
        // we use a channel to signal advancing steps to the task
        let (tx, mut rx) = mpsc::channel::<()>(1);
        let ct1 = ct.clone();
        let go1_task = async move {
            // first subscribe is done immediately
            tracing::info!("subscribing the first time");
            let sub_1a = go1.subscribe_and_join(topic, vec![endpoint_id2]).await?;

            // wait for signal to subscribe a second time
            rx.recv().await.expect("signal for second subscribe");
            tracing::info!("subscribing a second time");
            let sub_1b = go1.subscribe_and_join(topic, vec![endpoint_id2]).await?;
            drop(sub_1a);

            // wait for signal to drop the second handle as well
            rx.recv().await.expect("signal for second subscribe");
            tracing::info!("dropping all handles");
            drop(sub_1b);

            // wait for cancellation
            ct1.cancelled().await;
            drop(go1);

            Ok::<_, AnyError>(())
        }
        .instrument(tracing::debug_span!("endpoint_1", %endpoint_id1));
        let go1_handle = task::spawn(go1_task);

        // advance and check that the topic is now subscribed
        actor.steps(3).await; // handle our subscribe;
                              // get peer connection;
                              // receive the other peer's information for a NeighborUp
        let state = actor.topics.get(&topic).expect("get registered topic");
        assert!(state.joined());

        // signal the second subscribe, we should remain subscribed
        tx.send(())
            .await
            .std_context("signal additional subscribe")?;
        actor.steps(3).await; // subscribe; first receiver gone; first sender gone
        let state = actor.topics.get(&topic).expect("get registered topic");
        assert!(state.joined());

        // signal to drop the second handle, the topic should no longer be subscribed
        tx.send(()).await.std_context("signal drop handles")?;
        actor.steps(2).await; // second receiver gone; second sender gone
        assert!(!actor.topics.contains_key(&topic));

        // cleanup and ensure everything went as expected
        ct.cancel();
        let wait = Duration::from_secs(2);
        timeout(wait, ep1_handle)
            .await
            .std_context("wait endpoint1 task")?
            .std_context("join endpoint1 task")??;
        timeout(wait, ep2_handle)
            .await
            .std_context("wait endpoint2 task")?
            .std_context("join endpoint2 task")??;
        timeout(wait, go1_handle)
            .await
            .std_context("wait gossip1 task")?
            .std_context("join gossip1 task")??;
        timeout(wait, go2_handle)
            .await
            .std_context("wait gossip2 task")?
            .std_context("join gossip2 task")??;
        timeout(wait, actor.finish())
            .await
            .std_context("wait actor finish")?;

        Ok(())
    }

    /// Test that endpoints can reconnect to each other.
    ///
    /// This test will create two endpoints subscribed to the same topic. The second endpoint will
    /// unsubscribe and then resubscribe and connection between the endpoints should succeed both
    /// times.
    // NOTE: This is a regression test
    #[tokio::test]
    #[traced_test]
    async fn can_reconnect() -> Result {
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(1);
        let ct = CancellationToken::new();
        let (relay_map, relay_url, _guard) = iroh::test_utils::run_relay_server().await.unwrap();

        let (go1, ep1, ep1_handle, _test_actor_handle1) =
            Gossip::t_new(rng, Default::default(), relay_map.clone(), &ct).await?;

        let (go2, ep2, ep2_handle, _test_actor_handle2) =
            Gossip::t_new(rng, Default::default(), relay_map, &ct).await?;

        let endpoint_id1 = ep1.id();
        let endpoint_id2 = ep2.id();
        tracing::info!(
            endpoint_1 = %endpoint_id1.fmt_short(),
            endpoint_2 = %endpoint_id2.fmt_short(),
            "endpoints ready"
        );

        let topic: TopicId = blake3::hash(b"can_reconnect").into();
        tracing::info!(%topic, "joining");

        let ct2 = ct.child_token();
        // channel used to signal the second gossip instance to advance the test
        let (tx, mut rx) = mpsc::channel::<()>(1);
        let addr1 = EndpointAddr::new(endpoint_id1).with_relay_url(relay_url.clone());
        let memory_lookup = MemoryLookup::new();
        memory_lookup.add_endpoint_info(addr1);
        ep2.address_lookup()?.add(memory_lookup.clone());
        let go2_task = async move {
            let mut sub = go2.subscribe(topic, Vec::new()).await?;
            sub.joined().await?;

            rx.recv().await.expect("signal to unsubscribe");
            tracing::info!("unsubscribing");
            drop(sub);

            rx.recv().await.expect("signal to subscribe again");
            tracing::info!("resubscribing");
            let mut sub = go2.subscribe(topic, vec![endpoint_id1]).await?;

            sub.joined().await?;
            tracing::info!("subscription successful!");

            ct2.cancelled().await;

            Ok::<_, ApiError>(())
        }
        .instrument(tracing::debug_span!("endpoint_2", %endpoint_id2));
        let go2_handle = task::spawn(go2_task);

        let addr2 = EndpointAddr::new(endpoint_id2).with_relay_url(relay_url);
        memory_lookup.add_endpoint_info(addr2);
        ep1.address_lookup()?.add(memory_lookup);

        let mut sub = go1.subscribe(topic, vec![endpoint_id2]).await?;
        // wait for subscribed notification
        sub.joined().await?;

        // signal endpoint_2 to unsubscribe
        tx.send(()).await.std_context("signal unsubscribe")?;

        // we should receive a Neighbor down event
        let conn_timeout = Duration::from_millis(500);
        let ev = timeout(conn_timeout, sub.try_next())
            .await
            .std_context("wait neighbor down")??;
        assert_eq!(ev, Some(Event::NeighborDown(endpoint_id2)));
        tracing::info!("endpoint 2 left");

        // signal endpoint_2 to subscribe again
        tx.send(()).await.std_context("signal resubscribe")?;

        let conn_timeout = Duration::from_millis(500);
        let ev = timeout(conn_timeout, sub.try_next())
            .await
            .std_context("wait neighbor up")??;
        assert_eq!(ev, Some(Event::NeighborUp(endpoint_id2)));
        tracing::info!("endpoint 2 rejoined!");

        // cleanup and ensure everything went as expected
        ct.cancel();
        let wait = Duration::from_secs(2);
        timeout(wait, ep1_handle)
            .await
            .std_context("wait endpoint1 task")?
            .std_context("join endpoint1 task")??;
        timeout(wait, ep2_handle)
            .await
            .std_context("wait endpoint2 task")?
            .std_context("join endpoint2 task")??;
        timeout(wait, go2_handle)
            .await
            .std_context("wait gossip2 task")?
            .std_context("join gossip2 task")??;

        Result::Ok(())
    }

    #[tokio::test]
    #[traced_test]
    async fn can_die_and_reconnect() -> Result {
        /// Runs a future in a separate runtime on a separate thread, cancelling everything
        /// abruptly once `cancel` is invoked.
        fn run_in_thread<T: Send + 'static>(
            cancel: CancellationToken,
            fut: impl std::future::Future<Output = T> + Send + 'static,
        ) -> std::thread::JoinHandle<Option<T>> {
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async move { cancel.run_until_cancelled(fut).await })
            })
        }

        /// Spawns a new endpoint and gossip instance.
        async fn spawn_gossip(
            secret_key: SecretKey,
            relay_map: RelayMap,
        ) -> Result<(Router, Gossip), BindError> {
            let ep = Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Custom(relay_map))
                .secret_key(secret_key)
                .ca_tls_config(CaTlsConfig::insecure_skip_verify())
                .bind()
                .await?;
            let gossip = Gossip::builder().spawn(ep.clone());
            let router = Router::builder(ep)
                .accept(GOSSIP_ALPN, gossip.clone())
                .spawn();
            Ok((router, gossip))
        }

        /// Spawns a gossip endpoint, and broadcasts a single message, then sleep until cancelled externally.
        async fn broadcast_once(
            secret_key: SecretKey,
            relay_map: RelayMap,
            bootstrap_addr: EndpointAddr,
            topic_id: TopicId,
            message: String,
        ) -> Result {
            let (router, gossip) = spawn_gossip(secret_key, relay_map).await?;
            info!(endpoint_id = %router.endpoint().id().fmt_short(), "broadcast endpoint spawned");
            let bootstrap = vec![bootstrap_addr.id];
            let memory_lookup = MemoryLookup::new();
            memory_lookup.add_endpoint_info(bootstrap_addr);
            router.endpoint().address_lookup()?.add(memory_lookup);
            let mut topic = gossip.subscribe_and_join(topic_id, bootstrap).await?;
            topic.broadcast(message.as_bytes().to_vec().into()).await?;
            std::future::pending::<()>().await;
            Ok(())
        }

        let (relay_map, _relay_url, _guard) = iroh::test_utils::run_relay_server().await.unwrap();
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(1);
        let topic_id = TopicId::from_bytes(rng.random());

        // spawn a gossip endpoint, send the endpoint's address on addr_tx,
        // then wait to receive `count` messages, and terminate.
        let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();
        let (msgs_recv_tx, mut msgs_recv_rx) = tokio::sync::mpsc::channel(3);
        let recv_task = tokio::task::spawn({
            let relay_map = relay_map.clone();
            let secret_key = SecretKey::from_bytes(&rng.random());
            async move {
                let (router, gossip) = spawn_gossip(secret_key, relay_map).await?;
                // wait for the relay to be set. iroh currently has issues when trying
                // to immediately reconnect with changed direct addresses, but when the
                // relay path is available it works.
                // See https://github.com/n0-computer/iroh/pull/3372
                router.endpoint().online().await;
                let addr = router.endpoint().addr();
                info!(endpoint_id = %addr.id.fmt_short(), "recv endpoint spawned");
                addr_tx.send(addr).unwrap();
                let mut topic = gossip.subscribe_and_join(topic_id, vec![]).await?;
                while let Some(event) = topic.try_next().await.unwrap() {
                    if let Event::Received(message) = event {
                        let message = std::str::from_utf8(&message.content)
                            .std_context("decode broadcast message")?
                            .to_string();
                        msgs_recv_tx
                            .send(message)
                            .await
                            .std_context("forward received message")?;
                    }
                }
                Ok::<_, AnyError>(())
            }
        });

        let endpoint0_addr = addr_rx.await.std_context("receive endpoint address")?;
        let max_wait = Duration::from_secs(5);

        // spawn a endpoint, send a message, and then abruptly terminate the endpoint ungracefully
        // after the message was received on our receiver endpoint.
        let cancel = CancellationToken::new();
        let secret = SecretKey::from_bytes(&rng.random());
        let join_handle_1 = run_in_thread(
            cancel.clone(),
            broadcast_once(
                secret.clone(),
                relay_map.clone(),
                endpoint0_addr.clone(),
                topic_id,
                "msg1".to_string(),
            ),
        );
        // assert that we received the message on the receiver endpoint.
        let msg = timeout(max_wait, msgs_recv_rx.recv())
            .await
            .std_context("wait for first broadcast")?
            .std_context("receiver dropped channel")?;
        assert_eq!(&msg, "msg1");
        info!("kill broadcast endpoint");
        cancel.cancel();

        // spawns the endpoint again with the same endpoint id, and send another message
        let cancel = CancellationToken::new();
        let join_handle_2 = run_in_thread(
            cancel.clone(),
            broadcast_once(
                secret.clone(),
                relay_map.clone(),
                endpoint0_addr.clone(),
                topic_id,
                "msg2".to_string(),
            ),
        );
        // assert that we received the message on the receiver endpoint.
        // this means that the reconnect with the same endpoint id worked.
        let msg = timeout(max_wait, msgs_recv_rx.recv())
            .await
            .std_context("wait for second broadcast")?
            .std_context("receiver dropped channel")?;
        assert_eq!(&msg, "msg2");
        info!("kill broadcast endpoint");
        cancel.cancel();

        info!("kill recv endpoint");
        recv_task.abort();
        assert!(join_handle_1.join().unwrap().is_none());
        assert!(join_handle_2.join().unwrap().is_none());

        Ok(())
    }

    #[tokio::test]
    #[traced_test]
    async fn gossip_change_alpn() -> n0_error::Result<()> {
        let alpn = b"my-gossip-alpn";
        let topic_id = TopicId::from([0u8; 32]);

        let ep1 = Endpoint::bind(presets::Minimal).await?;
        let ep2 = Endpoint::bind(presets::Minimal).await?;
        let gossip1 = Gossip::builder().alpn(alpn).spawn(ep1.clone());
        let gossip2 = Gossip::builder().alpn(alpn).spawn(ep2.clone());
        let router1 = Router::builder(ep1).accept(alpn, gossip1.clone()).spawn();
        let router2 = Router::builder(ep2).accept(alpn, gossip2.clone()).spawn();

        let addr1 = router1.endpoint().addr();
        let id1 = addr1.id;
        let memory_lookup = MemoryLookup::new();
        memory_lookup.add_endpoint_info(addr1);
        router2.endpoint().address_lookup()?.add(memory_lookup);

        let mut topic1 = gossip1.subscribe(topic_id, vec![]).await?;
        let mut topic2 = gossip2.subscribe(topic_id, vec![id1]).await?;

        timeout(Duration::from_secs(3), topic1.joined())
            .await
            .std_context("wait topic1 join")??;
        timeout(Duration::from_secs(3), topic2.joined())
            .await
            .std_context("wait topic2 join")??;
        router1.shutdown().await.std_context("shutdown router1")?;
        router2.shutdown().await.std_context("shutdown router2")?;
        Ok(())
    }

    #[tokio::test]
    #[traced_test]
    async fn gossip_rely_on_gossip_address_lookup() -> n0_error::Result<()> {
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(1);

        async fn spawn(
            rng: &mut impl CryptoRng,
        ) -> n0_error::Result<(EndpointId, Router, Gossip, GossipSender, GossipReceiver)> {
            let topic_id = TopicId::from([0u8; 32]);
            let ep = Endpoint::builder(presets::Minimal)
                .secret_key(SecretKey::from_bytes(&rng.random()))
                .bind()
                .await?;
            let endpoint_id = ep.id();
            let gossip = Gossip::builder().spawn(ep.clone());
            let router = Router::builder(ep)
                .accept(GOSSIP_ALPN, gossip.clone())
                .spawn();
            let topic = gossip.subscribe(topic_id, vec![]).await?;
            let (sender, receiver) = topic.split();
            Ok((endpoint_id, router, gossip, sender, receiver))
        }

        // spawn 3 endpoints without relay or address lookup
        let (n1, r1, _g1, _tx1, mut rx1) = spawn(rng).await?;
        let (n2, r2, _g2, tx2, mut rx2) = spawn(rng).await?;
        let (n3, r3, _g3, tx3, mut rx3) = spawn(rng).await?;

        println!("endpoints {:?}", [n1, n2, n3]);

        // create a mem lookup that has only endpoint 1 addr info set
        let addr1 = r1.endpoint().addr();
        let lookup = MemoryLookup::new();
        lookup.add_endpoint_info(addr1);

        // add addr info of endpoint1 to endpoint2 and join endpoint1
        r2.endpoint().address_lookup()?.add(lookup.clone());
        tx2.join_peers(vec![n1]).await?;

        // await join endpoint2 -> nodde1
        timeout(Duration::from_secs(3), rx1.joined())
            .await
            .std_context("wait rx1 join")??;
        timeout(Duration::from_secs(3), rx2.joined())
            .await
            .std_context("wait rx2 join")??;

        // add addr info of endpoint1 to endpoint3 and join endpoint1
        r3.endpoint().address_lookup()?.add(lookup.clone());
        tx3.join_peers(vec![n1]).await?;

        // await join at endpoint3: n1 and n2
        // n2 only works because because we use gossip address lookup!
        let ev = timeout(Duration::from_secs(3), rx3.next())
            .await
            .std_context("wait rx3 first neighbor")?;
        assert!(matches!(ev, Some(Ok(Event::NeighborUp(_)))));
        let ev = timeout(Duration::from_secs(3), rx3.next())
            .await
            .std_context("wait rx3 second neighbor")?;
        assert!(matches!(ev, Some(Ok(Event::NeighborUp(_)))));

        assert_eq!(sorted(rx3.neighbors()), sorted([n1, n2]));

        let ev = timeout(Duration::from_secs(3), rx2.next())
            .await
            .std_context("wait rx2 neighbor")?;
        assert!(matches!(ev, Some(Ok(Event::NeighborUp(n))) if n == n3));

        let ev = timeout(Duration::from_secs(3), rx1.next())
            .await
            .std_context("wait rx1 neighbor")?;
        assert!(matches!(ev, Some(Ok(Event::NeighborUp(n))) if n == n3));

        tokio::try_join!(r1.shutdown(), r2.shutdown(), r3.shutdown())
            .std_context("shutdown routers")?;
        Ok(())
    }

    fn sorted<T: Ord>(input: impl IntoIterator<Item = T>) -> Vec<T> {
        let mut out: Vec<_> = input.into_iter().collect();
        out.sort();
        out
    }

    /// Test that dropping sender doesn't close topic while receiver is still listening.
    ///
    /// This is a common footgun: users split a GossipTopic, drop the sender early,
    /// and expect the receiver to keep working. With the bug (using && in still_needed),
    /// the topic closes immediately when sender is dropped.
    #[tokio::test]
    #[traced_test]
    async fn topic_stays_alive_after_sender_drop() -> n0_error::Result<()> {
        let topic_id = TopicId::from([99u8; 32]);

        let ep1 = Endpoint::bind(presets::Minimal).await?;
        let ep2 = Endpoint::bind(presets::Minimal).await?;
        let gossip1 = Gossip::builder().spawn(ep1.clone());
        let gossip2 = Gossip::builder().spawn(ep2.clone());
        let router1 = Router::builder(ep1)
            .accept(crate::ALPN, gossip1.clone())
            .spawn();
        let router2 = Router::builder(ep2)
            .accept(crate::ALPN, gossip2.clone())
            .spawn();

        let addr1 = router1.endpoint().addr();
        let id1 = addr1.id;
        let mem_lookup = MemoryLookup::new();
        mem_lookup.add_endpoint_info(addr1);
        router2.endpoint().address_lookup()?.add(mem_lookup);

        let topic1 = gossip1.subscribe(topic_id, vec![]).await?;
        let topic2 = gossip2.subscribe(topic_id, vec![id1]).await?;

        let (tx1, mut rx1) = topic1.split();
        let (tx2, mut rx2) = topic2.split();

        // Wait for mesh to form
        timeout(Duration::from_secs(3), rx1.joined())
            .await
            .std_context("wait rx1 join")??;
        timeout(Duration::from_secs(3), rx2.joined())
            .await
            .std_context("wait rx2 join")??;

        // Node 1 drops its sender - simulating the footgun where user drops sender early
        drop(tx1);

        // Node 2 sends a message - receiver on node 1 should still get it
        tx2.broadcast(b"hello from node2".to_vec().into()).await?;

        // Node 1's receiver should still work and receive the message
        let event = timeout(Duration::from_secs(3), rx1.next())
            .await
            .std_context("wait for message on rx1")?;

        match event {
            Some(Ok(Event::Received(msg))) => {
                assert_eq!(&msg.content[..], b"hello from node2");
            }
            other => panic!("expected Received event, got {:?}", other),
        }

        drop(tx2);
        drop(rx1);
        drop(rx2);
        router1.shutdown().await.std_context("shutdown router1")?;
        router2.shutdown().await.std_context("shutdown router2")?;
        Ok(())
    }

    const NEIGHBOR_STREAM_RECEIVE_WINDOW_BYTES: u32 = 256;
    const NEIGHBOR_CONNECTION_RECEIVE_WINDOW_BYTES: u32 = 1024;
    const STATE_BOUND: Duration = Duration::from_secs(30);
    const STEP_AFTER_CLOSE_BOUND: Duration = Duration::from_secs(10);
    const MESSAGES_PAST_IN_EVENT_CAP: usize = 3;
    const NEIGHBOR_CLOSE_CODE: u32 = 7;
    const SEED_OF_THE_STEP_AFTER_CLOSE_TEST: u64 = 1;
    const SEED_OF_THE_NEIGHBOR_DOWN_TEST: u64 = 2;
    const SEED_OF_THE_SLOW_NEIGHBOR_TEST: u64 = 3;
    const SEED_OF_THE_NEWEST_CONNECTION_GOING_LAST: u64 = 4;
    const SEED_OF_THE_NEWEST_CONNECTION_GOING_FIRST: u64 = 5;

    impl ManualActorLoop {
        /// Takes steps until the condition holds on the actor, failing under the condition's name at the bound.
        async fn steps_until(&mut self, condition_name: &str, condition: impl Fn(&Actor) -> bool) {
            let reached = async {
                while !condition(&self.actor) {
                    self.step().await;
                }
            };
            timeout(STATE_BOUND, reached)
                .await
                .unwrap_or_else(|_| panic!("the actor did not reach: {condition_name}"));
        }
    }

    /// Yields to the runtime until the condition holds, failing under the condition's name at the bound.
    async fn yield_until(condition_name: &str, condition: impl Fn() -> bool) {
        let reached = async {
            while !condition() {
                tokio::task::yield_now().await;
            }
        };
        timeout(STATE_BOUND, reached)
            .await
            .unwrap_or_else(|_| panic!("did not reach: {condition_name}"));
    }

    fn broadcast_payload(index: usize) -> Bytes {
        Bytes::from(index.to_be_bytes().to_vec())
    }

    fn join_request_of(
        neighbor: EndpointId,
        recipient: EndpointId,
        topic: TopicId,
    ) -> ProtoMessage {
        let mut state = proto::State::new(
            neighbor,
            Default::default(),
            Default::default(),
            StdRng::seed_from_u64(1),
        );
        let join = proto::InEvent::Command(topic, ProtoCommand::Join(vec![recipient]));
        let join_request = state
            .handle(join, Instant::now(), None)
            .find_map(|out_event| match out_event {
                OutEvent::SendMessage(to, message) if to == recipient => Some(message),
                _ => None,
            });
        join_request.expect("a join request to the recipient")
    }

    async fn create_neighbor_endpoint_with_small_receive_windows(
        rng: &mut rand::rngs::ChaCha12Rng,
        relay_map: RelayMap,
    ) -> Endpoint {
        let transport_config = iroh::endpoint::QuicTransportConfig::builder()
            .stream_receive_window(NEIGHBOR_STREAM_RECEIVE_WINDOW_BYTES.into())
            .receive_window(NEIGHBOR_CONNECTION_RECEIVE_WINDOW_BYTES.into())
            .build();
        let endpoint = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Custom(relay_map))
            .secret_key(SecretKey::from_bytes(&rng.random()))
            .alpns(vec![GOSSIP_ALPN.to_vec()])
            .ca_tls_config(CaTlsConfig::insecure_skip_verify())
            .transport_config(transport_config)
            .bind()
            .await
            .unwrap();
        endpoint.online().await;
        endpoint
    }

    /// The name the topic of a neighbor that sends but reads nothing is hashed from.
    const TOPIC_NAME_OF_THE_NEIGHBOR_NOT_YET_READING: &[u8] = b"neighbor_that_never_reads";

    /// A manually stepped actor with one neighbor that sends to it but reads nothing until a test starts its receive loop.
    struct NeighborNotYetReading {
        actor: ManualActorLoop,
        neighbor_id: EndpointId,
        neighbor_connection: Connection,
        neighbor_sends: mpsc::Sender<ProtoMessage>,
        join_request: ProtoMessage,
        queue_toward_neighbor: mpsc::Sender<ProtoMessage>,
        sender: GossipSender,
        receiver: GossipReceiver,
        broadcasts: usize,
        _gossip: Gossip,
        neighbor_endpoint: Endpoint,
        _endpoint_task: EndpointHandle,
    }

    impl NeighborNotYetReading {
        async fn join(seed: u64, relay_map: RelayMap) -> Self {
            let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(seed);
            let cancel = CancellationToken::new();
            let (gossip, actor, endpoint_task) =
                Gossip::t_new_with_actor(rng, Default::default(), relay_map.clone(), &cancel)
                    .await
                    .unwrap();
            let mut actor = ManualActorLoop::new(actor).await;
            let topic: TopicId = blake3::hash(TOPIC_NAME_OF_THE_NEIGHBOR_NOT_YET_READING).into();

            let subscribing = task::spawn({
                let gossip = gossip.clone();
                async move { gossip.subscribe(topic, vec![]).await }
            });
            actor
                .steps_until("the topic is registered", |actor| {
                    actor.topics.contains_key(&topic)
                })
                .await;
            let (sender, receiver) = subscribing.await.unwrap().unwrap().split();

            let neighbor_endpoint =
                create_neighbor_endpoint_with_small_receive_windows(rng, relay_map).await;
            let neighbor_id = neighbor_endpoint.id();
            let neighbor_connection = neighbor_endpoint
                .connect(actor.endpoint.addr(), GOSSIP_ALPN)
                .await
                .unwrap();
            actor
                .steps_until("the neighbor's connection is registered", |actor| {
                    actor.peers.contains_key(&neighbor_id)
                })
                .await;

            let (neighbor_sends, neighbor_queue) = mpsc::channel(SEND_QUEUE_CAP);
            let neighbor_send_loop = SendLoop::new(
                neighbor_connection.clone(),
                neighbor_queue,
                actor.state.max_message_size(),
            );
            tokio::spawn(async move { neighbor_send_loop.run(Vec::new()).await });
            let join_request = join_request_of(neighbor_id, actor.endpoint.id(), topic);
            neighbor_sends.send(join_request.clone()).await.unwrap();
            actor
                .steps_until("the neighbor is a neighbor of the topic", |actor| {
                    actor
                        .topics
                        .get(&topic)
                        .is_some_and(|state| state.neighbors.contains(&neighbor_id))
                })
                .await;

            let queue_toward_neighbor = match actor.peers.get(&neighbor_id) {
                Some(PeerState::Active { active_send_tx, .. }) => active_send_tx.clone(),
                other => panic!("the neighbor's connection is not active: {other:?}"),
            };
            Self {
                actor,
                neighbor_id,
                neighbor_connection,
                neighbor_sends,
                join_request,
                queue_toward_neighbor,
                sender,
                receiver,
                broadcasts: 0,
                _gossip: gossip,
                neighbor_endpoint,
                _endpoint_task: endpoint_task,
            }
        }

        async fn broadcast_next_payload(&mut self) {
            self.sender
                .broadcast(broadcast_payload(self.broadcasts))
                .await
                .unwrap();
            self.broadcasts += 1;
        }

        async fn fill_queue_toward_neighbor(&mut self) {
            let filling = async {
                while self.queue_toward_neighbor.capacity() > 0 {
                    self.broadcast_next_payload().await;
                    self.actor.step().await;
                    tokio::task::yield_now().await;
                }
            };
            timeout(STATE_BOUND, filling)
                .await
                .expect("the queue toward the neighbor did not fill");
            tokio::task::yield_now().await;
            assert_eq!(
                self.queue_toward_neighbor.capacity(),
                0,
                "the send loop toward the neighbor drained the queue it was meant to leave full"
            );
        }

        async fn fill_in_event_channel(&mut self) {
            let in_event_tx = self.actor.in_event_tx.clone();
            for _ in 0..IN_EVENT_CAP + MESSAGES_PAST_IN_EVENT_CAP {
                if self
                    .neighbor_sends
                    .send(self.join_request.clone())
                    .await
                    .is_err()
                {
                    panic!(
                        "the neighbor's send loop ended before it sent every message; its connection's close reason: {:?}",
                        self.neighbor_connection.close_reason()
                    );
                }
            }
            yield_until("the in-event channel is full", || {
                in_event_tx.capacity() == 0
            })
            .await;
        }

        async fn block_the_receive_loop_on_the_full_in_event_channel(&mut self) {
            let in_event_tx = self.actor.in_event_tx.clone();
            self.actor
                .in_event_rx
                .try_recv()
                .expect("an event to free a slot with");
            yield_until(
                "the receive loop refills the slot it was waiting for",
                || in_event_tx.capacity() == 0,
            )
            .await;
        }

        async fn into_closed_with_both_queues_full(mut self) -> Self {
            self.fill_queue_toward_neighbor().await;
            self.fill_in_event_channel().await;
            self.block_the_receive_loop_on_the_full_in_event_channel()
                .await;
            self.neighbor_connection
                .close(NEIGHBOR_CLOSE_CODE.into(), b"the neighbor closes");
            self
        }
    }

    #[tokio::test]
    #[traced_test]
    async fn actor_takes_a_step_after_a_neighbors_connection_closes_with_both_queues_full() {
        let (relay_map, _relay_url, _guard) = iroh::test_utils::run_relay_server().await.unwrap();
        let mut scene = NeighborNotYetReading::join(SEED_OF_THE_STEP_AFTER_CLOSE_TEST, relay_map)
            .await
            .into_closed_with_both_queues_full()
            .await;

        scene.broadcast_next_payload().await;
        timeout(STEP_AFTER_CLOSE_BOUND, scene.actor.step())
            .await
            .expect("the actor took no step of its main loop after the neighbor's connection closed while the queue toward it and the in-event channel were full");
    }

    #[tokio::test]
    #[traced_test]
    async fn closed_neighbors_neighbor_down_reaches_the_topic_reader() {
        let (relay_map, _relay_url, _guard) = iroh::test_utils::run_relay_server().await.unwrap();
        let mut scene = NeighborNotYetReading::join(SEED_OF_THE_NEIGHBOR_DOWN_TEST, relay_map)
            .await
            .into_closed_with_both_queues_full()
            .await;
        let neighbor_id = scene.neighbor_id;
        let mut receiver = scene.receiver;
        let mut neighbor_down_read = tokio::spawn(async move {
            while let Some(event) = receiver.next().await {
                if matches!(event, Ok(Event::NeighborDown(down)) if down == neighbor_id) {
                    return true;
                }
            }
            false
        });

        let reading = async {
            loop {
                tokio::select! {
                    biased;
                    read = &mut neighbor_down_read => break read.unwrap(),
                    _ = scene.actor.step() => {}
                }
            }
        };
        let neighbor_down_reached_the_reader = timeout(STATE_BOUND, reading)
            .await
            .expect("the closed neighbor's neighbor-down did not reach the topic's reader");
        assert!(
            neighbor_down_reached_the_reader,
            "the topic's reader ended without reading the closed neighbor's neighbor-down"
        );
    }

    #[tokio::test]
    #[traced_test]
    async fn when_the_latest_connection_was_made_is_kept_until_the_remotes_last_connection_is_gone()
    {
        let (relay_map, _relay_url, _guard) = iroh::test_utils::run_relay_server().await.unwrap();
        for (seed, newest_goes_first) in [
            (SEED_OF_THE_NEWEST_CONNECTION_GOING_LAST, false),
            (SEED_OF_THE_NEWEST_CONNECTION_GOING_FIRST, true),
        ] {
            let mut scene = NeighborNotYetReading::join(seed, relay_map.clone()).await;
            let newest = scene
                .neighbor_endpoint
                .connect(scene.actor.endpoint.addr(), GOSSIP_ALPN)
                .await
                .unwrap();
            scene
                .actor
                .steps_until("both connections are registered", |actor| {
                    actor.connection_tasks.len() == 2
                })
                .await;
            let mut going = [scene.neighbor_connection.clone(), newest];
            if newest_goes_first {
                going.reverse();
            }
            let [first, last] = going;

            first.close(NEIGHBOR_CLOSE_CODE.into(), b"the first goes");
            scene
                .actor
                .steps_until("the first connection is gone", |actor| {
                    actor.connection_tasks.len() == 1
                })
                .await;
            assert!(
                scene.actor.latest_made.contains_key(&scene.neighbor_id),
                "gone with a connection left, newest goes first: {newest_goes_first}"
            );

            last.close(NEIGHBOR_CLOSE_CODE.into(), b"the last goes");
            scene
                .actor
                .steps_until("the last connection is gone", |actor| {
                    actor.connection_tasks.is_empty()
                })
                .await;
            assert!(
                scene.actor.latest_made.is_empty(),
                "kept with no connection left, newest goes first: {newest_goes_first}"
            );
        }
    }

    #[tokio::test]
    #[traced_test]
    async fn full_queue_toward_a_slow_neighbor_delivers_all_broadcasts_after_it_starts_reading() {
        let (relay_map, _relay_url, _guard) = iroh::test_utils::run_relay_server().await.unwrap();
        let mut scene =
            NeighborNotYetReading::join(SEED_OF_THE_SLOW_NEIGHBOR_TEST, relay_map).await;
        scene.fill_queue_toward_neighbor().await;

        scene.broadcast_next_payload().await;
        let broadcasts = scene.broadcasts;
        let actor_id = scene.actor.endpoint.id();
        let max_message_size = scene.actor.state.max_message_size();
        let mut waiting_step = std::pin::pin!(scene.actor.step());
        tokio::select! {
            biased;
            _ = &mut waiting_step => panic!("the actor did not wait for room in the full queue toward the neighbor"),
            _ = tokio::task::yield_now() => {}
        }

        let (neighbor_events_tx, mut neighbor_events) = mpsc::channel(IN_EVENT_CAP);
        let mut neighbor_recv_loop = RecvLoop::new(
            actor_id,
            scene.neighbor_connection.clone(),
            made_with_no_later_one(),
            neighbor_events_tx,
            max_message_size,
        );
        tokio::spawn(async move { neighbor_recv_loop.run(std::future::pending()).await });
        let delivered = async {
            let mut data_messages_read = 0;
            while data_messages_read < broadcasts {
                match neighbor_events.recv().await {
                    Some(InEvent::RecvMessage(_, message))
                        if matches!(message.kind(), proto::state::MessageKind::Data) =>
                    {
                        data_messages_read += 1;
                    }
                    Some(_) => {}
                    None => {
                        panic!("the neighbor's receive loop ended before every broadcast arrived")
                    }
                }
            }
        };
        let (delivery, waited_step) = tokio::join!(
            timeout(STATE_BOUND, delivered),
            timeout(STATE_BOUND, waiting_step)
        );
        delivery.expect("not every broadcast reached the neighbor once it read");
        waited_step.expect("the actor's waiting step did not finish once the neighbor read");
    }

    const CLOSE_BOUND: Duration = Duration::from_secs(30);
    const MEMBERS_SENDING_WHILE_REPLACED: usize = 10;
    const ROUNDS_OF_REPLACED_CONNECTIONS: usize = 5;
    const A_SETTLED_ROUND_ENDS_WITHIN: Duration = Duration::from_secs(5);
    const BROADCASTS_OF_A_ROUND: usize = 4;
    const SEED_OF_THE_REPLACED_CONNECTION_TEST: u64 = 4;
    const SEED_OF_THE_FORGOTTEN_PEER_TEST: u64 = 5;
    const SEED_OF_THE_STREAM_UNDER_WAY_TEST: u64 = 6;
    const SEED_OF_THE_SENDING_MEMBERS_TEST: u64 = 7;
    const SEED_OF_THE_PEER_THAT_ENDS_NO_STREAM_TEST: u64 = 8;
    const SEED_OF_THE_CLOSED_CONNECTION_TEST: u64 = 9;
    const SEED_OF_THE_SLOW_PEER_TEST: u64 = 10;
    const SEED_OF_THE_CONNECTION_IN_USE_TEST: u64 = 11;
    const SEED_OF_THE_SILENT_PEER_TEST: u64 = 12;
    const STREAMS_BEFORE_THE_CLOSE: u8 = 16;
    const A_SLOW_PEER_TAKES_NOTHING_FOR: Duration = Duration::from_secs(20);
    /// The span after which nothing is under way on a connection both sides left.
    const NOTHING_UNDER_WAY_AFTER: Duration = Duration::from_secs(30);
    const MOST_OF_THE_SPAN: Duration = Duration::from_secs(20);
    const REST_OF_THE_SPAN: Duration = Duration::from_secs(10);
    const SEED_OF_THE_UNACKNOWLEDGED_TEST: u64 = 13;
    const SEED_OF_THE_PEER_HELD_STILL: u64 = 14;
    const SEED_OF_THE_DIAL_IN_VAIN_TEST: u64 = 15;
    const SEED_OF_THE_UNANSWERED_JOIN_TEST: u64 = 16;
    const SEED_OF_THE_SHUFFLE_ANSWER_TEST: u64 = 17;
    const SEED_OF_THE_ONE_WAY_LINK_TEST: u64 = 20;
    const SEED_OF_THE_DIAL_HELD_BACK_TEST: u64 = 18;
    const SEED_OF_THE_TOPIC_JOINED_AGAIN_TEST: u64 = 19;
    const PAST_THE_CUT_OF_THE_OLDER_SEND_LOOP: Duration = Duration::from_secs(6);
    const THE_LAST_BROADCAST: &[u8] = b"the last broadcast";
    const MOST_BYTES_OF_A_HELD_STREAM: usize = 4096;

    /// A gossip instance with its actor running and its endpoint accepting.
    struct RunningMember {
        gossip: Gossip,
        endpoint: Endpoint,
        _runs: (EndpointHandle, Box<dyn std::any::Any + Send>),
    }

    impl RunningMember {
        async fn start(rng: &mut rand::rngs::ChaCha12Rng, relay_map: RelayMap) -> Self {
            let cancel = CancellationToken::new();
            let starting = Gossip::t_new(rng, Default::default(), relay_map, &cancel);
            let (gossip, endpoint, accepting, acting) =
                within_close_bound("a gossip member to start", starting)
                    .await
                    .unwrap();
            Self {
                gossip,
                endpoint,
                _runs: (accepting, Box::new(acting)),
            }
        }

        /// A new connection to the member, handed to both gossip instances, which send on it from then on.
        async fn connected_anew(&self, to: &Self) -> Connection {
            let connection = connected(&self.endpoint, &to.endpoint).await;
            self.takes(connection.clone()).await;
            connection
        }

        /// Hands the member's gossip the connection, which it sends on from then on.
        async fn takes(&self, connection: Connection) {
            let taking = self.gossip.handle_connection(connection);
            within_close_bound("the member's gossip to take a connection", taking)
                .await
                .unwrap();
        }

        /// The member's subscription to the topic, with the others as its first peers.
        async fn subscribed(
            &self,
            topic: TopicId,
            others: Vec<EndpointId>,
        ) -> crate::api::GossipTopic {
            let subscribing = self.gossip.subscribe(topic, others);
            within_close_bound("a member's subscription", subscribing)
                .await
                .unwrap()
        }
    }

    /// Waits for what is named, failing under that name at the close bound.
    async fn within_close_bound<T>(awaited: &str, waiting: impl IntoFuture<Output = T>) -> T {
        timeout(CLOSE_BOUND, waiting)
            .await
            .unwrap_or_else(|_| panic!("not within {CLOSE_BOUND:?}: {awaited}"))
    }

    /// A relay on this machine, which runs until its guard is dropped.
    async fn relay_running() -> (RelayMap, impl Sized) {
        let starting = iroh::test_utils::run_relay_server();
        let (relay_map, _relay_url, guard) = within_close_bound("the relay server", starting)
            .await
            .unwrap();
        (relay_map, guard)
    }

    /// A new endpoint that speaks gossip, once it is online.
    async fn endpoint_online(rng: &mut rand::rngs::ChaCha12Rng, relay_map: RelayMap) -> Endpoint {
        let starting = create_endpoint(rng, relay_map, None);
        within_close_bound("an endpoint to come online", starting)
            .await
            .unwrap()
    }

    /// The next connection made to the endpoint.
    async fn accepted_by(endpoint: &Endpoint) -> Connection {
        let accepting = async { endpoint.accept().await.unwrap().await.unwrap() };
        within_close_bound("a connection to accept", accepting).await
    }

    async fn connected(from: &Endpoint, to: &Endpoint) -> Connection {
        let dialing = from.connect(to.addr(), GOSSIP_ALPN);
        within_close_bound("a connection to be made", dialing)
            .await
            .unwrap()
    }

    /// The making of a connection no later one can follow.
    fn made_with_no_later_one() -> Made {
        Made::just_now(&watch::Sender::new(Instant::now()))
    }

    async fn closed_within_the_bound(name: &str, connection: &Connection) {
        within_close_bound(&format!("{name} to close"), connection.closed()).await;
    }

    async fn heard_within_the_bound(name: &str, receiver: &mut GossipReceiver, content: &[u8]) {
        let heard = async {
            while let Some(event) = receiver.next().await {
                if matches!(event, Ok(Event::Received(message)) if message.content == content) {
                    return true;
                }
            }
            false
        };
        assert!(
            within_close_bound(&format!("{name} to be heard"), heard).await,
            "the topic ended before it was heard: {name}"
        );
    }

    #[tokio::test]
    #[traced_test]
    async fn replaced_connection_closes_and_the_two_stay_neighbors_on_the_new_one() {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_REPLACED_CONNECTION_TEST);
        let topic: TopicId = blake3::hash(b"replaced_connection").into();
        let first = RunningMember::start(rng, relay_map.clone()).await;
        let second = RunningMember::start(rng, relay_map).await;
        let replaced = first.connected_anew(&second).await;
        let joining = [
            first
                .gossip
                .subscribe_and_join(topic, vec![second.endpoint.id()]),
            second.gossip.subscribe_and_join(topic, vec![]),
        ]
        .try_join();
        let [first_topic, second_topic] =
            within_close_bound("the two members to join the topic", joining)
                .await
                .unwrap();
        let (sender, _first_receiver) = first_topic.split();
        let (_second_sender, mut receiver) = second_topic.split();

        let newer = first.connected_anew(&second).await;
        closed_within_the_bound("the replaced connection", &replaced).await;

        assert_eq!(newer.close_reason(), None);
        let broadcasting = sender.broadcast(Bytes::from_static(b"after"));
        within_close_bound("the broadcast to be taken up", broadcasting)
            .await
            .unwrap();
        heard_within_the_bound("a broadcast on the new connection", &mut receiver, b"after").await;
        assert_eq!(
            receiver.neighbors().collect::<Vec<_>>(),
            vec![first.endpoint.id()]
        );
    }

    #[tokio::test]
    #[traced_test]
    async fn connection_to_a_peer_that_left_the_topic_closes_with_no_new_one_in_its_place() {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_FORGOTTEN_PEER_TEST);
        let topic: TopicId = blake3::hash(b"forgotten_peer").into();
        let stays = RunningMember::start(rng, relay_map.clone()).await;
        let leaves = RunningMember::start(rng, relay_map).await;
        let connection = leaves.connected_anew(&stays).await;
        let joining = [
            stays.gossip.subscribe_and_join(topic, vec![]),
            leaves
                .gossip
                .subscribe_and_join(topic, vec![stays.endpoint.id()]),
        ]
        .try_join();
        let [stayed, left] = within_close_bound("the two members to join the topic", joining)
            .await
            .unwrap();
        assert_eq!(connection.close_reason(), None);

        drop(left);

        closed_within_the_bound("the connection of the member that left", &connection).await;
        drop(stayed);
    }

    /// A gossip stream the test writes itself, holding the half of a join request it has yet to send.
    struct StreamUnderWay {
        stream: iroh::endpoint::SendStream,
        rest: Vec<u8>,
    }

    impl StreamUnderWay {
        /// Opens a stream for the topic and sends its header and the first half of the peer's join request.
        async fn begin(
            connection: &Connection,
            peer: EndpointId,
            member: EndpointId,
            topic: TopicId,
        ) -> Self {
            let mut stream = stream_begun(connection, topic).await;
            let request = join_request_of(peer, member, topic).message;
            let body = postcard::to_stdvec(&request).unwrap();
            let mut frame = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
            frame.extend(body);
            let rest = frame.split_off(frame.len() / 2);
            let writing = stream.write_all(&frame);
            within_close_bound("the first half of a join request to be written", writing)
                .await
                .unwrap();
            Self { stream, rest }
        }

        async fn send_the_rest(&mut self) {
            let rest = std::mem::take(&mut self.rest);
            let writing = self.stream.write_all(&rest);
            within_close_bound("the rest of a join request to be written", writing)
                .await
                .unwrap();
        }
    }

    /// A stream for the topic that has carried its header alone.
    async fn stream_begun(connection: &Connection, topic: TopicId) -> iroh::endpoint::SendStream {
        let mut stream = within_close_bound("a stream to open", connection.open_uni())
            .await
            .unwrap();
        let largest = proto::Config::default().max_message_size;
        let mut buffer = Vec::new();
        let writing =
            util::StreamHeader { topic_id: topic }.write(&mut stream, &mut buffer, largest);
        within_close_bound("the header of a stream to be written", writing)
            .await
            .unwrap();
        stream
    }

    /// Lets the member close whatever it is about to, by waiting until it closes a replaced and unused connection of the peer.
    async fn an_unused_connection_closes(peer: &Endpoint, member: &RunningMember, topic: TopicId) {
        let unused = connected(peer, &member.endpoint).await;
        stream_begun(&unused, topic).await.finish().unwrap();
        let _newer = connected(peer, &member.endpoint).await;
        closed_within_the_bound("a replaced connection with every stream ended", &unused).await;
    }

    /// Waits for neighbor-up of the peer on the topic.
    async fn neighbor_up_within_the_bound(receiver: &mut GossipReceiver, peer: EndpointId) {
        told_by_the_topic(receiver, Event::NeighborUp(peer)).await;
    }

    /// Waits until the topic tells of the event.
    async fn told_by_the_topic(receiver: &mut GossipReceiver, awaited: Event) {
        let telling = async {
            while let Some(event) = receiver.next().await {
                if matches!(event, Ok(event) if event == awaited) {
                    return true;
                }
            }
            false
        };
        assert!(
            within_close_bound(&format!("the topic to tell of {awaited:?}"), telling).await,
            "the topic ended before it told of {awaited:?}"
        );
    }

    #[tokio::test]
    #[traced_test]
    async fn replaced_connection_with_a_stream_under_way_stays_open_until_its_message_is_read() {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_STREAM_UNDER_WAY_TEST);
        let topic: TopicId = blake3::hash(b"stream_under_way").into();
        let member = RunningMember::start(rng, relay_map.clone()).await;
        let (_sender, mut receiver) = member.subscribed(topic, vec![]).await.split();
        let peer = endpoint_online(rng, relay_map.clone()).await;
        let bystander = endpoint_online(rng, relay_map).await;
        let replaced = connected(&peer, &member.endpoint).await;
        let mut under_way =
            StreamUnderWay::begin(&replaced, peer.id(), member.endpoint.id(), topic).await;

        let _newer = connected(&peer, &member.endpoint).await;
        an_unused_connection_closes(&bystander, &member, topic).await;
        assert_eq!(replaced.close_reason(), None);

        under_way.send_the_rest().await;
        neighbor_up_within_the_bound(&mut receiver, peer.id()).await;
        under_way.stream.finish().unwrap();
        closed_within_the_bound(
            "the replaced connection once its message was read",
            &replaced,
        )
        .await;
    }

    #[tokio::test]
    #[traced_test]
    async fn replaced_connection_the_peer_never_sent_on_stays_open_for_its_first_message() {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_SILENT_PEER_TEST);
        let topic: TopicId = blake3::hash(b"silent_peer").into();
        let member = RunningMember::start(rng, relay_map.clone()).await;
        let (_sender, mut receiver) = member.subscribed(topic, vec![]).await.split();
        let peer = endpoint_online(rng, relay_map.clone()).await;
        let bystander = endpoint_online(rng, relay_map).await;

        let replaced = connected(&peer, &member.endpoint).await;
        let _newer = connected(&peer, &member.endpoint).await;
        an_unused_connection_closes(&bystander, &member, topic).await;
        assert_eq!(replaced.close_reason(), None);

        let mut first =
            StreamUnderWay::begin(&replaced, peer.id(), member.endpoint.id(), topic).await;
        first.send_the_rest().await;
        neighbor_up_within_the_bound(&mut receiver, peer.id()).await;
    }

    #[tokio::test]
    #[traced_test]
    async fn connection_in_use_is_read_on_after_every_stream_on_it_ended() {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_CONNECTION_IN_USE_TEST);
        let member = RunningMember::start(rng, relay_map.clone()).await;
        let peer = endpoint_online(rng, relay_map.clone()).await;
        let bystander = endpoint_online(rng, relay_map).await;
        let connection = connected(&peer, &member.endpoint).await;

        let mut held = Vec::new();
        for topic in [b"ended_first", b"begun_later"] {
            let topic: TopicId = blake3::hash(topic).into();
            let (sender, mut receiver) = member.subscribed(topic, vec![]).await.split();
            let mut joining =
                StreamUnderWay::begin(&connection, peer.id(), member.endpoint.id(), topic).await;
            joining.send_the_rest().await;
            joining.stream.finish().unwrap();
            neighbor_up_within_the_bound(&mut receiver, peer.id()).await;
            an_unused_connection_closes(&bystander, &member, topic).await;
            assert_eq!(connection.close_reason(), None);
            held.push((sender, receiver));
        }
    }

    #[tokio::test]
    #[traced_test]
    async fn every_stream_that_arrived_before_a_close_is_read_after_it() {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_CLOSED_CONNECTION_TEST);
        let member = endpoint_online(rng, relay_map.clone()).await;
        let peer = endpoint_online(rng, relay_map).await;
        let (dialed, accepted) = (connected(&peer, &member), accepted_by(&member))
            .join()
            .await;
        for topic in 0..STREAMS_BEFORE_THE_CLOSE {
            let topic = TopicId::from_bytes([topic; 32]);
            let mut carrying = StreamUnderWay::begin(&dialed, peer.id(), member.id(), topic).await;
            carrying.send_the_rest().await;
            carrying.stream.finish().unwrap();
            within_close_bound("a stream to arrive whole", carrying.stream.stopped())
                .await
                .unwrap();
        }
        dialed.close(NEIGHBOR_CLOSE_CODE.into(), b"every stream has arrived");
        closed_within_the_bound("the peer's connection", &accepted).await;

        let (in_events, mut read) = mpsc::channel(IN_EVENT_CAP);
        let mut receiving = RecvLoop::new(
            peer.id(),
            accepted,
            made_with_no_later_one(),
            in_events,
            proto::Config::default().max_message_size,
        );
        let running = receiving.run(std::future::pending());
        within_close_bound("the receive loop to end", running)
            .await
            .unwrap();
        drop(receiving);

        let counting = async {
            let mut messages = 0;
            while read.recv().await.is_some() {
                messages += 1;
            }
            messages
        };
        let messages = within_close_bound("every message the loop read", counting).await;
        assert_eq!(messages, usize::from(STREAMS_BEFORE_THE_CLOSE));
    }

    /// Moves the clock the gossip runs on forward by the span; iroh's connections run on the system's clock and do not notice.
    async fn time_passes(span: Duration) {
        tokio::time::pause();
        tokio::time::advance(span).await;
        tokio::time::resume();
    }

    #[tokio::test]
    #[traced_test]
    async fn replaced_connection_stays_open_until_a_slow_peer_took_the_last_broadcast() {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_SLOW_PEER_TEST);
        let topic: TopicId = blake3::hash(b"slow_peer").into();
        let member = RunningMember::start(rng, relay_map.clone()).await;
        let (sender, mut receiver) = member.subscribed(topic, vec![]).await.split();
        let starting = create_neighbor_endpoint_with_small_receive_windows(rng, relay_map.clone());
        let peer = within_close_bound("an endpoint with small receive windows", starting).await;
        let bystander = endpoint_online(rng, relay_map).await;
        let replaced = connected(&peer, &member.endpoint).await;
        let mut joining =
            StreamUnderWay::begin(&replaced, peer.id(), member.endpoint.id(), topic).await;
        joining.send_the_rest().await;
        joining.stream.finish().unwrap();
        neighbor_up_within_the_bound(&mut receiver, peer.id()).await;
        let past_the_peers_window =
            Bytes::from(vec![7; 4 * NEIGHBOR_STREAM_RECEIVE_WINDOW_BYTES as usize]);
        let broadcasting = sender.broadcast(past_the_peers_window.clone());
        within_close_bound("the broadcast to be taken up", broadcasting)
            .await
            .unwrap();
        yield_until("the broadcast is sent to the peer", || {
            member.gossip.metrics().msgs_data_sent.get() == 1
        })
        .await;

        let _newer = connected(&peer, &member.endpoint).await;
        time_passes(A_SLOW_PEER_TAKES_NOTHING_FOR).await;
        an_unused_connection_closes(&bystander, &member, topic).await;
        assert_eq!(replaced.close_reason(), None);

        let reading = async {
            let mut stream = replaced.accept_uni().await.unwrap();
            stream.read_to_end(8 * past_the_peers_window.len()).await
        };
        let taken = within_close_bound("the end of the member's stream", reading)
            .await
            .unwrap();
        assert!(taken
            .windows(past_the_peers_window.len())
            .any(|window| window == past_the_peers_window));
        closed_within_the_bound("the replaced connection once all was taken", &replaced).await;
    }

    /// Blocks the whole runtime of the calling task until released, so that nothing it runs reads or acknowledges.
    fn stand_still_until(released: std::sync::mpsc::Receiver<()>) {
        released
            .recv_timeout(CLOSE_BOUND)
            .unwrap_or_else(|error| panic!("the held peer was not released: {error}"));
    }

    /// The test's ends of a peer on a thread and runtime of its own, which can stand still while the member runs on.
    struct PeerHeldStill {
        address: oneshot::Receiver<EndpointAddr>,
        held: oneshot::Receiver<()>,
        release: std::sync::mpsc::Sender<()>,
        taken: oneshot::Receiver<Vec<u8>>,
    }

    impl PeerHeldStill {
        /// Starts a peer that joins the topic on the member's first connection, stands still once it has a second, and once released tells what the first one carried.
        fn start(member: EndpointId, topic: TopicId, relay_map: RelayMap) -> Self {
            let (address_told, address) = oneshot::channel();
            let (held_told, held) = oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let (taken_told, taken) = oneshot::channel();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            std::thread::spawn(move || {
                runtime.block_on(async move {
                    let rng =
                        &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_PEER_HELD_STILL);
                    let peer = endpoint_online(rng, relay_map).await;
                    address_told.send(peer.addr()).unwrap();
                    let first = accepted_by(&peer).await;
                    let mut joining = StreamUnderWay::begin(&first, peer.id(), member, topic).await;
                    joining.send_the_rest().await;
                    joining.stream.finish().unwrap();
                    let _second = accepted_by(&peer).await;
                    held_told.send(()).unwrap();
                    stand_still_until(released);
                    let reading = async {
                        let mut stream = first.accept_uni().await.unwrap();
                        stream.read_to_end(MOST_BYTES_OF_A_HELD_STREAM).await
                    };
                    let carried = within_close_bound("the end of the member's stream", reading);
                    taken_told.send(carried.await.unwrap()).unwrap();
                    within_close_bound("the member to close the connection", first.closed()).await;
                });
            });
            Self {
                address,
                held,
                release,
                taken,
            }
        }
    }

    #[tokio::test]
    #[traced_test]
    async fn replaced_connection_stays_open_until_the_peer_acknowledged_the_last_broadcast() {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_UNACKNOWLEDGED_TEST);
        let topic: TopicId = blake3::hash(b"unacknowledged_broadcast").into();
        let member = RunningMember::start(rng, relay_map.clone()).await;
        let (sender, mut receiver) = member.subscribed(topic, vec![]).await.split();
        let bystander = endpoint_online(rng, relay_map.clone()).await;
        let peer = PeerHeldStill::start(member.endpoint.id(), topic, relay_map);
        let address = within_close_bound("the held peer's address", peer.address)
            .await
            .unwrap();
        let dialing = member.endpoint.connect(address.clone(), GOSSIP_ALPN);
        let replaced = within_close_bound("the first connection to the held peer", dialing)
            .await
            .unwrap();
        member.takes(replaced.clone()).await;
        neighbor_up_within_the_bound(&mut receiver, address.id).await;
        let dialing = member.endpoint.connect(address, GOSSIP_ALPN);
        let second = within_close_bound("the second connection to the held peer", dialing)
            .await
            .unwrap();
        within_close_bound("the peer to stand still", peer.held)
            .await
            .unwrap();

        let broadcasting = sender.broadcast(Bytes::from_static(THE_LAST_BROADCAST));
        within_close_bound("the broadcast to be taken up", broadcasting)
            .await
            .unwrap();
        yield_until("the broadcast is sent to the peer", || {
            member.gossip.metrics().msgs_data_sent.get() == 1
        })
        .await;
        member.takes(second).await;
        an_unused_connection_closes(&bystander, &member, topic).await;
        time_passes(PAST_THE_CUT_OF_THE_OLDER_SEND_LOOP).await;
        an_unused_connection_closes(&bystander, &member, topic).await;
        assert_eq!(
            replaced.close_reason(),
            None,
            "closed over an unacknowledged broadcast"
        );

        peer.release.send(()).unwrap();
        let taken = within_close_bound("the broadcast at the released peer", peer.taken)
            .await
            .unwrap();
        assert!(taken
            .windows(THE_LAST_BROADCAST.len())
            .any(|window| window == THE_LAST_BROADCAST));
        closed_within_the_bound("the replaced connection once acknowledged", &replaced).await;
    }

    #[tokio::test]
    #[traced_test]
    async fn connection_left_for_a_later_one_closes_though_the_peer_ends_no_stream() {
        let (relay_map, _relay) = relay_running().await;
        let rng =
            &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_PEER_THAT_ENDS_NO_STREAM_TEST);
        let topic: TopicId = blake3::hash(b"peer_that_ends_no_stream").into();
        let member = RunningMember::start(rng, relay_map.clone()).await;
        let (_sender, mut receiver) = member.subscribed(topic, vec![]).await.split();
        let peer = endpoint_online(rng, relay_map.clone()).await;
        let bystander = endpoint_online(rng, relay_map).await;
        let first = connected(&peer, &member.endpoint).await;
        let mut on_the_first =
            StreamUnderWay::begin(&first, peer.id(), member.endpoint.id(), topic).await;
        let made_with_the_first = connected(&peer, &member.endpoint).await;
        let _never_ended = stream_begun(&made_with_the_first, topic).await;

        time_passes(2 * NOTHING_UNDER_WAY_AFTER).await;
        an_unused_connection_closes(&bystander, &member, topic).await;
        assert_eq!(first.close_reason(), None);
        assert_eq!(made_with_the_first.close_reason(), None);

        let later = connected(&peer, &member.endpoint).await;
        let _never_ended_either = stream_begun(&later, topic).await;
        an_unused_connection_closes(&bystander, &member, topic).await;
        time_passes(MOST_OF_THE_SPAN).await;
        an_unused_connection_closes(&bystander, &member, topic).await;
        assert_eq!(made_with_the_first.close_reason(), None);
        on_the_first.send_the_rest().await;
        neighbor_up_within_the_bound(&mut receiver, peer.id()).await;

        time_passes(REST_OF_THE_SPAN).await;
        closed_within_the_bound("the silent one made with the first", &made_with_the_first).await;
        an_unused_connection_closes(&bystander, &member, topic).await;
        assert_eq!(first.close_reason(), None);

        time_passes(MOST_OF_THE_SPAN).await;
        closed_within_the_bound("the first, silent since its last message", &first).await;
        an_unused_connection_closes(&bystander, &member, topic).await;
        assert_eq!(later.close_reason(), None);
    }

    /// What is on the next stream of the connection until the peer ends it.
    async fn messages_until_the_stream_ends(connection: &Connection) -> Vec<ProtoMessage> {
        let largest = proto::Config::default().max_message_size;
        let reading = async {
            let mut stream = connection.accept_uni().await.unwrap();
            let mut buffer = bytes::BytesMut::new();
            let header = util::StreamHeader::read(&mut stream, &mut buffer, largest)
                .await
                .unwrap();
            let mut messages = Vec::new();
            while let Some(message) = util::read_frame(&mut stream, &mut buffer, largest)
                .await
                .unwrap()
            {
                messages.push(ProtoMessage {
                    topic: header.topic_id,
                    message,
                });
            }
            messages
        };
        within_close_bound("the member to end its stream", reading).await
    }

    /// Sends the member the message on a stream of its own and ends the stream.
    async fn told(connection: &Connection, message: &ProtoMessage) {
        let largest = proto::Config::default().max_message_size;
        let mut stream = stream_begun(connection, message.topic).await;
        let mut buffer = Vec::new();
        let writing = util::write_frame(&mut stream, &message.message, &mut buffer, largest);
        within_close_bound("a message to be written", writing)
            .await
            .unwrap();
        stream.finish().unwrap();
    }

    /// The word with which the peer leaves the topic, told to the member that asked it to join.
    fn leave_of(peer: EndpointId, member: EndpointId, topic: TopicId) -> ProtoMessage {
        let leaves = ProtoCommand::Quit;
        told_a_neighbor(peer, member, topic, leaves, |message| {
            message.message.is_disconnect()
        })
    }

    /// The broadcast of the peer that lists the member as its neighbor on the topic.
    fn broadcast_of(peer: EndpointId, member: EndpointId, topic: TopicId) -> ProtoMessage {
        let broadcasts = ProtoCommand::Broadcast(Bytes::from_static(b"a word"), Scope::Swarm);
        told_a_neighbor(peer, member, topic, broadcasts, |message| {
            matches!(message.message, proto::topic::Message::Gossip(_))
        })
    }

    /// The first message of the kind that the peer, asked by the member to join the topic, sends it at the command.
    fn told_a_neighbor(
        peer: EndpointId,
        member: EndpointId,
        topic: TopicId,
        command: ProtoCommand,
        is_of_the_kind: impl Fn(&ProtoMessage) -> bool,
    ) -> ProtoMessage {
        let mut state = proto::State::new(
            peer,
            Default::default(),
            Default::default(),
            StdRng::seed_from_u64(1),
        );
        let now = Instant::now();
        let joins = InEvent::Command(topic, ProtoCommand::Join(vec![]));
        state.handle(joins, now, None).for_each(drop);
        let asked = InEvent::RecvMessage(member, join_request_of(member, peer, topic));
        state.handle(asked, now, None).for_each(drop);
        let told = state
            .handle(InEvent::Command(topic, command), now, None)
            .find_map(|out_event| match out_event {
                OutEvent::SendMessage(_, message) if is_of_the_kind(&message) => Some(message),
                _ => None,
            });
        told.expect("a message to the member")
    }

    /// The shuffle that the origin starts on the topic, as the passer hands it on to the member.
    fn shuffle_handed_on(
        origin: &EndpointAddr,
        passer: EndpointId,
        member: EndpointId,
        topic: TopicId,
    ) -> ProtoMessage {
        let now = Instant::now();
        let state_of = |peer, address: AddrInfo| {
            let rng = StdRng::seed_from_u64(1);
            proto::State::new(peer, encode_peer_data(&address), Default::default(), rng)
        };
        let mut passing = state_of(passer, AddrInfo::default());
        let mut starting = state_of(origin.id, origin.clone().into());
        let joins = InEvent::Command(topic, ProtoCommand::Join(vec![]));
        passing.handle(joins, now, None).for_each(drop);
        for neighbor in [origin.id, member] {
            let joins = InEvent::RecvMessage(neighbor, join_request_of(neighbor, passer, topic));
            passing.handle(joins, now, None).for_each(drop);
        }
        let joins = InEvent::Command(topic, ProtoCommand::Join(vec![passer]));
        let mut due: Vec<Timer> = starting
            .handle(joins, now, None)
            .filter_map(|out_event| match out_event {
                OutEvent::ScheduleTimer(_, timer) => Some(timer),
                _ => None,
            })
            .collect();
        let joined = InEvent::RecvMessage(passer, join_request_of(passer, origin.id, topic));
        starting.handle(joined, now, None).for_each(drop);
        let shuffle = due.drain(..).find_map(|timer| {
            starting
                .handle(InEvent::TimerExpired(timer), now, None)
                .find_map(|out_event| match out_event {
                    OutEvent::SendMessage(to, message) if to == passer => Some(message),
                    _ => None,
                })
        });
        let shuffle = shuffle.expect("a shuffle from its origin");
        let handed_on = passing
            .handle(InEvent::RecvMessage(origin.id, shuffle), now, None)
            .find_map(|out_event| match out_event {
                OutEvent::SendMessage(to, message) if to == member => Some(message),
                _ => None,
            });
        handed_on.expect("a shuffle handed on to the member")
    }

    #[tokio::test]
    #[traced_test]
    async fn the_origin_of_a_shuffle_gets_the_answer_and_is_let_go_after_it() {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_SHUFFLE_ANSWER_TEST);
        let topic: TopicId = blake3::hash(b"shuffle_answer").into();
        let member = RunningMember::start(rng, relay_map.clone()).await;
        let _topic = member.subscribed(topic, vec![]).await;
        let passer = endpoint_online(rng, relay_map.clone()).await;
        let origin = endpoint_online(rng, relay_map).await;
        let shuffle = shuffle_handed_on(&origin.addr(), passer.id(), member.endpoint.id(), topic);
        let passed_over = connected(&passer, &member.endpoint).await;

        told(&passed_over, &shuffle).await;

        let answered_over = accepted_by(&origin).await;
        let answer = messages_until_the_stream_ends(&answered_over).await;
        assert_eq!(answer.len(), 1, "{answer:?}");
    }

    #[tokio::test]
    #[traced_test]
    async fn a_peer_first_dialed_in_vain_is_reached_later_and_told_nothing_that_waited_then() {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_DIAL_IN_VAIN_TEST);
        let topic: TopicId = blake3::hash(b"dial_in_vain").into();
        let member = RunningMember::start(rng, relay_map.clone()).await;
        let peer = endpoint_online(rng, relay_map).await;
        let (sender, _receiver) = member.subscribed(topic, vec![peer.id()]).await.split();
        let dials_failed = &member.gossip.metrics().actor_tick_dialer_failure;
        yield_until("the dial of a peer without an address fails", || {
            dials_failed.get() == 1
        })
        .await;

        let known = MemoryLookup::new();
        known.add_endpoint_info(peer.addr());
        member.endpoint.address_lookup().unwrap().add(known);
        let joining = sender.join_peers(vec![peer.id()]);
        within_close_bound("the second join to be taken up", joining)
            .await
            .unwrap();

        let connection = accepted_by(&peer).await;
        told(
            &connection,
            &leave_of(peer.id(), member.endpoint.id(), topic),
        )
        .await;
        let heard = messages_until_the_stream_ends(&connection).await;
        assert_eq!(heard.len(), 1, "{heard:?}");
    }

    #[tokio::test]
    #[traced_test]
    async fn a_peer_that_closed_its_connection_unanswered_is_dialed_anew() {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_UNANSWERED_JOIN_TEST);
        let topic: TopicId = blake3::hash(b"unanswered_join").into();
        let cancel = CancellationToken::new();
        let starting =
            Gossip::t_new_with_actor(rng, Default::default(), relay_map.clone(), &cancel);
        let (gossip, actor, _accepting) = within_close_bound("a gossip member to start", starting)
            .await
            .unwrap();
        let mut actor = ManualActorLoop::new(actor).await;
        let peer = endpoint_online(rng, relay_map).await;
        let known = MemoryLookup::new();
        known.add_endpoint_info(peer.addr());
        actor.endpoint.address_lookup().unwrap().add(known);
        let peer_id = peer.id();
        let accepting = task::spawn(async move { (accepted_by(&peer).await, peer) });
        let subscribing = task::spawn(async move { gossip.subscribe(topic, vec![peer_id]).await });
        actor
            .steps_until("the peer is connected", |actor| {
                !actor.connection_tasks.is_empty()
            })
            .await;
        let (sender, _receiver) = subscribing.await.unwrap().unwrap().split();
        let (unanswered, peer) = accepting.await.unwrap();
        unanswered.close(NEIGHBOR_CLOSE_CODE.into(), b"the peer closes");
        actor
            .steps_until("the closed connection is seen", |actor| {
                actor.connection_tasks.is_empty()
            })
            .await;

        let _accepting_anew = task::spawn(async move { accepted_by(&peer).await });
        sender.join_peers(vec![peer_id]).await.unwrap();

        actor
            .steps_until("the peer is connected anew", |actor| {
                !actor.connection_tasks.is_empty()
            })
            .await;
    }

    #[tokio::test]
    #[traced_test]
    async fn a_member_left_without_a_neighbor_is_the_neighbor_of_a_host_that_came_back_and_lists_it(
    ) {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_ONE_WAY_LINK_TEST);
        let topic: TopicId = blake3::hash(b"one_way_link").into();
        let member = RunningMember::start(rng, relay_map.clone()).await;
        let host = endpoint_online(rng, relay_map).await;
        let (member_id, host_id) = (member.endpoint.id(), host.id());
        let (_sender, mut receiver) = member.subscribed(topic, vec![]).await.split();
        let before = connected(&host, &member.endpoint).await;
        told(&before, &join_request_of(host_id, member_id, topic)).await;
        neighbor_up_within_the_bound(&mut receiver, host_id).await;
        told(&before, &leave_of(host_id, member_id, topic)).await;
        told_by_the_topic(&mut receiver, Event::NeighborDown(host_id)).await;

        let after = connected(&host, &member.endpoint).await;
        told(&after, &broadcast_of(host_id, member_id, topic)).await;

        neighbor_up_within_the_bound(&mut receiver, host_id).await;
    }

    #[tokio::test]
    #[traced_test]
    async fn a_dial_that_ends_after_its_peer_was_let_go_of_closes_its_connection() {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_DIAL_HELD_BACK_TEST);
        let topic: TopicId = blake3::hash(b"dial_held_back").into();
        let member = RunningMember::start(rng, relay_map.clone()).await;
        let peer = endpoint_online(rng, relay_map).await;
        let known = MemoryLookup::new();
        known.add_endpoint_info(peer.addr());
        member.endpoint.address_lookup().unwrap().add(known);
        let _topic = member.subscribed(topic, vec![peer.id()]).await;
        let held_back = within_close_bound("the member's dial", peer.accept())
            .await
            .unwrap();
        let peers_own = connected(&peer, &member.endpoint).await;
        let leave = leave_of(peer.id(), member.endpoint.id(), topic);
        told(&peers_own, &leave).await;
        messages_until_the_stream_ends(&peers_own).await;

        let dialed = within_close_bound("the member's dial to end", held_back)
            .await
            .unwrap();

        closed_within_the_bound("the connection of the dial held back", &dialed).await;
    }

    #[tokio::test]
    #[traced_test]
    async fn a_peer_asked_again_before_the_dial_to_it_ends_keeps_the_connection() {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_TOPIC_JOINED_AGAIN_TEST);
        let topic: TopicId = blake3::hash(b"topic_joined_again").into();
        let cancel = CancellationToken::new();
        let starting =
            Gossip::t_new_with_actor(rng, Default::default(), relay_map.clone(), &cancel);
        let (gossip, actor, _accepting) = within_close_bound("a gossip member to start", starting)
            .await
            .unwrap();
        let mut actor = ManualActorLoop::new(actor).await;
        let peer = endpoint_online(rng, relay_map).await;
        let known = MemoryLookup::new();
        known.add_endpoint_info(peer.addr());
        actor.endpoint.address_lookup().unwrap().add(known);
        let peer_id = peer.id();
        let subscribe = || {
            let gossip = gossip.clone();
            task::spawn(async move { gossip.subscribe(topic, vec![peer_id]).await })
        };
        let subscribing = subscribe();
        actor
            .steps_until("the peer is asked", |actor| {
                actor.peers.contains_key(&peer_id)
            })
            .await;
        drop(subscribing.await.unwrap().unwrap());
        actor
            .steps_until("the topic is left", |actor| actor.topics.is_empty())
            .await;

        let subscribing = subscribe();
        actor
            .steps_until("the topic is joined again", |actor| {
                !actor.topics.is_empty()
            })
            .await;
        let _topic = subscribing.await.unwrap().unwrap();
        let _accepting = task::spawn(async move { (accepted_by(&peer).await, peer) });
        actor
            .steps_until("the peer is connected", |actor| {
                !actor.connection_tasks.is_empty()
            })
            .await;

        let peer_state = actor.peers.get(&peer_id);
        assert!(
            matches!(peer_state, Some(PeerState::Active { .. })),
            "{peer_state:?}"
        );
    }

    /// The payload the member of the number broadcasts at the place among its broadcasts of the round.
    fn payload_of(member: usize, round: usize, place: usize) -> Bytes {
        Bytes::from(format!("{place} of member {member} in round {round}"))
    }

    /// Broadcasts the member's payloads of the round, and tells which of the others' payloads of the round it did not hear within the bound.
    async fn unheard_in_the_round(
        topic: &mut crate::api::GossipTopic,
        number: usize,
        round: usize,
        within: Duration,
    ) -> BTreeSet<Bytes> {
        for place in 0..BROADCASTS_OF_A_ROUND {
            let broadcasting = topic.broadcast(payload_of(number, round, place));
            within_close_bound("a broadcast of the round to be taken up", broadcasting)
                .await
                .unwrap();
        }
        let mut unheard: BTreeSet<Bytes> = (0..MEMBERS_SENDING_WHILE_REPLACED)
            .filter(|other| *other != number)
            .flat_map(|other| {
                (0..BROADCASTS_OF_A_ROUND).map(move |place| payload_of(other, round, place))
            })
            .collect();
        let hearing = async {
            while !unheard.is_empty() {
                if let Event::Received(message) = topic.next().await.unwrap().unwrap() {
                    unheard.remove(&message.content);
                }
            }
        };
        let _all_heard_or_the_bound = timeout(within, hearing).await;
        unheard
    }

    #[tokio::test]
    async fn ten_members_hear_every_broadcast_while_their_connections_are_replaced_and_closed() {
        let (relay_map, _relay) = relay_running().await;
        let rng = &mut rand::rngs::ChaCha12Rng::seed_from_u64(SEED_OF_THE_SENDING_MEMBERS_TEST);
        let topic: TopicId = blake3::hash(b"sending_members").into();
        let mut members = Vec::new();
        for _ in 0..MEMBERS_SENDING_WHILE_REPLACED {
            members.push(RunningMember::start(rng, relay_map.clone()).await);
        }
        let connect_every_pair = || async {
            let mut made = Vec::new();
            for to in 0..members.len() {
                for from in 0..to {
                    made.push(members[from].connected_anew(&members[to]).await);
                }
            }
            made
        };
        let mut made = connect_every_pair().await;
        let mut topics = Vec::new();
        for member in &members {
            let others = members
                .iter()
                .map(|other| other.endpoint.id())
                .filter(|other| *other != member.endpoint.id())
                .collect();
            topics.push(member.subscribed(topic, others).await);
        }
        let mut round = 0;
        let settling = async {
            loop {
                round += 1;
                let hearing: Vec<_> = topics
                    .iter_mut()
                    .enumerate()
                    .map(|(number, topic)| {
                        unheard_in_the_round(topic, number, round, A_SETTLED_ROUND_ENDS_WITHIN)
                    })
                    .collect();
                if hearing.join().await.iter().all(BTreeSet::is_empty) {
                    break;
                }
            }
        };
        let whole_round = "a whole round heard by the ten members before a connection was replaced";
        within_close_bound(whole_round, settling).await;

        let first_replaced_round = round + 1;
        for round in first_replaced_round..first_replaced_round + ROUNDS_OF_REPLACED_CONNECTIONS {
            let hearing: Vec<_> = topics
                .iter_mut()
                .enumerate()
                .map(|(number, topic)| unheard_in_the_round(topic, number, round, CLOSE_BOUND))
                .collect();
            let (newer, unheard) = (connect_every_pair(), hearing.join()).join().await;
            for (number, unheard) in unheard.iter().enumerate() {
                assert!(
                    unheard.is_empty(),
                    "member {number} never heard {unheard:?}"
                );
            }
            let replaced = std::mem::replace(&mut made, newer);
            let carried_a_message = |connection: &&Connection| {
                let stats = connection.stats();
                stats.frame_tx.stream + stats.frame_rx.stream > 0
            };
            for connection in replaced.iter().filter(carried_a_message) {
                closed_within_the_bound("a connection replaced in a round", connection).await;
            }
        }
    }
}
