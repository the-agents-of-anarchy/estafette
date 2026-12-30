use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use iroh::endpoint::{
    Closed, ClosedStream, Connection, ConnectionError, PathEvent, PathEventStream, ReadError,
    ReadToEndError, RecvStream, SendStream, VarInt, WeakConnectionHandle, WriteError,
};
use iroh::protocol::{AcceptError, ProtocolHandler};
use iroh::{EndpointId, TransportAddr};
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::{SetOnce, watch};
use tokio::time::Instant;

use super::endpoint::{
    BoundEndpoint, Close, CloseReason, ConnectionId, DIRECT_ALPN, Direction, Location,
    LocationKind, NodeEndpoint, PathChange, Protocol, QUIC_KEEP_ALIVE_INTERVAL, TransportRecord,
    is_refusal_of_a_leaving_session,
};
use crate::clock::{MonotonicClock, before_deadline, later_by, paused_for};
use crate::crypto::NetworkKeys;
use crate::errors::ErrorCode;
use crate::event::{DirectEvent, Event, ShortId, TransportEvent};
use crate::payload::{
    OpenError, ZERO_MAC, open_request, open_response, seal_request, seal_response,
};
use crate::peers::{admissible_introduction_handle, announced_sender_handle};
use crate::stream_items::{StreamExt, join_all};
use crate::transfer::{Envelope, Transfer, TransferKind};
use crate::wire::{
    self, EncodeError, IntroduceAck, MESSAGE_BODY_LIMIT_BYTES, Message, MessageAck, Nonce, Probe,
    ProbeAck, Request, Response, SentFile, Version, WIRE_LIMIT_BYTES,
};

const SERVER_READ_TIMEOUT: Duration = Duration::from_millis(10_000);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(5000);
/// How long a dial goes unanswered before its card is also looked for on this machine, and how long a connection that lost its last path waits for the next one.
const PATH_ANSWERED_WITHIN: Duration = Duration::from_millis(900);
pub(crate) const ACK_TIMEOUT: Duration = Duration::from_millis(10_000);
const PROBE_TIMEOUT: Duration = Duration::from_millis(3000);
const RESET_CODE_OVER_WIRE_LIMIT: u32 = 1;
const RESET_CODE_READ_TIMEOUT: u32 = 2;
const RESET_CODE_UNANSWERED: u32 = 3;
pub(crate) const SUPERSEDED_CONNECTION_CLOSE_CODE: u32 = 410;
pub(crate) const SUPERSEDED_CONNECTION_CLOSE_REASON: &[u8] = b"superseded";
const HEARING_SAMPLES_PER_KEEP_ALIVE: u32 = 2;
const UNANSWERED_KEEP_ALIVES_OF_A_GONE_PROCESS: u32 = 3;
/// How often the register reads what each held connection has heard.
pub(crate) const HEARING_SAMPLE_INTERVAL: Duration =
    match QUIC_KEEP_ALIVE_INTERVAL.checked_div(HEARING_SAMPLES_PER_KEEP_ALIVE) {
        Some(interval) => interval,
        None => QUIC_KEEP_ALIVE_INTERVAL,
    };
/// How long a connection hears nothing before it is taken for one of a process that no longer runs.
pub(crate) const GONE_PROCESS_SILENCE: Duration =
    QUIC_KEEP_ALIVE_INTERVAL.saturating_mul(UNANSWERED_KEEP_ALIVES_OF_A_GONE_PROCESS);

/// How many samples in a row, each taken late counting as one, a doubted connection hears nothing more in before its process is taken for gone: as many as a gone process's silence holds.
const SAMPLES_THAT_SETTLE_A_DOUBT: u32 =
    HEARING_SAMPLES_PER_KEEP_ALIVE.saturating_mul(UNANSWERED_KEEP_ALIVES_OF_A_GONE_PROCESS);

/// What the direct server needs from the node: its identity and state, and the effects of a received Message, file and Introduce.
pub trait DirectHost: Send + Sync + 'static {
    /// Whether the process is Stopping, so that Messages and files are refused and Probes and Introduces go unanswered.
    fn is_stopping(&self) -> bool;

    /// The card public key of this process, or none for a node that holds no card and so refuses every Message and file.
    fn own_card(&self) -> Option<wire::WirePublicKey>;

    /// Whether an inbox client is attached to this process.
    fn is_attached(&self) -> bool;

    /// Applies the Message rows of spec 3.8 to the sender, enqueues the validated message in the inbox, and returns whether an inbox client was attached as it was enqueued.
    fn receive_message(&self, sender: wire::WirePublicKey, message: Message) -> bool;

    /// Applies the Message rows of spec 3.8 to the sender, keeps the validated file and tells the inbox of it, and returns whether an inbox client is attached then, or why the file is not kept.
    fn receive_file(
        &self,
        sender: wire::WirePublicKey,
        file: SentFile,
    ) -> impl Future<Output = Result<bool, AckRefusal>> + Send;

    /// Whether a Message or a file of the id has arrived from the sender before, as far as this node remembers.
    fn has_arrived(&self, sender: wire::WirePublicKey, transfer: wire::MessageId) -> bool;

    /// Applies the Introduce rows of spec 3.8 to the sender and answers with this node's own introduction.
    fn receive_introduce(
        &self,
        sender: wire::WirePublicKey,
        introduce: wire::Introduce,
    ) -> IntroduceAck;
}

/// Every connection the endpoint's gate let through and has not seen close, of any protocol, dialed or accepted, by the card at its other end, and the monotonic clock that times their silence, the gate timeout, the server's read timeout and each request.
#[derive(Clone)]
pub struct HeldConnections {
    held: Arc<Mutex<HashMap<wire::WirePublicKey, CardConnections>>>,
    monotonic: MonotonicClock,
    transport: TransportRecord,
}

/// The connections held for one card.
#[derive(Default)]
struct CardConnections {
    connections: Vec<HeldConnection>,
}

impl CardConnections {
    /// The card's connection of the id, none once it has closed or was closed for a gone process.
    fn held_as(&mut self, connection_id: ConnectionId) -> Option<&mut HeldConnection> {
        self.connections
            .iter_mut()
            .find(|held_connection| held_connection.id == connection_id)
    }

    /// Samples at `now` what one of the card's connections has heard, and takes it out when that settles a doubt against it.
    fn sample_hearing(&mut self, connection_id: ConnectionId, now: Instant) -> Vec<Connection> {
        let is_found_gone = self
            .held_as(connection_id)
            .is_some_and(|held_connection| held_connection.sample_finds_it_gone(now));
        if is_found_gone {
            take_superseded(self, |held_connection| held_connection.id == connection_id)
        } else {
            Vec::new()
        }
    }

    /// Reads at `now` what each of the card's connections has heard.
    fn read_hearing(&mut self, now: Instant) {
        for held_connection in &mut self.connections {
            held_connection.read_hearing(now);
        }
    }
}

impl fmt::Debug for HeldConnections {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HeldConnections")
            .finish_non_exhaustive()
    }
}

impl HeldConnections {
    /// An empty register that reads the monotonic clock for each connection's silence, the gate and read timeouts and each request's duration, and records every connection it holds, each of their paths and each close to the transport record.
    #[must_use]
    pub fn new(monotonic: MonotonicClock, transport: TransportRecord) -> Self {
        Self {
            held: Arc::default(),
            monotonic,
            transport,
        }
    }

    /// What the work ends with, or none once the register's clock reads the span past the moment the wait is first polled.
    pub(super) async fn ended_within<Ended>(
        &self,
        span: Duration,
        work: impl Future<Output = Ended>,
    ) -> Option<Ended> {
        let deadline = later_by(self.monotonic.now(), span);
        before_deadline(&*self.monotonic, Some(deadline), work).await
    }

    /// Whether a connection of the card has heard its peer at the instant or later, by what has reached it until now.
    fn has_heard(&self, card: wire::WirePublicKey, since: Instant) -> bool {
        let now = self.monotonic.now();
        self.held().get_mut(&card).is_some_and(|of_card| {
            of_card.read_hearing(now);
            of_card
                .connections
                .iter()
                .any(|connection| connection.last_heard >= since)
        })
    }

    /// Ends once iroh has left the path a dial of the card goes to now, the selected one, told by the end of the path events of every connection open on it, after which iroh sends no dial there; never ends where none is open on it, nor where each ended in a way after which a dial there is still answered or no longer wanted.
    pub(super) fn path_left_of(
        &self,
        card: wire::WirePublicKey,
    ) -> impl Future<Output = ()> + Send + use<> {
        let ends: Vec<_> = self
            .held()
            .get(&card)
            .into_iter()
            .flat_map(|of_card| &of_card.connections)
            .filter_map(|held_connection| {
                let connection = held_connection.connection.upgrade()?;
                let is_open_on_it = connection.close_reason().is_none()
                    && connection.paths().iter().any(|path| path.is_selected());
                is_open_on_it.then(|| {
                    left_by(
                        connection.path_events(),
                        held_connection.connection.clone(),
                        held_connection.end.clone(),
                    )
                })
            })
            .collect();
        async move {
            if !join_all(ends).await.contains(&true) {
                std::future::pending::<()>().await;
            }
        }
    }

    /// Closes every connection to or from the card, of any protocol, whose process no longer runs, and keeps each one that is heard (spec 3.8, address lookup).
    pub(crate) fn close_silent_of(&self, card: wire::WirePublicKey) {
        self.close_silent_of_sparing(card, None);
    }

    /// Closes every connection to or from the card whose process no longer runs, but the one an Introduce arrived on (spec 3.8, address lookup).
    fn close_silent_others_of(&self, card: wire::WirePublicKey, arrived_on: &Connection) {
        self.close_silent_of_sparing(card, Some(ConnectionId::of(arrived_on)));
    }

    /// Closes every connection to or from the card that has heard nothing from its peer, by what has reached it until now, for as long as a gone process is silent, but the spared one, and doubts each one kept that may have been silent as long.
    fn close_silent_of_sparing(&self, card: wire::WirePublicKey, spared: Option<ConnectionId>) {
        let now = self.monotonic.now();
        let superseded = self
            .held()
            .get_mut(&card)
            .map(|of_card| {
                of_card.read_hearing(now);
                let superseded = take_superseded(of_card, |held_connection| {
                    Some(held_connection.id) != spared
                        && held_connection.is_from_a_gone_process(now)
                });
                for held_connection in &mut of_card.connections {
                    if Some(held_connection.id) != spared {
                        held_connection.doubt_if_perhaps_gone(now);
                    }
                }
                superseded
            })
            .unwrap_or_default();
        self.close_superseded(superseded);
    }

    /// Closes each connection as superseded by a newer one of its card, recording each close it writes.
    fn close_superseded(&self, connections: Vec<Connection>) {
        for connection in connections {
            self.record(|_transport| TransportEvent::ConnectionClosing {
                connection: ConnectionId::of(&connection),
                peer: ShortId::from(connection.remote_id()),
                code: SUPERSEDED_CONNECTION_CLOSE_CODE,
                reason: CloseReason::Superseded,
            });
            connection.close(
                VarInt::from_u32(SUPERSEDED_CONNECTION_CLOSE_CODE),
                SUPERSEDED_CONNECTION_CLOSE_REASON,
            );
        }
    }

    /// Hands the event, built against the transport record, to that record.
    pub(crate) fn record<Recorded: Into<Event>>(
        &self,
        event: impl FnOnce(&TransportRecord) -> Recorded,
    ) {
        self.transport.record(event(&self.transport));
    }

    /// The location of the address as this process's events file carries it.
    pub(crate) fn locate(&self, address: &TransportAddr) -> Location {
        self.transport.locate(address)
    }

    /// Holds a connection the gate just let through and follows what it hears until it closes, keeping it no more alive than its users do.
    pub(crate) fn hold(&self, connection: &Connection) {
        let card = wire::WirePublicKey::from(connection.remote_id());
        let held_at = self.monotonic.now();
        let held_connection = HeldConnection::heard_at(connection, held_at);
        let connection_id = held_connection.id;
        let weak = held_connection.connection.clone();
        let closed = weak.closed();
        let paths = connection.path_events();
        self.record(|_transport| TransportEvent::ConnectionOpened {
            connection: connection_id,
            peer: ShortId::from(connection.remote_id()),
            direction: Direction::of(connection.side()),
            protocol: Protocol::of(connection.alpn()),
        });
        self.record_paths_open_at_hold(connection);
        self.add(card, held_connection);
        tokio::spawn(self.clone().follow_hearing(
            card,
            connection_id,
            weak,
            closed,
            paths,
            held_at,
        ));
    }

    /// Adds the connection under its card, forgetting every card left with no connection.
    fn add(&self, card: wire::WirePublicKey, held_connection: HeldConnection) {
        let mut held = self.held();
        held.retain(|_, of_card| !of_card.connections.is_empty());
        held.entry(card)
            .or_default()
            .connections
            .push(held_connection);
    }

    /// Samples what the connection to or from the card has heard each time the clock reads one hearing sample interval past its last reading, the hold's first, and records each change of its paths, a change already reported before the close included, until it closes, then records the close and forgets it.
    async fn follow_hearing(
        self,
        card: wire::WirePublicKey,
        connection_id: ConnectionId,
        connection: WeakConnectionHandle,
        closed: impl Future<Output = Option<Closed>>,
        mut paths: PathEventStream,
        held_at: Instant,
    ) {
        tokio::pin!(closed);
        let mut last_read = held_at;
        let ended = loop {
            let sample_due = later_by(last_read, HEARING_SAMPLE_INTERVAL);
            tokio::select! {
                biased;
                Some(change) = paths.next() => self.record_path_change(connection_id, &connection, change),
                ended = &mut closed => break ended,
                () = self.monotonic.reached(sample_due) => {
                    last_read = self.monotonic.now();
                    self.sample_hearing_of(card, connection_id, last_read);
                }
            }
        };
        if let Some(ended) = ended {
            self.record(|_transport| TransportEvent::ConnectionClosed {
                connection: connection_id,
                close: Close::of(&ended.reason),
            });
        }
        self.forget(card, connection_id);
    }

    /// Records each path the connection opened before the register held it, and the one selected among them, since the path events it follows from then on omit them.
    fn record_paths_open_at_hold(&self, connection: &Connection) {
        for path in connection.paths().iter() {
            let changes: &[PathChange] = if path.is_selected() {
                &[PathChange::Opened, PathChange::Selected]
            } else {
                &[PathChange::Opened]
            };
            for change in changes {
                self.record(|transport| TransportEvent::PathChanged {
                    connection: ConnectionId::of(connection),
                    change: *change,
                    path: path.id(),
                    location: transport.locate(path.remote_addr()),
                    round_trip_ms: Some(milliseconds_of(path.rtt())),
                });
            }
        }
    }

    /// Records a change of one of the connection's paths with where the path leads and its round-trip time, or the count iroh lost, and nothing for a path event this build cannot read.
    fn record_path_change(
        &self,
        connection_id: ConnectionId,
        connection: &WeakConnectionHandle,
        change: PathEvent,
    ) {
        let live_round_trip = |path| {
            connection
                .upgrade()
                .and_then(|live| live.rtt(path))
                .map(milliseconds_of)
        };
        let (change, path, remote_addr, round_trip_ms) = match change {
            PathEvent::Opened {
                id, remote_addr, ..
            } => (PathChange::Opened, id, remote_addr, live_round_trip(id)),
            PathEvent::Selected {
                id, remote_addr, ..
            } => (PathChange::Selected, id, remote_addr, live_round_trip(id)),
            PathEvent::Closed {
                id,
                remote_addr,
                last_stats,
                ..
            } => (
                PathChange::Closed,
                id,
                remote_addr,
                Some(milliseconds_of(last_stats.rtt)),
            ),
            PathEvent::Lagged { missed, .. } => {
                return self.record(|_transport| path_events_missed(connection_id, missed));
            }
            _ => return,
        };
        self.record(|transport| TransportEvent::PathChanged {
            connection: connection_id,
            change,
            path,
            location: transport.locate(&remote_addr),
            round_trip_ms,
        });
    }

    /// Samples at `now` what the connection to or from the card has heard, and closes it when that settles a doubt against it.
    fn sample_hearing_of(
        &self,
        card: wire::WirePublicKey,
        connection_id: ConnectionId,
        now: Instant,
    ) {
        let superseded = self
            .held()
            .get_mut(&card)
            .map(|of_card| of_card.sample_hearing(connection_id, now))
            .unwrap_or_default();
        self.close_superseded(superseded);
    }

    /// Why this side ends the connection, as it says from now on, and nothing for one the register does not hold.
    fn end_of(&self, connection: &Connection) -> ToldEnd {
        self.held()
            .get_mut(&wire::WirePublicKey::from(connection.remote_id()))
            .and_then(|of_card| of_card.held_as(ConnectionId::of(connection)))
            .map(|held_connection| held_connection.end.clone())
            .unwrap_or_default()
    }

    /// Says why this side ends the connection, unless the register holds it no more.
    fn say_the_end_of(&self, connection: &Connection, why: EndedFor) {
        if let Some(held_connection) = self
            .held()
            .get_mut(&wire::WirePublicKey::from(connection.remote_id()))
            .and_then(|of_card| of_card.held_as(ConnectionId::of(connection)))
        {
            held_connection.say_its_end(why);
        }
    }

    /// Says why this side is about to end every connection.
    fn say_the_end_of_all(&self, why: EndedFor) {
        for held_connection in self
            .held()
            .values()
            .flat_map(|of_card| &of_card.connections)
        {
            held_connection.say_its_end(why);
        }
    }

    /// Forgets a connection to or from the card that has closed.
    fn forget(&self, card: wire::WirePublicKey, connection_id: ConnectionId) {
        if let Some(of_card) = self.held().get_mut(&card) {
            of_card
                .connections
                .retain(|held_connection| held_connection.id != connection_id);
        }
    }

    /// The register, locked for one change.
    fn held(&self) -> MutexGuard<'_, HashMap<wire::WirePublicKey, CardConnections>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Why this side ends a connection to a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndedFor {
    /// The process at its other end is gone.
    GoneProcess,
    /// A request over it failed or was refused.
    FailedRequest,
    /// The Probe that alone used it has ended.
    EndedProbe,
    /// The card spoke, by a Presence or an Introduce that was taken, its address the same or not, or it left, and the connection's slot was emptied.
    CardsWord,
    /// A rebind closes the endpoint.
    Rebind,
    /// This session stops.
    Stop,
    /// This session leaves to a later one of its key.
    LaterSession,
}

impl EndedFor {
    /// Whether a dial that went to the connection's path may wait there for nobody, so that another is begun beside it: not at a card's word, whose connection closes only once every request on it was answered, nor where this side soon has no use for a dial.
    const fn may_leave_a_dial_unanswered(self) -> bool {
        match self {
            Self::GoneProcess | Self::FailedRequest | Self::EndedProbe => true,
            Self::CardsWord | Self::Rebind | Self::Stop | Self::LaterSession => false,
        }
    }

    /// Whether it ends every connection of the endpoint, so that whatever a request over one ends with meanwhile is no other reason.
    const fn is_the_whole_endpoints(self) -> bool {
        match self {
            Self::Rebind | Self::Stop | Self::LaterSession => true,
            Self::GoneProcess | Self::FailedRequest | Self::EndedProbe | Self::CardsWord => false,
        }
    }
}

/// Why this side ends a connection, as its register says, and none as long as it has said nothing.
#[derive(Debug, Clone, Default)]
struct ToldEnd(Arc<Mutex<Option<EndedFor>>>);

impl ToldEnd {
    /// Why this side ends the connection, as far as it said.
    fn told(&self) -> Option<EndedFor> {
        *self.reason()
    }

    /// The reason, locked for one reading or one change.
    fn reason(&self) -> MutexGuard<'_, Option<EndedFor>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Waits until iroh has left the path of the connection, told by the end of its path events, and says whether a dial that went there may wait for nobody, as at every end but one that this side makes for a reason of its own.
async fn left_by(
    path_events: PathEventStream,
    connection: WeakConnectionHandle,
    this_sides_end: ToldEnd,
) -> bool {
    let closed = connection.closed();
    path_events.for_each(drop).await;
    let ended_by_this_side = closed
        .await
        .is_some_and(|closed| matches!(closed.reason, ConnectionError::LocallyClosed));
    !ended_by_this_side
        || this_sides_end
            .told()
            .is_none_or(EndedFor::may_leave_a_dial_unanswered)
}

/// Whether the process at the other end of a connection still runs, where its last datagram may have come before its end: undoubted, doubted from the next sample on, silent for some samples since the count one of them read, or found gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Doubt {
    None,
    Raised,
    Silent { datagrams: u64, samples: u32 },
    Settled,
}

impl Doubt {
    /// The doubt after a sample that read the count: one just raised begins its silence there, since what came before the doubt may be counted only now, and any further datagram ends it.
    const fn after_a_sample(self, count: u64) -> Self {
        match self {
            Self::None => Self::None,
            Self::Raised => Self::Silent {
                datagrams: count,
                samples: 0,
            },
            Self::Silent { datagrams, .. } if datagrams != count => Self::None,
            Self::Silent { samples, .. }
                if samples.saturating_add(1) >= SAMPLES_THAT_SETTLE_A_DOUBT =>
            {
                Self::Settled
            }
            Self::Silent { datagrams, samples } => Self::Silent {
                datagrams,
                samples: samples.saturating_add(1),
            },
            Self::Settled => Self::Settled,
        }
    }
}

/// A connection the gate let through, held weakly, with the count of datagrams it had received when that count last moved, when its last two samples were taken, when the count was seen to move and the sample its last datagram surely came after, how far its process is doubted, and why this side ended it.
#[derive(Debug)]
struct HeldConnection {
    connection: WeakConnectionHandle,
    id: ConnectionId,
    datagrams_heard: u64,
    last_sampled: Instant,
    sampled_before_last: Instant,
    last_heard: Instant,
    heard_after: Instant,
    doubt: Doubt,
    end: ToldEnd,
}

impl HeldConnection {
    /// The connection, held by its id and a weak handle of its own, taken as heard from its peer at `now`.
    fn heard_at(connection: &Connection, now: Instant) -> Self {
        Self {
            connection: connection.weak_handle(),
            id: ConnectionId::of(connection),
            datagrams_heard: connection.stats().udp_rx.datagrams,
            last_sampled: now,
            sampled_before_last: now,
            last_heard: now,
            heard_after: now,
            doubt: Doubt::None,
            end: ToldEnd::default(),
        }
    }

    /// Says why this side ends the connection, the last reason said counting but after one of the whole endpoint; the one place that says it, which nobody reaches but under the register's lock.
    fn say_its_end(&self, why: EndedFor) {
        let mut reason = self.end.reason();
        if !reason.is_some_and(EndedFor::is_the_whole_endpoints) {
            *reason = Some(why);
        }
    }

    /// Reads the connection's count of received datagrams, and when it moved since it was last read takes `now` as the last time the peer was heard, and the sample before the last as the one its datagram surely came after, since a sample right after a pause can come before what arrived in it is counted.
    fn read_hearing(&mut self, now: Instant) {
        let Some(live) = self.connection.upgrade() else {
            return;
        };
        let datagrams = live.stats().udp_rx.datagrams;
        if datagrams != self.datagrams_heard {
            self.datagrams_heard = datagrams;
            self.last_heard = now;
            self.heard_after = self.sampled_before_last;
        }
    }

    /// Doubts whether the peer's process still runs, unless it is doubted already, when its last datagram may have come as long ago as a gone process is silent.
    fn doubt_if_perhaps_gone(&mut self, now: Instant) {
        if self.doubt == Doubt::None
            && now.saturating_duration_since(self.heard_after) >= GONE_PROCESS_SILENCE
        {
            self.doubt = Doubt::Raised;
        }
    }

    /// Samples at `now` what the connection has heard, the only reading a later doubt counts back to, and tells whether that settles a doubt against the peer's process.
    fn sample_finds_it_gone(&mut self, now: Instant) -> bool {
        self.read_hearing(now);
        self.sampled_before_last = std::mem::replace(&mut self.last_sampled, now);
        self.doubt = self.doubt.after_a_sample(self.datagrams_heard);
        self.doubt == Doubt::Settled
    }

    /// Whether the peer has been silent on the connection for the gone-process silence.
    fn is_from_a_gone_process(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_heard) >= GONE_PROCESS_SILENCE
    }
}

/// Takes out the card's connections found to be from a gone process, telling the request under way on each.
fn take_superseded(
    of_card: &mut CardConnections,
    is_superseded: impl Fn(&HeldConnection) -> bool,
) -> Vec<Connection> {
    of_card
        .connections
        .extract_if(.., |held_connection| is_superseded(held_connection))
        .inspect(|held_connection| held_connection.say_its_end(EndedFor::GoneProcess))
        .filter_map(|held_connection| held_connection.connection.upgrade())
        .collect()
}

/// The kind of a direct request and, for one that carries something, which transfer it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestSummary {
    Transfer(TransferSummary),
    Probe,
    Introduce,
}

/// One try of a transfer: whether a message or a file, its id, the bytes it carries, and whether it is the second under that id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferSummary {
    pub kind: TransferKind,
    pub id: wire::MessageId,
    pub bytes: usize,
    pub is_second_try: bool,
}

impl TransferSummary {
    /// The first try of the transfer with the envelope.
    const fn first_try_of(envelope: Envelope<'_>) -> Self {
        Self {
            kind: envelope.kind,
            id: envelope.id,
            bytes: envelope.bytes,
            is_second_try: false,
        }
    }
}

impl RequestSummary {
    /// The kind of a request that arrived and which transfer it is, a second try where one of its id has arrived before.
    fn of_arrived(
        request: &Request,
        has_arrived_before: impl FnOnce(wire::MessageId) -> bool,
    ) -> Self {
        let envelope = match request {
            Request::Message(message) => Envelope::from(message),
            Request::File(file) => Envelope::from(file),
            Request::Probe(_) => return Self::Probe,
            Request::Introduce(_) => return Self::Introduce,
        };
        Self::Transfer(TransferSummary {
            is_second_try: has_arrived_before(envelope.id),
            ..TransferSummary::first_try_of(envelope)
        })
    }
}

/// Whether a request rode the connection the client held or one it dialed for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionSource {
    Held,
    Dialed,
}

/// Declares the refusals of an acknowledgement, each with the word it is written as, so that every one that is written is read too.
macro_rules! declared_refusals {
    ($($refusal:ident => $word:expr),+ $(,)?) => {
        /// Why an acknowledgement of estafette refuses a Message or a file.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum AckRefusal {
            $($refusal),+
        }

        impl AckRefusal {
            /// The refusal that the reason of an acknowledgement names, none for a reason that estafette does not write.
            pub(crate) fn of(reason: Option<&str>) -> Option<Self> {
                [$(Self::$refusal),+]
                    .into_iter()
                    .find(|refusal| reason == Some(refusal.word()))
            }

            /// The word an acknowledgement and the events file write the refusal as.
            pub(crate) const fn word(self) -> &'static str {
                match self {
                    $(Self::$refusal => $word),+
                }
            }
        }
    };
}

declared_refusals! {
    TooLarge => ErrorCode::TooLarge.code(),
    Refused => ErrorCode::Refused.code(),
    NotWritten => "not_written",
}

/// How a request this node sent ended: acknowledged, acknowledged as a refused Message or file, with why where estafette writes that reason, or failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SentOutcome {
    Acknowledged,
    Refused(Option<AckRefusal>),
    Failed(DirectError),
}

impl SentOutcome {
    /// The outcome a Message acknowledgement reports.
    fn of_message_ack(ack: &MessageAck) -> Self {
        if ack.accepted {
            Self::Acknowledged
        } else {
            Self::Refused(AckRefusal::of(ack.reason.as_deref()))
        }
    }
}

/// How a request this node served ended: answered, answered as a refused Message or file, with why where estafette writes that reason, or left unanswered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServedOutcome {
    Answered,
    Refused(Option<AckRefusal>),
    Unanswered(StreamEnd),
}

impl ServedOutcome {
    /// The outcome of answering with the response.
    fn of(response: &Response) -> Self {
        match response {
            Response::MessageAck(ack) if !ack.accepted => {
                Self::Refused(AckRefusal::of(ack.reason.as_deref()))
            }
            Response::MessageAck(_) | Response::ProbeAck(_) | Response::IntroduceAck(_) => {
                Self::Answered
            }
        }
    }
}

/// A request this node sent, and how long it took on the register's monotonic clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SentRequest {
    /// The request went over a connection: which, to whom, over which connection and by which way, and how it ended.
    OverAConnection {
        request: RequestSummary,
        peer: ShortId,
        connection: ConnectionId,
        source: ConnectionSource,
        way: Option<LocationKind>,
        outcome: SentOutcome,
        elapsed_ms: u64,
    },
    /// The request was never sent, since it did not seal or no connection to the peer was in hand.
    NeverConnected {
        request: RequestSummary,
        peer: ShortId,
        failure: DirectError,
        elapsed_ms: u64,
    },
}

/// A request this node served, from whom, on which connection, and how long it took on the register's monotonic clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServedRequest {
    /// The stream ended before its request opened, so no kind is known.
    Unopened {
        peer: ShortId,
        connection: ConnectionId,
        end: StreamEnd,
        elapsed_ms: u64,
    },
    /// The request opened: which, by which way it came, and how it ended.
    Opened {
        request: RequestSummary,
        peer: ShortId,
        connection: ConnectionId,
        way: Option<LocationKind>,
        outcome: ServedOutcome,
        elapsed_ms: u64,
    },
}

/// The record of the connection's path events lost before they were read, as many as iroh counted.
const fn path_events_missed(connection: ConnectionId, missed: u64) -> TransportEvent {
    TransportEvent::PathEventsMissed { connection, missed }
}

/// The whole milliseconds of a span, saturating past `u64::MAX`.
fn milliseconds_of(span: Duration) -> u64 {
    u64::try_from(span.as_millis()).unwrap_or(u64::MAX)
}

/// The timeouts of the direct client, in the units of spec 3.14.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientTimeouts {
    pub connect: Duration,
    pub ack: Duration,
    pub probe: Duration,
}

impl ClientTimeouts {
    /// The connect, acknowledgement and probe timeouts the limits table of spec 3.14 names.
    pub const SPEC: Self = Self {
        connect: CONNECT_TIMEOUT,
        ack: ACK_TIMEOUT,
        probe: PROBE_TIMEOUT,
    };
}

/// When a request's acknowledgement is due, which also bounds how long getting a connection may take.
#[derive(Debug, Clone, Copy)]
enum AckDue {
    /// Within the timeout from the moment a connection is in hand, after getting it within the connect timeout (spec 3.10, steps 4 and 5).
    FromTheConnection(Duration),
    /// Within the timeout from the call, getting the connection included (spec 3.6: a probe fails when no valid `ProbeAck` arrives within the probe timeout, for any reason).
    FromTheCall(Duration),
}

impl AckDue {
    /// When getting a connection for a request called at `called` is due, never later than the connect timeout allows, none past the clock's reach.
    fn connection_due(self, called: Instant, connect_timeout: Duration) -> Option<Instant> {
        let connection_timeout = match self {
            Self::FromTheConnection(_) => connect_timeout,
            Self::FromTheCall(ack_timeout) => ack_timeout.min(connect_timeout),
        };
        called.checked_add(connection_timeout)
    }

    /// When the acknowledgement of a request called at `called`, holding its connection since `connected`, is due, none past the clock's reach.
    fn ack_due(self, called: Instant, connected: Instant) -> Option<Instant> {
        match self {
            Self::FromTheConnection(ack_timeout) => connected.checked_add(ack_timeout),
            Self::FromTheCall(ack_timeout) => called.checked_add(ack_timeout),
        }
    }
}

/// Why a direct request did not return its valid acknowledgement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectError {
    /// No connection to the peer was in hand, or the one in hand ended before the request had left whole.
    Unreachable,
    /// The connection ended once the request had left whole, before the acknowledgement came.
    AnswerLost,
    Timeout,
    Refused,
    UnsealableRequest(EncodeError),
    InvalidAck(OpenError),
    OversizedAck,
    UnexpectedAck,
    MessageAckIdMismatch,
    ProbeNonceMismatch,
}

impl fmt::Display for DirectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable => formatter.write_str("the peer could not be reached"),
            Self::AnswerLost => {
                formatter.write_str("the connection ended before the peer acknowledged")
            }
            Self::Timeout => formatter.write_str("the peer did not acknowledge in time"),
            Self::Refused => formatter.write_str("the peer reset the stream"),
            Self::UnsealableRequest(source) => {
                write!(formatter, "the request does not encode: {source}")
            }
            Self::InvalidAck(source) => {
                write!(formatter, "the acknowledgement is not valid: {source}")
            }
            Self::OversizedAck => {
                write!(
                    formatter,
                    "the acknowledgement is past the wire limit of {WIRE_LIMIT_BYTES} bytes"
                )
            }
            Self::UnexpectedAck => {
                formatter.write_str("the acknowledgement answers another kind of request")
            }
            Self::MessageAckIdMismatch => {
                formatter.write_str("the message acknowledgement carries another message id")
            }
            Self::ProbeNonceMismatch => {
                formatter.write_str("the probe acknowledgement carries another nonce")
            }
        }
    }
}

impl std::error::Error for DirectError {}

/// The server half of the direct protocol, served on the connections the router hands it.
pub struct DirectServer<H> {
    shared: Arc<ServerState<H>>,
}

/// What the server shares across streams: the network keys, the endpoint's register of held connections, and the host.
struct ServerState<H> {
    keys: NetworkKeys,
    register: HeldConnections,
    host: H,
}

impl<H: DirectHost> DirectServer<H> {
    /// Builds the server over the host on the endpoint it serves, answering under the network keys, closing connections through the endpoint's own register, and waiting the server read timeout of spec 3.14 for each request.
    pub fn new(keys: NetworkKeys, host: H, endpoint: &NodeEndpoint) -> Self {
        Self {
            shared: Arc::new(ServerState {
                keys,
                register: endpoint.held_connections(),
                host,
            }),
        }
    }
}

impl<H> fmt::Debug for DirectServer<H> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DirectServer")
            .finish_non_exhaustive()
    }
}

impl<H: DirectHost> ProtocolHandler for DirectServer<H> {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let sender = wire::WirePublicKey::from(connection.remote_id());
        while let Ok((send, recv)) = connection.accept_bi().await {
            let shared = Arc::clone(&self.shared);
            let arrived_on = connection.clone();
            tokio::spawn(async move {
                shared.serve_stream(sender, &arrived_on, send, recv).await;
            });
        }
        Ok(())
    }
}

/// Why the server ended a stream without its response: a reset with its code, or a peer already gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamEnd {
    OverWireLimit,
    ReadTimeout,
    Unanswered,
    PeerGone,
}

impl StreamEnd {
    /// The code the stream is reset with, or none when the peer is gone.
    const fn reset_code(self) -> Option<VarInt> {
        match self {
            Self::OverWireLimit => Some(VarInt::from_u32(RESET_CODE_OVER_WIRE_LIMIT)),
            Self::ReadTimeout => Some(VarInt::from_u32(RESET_CODE_READ_TIMEOUT)),
            Self::Unanswered => Some(VarInt::from_u32(RESET_CODE_UNANSWERED)),
            Self::PeerGone => None,
        }
    }
}

impl From<ReadError> for StreamEnd {
    fn from(_failure: ReadError) -> Self {
        Self::PeerGone
    }
}

impl From<WriteError> for StreamEnd {
    fn from(_failure: WriteError) -> Self {
        Self::PeerGone
    }
}

impl From<ClosedStream> for StreamEnd {
    fn from(_failure: ClosedStream) -> Self {
        Self::PeerGone
    }
}

impl<H: DirectHost> ServerState<H> {
    /// Answers the one request on the stream, or resets the stream when no answer is due, and records the request served with how it ended.
    async fn serve_stream(
        &self,
        sender: wire::WirePublicKey,
        arrived_on: &Connection,
        mut send: SendStream,
        recv: RecvStream,
    ) {
        let started = self.register.monotonic.now();
        let answered = self
            .answer_stream(sender, arrived_on, &mut send, recv)
            .await;
        if let Err(end) | Ok((_, _, ServedOutcome::Unanswered(end))) = answered
            && let Some(code) = end.reset_code()
        {
            match send.reset(code) {
                Ok(()) | Err(ClosedStream { .. }) => {}
            }
        }
        let elapsed_ms = milliseconds_of(
            self.register
                .monotonic
                .now()
                .saturating_duration_since(started),
        );
        let peer = ShortId::from(arrived_on.remote_id());
        let connection = ConnectionId::of(arrived_on);
        self.register.record(|_transport| {
            DirectEvent::RequestServed(match answered {
                Err(end) => ServedRequest::Unopened {
                    peer,
                    connection,
                    end,
                    elapsed_ms,
                },
                Ok((request, way, outcome)) => ServedRequest::Opened {
                    request,
                    peer,
                    connection,
                    way,
                    outcome,
                    elapsed_ms,
                },
            })
        });
    }

    /// Reads and opens the request, writes the response and finishes the send side, and says which request it was, by which way it came and how the stream ended once it opened, or how the stream ended before.
    async fn answer_stream(
        &self,
        sender: wire::WirePublicKey,
        arrived_on: &Connection,
        send: &mut SendStream,
        mut recv: RecvStream,
    ) -> Result<(RequestSummary, Option<LocationKind>, ServedOutcome), StreamEnd> {
        let request = self
            .read_request(&mut recv)
            .await
            .and_then(|request_bytes| {
                open_request(&self.keys, &request_bytes).map_err(|_failure| StreamEnd::Unanswered)
            })?;
        let way = way_of(arrived_on);
        let summary = RequestSummary::of_arrived(&request, |transfer| {
            self.host.has_arrived(sender, transfer)
        });
        let answered = async {
            let response = self.answer(sender, arrived_on, request).await?;
            let outcome = ServedOutcome::of(&response);
            let response_bytes =
                seal_response(&self.keys, response).map_err(|_failure| StreamEnd::Unanswered)?;
            send.write_all(&response_bytes).await?;
            send.finish()?;
            Ok::<_, StreamEnd>(outcome)
        }
        .await;
        let outcome = answered.unwrap_or_else(ServedOutcome::Unanswered);
        Ok((summary, way, outcome))
    }

    /// Reads the whole request within the wire limit and the read timeout.
    async fn read_request(&self, recv: &mut RecvStream) -> Result<Vec<u8>, StreamEnd> {
        let read_due = self
            .register
            .monotonic
            .now()
            .checked_add(SERVER_READ_TIMEOUT);
        match before_deadline(
            &*self.register.monotonic,
            read_due,
            recv.read_to_end(WIRE_LIMIT_BYTES),
        )
        .await
        {
            None => Err(StreamEnd::ReadTimeout),
            Some(Err(ReadToEndError::TooLong)) => Err(StreamEnd::OverWireLimit),
            Some(Err(ReadToEndError::Read(failure))) => Err(failure.into()),
            Some(Ok(bytes)) => Ok(bytes),
        }
    }

    /// The response to a validated request, or none while the process is stopping and the request is a Probe or an Introduce, or for an Introduce the node would drop, before any connection of its sender is closed.
    async fn answer(
        &self,
        sender: wire::WirePublicKey,
        arrived_on: &Connection,
        request: Request,
    ) -> Result<Response, StreamEnd> {
        match request {
            Request::Message(message) => Ok(Response::MessageAck(
                self.answer_transfer(sender, Transfer::Message(message))
                    .await,
            )),
            Request::File(file) => Ok(Response::MessageAck(
                self.answer_transfer(sender, Transfer::File(file)).await,
            )),
            Request::Probe(_) | Request::Introduce(_) if self.host.is_stopping() => {
                Err(StreamEnd::Unanswered)
            }
            Request::Introduce(introduce)
                if admissible_introduction_handle(
                    introduce.handle.as_deref(),
                    &introduce.public,
                )
                .is_err() =>
            {
                Err(StreamEnd::Unanswered)
            }
            Request::Probe(probe) => Ok(Response::ProbeAck(self.answer_probe(&probe))),
            Request::Introduce(introduce) => {
                self.register.close_silent_others_of(sender, arrived_on);
                Ok(Response::IntroduceAck(
                    self.host.receive_introduce(sender, introduce),
                ))
            }
        }
    }

    /// Echoes the probe's nonce with this process's attached state.
    fn answer_probe(&self, probe: &Probe) -> ProbeAck {
        ProbeAck {
            v: Version::CURRENT,
            nonce: probe.nonce,
            attached: self.host.is_attached(),
            mac: ZERO_MAC,
        }
    }

    /// Hands the node the message or the file when it is acceptable and acknowledges it, accepted or with the reason it was not, carrying the attached state its delivery read.
    async fn answer_transfer(&self, sender: wire::WirePublicKey, transfer: Transfer) -> MessageAck {
        let envelope = transfer.envelope();
        let id = envelope.id;
        let refusal = judge_transfer(self.host.own_card(), self.host.is_stopping(), envelope);
        let taken = match (refusal, transfer) {
            (Some(refusal), _) => Err(refusal),
            (None, Transfer::Message(message)) => Ok(self.host.receive_message(sender, message)),
            (None, Transfer::File(file)) => self.host.receive_file(sender, file).await,
        };
        MessageAck {
            v: Version::CURRENT,
            id,
            accepted: taken.is_ok(),
            attached: taken.unwrap_or_else(|_refusal| self.host.is_attached()),
            reason: taken.err().map(|refusal| refusal.word().to_owned()),
        }
    }
}

/// Why a received Message or file is refused by the checks of spec 3.6 steps 3 and 4, or by the node's drop of one whose announced handle does not match (spec 3.1), or none when it is acceptable.
fn judge_transfer(
    own_card: Option<wire::WirePublicKey>,
    is_stopping: bool,
    envelope: Envelope<'_>,
) -> Option<AckRefusal> {
    if own_card != Some(envelope.to) || is_stopping {
        Some(AckRefusal::Refused)
    } else if envelope.bytes > MESSAGE_BODY_LIMIT_BYTES {
        Some(AckRefusal::TooLarge)
    } else if announced_sender_handle(envelope).is_none() {
        Some(AckRefusal::Refused)
    } else {
        None
    }
}

/// How long a connection stays held for its peer's next request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stay {
    /// Until it closes.
    PastItsRequest,
    /// Until a Probe over it has ended, since Probes alone have used it.
    WithItsProbe,
}

impl Stay {
    /// How long a connection stays that the question has dialed.
    const fn of(question: &Question<'_>) -> Self {
        match question {
            Question::Probe(_nonce) => Self::WithItsProbe,
            Question::Introduce(_compose) => Self::PastItsRequest,
        }
    }
}

/// The connection a peer's slot holds, and how long it stays there.
#[derive(Debug)]
struct SlotConnection {
    connection: Connection,
    stay: Stay,
}

impl SlotConnection {
    /// The connection for a request whose own dial would stay as told, which keeps it where a request before it did not.
    fn taken_for(&mut self, stay: Stay) -> Connection {
        if stay == Stay::PastItsRequest {
            self.stay = stay;
        }
        self.connection.clone()
    }
}

/// The connection held for one peer, which a request or a stop takes out without a wait, and the lock that peer is dialed under, one dial at a time.
#[derive(Default)]
struct PeerSlot {
    connection: Mutex<Option<SlotConnection>>,
    dialing: AsyncMutex<()>,
}

impl PeerSlot {
    /// The slot, locked against every other dial of its peer.
    async fn lock_dialing(&self) -> LockedSlot<'_> {
        LockedSlot {
            slot: self,
            _dialing: self.dialing.lock().await,
        }
    }

    /// The connection held, none during a dial, locked for one reading or change.
    fn held(&self) -> MutexGuard<'_, Option<SlotConnection>> {
        self.connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// A peer's slot while no other request dials that peer.
struct LockedSlot<'slot> {
    slot: &'slot PeerSlot,
    _dialing: tokio::sync::MutexGuard<'slot, ()>,
}

/// A Probe with its nonce, or an Introduce composed each time its connection is in hand, so nothing this node said during the dial is newer than it.
enum Question<'ask> {
    Probe(Nonce),
    Introduce(Box<dyn FnMut() -> wire::Introduce + Send + 'ask>),
}

impl Question<'_> {
    /// The kind of the request that puts it.
    const fn summary(&self) -> RequestSummary {
        match self {
            Self::Probe(_nonce) => RequestSummary::Probe,
            Self::Introduce(_compose) => RequestSummary::Introduce,
        }
    }

    /// The request that puts it now.
    fn request(&mut self) -> Request {
        match self {
            Self::Probe(nonce) => Request::Probe(Probe {
                v: Version::CURRENT,
                nonce: *nonce,
                mac: ZERO_MAC,
            }),
            Self::Introduce(compose) => Request::Introduce(compose()),
        }
    }
}

/// The one more time a question goes out after a leaving session has refused it or its connection ended before its answer, when a later session of the card is held by then.
struct SecondTry<'ask>(Option<Box<dyn FnOnce() -> bool + Send + 'ask>>);

impl<'ask> SecondTry<'ask> {
    /// A second try not taken yet, due when the closure says that a later session is held.
    fn due_when(a_later_session_is_held: impl FnOnce() -> bool + Send + 'ask) -> Self {
        Self(Some(Box::new(a_later_session_is_held)))
    }

    /// Takes the second try, which a second refusal finds taken, and tells whether it is due.
    fn take(&mut self) -> bool {
        self.0
            .take()
            .is_some_and(|a_later_session_is_held| a_later_session_is_held())
    }
}

/// Whether what a request writes shares its connection with the other requests on it, or leaves whole before what any later one writes.
#[derive(Clone, Copy)]
enum Leaving {
    BesideTheOthers,
    InTheOrderCalled,
}

impl Leaving {
    /// Sets how the stream just opened for the request leaves.
    fn apply_to(self, stream: &SendStream) -> Result<(), ClosedStream> {
        match self {
            Self::BesideTheOthers => Ok(()),
            Self::InTheOrderCalled => {
                let opened_before = i32::try_from(stream.id().index()).unwrap_or(i32::MAX);
                stream.set_priority(i32::MAX.saturating_sub(opened_before))
            }
        }
    }
}

/// What a request does after an answer to its dial that is not the peer's session: dials again, or lets that dial end alone unless a leaving session refused and a second try is due.
enum AnsweredByAnother<'dial, 'ask> {
    GoesOn,
    EndsThatDialUnlessALeavingSessionRefuses(&'dial mut SecondTry<'ask>),
}

/// The connection a request goes out on, whether it was held, and how what the request writes leaves by it.
struct InHand {
    connection: Connection,
    source: ConnectionSource,
    leaving: Leaving,
}

/// A request that went over a connection: which, whether it was held, by which way it went, whether this side closed it for a gone process before the request ended, and its valid response or why none came.
struct CarriedRequest {
    connection: WeakConnectionHandle,
    connection_id: ConnectionId,
    source: ConnectionSource,
    way: Option<LocationKind>,
    closed_for_a_gone_process: bool,
    response: Result<Response, DirectError>,
}

impl CarriedRequest {
    /// Whether the request's connection ended before its response came, whether or not the request had left whole.
    const fn lost_its_connection(&self) -> bool {
        matches!(
            self.response,
            Err(DirectError::Unreachable | DirectError::AnswerLost)
        )
    }

    /// Whether a transfer is worth a second try: its receiver's process was found gone meanwhile, or its connection ended after it was held for an earlier request or by a rebind of this session.
    fn calls_for_a_second_try(&self, has_a_rebind_begun: bool) -> bool {
        let receiver_is_gone = self.response.is_err() && self.closed_for_a_gone_process;
        let was_held = self.source == ConnectionSource::Held;
        receiver_is_gone || (self.lost_its_connection() && (was_held || has_a_rebind_begun))
    }

    /// Whether the peer answered that it did not take the Message, or reset its stream.
    const fn was_refused(&self) -> bool {
        matches!(
            self.response,
            Ok(Response::MessageAck(MessageAck {
                accepted: false,
                ..
            })) | Err(DirectError::Refused)
        )
    }
}

/// The endpoint a client dials from: bound, closing under a rebind, or let go by that rebind until it binds a fresh one, with the address the old one was reached at.
enum ClientEndpoint {
    Bound {
        endpoint: BoundEndpoint,
        rebound_at: Option<Instant>,
    },
    Closing(BoundEndpoint),
    Released {
        last_address: wire::Addr,
    },
}

impl ClientEndpoint {
    /// Whether no rebind stands between the client and its next dial.
    const fn is_bound(&self) -> bool {
        match self {
            Self::Bound { .. } => true,
            Self::Closing(_) | Self::Released { .. } => false,
        }
    }
}

/// A client's own endpoint watched from the moment a request is made, with when it settles: at once for the first one, and for one a rebind bound after the probe timeout, in which peers that rebind beside this node come back; none while a rebind has bound none.
pub(crate) struct WatchedEndpoint {
    since: Instant,
    settles_at: Option<Instant>,
    endpoint: watch::Receiver<ClientEndpoint>,
}

/// The client half of the direct protocol, holding one connection per peer in that peer's slot, which a dial fills under that slot's lock, over the node's current endpoint.
pub struct DirectClient {
    endpoint: watch::Sender<ClientEndpoint>,
    winding_down: SetOnce<()>,
    turn_to_dial: AsyncMutex<()>,
    keys: NetworkKeys,
    timeouts: ClientTimeouts,
    slots: Mutex<HashMap<EndpointId, Arc<PeerSlot>>>,
    register: HeldConnections,
}

impl DirectClient {
    /// Builds the client over the endpoint, macing requests and checking acknowledgements under the network keys, and recording each request it sends to the endpoint's register, on that register's monotonic clock.
    #[must_use]
    pub fn new(
        endpoint: BoundEndpoint,
        keys: NetworkKeys,
        timeouts: ClientTimeouts,
        register: HeldConnections,
    ) -> Self {
        Self {
            endpoint: watch::Sender::new(ClientEndpoint::Bound {
                endpoint,
                rebound_at: None,
            }),
            winding_down: SetOnce::new(),
            turn_to_dial: AsyncMutex::new(()),
            keys,
            timeouts,
            slots: Mutex::new(HashMap::new()),
            register,
        }
    }

    /// The endpoint the client holds now, none once a rebind has let go of it and bound no fresh one.
    #[must_use]
    pub(crate) fn endpoint(&self) -> Option<BoundEndpoint> {
        match &*self.endpoint.borrow() {
            ClientEndpoint::Bound { endpoint, .. } | ClientEndpoint::Closing(endpoint) => {
                Some(endpoint.clone())
            }
            ClientEndpoint::Released { .. } => None,
        }
    }

    /// The address the client's endpoint is reached at now, or was reached at last while a rebind has bound no fresh one.
    #[must_use]
    pub(crate) fn own_address(&self) -> wire::Addr {
        match &*self.endpoint.borrow() {
            ClientEndpoint::Bound { endpoint, .. } | ClientEndpoint::Closing(endpoint) => {
                endpoint.wire_addr()
            }
            ClientEndpoint::Released { last_address } => last_address.clone(),
        }
    }

    /// Has every Message wait for the endpoint the rebind that begins now will bind, before that rebind closes the one held (spec 3.8, Rebind).
    pub(crate) fn begin_rebind(&self) {
        self.endpoint.send_if_modified(|held| {
            let ClientEndpoint::Bound { endpoint, .. } = held else {
                return false;
            };
            *held = ClientEndpoint::Closing(endpoint.clone());
            true
        });
        self.register.say_the_end_of_all(EndedFor::Rebind);
    }

    /// Ends every request's dial and its wait for another's or for a rebind's fresh endpoint, and keeps no connection dialed, from now on, for a node that is stopping or whose rebind bound none.
    pub(crate) fn wind_down(&self) {
        drop(self.winding_down.set(()));
    }

    /// Lets go of the endpoint a rebind closes and of every connection held on it, so nothing here keeps its sockets, and reaches no peer until it follows the fresh one (spec 3.8, Rebind).
    pub(crate) async fn release_endpoint(&self) {
        let last_address = self.own_address();
        self.endpoint
            .send_replace(ClientEndpoint::Released { last_address });
        self.drop_all_connections_held_or_dialed().await;
    }

    /// Dials from the endpoint a rebind bound from here on (spec 3.8, Rebind).
    pub(crate) fn follow(&self, endpoint: BoundEndpoint) {
        self.endpoint.send_replace(ClientEndpoint::Bound {
            endpoint,
            rebound_at: Some(self.register.monotonic.now()),
        });
    }

    /// Watches from now on whether a rebind takes the client's endpoint.
    pub(crate) fn watched_endpoint(&self) -> WatchedEndpoint {
        let since = self.register.monotonic.now();
        let mut endpoint = self.endpoint.subscribe();
        let settles_at = match &*endpoint.borrow_and_update() {
            ClientEndpoint::Bound {
                rebound_at: None, ..
            } => Some(since),
            ClientEndpoint::Bound {
                rebound_at: Some(rebound_at),
                ..
            } => Some(later_by(*rebound_at, self.timeouts.probe)),
            ClientEndpoint::Closing(_) | ClientEndpoint::Released { .. } => None,
        };
        WatchedEndpoint {
            since,
            settles_at,
            endpoint,
        }
    }

    /// Whether a request to the card that failed under the watch tells of the card's session: no rebind took the endpoint, which had settled when the request was made, or has by now with nothing heard of the card in between.
    pub(crate) fn tells_of(&self, card: wire::WirePublicKey, watched: &WatchedEndpoint) -> bool {
        let Some(settles_at) = watched.settles_at else {
            return false;
        };
        let settled_when_asked = settles_at <= watched.since;
        let settled_by_now = settles_at <= self.register.monotonic.now();
        !has_a_rebind_begun(&watched.endpoint)
            && (settled_when_asked
                || (settled_by_now && !self.register.has_heard(card, watched.since)))
    }

    /// Waits for the pause on the clock the client's requests are timed by.
    pub(crate) async fn paused_for(&self, pause: Duration) {
        paused_for(&*self.register.monotonic, pause).await;
    }

    /// Watches the client's endpoint from when it is bound, at once or by the rebind under way, none once the client winds down.
    pub(crate) async fn watched_endpoint_once_bound(&self) -> Option<WatchedEndpoint> {
        let mut endpoint = self.endpoint.subscribe();
        tokio::select! {
            biased;
            _begun = self.winding_down.wait() => None,
            () = async { drop(endpoint.wait_for(ClientEndpoint::is_bound).await) } => {
                Some(self.watched_endpoint())
            }
        }
    }

    /// Sends the message or the file to the peer, once more under its id where the first try calls for it, records each try, and returns the peer's acknowledgement of that id, accepted or not.
    ///
    /// # Errors
    /// `DirectError` when no valid acknowledgement of the id arrives within the connect and ack timeouts.
    pub async fn send_transfer(
        &self,
        to: EndpointId,
        transfer: impl Into<Transfer>,
    ) -> Result<MessageAck, DirectError> {
        let transfer = transfer.into();
        let first_try = TransferSummary::first_try_of(transfer.envelope());
        let second_try = TransferSummary {
            is_second_try: true,
            ..first_try
        };
        let recorded = |this_try: TransferSummary, began, went| {
            let request = RequestSummary::Transfer(this_try);
            self.recorded(to, request, began, went, |response| {
                acknowledgement_of(this_try.id, response)
            })
        };
        let due = AckDue::FromTheConnection(self.timeouts.ack);
        let called = self.register.monotonic.now();
        let mut endpoint = self.endpoint.subscribe();
        let set_out = async {
            let sealed = self.sealed(transfer.into())?;
            let connection_due = due.connection_due(called, self.timeouts.connect);
            let connecting = Box::pin(self.connection_across_rebinds(to, &mut endpoint));
            let connected = self.in_hand_by(connection_due, connecting).await?;
            Ok::<_, DirectError>((sealed, connected))
        };
        let (sealed, connected) = match set_out.await {
            Ok(set_out) => set_out,
            Err(failure) => return recorded(first_try, called, Err(failure)),
        };
        let ack_due = due.ack_due(called, self.register.monotonic.now());
        let first = self.carried(to, &sealed, connected, ack_due).await;
        let may_have_been_taken = first.response == Err(DirectError::AnswerLost);
        let calls_for_a_second_try = first.calls_for_a_second_try(has_a_rebind_begun(&endpoint));
        let first_end = recorded(first_try, called, Ok(first));
        if !calls_for_a_second_try {
            return first_end;
        }
        let called_again = self.register.monotonic.now();
        let connecting = Box::pin(self.connection_across_rebinds(to, &mut endpoint));
        let again = match self.in_hand_by(self.redial_due(ack_due), connecting).await {
            Ok(connected) => Ok(self.carried(to, &sealed, connected, ack_due).await),
            Err(failure) => Err(failure),
        };
        let tells_more_than_the_first = again.as_ref().is_ok_and(|again| {
            again.response != Err(DirectError::Unreachable)
                && !(may_have_been_taken && again.was_refused())
        });
        let second_end = recorded(second_try, called_again, again);
        if tells_more_than_the_first {
            second_end
        } else {
            first_end
        }
    }

    /// Probes the peer, once more after a leaving session has refused the Probe or its connection ended before its answer when the closure says that a later session of the card is held, and returns its acknowledgement when it is valid for the nonce, letting go of a connection that Probes alone have used.
    ///
    /// # Errors
    /// `DirectError` when no valid acknowledgement arrives within the probe timeout of the call, the dial included.
    pub async fn probe_past_a_leaving_session(
        &self,
        to: EndpointId,
        nonce: Nonce,
        a_later_session_is_held: impl FnOnce() -> bool + Send,
    ) -> Result<ProbeAck, DirectError> {
        let answered = self
            .exchange(
                to,
                Question::Probe(nonce),
                SecondTry::due_when(a_later_session_is_held),
                AckDue::FromTheCall(self.timeouts.probe),
                |response| match response {
                    Response::ProbeAck(ack) if ack.nonce == nonce => {
                        Ok((SentOutcome::Acknowledged, ack))
                    }
                    Response::ProbeAck(_) => Err(DirectError::ProbeNonceMismatch),
                    Response::MessageAck(_) | Response::IntroduceAck(_) => {
                        Err(DirectError::UnexpectedAck)
                    }
                },
            )
            .await;
        let used_by_the_probe_alone = self
            .slot_of(to)
            .held()
            .take_if(|held| held.stay == Stay::WithItsProbe);
        self.let_go(used_by_the_probe_alone, EndedFor::EndedProbe);
        answered
    }

    /// Introduces this node to the peer by what the closure composes once a connection is in hand, once more after a leaving session has refused it or its connection ended before its answer when a later session of the card is held, and returns the peer's introduction.
    ///
    /// # Errors
    /// `DirectError` when no valid acknowledgement arrives within the connect and ack timeouts.
    pub async fn introduce_once_connected(
        &self,
        to: EndpointId,
        a_later_session_is_held: impl FnOnce() -> bool + Send,
        compose: impl FnMut() -> wire::Introduce + Send,
    ) -> Result<IntroduceAck, DirectError> {
        self.exchange(
            to,
            Question::Introduce(Box::new(compose)),
            SecondTry::due_when(a_later_session_is_held),
            AckDue::FromTheConnection(self.timeouts.ack),
            |response| match response {
                Response::IntroduceAck(ack) => Ok((SentOutcome::Acknowledged, ack)),
                Response::MessageAck(_) | Response::ProbeAck(_) => Err(DirectError::UnexpectedAck),
            },
        )
        .await
    }

    /// Puts the question to the peer, takes its acknowledgement from the response, and records the request sent.
    async fn exchange<Acknowledgement>(
        &self,
        to: EndpointId,
        question: Question<'_>,
        second_try: SecondTry<'_>,
        due: AckDue,
        acknowledgement_of: impl FnOnce(Response) -> Result<(SentOutcome, Acknowledgement), DirectError>,
    ) -> Result<Acknowledgement, DirectError> {
        let summary = question.summary();
        let started = self.register.monotonic.now();
        let put = self
            .put_over_a_connection(to, question, second_try, due)
            .await;
        self.recorded(to, summary, started, put, acknowledgement_of)
    }

    /// The acknowledgement taken from the response of a request that went over a connection, dropping from its slot a connection that brought none, or why the request had none in hand, recorded with its outcome, its connection and how long it took since it started.
    fn recorded<Acknowledgement>(
        &self,
        to: EndpointId,
        request: RequestSummary,
        started: Instant,
        went: Result<CarriedRequest, DirectError>,
        acknowledgement_of: impl FnOnce(Response) -> Result<(SentOutcome, Acknowledgement), DirectError>,
    ) -> Result<Acknowledgement, DirectError> {
        let peer = ShortId::from(to);
        let elapsed_ms = self.elapsed_ms_since(started);
        let (sent, acknowledged) = match went {
            Ok(CarriedRequest {
                connection,
                connection_id,
                source,
                way,
                closed_for_a_gone_process: _,
                response,
            }) => {
                let acknowledged = response.and_then(acknowledgement_of);
                let outcome = acknowledged.as_ref().map_or_else(
                    |failure| SentOutcome::Failed(failure.clone()),
                    |(outcome, _)| outcome.clone(),
                );
                if acknowledged.is_err() {
                    self.forget_connection(to, &connection);
                }
                let sent = SentRequest::OverAConnection {
                    request,
                    peer,
                    connection: connection_id,
                    source,
                    way,
                    outcome,
                    elapsed_ms,
                };
                (sent, acknowledged)
            }
            Err(failure) => {
                let sent = SentRequest::NeverConnected {
                    request,
                    peer,
                    failure: failure.clone(),
                    elapsed_ms,
                };
                (sent, Err(failure))
            }
        };
        self.register
            .record(|_transport| DirectEvent::RequestSent(sent));
        acknowledged.map(|(_outcome, acknowledgement)| acknowledgement)
    }

    /// The request as the bytes that leave, sealed under the network keys.
    fn sealed(&self, request: Request) -> Result<Vec<u8>, DirectError> {
        seal_request(&self.keys, request).map_err(DirectError::UnsealableRequest)
    }

    /// The whole milliseconds the register's monotonic clock has read since the instant.
    fn elapsed_ms_since(&self, started: Instant) -> u64 {
        milliseconds_of(
            self.register
                .monotonic
                .now()
                .saturating_duration_since(started),
        )
    }

    /// Puts the question over the held or a freshly dialed connection and returns the valid response when it is due, and says which connection carried it, or why none was in hand; one that was refused or lost its connection before its answer is put once more where a later session of the card is held.
    async fn put_over_a_connection(
        &self,
        to: EndpointId,
        mut question: Question<'_>,
        mut second_try: SecondTry<'_>,
        due: AckDue,
    ) -> Result<CarriedRequest, DirectError> {
        let called = self.register.monotonic.now();
        let connection_due = due.connection_due(called, self.timeouts.connect);
        let stay = Stay::of(&question);
        let refused = AnsweredByAnother::EndsThatDialUnlessALeavingSessionRefuses(&mut second_try);
        let connected = self
            .in_hand_by(connection_due, self.connection_at_once(to, stay, refused))
            .await?;
        let ack_due = due.ack_due(called, self.register.monotonic.now());
        let first = self
            .carried(to, &self.sealed(question.request())?, connected, ack_due)
            .await;
        let was_turned_away = first.was_refused() || first.lost_its_connection();
        if !(was_turned_away && second_try.take()) {
            return Ok(first);
        }
        let dialing = self.connection_at_once(to, stay, AnsweredByAnother::GoesOn);
        match self.in_hand_by(self.redial_due(ack_due), dialing).await {
            Ok(connected) => Ok(self
                .carried(to, &self.sealed(question.request())?, connected, ack_due)
                .await),
            Err(_unreachable) => Ok(first),
        }
    }

    /// When getting a connection for a request that goes once more is due: within the connect timeout from now, and never later than the acknowledgement of the first try is.
    fn redial_due(&self, ack_due: Option<Instant>) -> Option<Instant> {
        let connect_due = self
            .register
            .monotonic
            .now()
            .checked_add(self.timeouts.connect);
        ack_due.into_iter().chain(connect_due).min()
    }

    /// Sends the sealed request over the connection in hand, dropping that connection from its slot on any failure or refusal.
    async fn carried(
        &self,
        to: EndpointId,
        sealed: &[u8],
        InHand {
            connection,
            source,
            leaving,
        }: InHand,
        ack_due: Option<Instant>,
    ) -> CarriedRequest {
        let end = self.register.end_of(&connection);
        let way_at_the_start = way_of(&connection);
        let response = self.round_trip(&connection, leaving, sealed, ack_due).await;
        let carried = CarriedRequest {
            connection: connection.weak_handle(),
            connection_id: ConnectionId::of(&connection),
            source,
            way: way_of(&connection).or(way_at_the_start),
            closed_for_a_gone_process: end.told() == Some(EndedFor::GoneProcess),
            response,
        };
        if carried.response.is_err() || carried.was_refused() {
            self.forget_connection(to, &carried.connection);
        }
        carried
    }

    /// Writes the sealed request on a new stream and reads the response before the register's clock reads the ack's due instant, giving the request up once its connection is left without a path, as unreached while still being written and as an answer lost after that.
    async fn round_trip(
        &self,
        connection: &Connection,
        leaving: Leaving,
        sealed_request: &[u8],
        ack_due: Option<Instant>,
    ) -> Result<Response, DirectError> {
        let sending = async {
            let (mut send, recv) = connection.open_bi().await?;
            leaving.apply_to(&send)?;
            send.write_all(sealed_request).await?;
            send.finish()?;
            Ok(recv)
        };
        let response_bytes = before_deadline(&*self.register.monotonic, ack_due, async {
            let mut recv = self
                .unless_left_without_a_path(connection, DirectError::Unreachable, sending)
                .await?;
            let answering = async { Ok(recv.read_to_end(WIRE_LIMIT_BYTES).await?) };
            self.unless_left_without_a_path(connection, DirectError::AnswerLost, answering)
                .await
        })
        .await
        .ok_or(DirectError::Timeout)??;
        open_response(&self.keys, &response_bytes).map_err(DirectError::InvalidAck)
    }

    /// What the work on the connection ends with, or the loss once the connection is left without a path.
    async fn unless_left_without_a_path<Done>(
        &self,
        connection: &Connection,
        loss: DirectError,
        work: impl Future<Output = Result<Done, DirectError>>,
    ) -> Result<Done, DirectError> {
        tokio::select! {
            biased;
            done = work => done,
            () = Box::pin(self.left_without_a_path(connection)) => Err(loss),
        }
    }

    /// Ends once the connection has had no open path for as long as a path may go unanswered, as when its peer has forgotten it, and never for a connection that finds its next path within that time.
    async fn left_without_a_path(&self, connection: &Connection) {
        let mut changes = connection.paths_stream();
        let mut paths = changes.next().await;
        while let Some(current) = paths {
            paths = if current.is_empty() {
                let next_path = self
                    .register
                    .ended_within(PATH_ANSWERED_WITHIN, changes.next())
                    .await;
                let Some(next) = next_path else { return };
                next
            } else {
                changes.next().await
            };
        }
        std::future::pending::<()>().await;
    }

    /// What the connecting puts in hand, unreachable when it has put nothing there before the register's clock reads the connection's due instant or the client winds down.
    async fn in_hand_by(
        &self,
        connection_due: Option<Instant>,
        connecting: impl Future<Output = Result<InHand, DirectError>>,
    ) -> Result<InHand, DirectError> {
        tokio::select! {
            biased;
            connected = before_deadline(&*self.register.monotonic, connection_due, connecting) => {
                connected.ok_or(DirectError::Unreachable)?
            }
            _begun = self.winding_down.wait() => Err(DirectError::Unreachable),
        }
    }

    /// The connection held for the peer or a new one, from the endpoint bound now or by a rebind under way, and from the next one when a rebind ends the dial, the Messages a rebind held up leaving by it in the order called.
    async fn connection_across_rebinds(
        &self,
        to: EndpointId,
        endpoint: &mut watch::Receiver<ClientEndpoint>,
    ) -> Result<InHand, DirectError> {
        let slot = self.slot_of(to);
        loop {
            let leaving = if endpoint.borrow().is_bound() {
                Leaving::BesideTheOthers
            } else {
                Leaving::InTheOrderCalled
            };
            let connected = self
                .held_or_dialed_connection(
                    to,
                    self.locked_once_bound(&slot, endpoint).await,
                    leaving,
                    Stay::PastItsRequest,
                    AnsweredByAnother::GoesOn,
                )
                .await;
            if connected.is_ok() || !has_a_rebind_begun(endpoint) {
                return connected;
            }
        }
    }

    /// The slot, locked once the client's endpoint is bound, the Messages a rebind held up asking for the lock in the order called and each before the next is told of the bind.
    async fn locked_once_bound<'slot>(
        &self,
        slot: &'slot PeerSlot,
        endpoint: &mut watch::Receiver<ClientEndpoint>,
    ) -> LockedSlot<'slot> {
        let turn = self.turn_to_dial.lock().await;
        drop(endpoint.wait_for(ClientEndpoint::is_bound).await);
        let mut locking = std::pin::pin!(slot.lock_dialing());
        tokio::select! {
            biased;
            held = &mut locking => held,
            () = std::future::ready(()) => {
                drop(turn);
                locking.await
            }
        }
    }

    /// The connection held for the peer or a new one that stays as told, dialed from the endpoint as it stands, unreachable in a rebind.
    async fn connection_at_once(
        &self,
        to: EndpointId,
        stay: Stay,
        answered_by_another: AnsweredByAnother<'_, '_>,
    ) -> Result<InHand, DirectError> {
        let slot = self.slot_of(to);
        let held = slot.lock_dialing().await;
        self.held_or_dialed_connection(
            to,
            held,
            Leaving::BesideTheOthers,
            stay,
            answered_by_another,
        )
        .await
    }

    /// The connection in the peer's slot, one the client knows closed counting as none and leaving the slot, or else a new one dialed by card id that stays as told, under the slot's lock and held, so concurrent callers share one dial.
    async fn held_or_dialed_connection(
        &self,
        to: EndpointId,
        locked: LockedSlot<'_>,
        leaving: Leaving,
        stay: Stay,
        answered_by_another: AnsweredByAnother<'_, '_>,
    ) -> Result<InHand, DirectError> {
        locked
            .slot
            .held()
            .take_if(|held| !is_reusable(&held.connection));
        let reusable = locked.slot.held().as_mut().map(|held| held.taken_for(stay));
        let (connection, source) = match reusable {
            Some(connection) => (connection, ConnectionSource::Held),
            None => (
                self.dialed_into(&locked, to, stay, answered_by_another)
                    .await?,
                ConnectionSource::Dialed,
            ),
        };
        Ok(InHand {
            connection,
            source,
            leaving,
        })
    }

    /// A new connection to the peer, held in its locked slot for as long as told unless the client winds down, whose slots are emptied after that has begun.
    async fn dialed_into(
        &self,
        locked: &LockedSlot<'_>,
        to: EndpointId,
        stay: Stay,
        answered_by_another: AnsweredByAnother<'_, '_>,
    ) -> Result<Connection, DirectError> {
        let dialed = self.dialed(to, answered_by_another).await?;
        let mut held = locked.slot.held();
        if !self.winding_down.initialized() {
            *held = Some(SlotConnection {
                connection: dialed.clone(),
                stay,
            });
        }
        drop(held);
        Ok(dialed)
    }

    /// A new connection to the peer: in a network without a host its session is looked for at the ports of its card once the first flight has gone unanswered or the dial has failed; where a host is named, a dial that goes on is made again after each answer that is not the peer's session.
    async fn dialed(
        &self,
        to: EndpointId,
        answered_by_another: AnsweredByAnother<'_, '_>,
    ) -> Result<Connection, DirectError> {
        let endpoint = self.endpoint().ok_or(DirectError::Unreachable)?;
        let clock = &self.register.monotonic;
        let mut dial = Box::pin(async {
            let mut dials = endpoint.dials_of(to.into(), DIRECT_ALPN);
            if let AnsweredByAnother::EndsThatDialUnlessALeavingSessionRefuses(second_try) =
                answered_by_another
            {
                let mut goes_on = false;
                let ended = dials
                    .one_more(|refusal| {
                        goes_on = is_refusal_of_a_leaving_session(refusal) && second_try.take();
                        goes_on
                    })
                    .await;
                if !goes_on {
                    return ended.ok();
                }
            }
            dials.going_on(clock).await
        });
        let session_here = Box::pin(endpoint.connect_to_session_here(to, DIRECT_ALPN, clock));
        let dialed = tokio::select! {
            dialed = &mut dial => match dialed {
                Some(connection) => Some(connection),
                None => session_here.await,
            },
            () = paused_for(&**clock, PATH_ANSWERED_WITHIN) => {
                tokio::select! {
                    Some(connection) = dial => Some(connection),
                    Some(connection) = session_here => Some(connection),
                    else => None,
                }
            }
        };
        dialed.ok_or(DirectError::Unreachable)
    }

    /// How the selected path of the connection held for the next request to the peer reaches it, none while none is held, one is being dialed or no path is selected.
    pub(crate) fn held_path_kind(&self, to: EndpointId) -> Option<LocationKind> {
        let slot = self
            .slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&to)
            .cloned()?;
        selected_kind(
            slot.held()
                .as_ref()
                .map(|held| &held.connection)
                .filter(|connection| is_reusable(connection))?
                .paths()
                .iter()
                .map(|path| (path.is_selected(), LocationKind::of(path.remote_addr()))),
        )
    }

    /// Empties the peer's slot at each word of its card that was taken and at its leaving, once no request dials the peer, so the next request to it dials the address told last.
    pub(crate) async fn drop_connection_held_or_dialed(&self, to: EndpointId) {
        let taken = self.slot_of(to).lock_dialing().await.slot.held().take();
        self.let_go(taken, EndedFor::CardsWord);
    }

    /// Lets go of the connection taken from its slot, saying why.
    fn let_go(&self, taken: Option<SlotConnection>, why: EndedFor) {
        if let Some(held) = taken {
            self.register.say_the_end_of(&held.connection, why);
        }
    }

    /// Empties every peer's slot at once, whatever dial is under way, and says why every connection is about to end.
    pub(crate) fn drop_all_held_connections(&self, why: EndedFor) {
        self.register.say_the_end_of_all(why);
        for slot in self.every_slot() {
            *slot.held() = None;
        }
    }

    /// Empties every peer's slot for a rebind once no request dials that peer, so no dial keeps the endpoint it goes out from.
    async fn drop_all_connections_held_or_dialed(&self) {
        for slot in self.every_slot() {
            let taken = slot.lock_dialing().await.slot.held().take();
            self.let_go(taken, EndedFor::Rebind);
        }
    }

    /// The slot of each peer a request was made to.
    fn every_slot(&self) -> Vec<Arc<PeerSlot>> {
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    /// Says that a request over the connection failed, whether or not a slot still holds it, and empties the peer's slot at once when it does, leaving a newer connection in place, whose id is another as long as the failed one's weak handle lives.
    fn forget_connection(&self, to: EndpointId, failed: &WeakConnectionHandle) {
        if let Some(failed) = failed.upgrade() {
            self.register
                .say_the_end_of(&failed, EndedFor::FailedRequest);
            let _forgotten = self
                .slot_of(to)
                .held()
                .take_if(|held| ConnectionId::of(&held.connection) == ConnectionId::of(&failed));
        }
    }

    /// The slot of the peer, created on first use.
    fn slot_of(&self, to: EndpointId) -> Arc<PeerSlot> {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(slots.entry(to).or_default())
    }
}

impl From<ConnectionError> for DirectError {
    fn from(_failure: ConnectionError) -> Self {
        Self::Unreachable
    }
}

impl From<WriteError> for DirectError {
    fn from(_failure: WriteError) -> Self {
        Self::Unreachable
    }
}

impl From<ClosedStream> for DirectError {
    fn from(_failure: ClosedStream) -> Self {
        Self::Unreachable
    }
}

impl From<ReadToEndError> for DirectError {
    fn from(failure: ReadToEndError) -> Self {
        match failure {
            ReadToEndError::TooLong => Self::OversizedAck,
            ReadToEndError::Read(ReadError::Reset(_code)) => Self::Refused,
            ReadToEndError::Read(
                ReadError::ConnectionLost(_) | ReadError::ClosedStream | ReadError::ZeroRttRejected,
            ) => Self::AnswerLost,
        }
    }
}

/// The acknowledgement of the transfer of the id that the response is, with the outcome it reports.
fn acknowledgement_of(
    transfer: wire::MessageId,
    response: Response,
) -> Result<(SentOutcome, MessageAck), DirectError> {
    match response {
        Response::MessageAck(ack) if ack.id == transfer => {
            Ok((SentOutcome::of_message_ack(&ack), ack))
        }
        Response::MessageAck(_) => Err(DirectError::MessageAckIdMismatch),
        Response::ProbeAck(_) | Response::IntroduceAck(_) => Err(DirectError::UnexpectedAck),
    }
}

/// How the connection reaches its peer now: by the path selected, or by the first open one while none is, none once no path is open.
fn way_of(connection: &Connection) -> Option<LocationKind> {
    let open: Vec<(bool, LocationKind)> = connection
        .paths()
        .iter()
        .map(|path| (path.is_selected(), LocationKind::of(path.remote_addr())))
        .collect();
    let first = open.first().map(|(_is_selected, kind)| *kind);
    selected_kind(open).or(first)
}

/// Whether a rebind has begun since the client's endpoint was last awaited.
fn has_a_rebind_begun(endpoint: &watch::Receiver<ClientEndpoint>) -> bool {
    endpoint.has_changed().unwrap_or(false)
}

/// Whether the next request to a peer goes over the connection held for it, which a closed one never does.
fn is_reusable(connection: &Connection) -> bool {
    connection.close_reason().is_none()
}

/// The kind of the selected one among a connection's paths, each given as whether it is selected and its kind, none while none is selected.
fn selected_kind(paths: impl IntoIterator<Item = (bool, LocationKind)>) -> Option<LocationKind> {
    paths
        .into_iter()
        .find_map(|(is_selected, kind)| is_selected.then_some(kind))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

    use std::pin::Pin;
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Instant;

    use iroh::SecretKey;
    use iroh::endpoint::ReadToEndError;
    use iroh::protocol::IncomingFilterOutcome;
    use iroh_gossip::ALPN as GOSSIP_ALPN;
    use tokio::time::timeout;

    use super::*;
    use crate::clock::{MonotonicTime, RuntimeClock, WorldInstant};
    use crate::crypto::{KEY_LEN, NetworkSecret};
    use crate::datagram_sender::came_from_one_of;
    use crate::drawn_units::{CATCH_ALL_CASES, text_beside};
    use crate::each_arm::assert_each_arm;
    use crate::net::contested_ports::{HeldPorts, is_of_a_dial};
    use crate::net::endpoint::{NodeEndpoint, StartedRouter};
    use crate::net::loopback::loopback_ports_of;
    use crate::net::placement::tests::card_with_ports_of_its_own;
    use crate::net::placement::{ChosenPlacement, EndpointPlacement};
    use crate::port_for_one_test::port_for_one_test;
    use crate::public_mapping::tests::{SPEC_PUBLIC_CAP_BYTES, public_mapping_of_bytes};
    use crate::seeded_draws::Draws;
    use crate::test_clocks::{LeapingClock, ShiftedClock, StandingClock, WAKE_ASKED_WAIT};
    use crate::test_waits::{
        DIAL_ARRIVES_WITHIN, LOOPBACK_ANY_PORT, OrFailTheTest, PROBE_NONCE, answered_at_once,
        answered_within, found_within,
    };

    const NETWORK_SECRET: [u8; KEY_LEN] = [7; KEY_LEN];
    const SERVER_SEED: u8 = 1;
    const CLIENT_SEED: u8 = 2;
    const MESSAGE_ID: [u8; 16] = [
        0x10, 0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x98, 0xA9, 0xBA, 0xCB, 0xDC, 0xED, 0xFE,
        0x0F,
    ];
    const SENDER_HANDLE: &str = "alice";
    const SENT_AT: u64 = 1_700_000_000;
    const BODY: &str = "hello over the direct protocol";

    fn keys() -> NetworkKeys {
        NetworkKeys::derive(&NetworkSecret::from_bytes(NETWORK_SECRET))
    }

    fn card_of(seed: u8) -> wire::WirePublicKey {
        wire::WirePublicKey::from(SecretKey::from_bytes(&[seed; KEY_LEN]).public())
    }

    #[derive(Clone)]
    struct RecordingHost {
        own_card: Option<wire::WirePublicKey>,
        attached: Arc<AtomicBool>,
        detaches_on_delivery: bool,
        stopping: Arc<AtomicBool>,
        received: Arc<Mutex<Vec<(wire::WirePublicKey, Message)>>>,
        introduced: Arc<Mutex<Vec<(wire::WirePublicKey, wire::Introduce)>>>,
    }

    impl RecordingHost {
        fn with_card(own_card: wire::WirePublicKey) -> Self {
            Self::holding(Some(own_card))
        }

        fn without_card() -> Self {
            Self::holding(None)
        }

        fn holding(own_card: Option<wire::WirePublicKey>) -> Self {
            Self {
                own_card,
                attached: Arc::new(AtomicBool::new(false)),
                detaches_on_delivery: false,
                stopping: Arc::new(AtomicBool::new(false)),
                received: Arc::new(Mutex::new(Vec::new())),
                introduced: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn received(&self) -> Vec<(wire::WirePublicKey, Message)> {
            self.received.lock().unwrap().clone()
        }
    }

    impl DirectHost for RecordingHost {
        fn is_stopping(&self) -> bool {
            self.stopping.load(Ordering::SeqCst)
        }

        fn own_card(&self) -> Option<wire::WirePublicKey> {
            self.own_card
        }

        fn is_attached(&self) -> bool {
            self.attached.load(Ordering::SeqCst)
        }

        fn receive_message(&self, sender: wire::WirePublicKey, message: Message) -> bool {
            self.received.lock().unwrap().push((sender, message));
            let attached_at_delivery = self.is_attached();
            if self.detaches_on_delivery {
                self.attached.store(false, Ordering::SeqCst);
            }
            attached_at_delivery
        }

        fn receive_file(
            &self,
            _sender: wire::WirePublicKey,
            _file: wire::SentFile,
        ) -> impl Future<Output = Result<bool, AckRefusal>> + Send {
            std::future::ready(Err(AckRefusal::Refused))
        }

        fn has_arrived(&self, _sender: wire::WirePublicKey, _transfer: wire::MessageId) -> bool {
            false
        }

        fn receive_introduce(
            &self,
            sender: wire::WirePublicKey,
            introduce: wire::Introduce,
        ) -> IntroduceAck {
            self.introduced.lock().unwrap().push((sender, introduce));
            own_introduction(self.is_attached())
        }
    }

    const OWN_HANDLE: &str = "bob";
    const OWN_PUBLIC: &[u8] = br#"{"role":"server"}"#;
    const RELAY: &str = "https://relay.example/";

    fn addr_of_relay() -> wire::Addr {
        wire::Addr::from_endpoint_report([RELAY.to_owned()], std::iter::empty())
    }

    fn own_introduction(attached: bool) -> IntroduceAck {
        IntroduceAck {
            v: Version::CURRENT,
            handle: Some(OWN_HANDLE.to_owned()),
            public: OWN_PUBLIC.to_vec(),
            attached,
            addr: addr_of_relay(),
            mac: ZERO_MAC,
        }
    }

    async fn bind_node(seed: u8) -> NodeEndpoint {
        bind_node_holding(seed, unrecorded_register()).await
    }

    /// Binds the node of the seed, holding every connection its endpoint lets through in the register.
    async fn bind_node_holding(seed: u8, connections: HeldConnections) -> NodeEndpoint {
        bind_node_with_relays(seed, connections, Vec::new()).await
    }

    /// Binds the node of the seed with the relays, holding every connection its endpoint lets through in the register.
    async fn bind_node_with_relays(
        seed: u8,
        connections: HeldConnections,
        relays: Vec<iroh::RelayUrl>,
    ) -> NodeEndpoint {
        NodeEndpoint::bind(
            SecretKey::from_bytes(&[seed; KEY_LEN]),
            *keys().gate_key(),
            crate::net::way_to_relays::WayOut {
                relays,
                way_to_relays: Arc::default(),
            },
            |nonce: &mut [u8; KEY_LEN]| *nonce = [0; KEY_LEN],
            |_reason| {},
            connections,
            crate::net::placement::EndpointPlacement::default(),
        )
        .await
        .unwrap()
    }

    struct Rig {
        host: RecordingHost,
        link: Link,
    }

    struct Link {
        client: DirectClient,
        client_node: NodeEndpoint,
        server_node: NodeEndpoint,
        _router: StartedRouter,
    }

    impl Link {
        /// Sends the server a Message and requires that it accepts it.
        async fn answers_a_message(&self) {
            let answered = self
                .client
                .send_transfer(
                    self.server_node.endpoint().id(),
                    message_to(card_of(SERVER_SEED), BODY),
                )
                .await;
            assert!(answered.is_ok_and(|ack| ack.accepted));
        }
    }

    async fn link_to(handler: impl ProtocolHandler, timeouts: ClientTimeouts) -> Link {
        link_on(bind_node(SERVER_SEED).await, handler, timeouts).await
    }

    /// A client linked to the server node serving the handler.
    async fn link_on(
        server_node: NodeEndpoint,
        handler: impl ProtocolHandler,
        timeouts: ClientTimeouts,
    ) -> Link {
        let client_node = bind_node(CLIENT_SEED).await;
        let router = server_node
            .endpoint()
            .start_router(|protocols| protocols.accept(DIRECT_ALPN, handler));
        client_node.replace_address(server_node.endpoint().addr());
        let client = DirectClient::new(
            client_node.endpoint().clone(),
            keys(),
            timeouts,
            unrecorded_register(),
        );
        Link {
            client,
            client_node,
            server_node,
            _router: router,
        }
    }

    async fn rig() -> Rig {
        rig_over(
            RecordingHost::with_card(card_of(SERVER_SEED)),
            Arc::new(RuntimeClock),
        )
        .await
    }

    /// A server over the host on an endpoint whose register measures silence on the clock, as the node's `serve` has it, and a client linked to it.
    async fn rig_over(host: RecordingHost, monotonic: MonotonicClock) -> Rig {
        rig_recording_over(host, monotonic, dropping_transport()).await
    }

    /// A rig whose server register hands the events it records to the transport record.
    async fn rig_recording_over(
        host: RecordingHost,
        monotonic: MonotonicClock,
        transport: TransportRecord,
    ) -> Rig {
        let server_node =
            bind_node_holding(SERVER_SEED, HeldConnections::new(monotonic, transport)).await;
        let server = DirectServer::new(keys(), host.clone(), &server_node);
        let link = link_on(server_node, server, ClientTimeouts::SPEC).await;
        Rig { host, link }
    }

    fn message_to(card: wire::WirePublicKey, body: &str) -> Message {
        Message {
            v: Version::CURRENT,
            id: MESSAGE_ID,
            to: card,
            handle: SENDER_HANDLE.to_owned(),
            attached: true,
            sent_at: SENT_AT,
            body: body.to_owned(),
            mac: ZERO_MAC,
        }
    }

    /// A file under the id and the envelope of the Message to the card, one byte longer than its body.
    fn file_to(card: wire::WirePublicKey) -> SentFile {
        let message = message_to(card, BODY);
        SentFile {
            v: message.v,
            id: message.id,
            to: message.to,
            handle: message.handle,
            attached: message.attached,
            sent_at: message.sent_at,
            name: "a name".to_owned(),
            contents: vec![0; BODY.len().saturating_add(1)],
            mac: message.mac,
        }
    }

    #[tokio::test]
    async fn spec_3_6_message_to_this_node_is_accepted_and_queued_from_the_remote_card() {
        let rig = rig().await;

        let ack = rig
            .link
            .client
            .send_transfer(
                rig.link.server_node.endpoint().id(),
                message_to(card_of(SERVER_SEED), BODY),
            )
            .await
            .unwrap();

        assert_eq!(
            ack,
            MessageAck {
                v: Version::CURRENT,
                id: MESSAGE_ID,
                accepted: true,
                attached: false,
                reason: None,
            }
        );
        let received = rig.host.received();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].0, card_of(CLIENT_SEED));
        assert_eq!(received[0].1.body, BODY);
        assert_eq!(received[0].1.id, MESSAGE_ID);
        assert_eq!(received[0].1.handle, SENDER_HANDLE);
        assert!(received[0].1.attached);
    }

    fn refusal_ack(reason: &ErrorCode) -> MessageAck {
        MessageAck {
            v: Version::CURRENT,
            id: MESSAGE_ID,
            accepted: false,
            attached: false,
            reason: Some(reason.code().to_owned()),
        }
    }

    #[tokio::test]
    async fn spec_3_6_message_to_another_card_is_refused_and_not_queued() {
        let rig = rig().await;

        let ack = rig
            .link
            .client
            .send_transfer(
                rig.link.server_node.endpoint().id(),
                message_to(card_of(CLIENT_SEED), BODY),
            )
            .await
            .unwrap();

        assert_eq!(ack, refusal_ack(&ErrorCode::Refused));
        assert_eq!(rig.host.received().len(), 0);
    }

    #[tokio::test]
    async fn spec_3_9_message_is_refused_while_the_process_is_stopping() {
        let rig = rig().await;
        rig.host.stopping.store(true, Ordering::SeqCst);

        let ack = rig
            .link
            .client
            .send_transfer(
                rig.link.server_node.endpoint().id(),
                message_to(card_of(SERVER_SEED), BODY),
            )
            .await
            .unwrap();

        assert_eq!(ack, refusal_ack(&ErrorCode::Refused));
        assert_eq!(rig.host.received().len(), 0);
    }

    #[tokio::test]
    async fn spec_3_6_a_refused_message_is_answered_with_the_attached_state_too() {
        let rig = rig().await;
        rig.host.attached.store(true, Ordering::SeqCst);

        let ack = rig
            .link
            .client
            .send_transfer(
                rig.link.server_node.endpoint().id(),
                message_to(card_of(CLIENT_SEED), BODY),
            )
            .await
            .unwrap();

        assert_eq!(
            ack,
            MessageAck {
                attached: true,
                ..refusal_ack(&ErrorCode::Refused)
            }
        );
    }

    fn body_of_bytes(bytes: usize) -> String {
        "x".repeat(bytes)
    }

    #[tokio::test]
    async fn spec_3_6_body_one_byte_over_the_limit_is_too_large_and_the_limit_is_accepted() {
        let rig = rig().await;
        let server = rig.link.server_node.endpoint().id();

        let over = rig
            .link
            .client
            .send_transfer(
                server,
                message_to(
                    card_of(SERVER_SEED),
                    &body_of_bytes(MESSAGE_BODY_LIMIT_BYTES + 1),
                ),
            )
            .await
            .unwrap();
        let at_limit = rig
            .link
            .client
            .send_transfer(
                server,
                message_to(
                    card_of(SERVER_SEED),
                    &body_of_bytes(MESSAGE_BODY_LIMIT_BYTES),
                ),
            )
            .await
            .unwrap();

        assert_eq!(over, refusal_ack(&ErrorCode::TooLarge));
        assert!(at_limit.accepted);
        assert_eq!(rig.host.received().len(), 1);
    }

    #[tokio::test]
    async fn spec_3_6_wrong_recipient_is_refused_before_the_body_is_judged() {
        let rig = rig().await;

        let ack = rig
            .link
            .client
            .send_transfer(
                rig.link.server_node.endpoint().id(),
                message_to(
                    card_of(CLIENT_SEED),
                    &body_of_bytes(MESSAGE_BODY_LIMIT_BYTES + 1),
                ),
            )
            .await
            .unwrap();

        assert_eq!(ack, refusal_ack(&ErrorCode::Refused));
    }

    const OTHER_NETWORK_SECRET: [u8; KEY_LEN] = [8; KEY_LEN];
    const VERSION_BYTE_INDEX: usize = 1;
    const UNSUPPORTED_VERSION: u8 = 2;
    const SPEC_RESET_CODE_OVER_WIRE_LIMIT: u32 = 1;
    const READ_TIMEOUT_RESET_CODE_ON_THE_WIRE: u32 = 2;
    const UNANSWERED_RESET_CODE_ON_THE_WIRE: u32 = 3;
    const SPEC_SERVER_READ_TIMEOUT: Duration = Duration::from_secs(10);

    async fn raw_connection(rig: &Rig) -> Connection {
        rig.link
            .client_node
            .endpoint()
            .connect(rig.link.server_node.endpoint().id(), DIRECT_ALPN)
            .await
            .unwrap()
    }

    async fn raw_exchange(
        connection: &Connection,
        request_bytes: &[u8],
    ) -> Result<Vec<u8>, ReadToEndError> {
        let (mut send, mut recv) = connection.open_bi().await.unwrap();
        let (_write_outcome, response) = tokio::join!(
            async {
                let written = send.write_all(request_bytes).await;
                if written.is_ok() {
                    send.finish().unwrap();
                }
                written
            },
            recv.read_to_end(WIRE_LIMIT_BYTES)
        );
        response
    }

    fn reset_code_of(outcome: &Result<Vec<u8>, ReadToEndError>) -> Option<VarInt> {
        match outcome {
            Err(ReadToEndError::Read(ReadError::Reset(code))) => Some(*code),
            Err(ReadToEndError::Read(_) | ReadToEndError::TooLong) | Ok(_) => None,
        }
    }

    fn sealed_message_to_server(keys: &NetworkKeys) -> Vec<u8> {
        seal_request(
            keys,
            Request::Message(message_to(card_of(SERVER_SEED), BODY)),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn spec_3_15_test_9_message_with_a_wrong_mac_gets_no_response_and_is_not_queued() {
        let rig = rig().await;
        let connection = raw_connection(&rig).await;
        let other_keys = NetworkKeys::derive(&NetworkSecret::from_bytes(OTHER_NETWORK_SECRET));

        let outcome = raw_exchange(&connection, &sealed_message_to_server(&other_keys)).await;

        assert_eq!(
            reset_code_of(&outcome),
            Some(VarInt::from_u32(UNANSWERED_RESET_CODE_ON_THE_WIRE))
        );
        assert_eq!(rig.host.received().len(), 0);
    }

    #[tokio::test]
    async fn spec_3_6_message_of_an_unsupported_version_gets_no_response_and_is_not_queued() {
        let rig = rig().await;
        let connection = raw_connection(&rig).await;
        let mut request_bytes = sealed_message_to_server(&keys());
        request_bytes[VERSION_BYTE_INDEX] = UNSUPPORTED_VERSION;

        let outcome = raw_exchange(&connection, &request_bytes).await;

        assert_eq!(
            reset_code_of(&outcome),
            Some(VarInt::from_u32(UNANSWERED_RESET_CODE_ON_THE_WIRE))
        );
        assert_eq!(rig.host.received().len(), 0);
    }

    fn sealed_probe_and_introduce(keys: &NetworkKeys) -> [Vec<u8>; 2] {
        [
            Request::Probe(Probe {
                v: Version::CURRENT,
                nonce: PROBE_NONCE,
                mac: ZERO_MAC,
            }),
            Request::Introduce(introduction_from_client()),
        ]
        .map(|request| seal_request(keys, request).unwrap())
    }

    #[tokio::test]
    async fn spec_3_6_probe_or_introduce_with_a_wrong_mac_or_an_unsupported_version_gets_no_response()
     {
        let rig = rig().await;
        let connection = raw_connection(&rig).await;
        let other_keys = NetworkKeys::derive(&NetworkSecret::from_bytes(OTHER_NETWORK_SECRET));
        let under_another_secret = sealed_probe_and_introduce(&other_keys);
        let of_an_unsupported_version =
            sealed_probe_and_introduce(&keys()).map(|mut request_bytes| {
                request_bytes[VERSION_BYTE_INDEX] = UNSUPPORTED_VERSION;
                request_bytes
            });

        for request_bytes in under_another_secret
            .into_iter()
            .chain(of_an_unsupported_version)
        {
            let outcome = raw_exchange(&connection, &request_bytes).await;

            assert_eq!(
                reset_code_of(&outcome),
                Some(VarInt::from_u32(UNANSWERED_RESET_CODE_ON_THE_WIRE))
            );
        }
        assert_eq!(rig.host.introduced.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn spec_3_6_stream_past_the_wire_limit_is_reset_with_code_1() {
        let rig = rig().await;
        let connection = raw_connection(&rig).await;

        let outcome = raw_exchange(&connection, &vec![0; WIRE_LIMIT_BYTES + 1]).await;

        assert_eq!(
            reset_code_of(&outcome),
            Some(VarInt::from_u32(SPEC_RESET_CODE_OVER_WIRE_LIMIT))
        );
        assert_eq!(rig.host.received().len(), 0);
    }

    /// Waits until the server has asked the clock to wake it at the read timeout of the stream opened at the instant.
    async fn the_server_asked_the_clock_for_its_read_timeout(
        clock: &StandingClock,
        stream_opened_at: tokio::time::Instant,
    ) {
        clock
            .asked_to_wake(
                "the server read timeout",
                later_by(stream_opened_at, SPEC_SERVER_READ_TIMEOUT),
            )
            .await;
    }

    /// How far short of a deadline a test leaves its handed clock to show a waiter still waiting.
    const ONE_MILLISECOND_SHORT: Duration = Duration::from_millis(1);

    #[tokio::test]
    async fn spec_3_14_server_read_timeout_resets_that_stream_when_its_clock_reads_the_timeout_and_keeps_the_connection()
     {
        let clock = StandingClock::standing_now();
        let stream_opened_at = clock.now();
        let (server_record, mut served) = recorded_events();
        let rig = rig_recording_over(
            RecordingHost::with_card(card_of(SERVER_SEED)),
            clock.monotonic(),
            TransportRecord::new(server_record, test_salt()),
        )
        .await;
        let connection = raw_connection(&rig).await;
        let (mut silent_send, mut silent_recv) = connection.open_bi().await.unwrap();
        silent_send.write_all(&[0]).await.unwrap();
        the_server_asked_the_clock_for_its_read_timeout(&clock, stream_opened_at).await;

        clock.move_forward(SPEC_SERVER_READ_TIMEOUT);
        let outcome = answered_within(
            WAKE_ASKED_WAIT,
            "reset of the stream the server read timeout ended",
            silent_recv.read_to_end(WIRE_LIMIT_BYTES),
        )
        .await
        .or_fail_the_test();

        assert_eq!(
            reset_code_of(&outcome),
            Some(VarInt::from_u32(READ_TIMEOUT_RESET_CODE_ON_THE_WIRE))
        );
        let recorded = next_recorded(&mut served, "direct.request_served")
            .await
            .or_fail_the_test();
        let served_connection = recorded_field(&recorded, "connection");
        assert_eq!(
            recorded,
            vec![
                (
                    "peer",
                    serde_json::Value::from(ShortId::from(&card_of(CLIENT_SEED)).text())
                ),
                ("connection", served_connection),
                ("outcome", serde_json::Value::from("unanswered")),
                ("error", serde_json::Value::from("read_timeout")),
                (
                    "elapsed_ms",
                    serde_json::Value::from(milliseconds_of(SPEC_SERVER_READ_TIMEOUT))
                ),
            ]
        );
        assert_eq!(connection.close_reason(), None);
        let next = raw_exchange(&connection, &sealed_message_to_server(&keys()))
            .await
            .unwrap();
        assert!(matches!(
            open_response(&keys(), &next).unwrap(),
            Response::MessageAck(MessageAck { accepted: true, .. })
        ));
    }

    #[tokio::test]
    async fn spec_3_14_server_read_timeout_leaves_a_stream_that_completes_a_millisecond_before_its_clock_reads_the_timeout()
     {
        let clock = StandingClock::standing_now();
        let stream_opened_at = clock.now();
        let rig = rig_over(
            RecordingHost::with_card(card_of(SERVER_SEED)),
            clock.monotonic(),
        )
        .await;
        let connection = raw_connection(&rig).await;
        let request = sealed_message_to_server(&keys());
        let (mut slow_send, mut slow_recv) = connection.open_bi().await.unwrap();
        slow_send.write_all(&request[..1]).await.unwrap();
        the_server_asked_the_clock_for_its_read_timeout(&clock, stream_opened_at).await;

        clock.move_forward(SPEC_SERVER_READ_TIMEOUT.saturating_sub(ONE_MILLISECOND_SHORT));
        slow_send.write_all(&request[1..]).await.unwrap();
        slow_send.finish().unwrap();
        let response = answered_within(
            WAKE_ASKED_WAIT,
            "response to the request completed before the server read timeout",
            slow_recv.read_to_end(WIRE_LIMIT_BYTES),
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert!(matches!(
            open_response(&keys(), &response).unwrap(),
            Response::MessageAck(MessageAck { accepted: true, .. })
        ));
    }

    const PROBE_NONCE_REVERSED: Nonce = reversed(PROBE_NONCE);

    /// The bytes in the opposite order.
    const fn reversed<const LENGTH: usize>(mut bytes: [u8; LENGTH]) -> [u8; LENGTH] {
        bytes.reverse();
        bytes
    }
    const SENDER_DIRECT_ADDRESS: &str = "127.0.0.1:4000";
    /// How many failed requests one after another, each on a connection of its own, bring some connection's id again where nothing keeps the freed one's.
    const REQUESTS_UNTIL_AN_ID_COMES_AGAIN: usize = 300;
    pub const SPEC_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
    const SPEC_ACK_TIMEOUT: Duration = Duration::from_secs(10);
    pub const SPEC_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
    const TIMEOUT_SLACK: Duration = Duration::from_secs(1);
    const SHORT_TIMEOUT: Duration = Duration::from_millis(300);

    #[tokio::test]
    async fn observability_decision_9_a_message_ack_carries_the_attached_state_its_delivery_read_though_the_client_left_after()
     {
        let rig = rig_over(
            RecordingHost {
                detaches_on_delivery: true,
                ..RecordingHost::with_card(card_of(SERVER_SEED))
            },
            Arc::new(RuntimeClock),
        )
        .await;
        rig.host.attached.store(true, Ordering::SeqCst);

        let ack = rig
            .link
            .client
            .send_transfer(
                rig.link.server_node.endpoint().id(),
                message_to(card_of(SERVER_SEED), BODY),
            )
            .await
            .unwrap();

        assert!(ack.accepted);
        assert!(ack.attached);
        assert!(!rig.host.is_attached());
    }

    #[tokio::test]
    async fn spec_3_6_probe_is_answered_with_its_nonce_and_the_attached_state() {
        let rig = rig().await;
        rig.host.attached.store(true, Ordering::SeqCst);

        let ack = rig
            .link
            .client
            .probe(rig.link.server_node.endpoint().id(), PROBE_NONCE)
            .await
            .unwrap();

        assert_eq!(ack.v, Version::CURRENT);
        assert_eq!(ack.nonce, PROBE_NONCE);
        assert!(ack.attached);
        assert_ne!(ack.mac, ZERO_MAC);
    }

    impl DirectClient {
        /// Probes a peer of which one session alone was met.
        pub(crate) async fn probe(
            &self,
            to: EndpointId,
            nonce: Nonce,
        ) -> Result<ProbeAck, DirectError> {
            self.probe_past_a_leaving_session(to, nonce, || false).await
        }

        /// Introduces this node by an Introduce written before the dial to a peer of which one session alone was met.
        pub(crate) async fn introduce(
            &self,
            to: EndpointId,
            introduce: wire::Introduce,
        ) -> Result<IntroduceAck, DirectError> {
            self.introduce_once_connected(to, || false, || introduce.clone())
                .await
        }
    }

    fn introduction_from_client() -> wire::Introduce {
        wire::Introduce {
            v: Version::CURRENT,
            handle: Some(SENDER_HANDLE.to_owned()),
            public: b"{}".to_vec(),
            attached: true,
            addr: wire::Addr::from_endpoint_report([], [SENDER_DIRECT_ADDRESS.parse().unwrap()]),
            mac: ZERO_MAC,
        }
    }

    const SILENCE_OF_A_GONE_PROCESS_JUDGED: Duration =
        GONE_PROCESS_SILENCE.saturating_add(HEARING_SAMPLE_INTERVAL);

    /// A register clock reading the runtime's now plus however far the test has moved it forward, counting its readings.
    #[derive(Clone, Default)]
    struct ClockMovedByTheTest {
        shifted: ShiftedClock,
        readings: Arc<AtomicU64>,
    }

    impl MonotonicTime for ClockMovedByTheTest {
        fn now(&self) -> tokio::time::Instant {
            self.readings.fetch_add(1, Ordering::SeqCst);
            self.shifted.now()
        }

        fn reached(
            &self,
            deadline: tokio::time::Instant,
        ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            self.shifted.reached(deadline)
        }

        fn slept(&self) -> Duration {
            self.shifted.slept()
        }

        fn world_reached(
            &self,
            deadline: WorldInstant,
        ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            self.shifted.world_reached(deadline)
        }
    }

    impl ClockMovedByTheTest {
        fn monotonic(&self) -> MonotonicClock {
            Arc::new(self.clone())
        }

        /// Moves every later reading forward by the duration.
        fn move_forward(&self, by: Duration) {
            self.shifted.move_forward(by);
        }

        /// Waits until the register reads the clock again, which, while no connection opens or closes, is a hearing sample of a held connection, failing by name when none comes within the wait.
        async fn hearing_sampled(&self) {
            let readings_before = self.readings.load(Ordering::SeqCst);
            found_within(
                HEARING_SAMPLED_WAIT,
                "hearing sampled by the register",
                async || (self.readings.load(Ordering::SeqCst) > readings_before).then_some(()),
            )
            .await
            .or_fail_the_test();
        }
    }

    const HEARING_SAMPLED_WAIT: Duration = SILENCE_OF_A_GONE_PROCESS_JUDGED;

    #[tokio::test]
    async fn spec_3_8_an_introduce_keeps_every_live_connection_accepted_from_its_sender_whatever_address_it_carries()
     {
        let rig = rig().await;
        let server = rig.link.server_node.endpoint().id();
        let earlier = raw_connection(&rig).await;
        raw_exchange(&earlier, &sealed_message_to_server(&keys()))
            .await
            .unwrap();
        let register = rig.link.server_node.held_connections();
        let past_the_silence = tokio::time::Instant::now() + SILENCE_OF_A_GONE_PROCESS_JUDGED;
        found_within(
            SETTLED_WAIT,
            "earlier connection heard past the silence of a gone process after its exchange",
            async || {
                every_held_of_heard_since(&register, card_of(CLIENT_SEED), past_the_silence)
                    .then_some(())
            },
        )
        .await
        .or_fail_the_test();

        rig.link
            .client
            .introduce(server, introduction_from_client())
            .await
            .unwrap();
        let answered_on_the_earlier_connection =
            raw_exchange(&earlier, &sealed_message_to_server(&keys()))
                .await
                .map(|response| open_response(&keys(), &response).unwrap());

        assert!(
            matches!(
                answered_on_the_earlier_connection,
                Ok(Response::MessageAck(MessageAck { accepted: true, .. }))
            ),
            "{answered_on_the_earlier_connection:?}"
        );
    }

    /// Dials the server under the client's card from a process of its own on a port no other running test of this user is given, answers one Message there, and ends that process without closing its connection.
    async fn connection_from_a_process_that_vanished(server: iroh::EndpointAddr) {
        connection_from_a_vanished_process_of(
            SecretKey::from_bytes(&[CLIENT_SEED; KEY_LEN]),
            server,
        )
        .await;
    }

    /// Dials the server under the card from a process of its own, answers one Message there, and ends that process without closing its connection, returning once every datagram it sent has reached the server.
    async fn connection_from_a_vanished_process_of(card: SecretKey, server: iroh::EndpointAddr) {
        connections_from_a_vanished_process_of(card, server, DIRECT_ALPN, 1, None).await;
    }

    /// Dials the server under the card and the protocol so many times from a process of its own, answers one Message on each connection, and ends that process without closing them, having asked for the silence that ends them or for the program's own, returning once every datagram it sent has reached the server.
    async fn connections_from_a_vanished_process_of(
        card: SecretKey,
        server: iroh::EndpointAddr,
        alpn: &'static [u8],
        connections: usize,
        silence_ms: Option<VarInt>,
    ) {
        let dialed = server.clone();
        tokio::task::spawn_blocking(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let vanished = runtime.block_on(async {
                let port = port_for_one_test();
                let on_a_port_of_this_test = EndpointPlacement::OnEveryAddress(ChosenPlacement {
                    udp_port: Some(port),
                    ..ChosenPlacement::default()
                });
                let node = bind_placed(card, Arc::new(RuntimeClock), on_a_port_of_this_test).await;
                let node = match silence_ms {
                    Some(silence_ms) => {
                        node.bound_again_ending_a_silence_of(silence_ms, port.get())
                            .await
                    }
                    None => node,
                };
                let server_id = dialed.id;
                node.replace_address(dialed);
                let mut left_open = Vec::new();
                for _ in 0..connections {
                    let connection = node.endpoint().connect(server_id, alpn).await.unwrap();
                    raw_exchange(&connection, &sealed_message_to_server(&keys()))
                        .await
                        .unwrap();
                    left_open.push(connection);
                }
                (node, left_open)
            });
            drop(runtime);
            drop(vanished);
        })
        .await
        .unwrap();
        every_datagram_sent_before_has_reached(server).await;
    }

    /// How many connections from the card the endpoint's register holds, whether or not any is still alive.
    fn connections_held_from(endpoint: &NodeEndpoint, card: wire::WirePublicKey) -> usize {
        endpoint
            .held_connections()
            .held()
            .get(&card)
            .map_or(0, |of_card| of_card.connections.len())
    }

    fn connections_held_open_from(
        endpoint: &NodeEndpoint,
        card: wire::WirePublicKey,
    ) -> Vec<Connection> {
        connections_open_with(&endpoint.held_connections(), card)
    }

    /// Every live connection to or from the card the register holds.
    pub fn connections_open_with(
        register: &HeldConnections,
        card: wire::WirePublicKey,
    ) -> Vec<Connection> {
        register
            .held()
            .get(&card)
            .into_iter()
            .flat_map(|of_card| &of_card.connections)
            .filter_map(|accepted| accepted.connection.upgrade())
            .collect()
    }

    /// Closes the connection as the register does once it finds the process at its other end gone.
    pub fn close_for_a_gone_process(register: &HeldConnections, connection: &Connection) {
        let found_gone = register
            .held()
            .get_mut(&wire::WirePublicKey::from(connection.remote_id()))
            .map(|of_card| {
                take_superseded(of_card, |held_connection| {
                    held_connection.id == ConnectionId::of(connection)
                })
            })
            .unwrap();
        register.close_superseded(found_gone);
    }

    /// Whether the register holds a connection to or from the card and would close each one it holds as a gone process's at its clock's reading.
    pub fn every_connection_reads_as_gone(
        register: &HeldConnections,
        card: wire::WirePublicKey,
    ) -> bool {
        let now = register.monotonic.now();
        register.held().get(&card).is_some_and(|of_card| {
            !of_card.connections.is_empty()
                && of_card
                    .connections
                    .iter()
                    .all(|held_connection| held_connection.is_from_a_gone_process(now))
        })
    }

    #[tokio::test]
    async fn spec_3_8_an_introduce_closes_the_connection_accepted_from_its_senders_process_that_is_gone()
     {
        let clock = ClockMovedByTheTest::default();
        let rig = rig_over(
            RecordingHost::with_card(card_of(SERVER_SEED)),
            clock.monotonic(),
        )
        .await;
        let server = rig.link.server_node.endpoint().id();
        connection_from_a_process_that_vanished(rig.link.server_node.endpoint().addr()).await;
        let vanished = connections_held_open_from(&rig.link.server_node, card_of(CLIENT_SEED));
        clock.hearing_sampled().await;
        clock.move_forward(SILENCE_OF_A_GONE_PROCESS_JUDGED);
        clock.hearing_sampled().await;

        rig.link
            .client
            .introduce(server, introduction_from_client())
            .await
            .unwrap();
        let probed_on_the_kept_connection = rig.link.client.probe(server, PROBE_NONCE).await;

        assert_eq!(vanished.len(), 1);
        assert!(
            vanished
                .iter()
                .all(|connection| connection.close_reason() == Some(ConnectionError::LocallyClosed)),
            "{:?}",
            vanished.iter().map(Connection::close_reason).collect::<Vec<_>>()
        );
        assert_eq!(probed_on_the_kept_connection.unwrap().nonce, PROBE_NONCE);
    }

    const SAMPLERS_DONE_WAIT: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn spec_3_8_an_accept_a_router_shutdown_cuts_short_holds_its_connection_no_longer_than_the_connection_lives()
     {
        let host = RecordingHost::with_card(card_of(SERVER_SEED));
        let server_node = bind_node(SERVER_SEED).await;
        let client_node = bind_node(CLIENT_SEED).await;
        client_node.replace_address(server_node.endpoint().addr());
        let server = Arc::new(DirectServer::new(keys(), host, &server_node));
        let (dialed, accepted) = tokio::join!(
            client_node
                .endpoint()
                .connect(server_node.endpoint().id(), DIRECT_ALPN),
            async {
                let incoming = server_node
                    .endpoint()
                    .next_dial_from(&client_node.endpoint().sockets_dialed_from())
                    .await
                    .unwrap();
                incoming.accept().unwrap().await.unwrap()
            }
        );
        let accepted_closed = accepted.weak_handle().closed();
        let serving = tokio::spawn({
            let server = Arc::clone(&server);
            async move { server.accept(accepted).await }
        });
        let dialed = dialed.unwrap();
        raw_exchange(&dialed, &sealed_message_to_server(&keys()))
            .await
            .unwrap();
        let held_while_serving = connections_held_from(&server_node, card_of(CLIENT_SEED));

        serving.abort();
        drop(serving.await);
        dialed.close(VarInt::from_u32(0), b"");
        let all_forgotten = timeout(SAMPLERS_DONE_WAIT, async {
            accepted_closed.await;
            while connections_held_from(&server_node, card_of(CLIENT_SEED)) > 0 {
                tokio::task::yield_now().await;
            }
        })
        .await;

        assert_eq!(held_while_serving, 1);
        assert!(
            all_forgotten.is_ok(),
            "the register still holds {} connection(s) from the client within {SAMPLERS_DONE_WAIT:?} after the accept was cut short and the connection closed",
            connections_held_from(&server_node, card_of(CLIENT_SEED))
        );
    }

    /// A clock that moves a gone process's silence forward at every reading, so every held connection reads as gone when judged.
    fn clock_reading_every_connection_as_gone() -> MonotonicClock {
        LeapingClock::leaping_by(GONE_PROCESS_SILENCE).monotonic()
    }

    #[tokio::test]
    async fn spec_3_8_closing_the_connections_of_a_gone_card_closes_the_gossip_connection_this_endpoint_dialed_to_it()
     {
        let register = HeldConnections::new(
            clock_reading_every_connection_as_gone(),
            dropping_transport(),
        );
        let this_node = bind_node_holding(SERVER_SEED, register.clone()).await;
        let gone_node = bind_node(CLIENT_SEED).await;
        this_node.replace_address(gone_node.endpoint().addr());
        let (dialed, accepted) = tokio::join!(
            this_node
                .endpoint()
                .connect(gone_node.endpoint().id(), GOSSIP_ALPN),
            async {
                let incoming = gone_node
                    .endpoint()
                    .next_dial_from(&this_node.endpoint().sockets_dialed_from())
                    .await
                    .unwrap();
                incoming.accept().unwrap().await
            }
        );
        let dialed = dialed.unwrap();
        let _accepted = accepted.unwrap();

        register.hear_what_reached(card_of(CLIENT_SEED));
        register.close_silent_of(card_of(CLIENT_SEED));

        assert_eq!(dialed.close_reason(), Some(ConnectionError::LocallyClosed));
    }

    const MISSED_COUNT_CASES: u64 = 500;
    const MISSED_COUNT_SPREAD: u64 = 0x9E37_79B9_7F4A_7C15;
    const SALT_BYTE: u8 = 0x5a;
    const SPEC_SUPERSEDED_CLOSE_CODE: u64 = 410;

    use crate::test_waits::{
        RecordedEvent, next_recorded, next_recorded_meeting, record_dropping_every_event,
        recorded_events, recorded_until,
    };
    #[cfg(feature = "relay")]
    use crate::{
        net::endpoint::tests::QUIC_IDLE_TIMEOUT,
        test_waits::{RECORDED_EVENT_WITHIN, next_recorded_within},
    };

    /// Every event the run record has handed the receiver so far, in order.
    pub fn recorded_so_far(
        receiver: &mut tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
    ) -> Vec<RecordedEvent> {
        std::iter::from_fn(|| receiver.try_recv().ok()).collect()
    }

    /// The longest a test waits for a counters snapshot: two of the 60 s between snapshots of `spec/observability.md` decision 9, so a start that moved the paused clock still meets the first.
    const COUNTERS_SNAPSHOT_WITHIN: Duration = Duration::from_secs(120);
    pub const STATE_COUNTERS: &str = "state.counters";
    /// The 60 s between two counters snapshots of `spec/observability.md` decision 9.
    pub const SPEC_STATE_SNAPSHOT_INTERVAL: Duration = Duration::from_secs(60);
    /// How long a member hears no payload before it takes itself for deaf, as spec 3.8 gives it.
    pub const SPEC_DEAF_TIMEOUT: Duration = Duration::from_secs(15);
    /// The longest a test waits for a counters snapshot once its handed clock reads it due, which the runtime's timer would never reach on a clock an hour ahead.
    const SNAPSHOT_ONCE_THE_CLOCK_READS_IT_WITHIN: Duration = Duration::from_secs(5);
    /// The name of the first field of a counters snapshot, which holds the moment it was taken.
    pub const MOMENT: &str = "moment";
    /// The moment a process takes its first counters snapshot.
    pub const START_MOMENT: &str = "start";
    /// The moment a process takes the counters snapshot due one interval after its last.
    pub const INTERVAL_MOMENT: &str = "interval";

    /// Whether the counters snapshot was taken at the moment, named by its first field.
    pub fn was_taken_at(snapshot: &crate::event::EventFields, moment: &str) -> bool {
        snapshot
            .first()
            .is_some_and(|(name, value)| *name == MOMENT && *value == moment)
    }

    /// The instant on the test's clock at which the next `state.counters` event reached the receiver, with its fields, failing by name when none comes within the wait.
    pub async fn next_counters_snapshot(
        receiver: &mut tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
    ) -> (tokio::time::Instant, crate::event::EventFields) {
        let fields = next_recorded_meeting(
            receiver,
            STATE_COUNTERS,
            |_fields| true,
            COUNTERS_SNAPSHOT_WITHIN,
        )
        .await
        .or_fail_the_test();
        (tokio::time::Instant::now(), fields)
    }

    /// The longest a test waits for a member's counters snapshot at the interval: the snapshot interval since its start, then a second.
    pub const INTERVAL_SNAPSHOT_WITHIN: Duration =
        SPEC_STATE_SNAPSHOT_INTERVAL.saturating_add(Duration::from_secs(1));
    /// The event a gossip payload the node took is recorded under.
    pub const PAYLOAD_ACCEPTED: &str = "gossip.payload_accepted";
    /// The event a direct request a client sent is recorded under.
    pub const REQUEST_SENT: &str = "direct.request_sent";

    /// The deadline the gossip join timeout asks a clock standing at its reading to wake it at.
    pub fn deadline_of_the_gossip_join_timeout(
        clock: &StandingClock,
    ) -> BTreeSet<tokio::time::Instant> {
        BTreeSet::from([clock
            .now()
            .checked_add(crate::net::gossip::tests::SPEC_JOIN_TIMEOUT)
            .unwrap()])
    }

    /// The events recorded before the clock was moved to read a counters snapshot due one interval past its reading, and the fields of the snapshot meeting the condition recorded once it was, failing by the waiter's name when it never asks to be woken or when the clock holds any deadline beyond those the caller expected and this snapshot's own, which the call then adds to them.
    pub async fn counters_snapshot_one_interval_on(
        clock: &StandingClock,
        receiver: &mut tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        waiter: &str,
        expected_asked: &mut BTreeSet<tokio::time::Instant>,
        meets: impl Fn(&crate::event::EventFields) -> bool + Send + Sync,
    ) -> (Vec<RecordedEvent>, crate::event::EventFields) {
        let snapshot_due = clock
            .now()
            .checked_add(SPEC_STATE_SNAPSHOT_INTERVAL)
            .unwrap();
        expected_asked.insert(snapshot_due);
        clock.asked_exactly(waiter, expected_asked).await;
        let before_the_clock_moved = recorded_so_far(receiver);
        clock.move_late_past(snapshot_due);
        let snapshot = next_recorded_meeting(
            receiver,
            STATE_COUNTERS,
            meets,
            SNAPSHOT_ONCE_THE_CLOCK_READS_IT_WITHIN,
        )
        .await
        .or_fail_the_test();
        (before_the_clock_moved, snapshot)
    }

    /// How long iroh documents an endpoint to take to close.
    pub const IROH_DOCUMENTED_CLOSE_LATENCY: Duration = Duration::from_secs(3);

    /// What a close may take beyond the latency iroh documents, since a close that waits on a peer's connection ends just past it.
    const CLOSE_SLACK: Duration = Duration::from_secs(2);

    /// Waits for the endpoint's close to finish, failing by name when it takes longer than iroh documents plus the slack.
    pub async fn closed_within_the_documented_latency(close: impl Future<Output = ()>) {
        answered_within(
            IROH_DOCUMENTED_CLOSE_LATENCY.saturating_add(CLOSE_SLACK),
            "endpoint close",
            close,
        )
        .await
        .or_fail_the_test();
    }

    /// The kind a direct request that introduces its sender is recorded under.
    pub const INTRODUCE_KIND: &str = "introduce";
    const KIND_FIELD: &str = "kind";
    const PEER_FIELD: &str = "peer";

    /// Every event recorded before the next `direct.request_sent` of an Introduce to the peer whose fields also meet the condition, in order, and that event's fields, failing with the name and the events seen when none comes within the bound.
    pub async fn recorded_until_introduce_sent_to(
        receiver: &mut tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        peer: &serde_json::Value,
        also: impl Fn(&crate::event::EventFields) -> bool + Send + Sync,
        within: Duration,
    ) -> (Vec<RecordedEvent>, crate::event::EventFields) {
        recorded_until(
            receiver,
            REQUEST_SENT,
            |fields| {
                field(fields, KIND_FIELD) == Some(&serde_json::Value::from(INTRODUCE_KIND))
                    && field(fields, PEER_FIELD) == Some(peer)
                    && also(fields)
            },
            within,
        )
        .await
        .or_fail_the_test()
    }

    /// The salt every test register hashes locations under.
    pub fn test_salt() -> crate::trace::LocationSalt {
        crate::trace::LocationSalt::from_random_bytes(
            [SALT_BYTE; crate::trace::LOCATION_SALT_BYTES],
        )
    }

    /// A transport record whose sink drops every event, hashing under the test salt.
    pub fn dropping_transport() -> TransportRecord {
        TransportRecord::new(record_dropping_every_event(), test_salt())
    }

    /// A register on the runtime's monotonic clock that hands each event to the record, hashing under the test salt.
    pub fn register_recording_to(record: crate::event::RunRecord) -> HeldConnections {
        HeldConnections::new(
            Arc::new(RuntimeClock),
            TransportRecord::new(record, test_salt()),
        )
    }

    /// A register on the runtime's monotonic clock whose record drops every event.
    pub fn unrecorded_register() -> HeldConnections {
        register_recording_to(record_dropping_every_event())
    }

    /// The value of the field of the name among the fields.
    pub fn field<'a>(
        fields: &'a crate::event::EventFields,
        name: &str,
    ) -> Option<&'a serde_json::Value> {
        fields
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value)
    }

    /// The value of the named field of a recorded event, failing by the field's name and the event when it has none.
    fn recorded_field(recorded: &crate::event::EventFields, name: &str) -> serde_json::Value {
        field(recorded, name)
            .cloned()
            .unwrap_or_else(|| panic!("{recorded:?} records no field {name}"))
    }

    #[tokio::test]
    async fn observability_decision_9_a_connection_is_recorded_opened_by_direction_and_protocol_closing_with_estafettes_code_and_reason_and_closed_on_both_sides()
     {
        let (this_record, mut this_side) = recorded_events();
        let (peer_record, mut peer_side) = recorded_events();
        let register = HeldConnections::new(
            clock_reading_every_connection_as_gone(),
            super::super::endpoint::TransportRecord::new(this_record, test_salt()),
        );
        let this_node = bind_node_holding(SERVER_SEED, register.clone()).await;
        let peer_node = bind_node_holding(
            CLIENT_SEED,
            HeldConnections::new(
                Arc::new(RuntimeClock),
                super::super::endpoint::TransportRecord::new(peer_record, test_salt()),
            ),
        )
        .await;
        this_node.replace_address(peer_node.endpoint().addr());
        let router = peer_node.endpoint().start_router(|protocols| {
            protocols.accept(
                DIRECT_ALPN,
                DirectServer::new(
                    keys(),
                    RecordingHost::with_card(card_of(CLIENT_SEED)),
                    &peer_node,
                ),
            )
        });
        let dialed = this_node
            .endpoint()
            .connect(peer_node.endpoint().id(), DIRECT_ALPN)
            .await
            .unwrap();
        let peer_short = ShortId::from(&card_of(CLIENT_SEED)).text();
        let this_short = ShortId::from(&card_of(SERVER_SEED)).text();

        let opened = next_recorded(&mut this_side, "transport.connection_opened")
            .await
            .or_fail_the_test();
        let accepted = next_recorded(&mut peer_side, "transport.connection_opened")
            .await
            .or_fail_the_test();
        register.hear_what_reached(card_of(CLIENT_SEED));
        register.close_silent_of(card_of(CLIENT_SEED));
        let closing = next_recorded(&mut this_side, "transport.connection_closing")
            .await
            .or_fail_the_test();
        let closed_on_this_side = next_recorded(&mut this_side, "transport.connection_closed")
            .await
            .or_fail_the_test();
        let closed_on_the_peer = next_recorded(&mut peer_side, "transport.connection_closed")
            .await
            .or_fail_the_test();

        let connection = serde_json::Value::from(dialed.stable_id());
        assert_eq!(
            opened,
            vec![
                ("connection", connection.clone()),
                ("peer", serde_json::Value::from(peer_short.clone())),
                ("direction", serde_json::Value::from("dialed")),
                ("protocol", serde_json::Value::from("direct")),
            ]
        );
        assert_eq!(
            field(&accepted, "peer"),
            Some(&serde_json::Value::from(this_short))
        );
        assert_eq!(
            field(&accepted, "direction"),
            Some(&serde_json::Value::from("accepted"))
        );
        assert_eq!(
            closing,
            vec![
                ("connection", connection.clone()),
                ("peer", serde_json::Value::from(peer_short)),
                ("code", serde_json::Value::from(SPEC_SUPERSEDED_CLOSE_CODE)),
                ("reason", serde_json::Value::from("superseded")),
            ]
        );
        assert_eq!(
            closed_on_this_side,
            vec![
                ("connection", connection),
                ("side", serde_json::Value::from("this_side"))
            ]
        );
        assert_eq!(
            field(&closed_on_the_peer, "side"),
            Some(&serde_json::Value::from("peer"))
        );
        assert_eq!(
            field(&closed_on_the_peer, "code"),
            Some(&serde_json::Value::from(SPEC_SUPERSEDED_CLOSE_CODE))
        );
        assert_eq!(
            field(&closed_on_the_peer, "reason"),
            Some(&serde_json::Value::from("superseded"))
        );
        drop(router);
    }

    #[tokio::test]
    async fn observability_decision_9_and_6_a_paths_opening_and_selection_carry_its_kind_port_salted_hash_and_round_trip_never_its_address()
     {
        let (this_record, mut this_side) = recorded_events();
        let this_node = bind_node_holding(
            SERVER_SEED,
            HeldConnections::new(
                Arc::new(RuntimeClock),
                super::super::endpoint::TransportRecord::new(this_record, test_salt()),
            ),
        )
        .await;
        let peer_node = bind_node(CLIENT_SEED).await;
        this_node.replace_address(peer_node.endpoint().addr());
        let router = peer_node.endpoint().start_router(|protocols| {
            protocols.accept(
                DIRECT_ALPN,
                DirectServer::new(
                    keys(),
                    RecordingHost::with_card(card_of(CLIENT_SEED)),
                    &peer_node,
                ),
            )
        });
        let dialed = this_node
            .endpoint()
            .connect(peer_node.endpoint().id(), DIRECT_ALPN)
            .await
            .unwrap();

        let opened = next_recorded(&mut this_side, "transport.path_opened")
            .await
            .or_fail_the_test();
        let selected = next_recorded(&mut this_side, "transport.path_selected")
            .await
            .or_fail_the_test();

        let selected_path = dialed
            .paths()
            .iter()
            .find(iroh::endpoint::Path::is_selected)
            .map(|path| path.remote_addr().clone())
            .unwrap();
        let iroh::TransportAddr::Ip(address) = selected_path else {
            panic!("a path between two local endpoints is direct: {selected_path:?}");
        };
        let expected_hash =
            super::super::endpoint::LocationHash::of(&test_salt(), &address.to_string()).hex();
        for fields in [&opened, &selected] {
            assert_eq!(
                field(fields, "connection"),
                Some(&serde_json::Value::from(dialed.stable_id()))
            );
            assert_eq!(
                field(fields, "kind"),
                Some(&serde_json::Value::from("direct"))
            );
            assert_eq!(
                field(fields, "port"),
                Some(&serde_json::Value::from(address.port()))
            );
            assert_eq!(
                field(fields, "location"),
                Some(&serde_json::Value::from(expected_hash.clone()))
            );
            assert!(
                field(fields, "rtt_ms").is_some_and(serde_json::Value::is_u64),
                "{fields:?}"
            );
            let rendered = serde_json::Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| ((*key).to_owned(), value.clone()))
                    .collect(),
            )
            .to_string();
            assert!(!rendered.contains(&address.ip().to_string()), "{rendered}");
        }
        drop(router);
    }

    const SERVER_HANDLING_MS: u64 = 1234;
    const MESSAGE_ID_TEXT: &str = "10213243-5465-7687-98a9-bacbdcedfe0f";

    /// A host that holds its card and takes `SERVER_HANDLING_MS` on the shared clock to receive each message.
    #[derive(Clone)]
    struct SlowHost {
        card: wire::WirePublicKey,
        clock: StandingClock,
    }

    impl DirectHost for SlowHost {
        fn is_stopping(&self) -> bool {
            false
        }

        fn own_card(&self) -> Option<wire::WirePublicKey> {
            Some(self.card)
        }

        fn is_attached(&self) -> bool {
            false
        }

        fn receive_message(&self, _sender: wire::WirePublicKey, _message: Message) -> bool {
            self.clock
                .move_forward(Duration::from_millis(SERVER_HANDLING_MS));
            false
        }

        fn receive_file(
            &self,
            _sender: wire::WirePublicKey,
            _file: wire::SentFile,
        ) -> impl Future<Output = Result<bool, AckRefusal>> + Send {
            std::future::ready(Err(AckRefusal::Refused))
        }

        fn has_arrived(&self, _sender: wire::WirePublicKey, _transfer: wire::MessageId) -> bool {
            false
        }

        fn receive_introduce(
            &self,
            _sender: wire::WirePublicKey,
            _introduce: wire::Introduce,
        ) -> IntroduceAck {
            own_introduction(false)
        }
    }

    /// A recording client linked to a recording server over a slow host, both registers on one clock the host moves.
    struct RecordingLink {
        client: DirectClient,
        server_id: EndpointId,
        sent: tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        served: tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        _router: StartedRouter,
    }

    async fn recording_link_over_a_slow_host() -> RecordingLink {
        let shared_clock = StandingClock::standing_now();
        let clock = shared_clock.monotonic();
        let (client_record, sent) = recorded_events();
        let (server_record, served) = recorded_events();
        let server_node = bind_node_holding(
            SERVER_SEED,
            HeldConnections::new(
                Arc::clone(&clock),
                super::super::endpoint::TransportRecord::new(server_record, test_salt()),
            ),
        )
        .await;
        let client_register = HeldConnections::new(
            clock,
            super::super::endpoint::TransportRecord::new(client_record, test_salt()),
        );
        let client_node = bind_node_holding(CLIENT_SEED, client_register.clone()).await;
        let router = server_node.endpoint().start_router(|protocols| {
            protocols.accept(
                DIRECT_ALPN,
                DirectServer::new(
                    keys(),
                    SlowHost {
                        card: card_of(SERVER_SEED),
                        clock: shared_clock,
                    },
                    &server_node,
                ),
            )
        });
        client_node.replace_address(server_node.endpoint().addr());
        let client = DirectClient::new(
            client_node.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            client_register,
        );
        RecordingLink {
            client,
            server_id: server_node.endpoint().id(),
            sent,
            served,
            _router: router,
        }
    }

    /// A node that dialed a peer over a loopback relay alone and holds the connection, with the events the node recorded.
    #[cfg(feature = "relay")]
    struct RelayDialedLink {
        relay: iroh_relay::server::Server,
        relay_address: iroh::RelayUrl,
        this_side: tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        dialed: Connection,
        _this_node: NodeEndpoint,
        _peer_node: NodeEndpoint,
        _router: StartedRouter,
    }

    #[test]
    fn member_wishes_4_the_path_kind_picked_is_the_selected_paths_and_none_while_none_is_selected()
    {
        const KINDS: [LocationKind; 3] = [
            LocationKind::Direct,
            LocationKind::Relay,
            LocationKind::Other,
        ];
        const MOST_UNSELECTED_PATHS: usize = 6;
        for case in 0..CATCH_ALL_CASES {
            let mut draws = Draws::seeded(case);
            let mut paths: Vec<(bool, LocationKind)> = (0..draws
                .usize_through(MOST_UNSELECTED_PATHS))
                .map(|_| (false, draws.pick(&KINDS)))
                .collect();

            assert_eq!(selected_kind(paths.iter().copied()), None, "{paths:?}");

            let selected = draws.pick(&KINDS);
            paths.insert(draws.usize_through(paths.len()), (true, selected));

            assert_eq!(
                selected_kind(paths.iter().copied()),
                Some(selected),
                "{paths:?}"
            );
        }
    }

    /// A relay server on a local port, and its URL.
    #[cfg(feature = "relay")]
    pub async fn local_relay() -> (iroh_relay::server::Server, iroh::RelayUrl) {
        use iroh_relay::server::{RelayConfig, Server, ServerConfig};

        let mut relay_config = ServerConfig::default();
        relay_config.relay = Some(RelayConfig::new(std::net::SocketAddr::from((
            std::net::Ipv4Addr::LOCALHOST,
            0,
        ))));
        let relay = Server::spawn(relay_config).await.unwrap();
        let relay_address = format!("http://{}/", relay.http_addr().unwrap())
            .parse()
            .unwrap();
        (relay, relay_address)
    }

    #[cfg(feature = "relay")]
    async fn dialed_over_a_loopback_relay_alone() -> RelayDialedLink {
        let (relay, relay_address) = local_relay().await;
        let (this_record, this_side) = recorded_events();
        let this_node = bind_node_with_relays(
            SERVER_SEED,
            HeldConnections::new(
                Arc::new(RuntimeClock),
                super::super::endpoint::TransportRecord::new(this_record, test_salt()),
            ),
            vec![relay_address.clone()],
        )
        .await;
        let peer_node = bind_node_with_relays(
            CLIENT_SEED,
            unrecorded_register(),
            vec![relay_address.clone()],
        )
        .await;
        this_node.replace_address(iroh::EndpointAddr::from_parts(
            peer_node.endpoint().id(),
            [iroh::TransportAddr::Relay(relay_address.clone())],
        ));
        let router = peer_node.endpoint().start_router(|protocols| {
            protocols.accept(
                DIRECT_ALPN,
                DirectServer::new(
                    keys(),
                    RecordingHost::with_card(card_of(CLIENT_SEED)),
                    &peer_node,
                ),
            )
        });
        let dialed = this_node
            .endpoint()
            .connect(peer_node.endpoint().id(), DIRECT_ALPN)
            .await
            .unwrap();
        RelayDialedLink {
            relay,
            relay_address,
            this_side,
            dialed,
            _this_node: this_node,
            _peer_node: peer_node,
            _router: router,
        }
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn a_file_goes_to_a_member_point_13_a_message_that_a_relay_carried_is_recorded_so_at_both_ends()
     {
        let (_relay, relay_address) = local_relay().await;
        let (record, mut recorded) = recorded_events();
        let node = bind_node_with_relays(
            SERVER_SEED,
            HeldConnections::new(
                Arc::new(RuntimeClock),
                super::super::endpoint::TransportRecord::new(record, test_salt()),
            ),
            vec![relay_address.clone()],
        )
        .await;
        let host = RecordingHost::with_card(card_of(SERVER_SEED));
        let _router = node.endpoint().start_router(|protocols| {
            protocols.accept(DIRECT_ALPN, DirectServer::new(keys(), host, &node))
        });
        let peer = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .secret_key(SecretKey::from_bytes(&[CLIENT_SEED; KEY_LEN]))
            .alpns(vec![DIRECT_ALPN.to_vec()])
            .clear_ip_transports()
            .relay_mode(iroh::RelayMode::Custom(
                std::iter::once(relay_address.clone()).collect(),
            ))
            .bind()
            .await
            .unwrap();
        let at_the_relay =
            |id| iroh::EndpointAddr::from_parts(id, [TransportAddr::Relay(relay_address.clone())]);
        peer.online().await;
        node.replace_address(at_the_relay(peer.id()));

        let sending = DirectClient::new(
            node.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            node.held_connections(),
        );
        let (answer, ()) = tokio::join!(
            sending.send_transfer(peer.id(), message_to(card_of(CLIENT_SEED), BODY)),
            async {
                let connection = peer.accept().await.unwrap().await.unwrap();
                let (mut send, mut receive) = connection.accept_bi().await.unwrap();
                receive.read_to_end(WIRE_LIMIT_BYTES).await.unwrap();
                send.write_all(&sealed_accepting_message_ack(MESSAGE_ID))
                    .await
                    .unwrap();
                send.finish().unwrap();
                let _taken = send.stopped().await;
            }
        );
        let to_the_node = peer
            .connect(at_the_relay(node.endpoint().id()), DIRECT_ALPN)
            .await
            .unwrap();
        let request = Request::Message(message_to(card_of(SERVER_SEED), BODY));
        raw_exchange(&to_the_node, &seal_request(&keys(), request).unwrap())
            .await
            .unwrap();

        assert!(answer.is_ok_and(|ack| ack.accepted));
        for name in ["direct.request_sent", "direct.request_served"] {
            let request = next_recorded(&mut recorded, name).await.or_fail_the_test();
            assert_eq!(
                field(&request, "way"),
                Some(&serde_json::Value::from("relay")),
                "{request:?}"
            );
        }
    }

    /// The longest iroh holds a connection, and its last path with it, once no packet of the peer arrives: the idle timeout, which the next keep-alive starts anew once.
    #[cfg(feature = "relay")]
    const IDLE_CONNECTION_CLOSED_WITHIN: Duration =
        QUIC_IDLE_TIMEOUT.saturating_add(QUIC_KEEP_ALIVE_INTERVAL);

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn observability_decision_9_and_6_a_relay_path_that_iroh_closes_is_recorded_closed_with_its_kind_port_and_salted_hash()
     {
        let mut link = dialed_over_a_loopback_relay_alone().await;
        let relay_address = link.relay_address.clone();
        let relay_location = vec![
            ("kind", serde_json::Value::from("relay")),
            (
                "port",
                serde_json::Value::from(relay_address.port().unwrap()),
            ),
            (
                "location",
                serde_json::Value::from(
                    super::super::endpoint::LocationHash::of(&test_salt(), relay_address.as_str())
                        .hex(),
                ),
            ),
        ];

        link.relay.shutdown().await.unwrap();
        let closed = next_recorded_within(
            &mut link.this_side,
            "transport.path_closed",
            IDLE_CONNECTION_CLOSED_WITHIN.saturating_add(RECORDED_EVENT_WITHIN),
        )
        .await
        .or_fail_the_test();

        assert_eq!(
            field(&closed, "connection"),
            Some(&serde_json::Value::from(link.dialed.stable_id()))
        );
        for (name, value) in &relay_location {
            assert_eq!(field(&closed, name), Some(value), "{closed:?}");
        }
    }

    /// The port and salted location hash a direct path's record carries, or none for a relay path.
    #[cfg(feature = "relay")]
    fn port_and_location_of_direct(
        address: &iroh::TransportAddr,
    ) -> Option<(serde_json::Value, serde_json::Value)> {
        match address {
            iroh::TransportAddr::Ip(address) => Some((
                serde_json::Value::from(address.port()),
                serde_json::Value::from(
                    super::super::endpoint::LocationHash::of(&test_salt(), &address.to_string())
                        .hex(),
                ),
            )),
            _ => None,
        }
    }

    #[cfg(feature = "relay")]
    const DIRECT_PATH_OPENED_WITHIN: Duration = Duration::from_secs(20);

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn observability_decision_9_and_6_a_direct_path_that_opens_after_the_connection_is_held_is_recorded_opened_then_selected_with_its_kind_port_and_salted_hash()
     {
        let mut link = dialed_over_a_loopback_relay_alone().await;
        let is_direct = |fields: &crate::event::EventFields| {
            field(fields, "kind") == Some(&serde_json::Value::from("direct"))
        };
        let mut path_events = link.dialed.path_events();
        let mut direct_paths: Vec<_> = link
            .dialed
            .paths()
            .iter()
            .filter_map(|path| port_and_location_of_direct(path.remote_addr()))
            .collect();

        let opened = next_recorded_meeting(
            &mut link.this_side,
            "transport.path_opened",
            is_direct,
            DIRECT_PATH_OPENED_WITHIN,
        )
        .await
        .or_fail_the_test();
        let selected = next_recorded_meeting(
            &mut link.this_side,
            "transport.path_selected",
            is_direct,
            DIRECT_PATH_OPENED_WITHIN,
        )
        .await
        .or_fail_the_test();

        while let Ok(Some(event)) = tokio::time::timeout(Duration::ZERO, path_events.next()).await {
            match event {
                PathEvent::Opened { remote_addr, .. } | PathEvent::Selected { remote_addr, .. } => {
                    direct_paths.extend(port_and_location_of_direct(&remote_addr));
                }
                PathEvent::Lagged { missed, .. } => {
                    panic!("setup: the test's own path events lagged by {missed}")
                }
                _ => {}
            }
        }
        for recorded in [&opened, &selected] {
            let port_and_location = (
                recorded_field(recorded, "port"),
                recorded_field(recorded, "location"),
            );
            assert!(
                direct_paths.contains(&port_and_location),
                "{recorded:?} names none of the direct paths the connection opened: {direct_paths:?}"
            );
        }
    }

    /// The seeds of more cards than iroh queues packets for one relay, 64, so a first packet toward each overfills that queue.
    #[cfg(feature = "relay")]
    const SEEDS_OF_CARDS_AT_THE_ENDED_RELAY: std::ops::RangeInclusive<u8> = 3..=102;

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn spec_3_10_a_message_by_one_relay_is_answered_while_packets_for_a_relay_that_ended_overfill_its_queue()
     {
        let (ended_relay, ended_address) = local_relay().await;
        let (_living_relay, living_address) = local_relay().await;
        let client_node = bind_node_with_relays(
            CLIENT_SEED,
            unrecorded_register(),
            vec![ended_address.clone(), living_address.clone()],
        )
        .await;
        let server_node = bind_node_with_relays(
            SERVER_SEED,
            unrecorded_register(),
            vec![living_address.clone()],
        )
        .await;
        let host = RecordingHost::with_card(card_of(SERVER_SEED));
        let _router = server_node.endpoint().start_router(|protocols| {
            protocols.accept(DIRECT_ALPN, DirectServer::new(keys(), host, &server_node))
        });
        let client = DirectClient::new(
            client_node.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            unrecorded_register(),
        );
        let reached_at = |seed: u8, relay: &iroh::RelayUrl| {
            let card = SecretKey::from_bytes(&[seed; KEY_LEN]).public();
            client_node.replace_address(iroh::EndpointAddr::from_parts(
                card,
                [TransportAddr::Relay(relay.clone())],
            ));
            card
        };
        ended_relay.shutdown().await.unwrap();

        let sent_to_the_ended_relay = join_all(SEEDS_OF_CARDS_AT_THE_ENDED_RELAY.map(|seed| {
            client.send_transfer(
                reached_at(seed, &ended_address),
                message_to(card_of(seed), BODY),
            )
        }))
        .await;
        assert!(
            sent_to_the_ended_relay
                .iter()
                .all(|answer| *answer == Err(DirectError::Unreachable)),
            "setup: {sent_to_the_ended_relay:?}"
        );
        let called = Instant::now();
        let answer = client
            .send_transfer(
                reached_at(SERVER_SEED, &living_address),
                message_to(card_of(SERVER_SEED), BODY),
            )
            .await;

        assert!(
            answer.as_ref().is_ok_and(|ack| ack.accepted),
            "the message by the living relay ended after {:?} with {answer:?}",
            called.elapsed()
        );
    }

    #[tokio::test]
    async fn observability_decision_9_a_connections_lost_path_events_record_renders_its_name_connection_and_count()
     {
        let rig = rig().await;
        let dialed = rig
            .link
            .client_node
            .endpoint()
            .connect(rig.link.server_node.endpoint().id(), DIRECT_ALPN)
            .await
            .unwrap();
        let connection = ConnectionId::of(&dialed);
        for case in 0..MISSED_COUNT_CASES {
            let missed = match case {
                0 => 0,
                1 => 1,
                2 => u64::MAX,
                _ => case.wrapping_mul(MISSED_COUNT_SPREAD),
            };
            let event = crate::event::Event::from(path_events_missed(connection, missed));

            assert_eq!(event.name(), "transport.path_events_missed", "case {case}");
            assert_eq!(
                event.fields(),
                vec![
                    ("connection", serde_json::Value::from(dialed.stable_id())),
                    ("missed", serde_json::Value::from(missed)),
                ],
                "case {case}"
            );
        }
    }

    /// The longest the test waits, on the runtime's clock, for a send whose own timeouts stand on the register's standing clock: the connection timeout, then the ack timeout.
    const SEND_ANSWERED_WITHIN: Duration = CONNECT_TIMEOUT.saturating_add(ACK_TIMEOUT);

    /// What a slow-host send awaits, named in the failure when it does not come.
    const SEND_AWAITED: &str = "acknowledgement of the message";

    #[tokio::test]
    async fn observability_decision_9_a_message_is_recorded_sent_and_served_with_its_id_connection_outcome_and_elapsed_time_on_both_ends()
     {
        let RecordingLink {
            client,
            server_id,
            mut sent,
            mut served,
            _router: router,
        } = recording_link_over_a_slow_host().await;

        answered_within(
            SEND_ANSWERED_WITHIN,
            SEND_AWAITED,
            client.send_transfer(server_id, message_to(card_of(SERVER_SEED), BODY)),
        )
        .await
        .or_fail_the_test()
        .unwrap();
        let first_sent = next_recorded(&mut sent, REQUEST_SENT)
            .await
            .or_fail_the_test();
        let first_served = next_recorded(&mut served, "direct.request_served")
            .await
            .or_fail_the_test();
        answered_within(
            SEND_ANSWERED_WITHIN,
            SEND_AWAITED,
            client.send_transfer(server_id, message_to(card_of(CLIENT_SEED), BODY)),
        )
        .await
        .or_fail_the_test()
        .unwrap();
        let refused_sent = next_recorded(&mut sent, REQUEST_SENT)
            .await
            .or_fail_the_test();
        let refused_served = next_recorded(&mut served, "direct.request_served")
            .await
            .or_fail_the_test();

        let connection = field(&first_sent, "connection").cloned().unwrap();
        let server_short = ShortId::from(&card_of(SERVER_SEED)).text();
        let client_short = ShortId::from(&card_of(CLIENT_SEED)).text();
        assert_eq!(
            first_sent,
            vec![
                ("kind", serde_json::Value::from("message")),
                ("message", serde_json::Value::from(MESSAGE_ID_TEXT)),
                ("bytes", serde_json::Value::from(BODY.len())),
                ("peer", serde_json::Value::from(server_short.clone())),
                ("connection", connection.clone()),
                ("connection_source", serde_json::Value::from("dialed")),
                ("way", serde_json::Value::from("direct")),
                ("outcome", serde_json::Value::from("acknowledged")),
                ("elapsed_ms", serde_json::Value::from(SERVER_HANDLING_MS)),
            ]
        );
        for (name, value) in [
            ("kind", serde_json::Value::from("message")),
            ("message", serde_json::Value::from(MESSAGE_ID_TEXT)),
            ("bytes", serde_json::Value::from(BODY.len())),
            ("way", serde_json::Value::from("direct")),
            ("peer", serde_json::Value::from(client_short)),
            ("outcome", serde_json::Value::from("answered")),
            ("elapsed_ms", serde_json::Value::from(SERVER_HANDLING_MS)),
        ] {
            assert_eq!(field(&first_served, name), Some(&value), "{name}");
        }
        assert_eq!(
            refused_sent,
            vec![
                ("kind", serde_json::Value::from("message")),
                ("message", serde_json::Value::from(MESSAGE_ID_TEXT)),
                ("bytes", serde_json::Value::from(BODY.len())),
                ("peer", serde_json::Value::from(server_short)),
                ("connection", connection),
                ("connection_source", serde_json::Value::from("held")),
                ("way", serde_json::Value::from("direct")),
                ("outcome", serde_json::Value::from("refused")),
                ("code", serde_json::Value::from("refused")),
                ("elapsed_ms", serde_json::Value::from(0)),
            ]
        );
        assert_eq!(
            field(&refused_served, "outcome"),
            Some(&serde_json::Value::from("refused"))
        );
        assert_eq!(
            field(&refused_served, "code"),
            Some(&serde_json::Value::from("refused"))
        );
        assert_eq!(
            field(&refused_served, "connection"),
            field(&first_served, "connection")
        );
        drop(router);
    }

    #[tokio::test]
    async fn observability_decision_9_a_probe_to_an_unreachable_peer_is_recorded_failed_with_no_connection()
     {
        let (client_record, mut sent) = recorded_events();
        let client_register = HeldConnections::new(
            Arc::new(RuntimeClock),
            super::super::endpoint::TransportRecord::new(client_record, test_salt()),
        );
        let client_node = bind_node_holding(CLIENT_SEED, client_register.clone()).await;
        let client = DirectClient::new(
            client_node.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            client_register,
        );
        let unknown = SecretKey::from_bytes(&[SERVER_SEED; KEY_LEN]).public();

        let probed = client.probe(unknown, Nonce::default()).await;
        let recorded = next_recorded(&mut sent, REQUEST_SENT)
            .await
            .or_fail_the_test();

        assert_eq!(probed.unwrap_err(), DirectError::Unreachable);
        assert_eq!(
            recorded.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
            ["kind", "peer", "outcome", "error", "elapsed_ms"]
        );
        assert_eq!(
            field(&recorded, "kind"),
            Some(&serde_json::Value::from("probe"))
        );
        assert_eq!(
            field(&recorded, "outcome"),
            Some(&serde_json::Value::from("failed"))
        );
        assert_eq!(
            field(&recorded, "error"),
            Some(&serde_json::Value::from("unreachable"))
        );
    }

    const SILENCE_OF_A_GONE_PROCESS: Duration = Duration::from_millis(1500);
    const SILENCE_UNDERSHOT_BY: Duration = Duration::from_millis(1);
    const JUST_UNDER_THE_SILENCE_OF_A_GONE_PROCESS: Duration =
        SILENCE_OF_A_GONE_PROCESS.saturating_sub(SILENCE_UNDERSHOT_BY);
    const SPEC_HEARING_SAMPLE_INTERVAL: Duration = Duration::from_millis(250);
    const SPEC_GATE_TIMEOUT: Duration = Duration::from_millis(3000);
    const HEARING_SAMPLES_ON_THE_MOVED_CLOCK: u32 = 20;
    /// How much later than its due instant each step's move wakes a hearing sample, times the step's index, so the reading at a wake and the instant it was due disagree.
    const SAMPLE_WOKEN_LATE_PER_STEP: Duration = Duration::from_millis(1);
    /// The longest a step of the hearing test waits for the peer's datagram to arrive, or for the sample at the wake to note it.
    const HEARING_STEP_WAIT: Duration = Duration::from_secs(10);

    /// The count of datagrams the one connection to or from the card has received and the count the register last heard on it, or none while the register holds no live such connection.
    fn datagrams_received_and_heard(
        register: &HeldConnections,
        card: wire::WirePublicKey,
    ) -> Option<(u64, u64)> {
        register
            .held()
            .get(&card)?
            .connections
            .first()
            .and_then(|held_connection| {
                let received = held_connection
                    .connection
                    .upgrade()?
                    .stats()
                    .udp_rx
                    .datagrams;
                Some((received, held_connection.datagrams_heard))
            })
    }

    /// When the register last heard from the peer on its one connection to or from the card, or none while it holds no such connection.
    fn last_heard_on_the_one_of(
        register: &HeldConnections,
        card: wire::WirePublicKey,
    ) -> Option<tokio::time::Instant> {
        register
            .held()
            .get(&card)?
            .connections
            .first()
            .map(|held_connection| held_connection.last_heard)
    }

    /// Waits until the peer's datagram count at the register's one connection to the card passes the count it last heard, failing by the hearing sample's number when none passes within the step's wait.
    async fn a_datagram_from_the_peer_is_past_the_heard_count(
        register: &HeldConnections,
        peer: wire::WirePublicKey,
        step: u32,
    ) {
        let awaited = format!(
            "datagram from the peer past the count the register last heard before hearing sample {step}"
        );
        found_within(HEARING_STEP_WAIT, &awaited, async || {
            datagrams_received_and_heard(register, peer)
                .filter(|(received, heard)| received > heard)
        })
        .await
        .or_fail_the_test();
    }

    /// Waits until the register last heard from the peer at the clock's reading, failing by the hearing sample's number when no hearing is noted there within the step's wait.
    async fn the_hearing_is_noted_at_the_reading(
        register: &HeldConnections,
        peer: wire::WirePublicKey,
        reading: tokio::time::Instant,
        step: u32,
    ) {
        let awaited = format!("hearing noted at the clock's reading by hearing sample {step}");
        found_within(HEARING_STEP_WAIT, &awaited, async || {
            (last_heard_on_the_one_of(register, peer) == Some(reading)).then_some(())
        })
        .await
        .or_fail_the_test();
    }

    #[tokio::test]
    async fn spec_3_8_a_held_connection_is_next_sampled_one_hearing_sample_interval_after_each_reading_of_its_handed_clock()
     {
        let clock = StandingClock::standing_an_hour_ahead();
        let register = HeldConnections::new(clock.monotonic(), dropping_transport());
        let this_node = bind_node_holding(SERVER_SEED, register.clone()).await;
        let peer_node = bind_node(CLIENT_SEED).await;
        this_node.replace_address(peer_node.endpoint().addr());
        let gate_due = clock.now().checked_add(SPEC_GATE_TIMEOUT).unwrap();
        let (dialed, accepted) = tokio::join!(
            this_node
                .endpoint()
                .connect(peer_node.endpoint().id(), GOSSIP_ALPN),
            async {
                let incoming = peer_node
                    .endpoint()
                    .next_dial_from(&this_node.endpoint().sockets_dialed_from())
                    .await
                    .unwrap();
                incoming.accept().unwrap().await
            }
        );
        let _dialed = dialed.unwrap();
        let accepted = accepted.unwrap();
        let mut from_the_peer = accepted.open_uni().await.unwrap();
        let peer = card_of(CLIENT_SEED);

        let mut asked = BTreeSet::from([gate_due]);
        let mut sample_due = clock
            .now()
            .checked_add(SPEC_HEARING_SAMPLE_INTERVAL)
            .unwrap();
        for step in 1..=HEARING_SAMPLES_ON_THE_MOVED_CLOCK {
            clock
                .asked_to_wake(&format!("hearing sample {step}"), sample_due)
                .await;
            asked.insert(sample_due);
            assert_eq!(
                clock.asked_deadlines(),
                asked,
                "deadlines asked of the clock by hearing sample {step}"
            );
            from_the_peer.write_all(&[0]).await.unwrap();
            a_datagram_from_the_peer_is_past_the_heard_count(&register, peer, step).await;
            clock.move_forward(
                SPEC_HEARING_SAMPLE_INTERVAL
                    .checked_add(SAMPLE_WOKEN_LATE_PER_STEP.checked_mul(step).unwrap())
                    .unwrap(),
            );
            let reading = clock.now();
            the_hearing_is_noted_at_the_reading(&register, peer, reading, step).await;
            sample_due = reading.checked_add(SPEC_HEARING_SAMPLE_INTERVAL).unwrap();
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_connection_silent_just_under_three_keep_alive_intervals_is_kept_and_one_silent_for_them_is_closed()
     {
        let clock = StandingClock::standing_now();
        let register = HeldConnections::new(clock.monotonic(), dropping_transport());
        let this_node = bind_node_holding(SERVER_SEED, register.clone()).await;
        let peer_node = bind_node(CLIENT_SEED).await;
        this_node.replace_address(peer_node.endpoint().addr());
        let (dialed, accepted) = tokio::join!(
            this_node
                .endpoint()
                .connect(peer_node.endpoint().id(), GOSSIP_ALPN),
            async {
                let incoming = peer_node
                    .endpoint()
                    .next_dial_from(&this_node.endpoint().sockets_dialed_from())
                    .await
                    .unwrap();
                incoming.accept().unwrap().await
            }
        );
        let dialed = dialed.unwrap();
        let _accepted = accepted.unwrap();

        register.hear_what_reached(card_of(CLIENT_SEED));
        clock.move_forward(JUST_UNDER_THE_SILENCE_OF_A_GONE_PROCESS);
        register.close_silent_of(card_of(CLIENT_SEED));
        let closed_just_before_the_bound = dialed.close_reason();
        clock.move_forward(SILENCE_UNDERSHOT_BY);
        register.close_silent_of(card_of(CLIENT_SEED));

        assert_eq!(closed_just_before_the_bound, None);
        assert_eq!(dialed.close_reason(), Some(ConnectionError::LocallyClosed));
    }

    /// A gossip connection this node dialed, held by a register on a clock the test moves, whose peer has sent a datagram the register has not counted.
    struct HeardSinceTheLastSample {
        clock: StandingClock,
        register: HeldConnections,
        dialed: Connection,
        from_the_peer: SendStream,
        _accepted: Connection,
        this_node: NodeEndpoint,
        _peer_node: NodeEndpoint,
    }

    /// The connection, its peer's datagram arrived and uncounted, since the clock has stood since the register held it.
    async fn heard_since_the_last_sample() -> HeardSinceTheLastSample {
        let clock = StandingClock::standing_now();
        let register = HeldConnections::new(clock.monotonic(), dropping_transport());
        let this_node = bind_node_holding(SERVER_SEED, register.clone()).await;
        let peer_node = bind_node(CLIENT_SEED).await;
        this_node.replace_address(peer_node.endpoint().addr());
        let (dialed, accepted) = dialed_and_accepted(&this_node, &peer_node, GOSSIP_ALPN).await;
        let mut from_the_peer = accepted.open_uni().await.unwrap();
        from_the_peer.write_all(&[0]).await.unwrap();
        a_datagram_from_the_peer_is_past_the_heard_count(&register, card_of(CLIENT_SEED), 1).await;
        HeardSinceTheLastSample {
            clock,
            register,
            dialed,
            from_the_peer,
            _accepted: accepted,
            this_node,
            _peer_node: peer_node,
        }
    }

    impl HeardSinceTheLastSample {
        /// Has the peer send one more datagram and waits until it has arrived, counted by no sample.
        async fn peer_heard_once_more(&mut self, step: u32) {
            self.from_the_peer.write_all(&[0]).await.unwrap();
            a_datagram_from_the_peer_is_past_the_heard_count(
                &self.register,
                card_of(CLIENT_SEED),
                step,
            )
            .await;
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_connection_its_peer_was_heard_on_since_the_last_sample_is_kept_however_long_ago_that_sample_was()
     {
        let link = heard_since_the_last_sample().await;

        link.clock.move_forward(SILENCE_OF_A_GONE_PROCESS);
        link.register.close_silent_of(card_of(CLIENT_SEED));

        assert_eq!(link.dialed.close_reason(), None);
    }

    const ANOTHER_SEED: u8 = 77;
    /// As many samples as three keep-alive intervals of 500 ms hold at one every 250 ms.
    const SAMPLES_IN_THE_SILENCE_OF_A_GONE_PROCESS: u32 = 6;
    /// How long this node stands still before each sample of a test, longer than a gone process is silent.
    const PAUSE_BEFORE_A_SAMPLE: Duration = Duration::from_millis(2000);

    /// Waits until the register has sampled what its one connection heard at the reading the clock stands at.
    async fn sampled_at_the_clocks_reading(clock: &StandingClock, sample: u32) {
        clock
            .asked_to_wake(
                &format!("the sample after sample {sample}"),
                later_by(clock.now(), SPEC_HEARING_SAMPLE_INTERVAL),
            )
            .await;
    }

    /// Has a node of another card be answered at the address, whose sockets take in what reached them in its order.
    async fn every_datagram_sent_before_has_reached(address: iroh::EndpointAddr) {
        let another = bind_node(ANOTHER_SEED).await;
        let reached = address.id;
        another.replace_address(address);
        DirectClient::new(
            another.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            unrecorded_register(),
        )
        .probe(reached, PROBE_NONCE)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn spec_3_8_a_gone_processs_connection_kept_for_a_datagram_counted_late_is_closed_once_as_many_samples_as_its_silence_holds_hear_no_other()
     {
        let clock = StandingClock::standing_now();
        let register = HeldConnections::new(clock.monotonic(), dropping_transport());
        let node = bind_node_holding(SERVER_SEED, register.clone()).await;
        let _router = serving_the_direct_protocol(&node, SERVER_SEED);
        let card = card_of(CLIENT_SEED);
        connection_from_a_process_that_vanished(node.endpoint().addr()).await;
        a_datagram_from_the_peer_is_past_the_heard_count(&register, card, 1).await;
        let gone = connection_held_of(&register, card);

        clock.move_forward(PAUSE_BEFORE_A_SAMPLE);
        register.close_silent_of(card);
        let closed_at_the_news = gone.close_reason();
        for sample in 0..SAMPLES_IN_THE_SILENCE_OF_A_GONE_PROCESS {
            sampled_at_the_clocks_reading(&clock, sample).await;
            assert_eq!(gone.close_reason(), None, "after sample {sample}");
            clock.move_forward(PAUSE_BEFORE_A_SAMPLE);
        }
        let closed_by_the_last_sample = answered_within(
            SETTLED_WAIT,
            "close of the gone process's connection at the last sample",
            gone.closed(),
        )
        .await
        .or_fail_the_test();

        assert_eq!(closed_at_the_news, None);
        assert_eq!(closed_by_the_last_sample, ConnectionError::LocallyClosed);
    }

    /// The identifiers of the connections to or from the card the register holds, in the order held.
    fn ids_held_of(register: &HeldConnections, card: wire::WirePublicKey) -> Vec<ConnectionId> {
        register
            .held_connection_facts_of(card)
            .into_iter()
            .map(|held| held.id)
            .collect()
    }

    #[tokio::test]
    async fn spec_3_8_the_sample_that_closes_a_gone_processs_connection_keeps_the_one_of_the_cards_next_process()
     {
        let clock = StandingClock::standing_now();
        let register = HeldConnections::new(clock.monotonic(), dropping_transport());
        let node = bind_node_holding(SERVER_SEED, register.clone()).await;
        let _router = serving_the_direct_protocol(&node, SERVER_SEED);
        let card = card_of(CLIENT_SEED);
        connection_from_a_process_that_vanished(node.endpoint().addr()).await;
        a_datagram_from_the_peer_is_past_the_heard_count(&register, card, 1).await;
        let gone = ConnectionId::of(&connection_held_of(&register, card));
        clock.move_forward(PAUSE_BEFORE_A_SAMPLE);
        register.close_silent_of(card);
        let next_process = bind_node(CLIENT_SEED).await;
        next_process.replace_address(node.endpoint().addr());
        let next_link = next_process
            .endpoint()
            .connect(node.endpoint().id(), DIRECT_ALPN)
            .await
            .unwrap();
        let held_beside_the_gone_one = found_within(
            SETTLED_WAIT,
            "connection of the next process held beside the gone one's",
            async || {
                let held = ids_held_of(&register, card);
                (held.len() == 2 && held.contains(&gone)).then_some(held)
            },
        )
        .await
        .or_fail_the_test();

        for sample in 0..SAMPLES_IN_THE_SILENCE_OF_A_GONE_PROCESS {
            sampled_at_the_clocks_reading(&clock, sample).await;
            clock.move_forward(PAUSE_BEFORE_A_SAMPLE);
        }
        let held_after_the_close = found_within(
            SETTLED_WAIT,
            "close of the gone process's connection at the last sample",
            async || {
                let held = ids_held_of(&register, card);
                (!held.contains(&gone)).then_some(held)
            },
        )
        .await
        .or_fail_the_test();

        let of_the_next_process: Vec<ConnectionId> = held_beside_the_gone_one
            .into_iter()
            .filter(|held| *held != gone)
            .collect();
        assert_eq!(held_after_the_close, of_the_next_process);
        assert_eq!(next_link.close_reason(), None);
    }

    #[tokio::test]
    async fn spec_3_8_a_living_processs_connection_kept_for_a_datagram_counted_late_stays_open_once_it_is_heard_again()
     {
        let mut link = heard_since_the_last_sample().await;
        link.clock.move_forward(PAUSE_BEFORE_A_SAMPLE);
        link.register.close_silent_of(card_of(CLIENT_SEED));
        sampled_at_the_clocks_reading(&link.clock, 1).await;

        link.peer_heard_once_more(2).await;
        for sample in 2..=HEARING_SAMPLES_ON_THE_MOVED_CLOCK {
            link.clock.move_forward(SPEC_HEARING_SAMPLE_INTERVAL);
            sampled_at_the_clocks_reading(&link.clock, sample).await;
        }

        assert_eq!(link.dialed.close_reason(), None);
    }

    /// Whether the register doubts that the process at the other end of its one connection to or from the card still runs.
    fn one_of_is_doubted(register: &HeldConnections, card: wire::WirePublicKey) -> bool {
        register
            .held()
            .get(&card)
            .and_then(|of_card| of_card.connections.first())
            .is_some_and(|held_connection| held_connection.doubt != Doubt::None)
    }

    /// The bound of a wait that a hang alone outlasts, as long as a dial is given to arrive on a loaded machine.
    const OUTLASTED_BY_A_HANG_ALONE: Duration = DIAL_ARRIVES_WITHIN;

    /// A register on a clock that stands for good, so no timeout counted on it ever passes.
    fn register_on_a_clock_that_never_moves() -> HeldConnections {
        HeldConnections::new(
            StandingClock::standing_now().monotonic(),
            dropping_transport(),
        )
    }

    /// Runs the client's node on a runtime of its own until it has accepted one dial from these sockets, leaves it standing until told to run, then sends one byte on that connection and runs on until the sender of that word is dropped.
    fn run_a_peer_that_stands_still_once_it_accepted(
        dialed_from: &[std::net::SocketAddr],
        bound_at: tokio::sync::oneshot::Sender<iroh::EndpointAddr>,
        standing: tokio::sync::oneshot::Sender<()>,
        told_to_run: &std::sync::mpsc::Receiver<tokio::sync::oneshot::Receiver<()>>,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (node, accepted) = runtime.block_on(async {
            let node = bind_node_holding(CLIENT_SEED, register_on_a_clock_that_never_moves()).await;
            bound_at.send(node.endpoint().addr()).unwrap();
            let accepted = node
                .endpoint()
                .accept_ended_by_no_silence(dialed_from, GOSSIP_ALPN)
                .await;
            (node, accepted)
        });
        standing.send(()).unwrap();
        let until_dropped = match told_to_run.recv_timeout(OUTLASTED_BY_A_HANG_ALONE) {
            Ok(until_dropped) => until_dropped,
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => panic!(
                "no word to the standing peer to run again within {OUTLASTED_BY_A_HANG_ALONE:?}"
            ),
        };
        runtime.block_on(async {
            let mut from_the_peer = accepted
                .open_uni()
                .await
                .expect("a stream of the peer that runs again");
            from_the_peer
                .write_all(&[0])
                .await
                .expect("a byte of the peer that runs again");
            drop(
                answered_within(
                    OUTLASTED_BY_A_HANG_ALONE,
                    "end of the test the peer runs until",
                    until_dropped,
                )
                .await
                .or_fail_the_test(),
            );
        });
        drop(runtime);
        drop((node, accepted));
    }

    /// A gossip connection this node dialed, held by a register on a clock the test moves, whose peer stands still until told to run, every datagram it sent having reached this node.
    struct DialedToAStandingPeer {
        clock: StandingClock,
        register: HeldConnections,
        dialed: Connection,
        tell_the_peer_to_run: std::sync::mpsc::Sender<tokio::sync::oneshot::Receiver<()>>,
        _this_node: NodeEndpoint,
    }

    /// Has a node of another card dial the server's node and be accepted, which the server's sockets take in behind whatever had reached them.
    async fn dialed_behind_everything_the_server_was_sent(server: &NodeEndpoint) {
        let another = bind_node_holding(ANOTHER_SEED, register_on_a_clock_that_never_moves()).await;
        another.replace_address(server.endpoint().addr());
        let dialed_from = another.endpoint().sockets_dialed_from();
        tokio::join!(
            another
                .endpoint()
                .connect_ended_by_no_silence(server.endpoint().id(), DIRECT_ALPN),
            server
                .endpoint()
                .accept_ended_by_no_silence(&dialed_from, DIRECT_ALPN),
        );
    }

    /// The connection to a peer brought to a stand, failing by the state's name when a step towards it does not come within the bound.
    async fn dialed_to_a_peer_standing_still() -> DialedToAStandingPeer {
        let clock = StandingClock::standing_now();
        let register = HeldConnections::new(clock.monotonic(), dropping_transport());
        let this_node = answered_within(
            OUTLASTED_BY_A_HANG_ALONE,
            "bind of this node",
            bind_node_holding(SERVER_SEED, register.clone()),
        )
        .await
        .or_fail_the_test();
        let (bound_at, peer_bound_at) = tokio::sync::oneshot::channel();
        let (standing, peer_standing) = tokio::sync::oneshot::channel();
        let (tell_the_peer_to_run, told_to_run) = std::sync::mpsc::channel();
        let dialed_from = this_node.endpoint().sockets_dialed_from();
        tokio::task::spawn_blocking(move || {
            run_a_peer_that_stands_still_once_it_accepted(
                &dialed_from,
                bound_at,
                standing,
                &told_to_run,
            );
        });
        let peer_address = answered_within(
            OUTLASTED_BY_A_HANG_ALONE,
            "address of the peer bound on a runtime of its own",
            peer_bound_at,
        )
        .await
        .or_fail_the_test()
        .expect("the address the peer was bound at");
        let peer_id = peer_address.id;
        this_node.replace_address(peer_address);
        let dialed = answered_within(
            OUTLASTED_BY_A_HANG_ALONE,
            "connection of this node's dial to the peer",
            this_node
                .endpoint()
                .connect_ended_by_no_silence(peer_id, GOSSIP_ALPN),
        )
        .await
        .or_fail_the_test();
        answered_within(
            OUTLASTED_BY_A_HANG_ALONE,
            "word that the peer stands once it accepted this node's dial",
            peer_standing,
        )
        .await
        .or_fail_the_test()
        .expect("the word of the peer that it stands");
        answered_within(
            OUTLASTED_BY_A_HANG_ALONE,
            "proof that this node took in every datagram the standing peer sent",
            dialed_behind_everything_the_server_was_sent(&this_node),
        )
        .await
        .or_fail_the_test();
        DialedToAStandingPeer {
            clock,
            register,
            dialed,
            tell_the_peer_to_run,
            _this_node: this_node,
        }
    }

    /// Waits until the register has sampled its one connection to or from the card at the reading, failing by the sample's name when it has not within the wait.
    async fn the_one_of_is_sampled_at(
        register: &HeldConnections,
        card: wire::WirePublicKey,
        reading: tokio::time::Instant,
    ) {
        found_within(
            OUTLASTED_BY_A_HANG_ALONE,
            "sample of the held connection at the clock's reading",
            async || {
                register
                    .held()
                    .get(&card)
                    .and_then(|of_card| of_card.connections.first())
                    .filter(|held_connection| held_connection.last_sampled == reading)
                    .map(|_| ())
            },
        )
        .await
        .or_fail_the_test();
    }

    /// Waits until a datagram of the peer run again has reached the register's one connection to the card uncounted, failing by name when none has within the bound.
    async fn a_datagram_of_the_peer_run_again_is_uncounted(
        register: &HeldConnections,
        card: wire::WirePublicKey,
    ) {
        found_within(
            OUTLASTED_BY_A_HANG_ALONE,
            "datagram from the peer run again past the count the register last heard",
            async || {
                datagrams_received_and_heard(register, card)
                    .filter(|(received, heard)| received > heard)
            },
        )
        .await
        .or_fail_the_test();
    }

    #[tokio::test]
    async fn spec_3_8_a_connection_is_doubted_at_the_news_when_a_sample_and_a_failed_request_after_a_pause_read_it_before_what_arrived_in_the_pause_was_counted()
     {
        let link = dialed_to_a_peer_standing_still().await;
        let card = card_of(CLIENT_SEED);
        link.register.hear_what_reached(card);
        link.clock.move_forward(PAUSE_BEFORE_A_SAMPLE);
        the_one_of_is_sampled_at(&link.register, card, link.clock.now()).await;
        let was_heard_in_the_pause = link.register.has_heard(card, link.clock.now());

        let (_runs_until_the_test_ends, until_dropped) = tokio::sync::oneshot::channel();
        link.tell_the_peer_to_run
            .send(until_dropped)
            .expect("the standing peer waits for the word to run again");
        a_datagram_of_the_peer_run_again_is_uncounted(&link.register, card).await;
        link.register.close_silent_of(card);

        assert!(
            !was_heard_in_the_pause,
            "setup: the pause brought something"
        );
        assert_eq!(link.dialed.close_reason(), None);
        assert!(one_of_is_doubted(&link.register, card));
    }

    #[tokio::test]
    async fn spec_3_8_a_connection_heard_at_each_of_the_samples_taken_in_time_is_not_doubted_at_the_news()
     {
        let mut link = heard_since_the_last_sample().await;
        let card = card_of(CLIENT_SEED);
        for sample in 1..=HEARING_SAMPLES_ON_THE_MOVED_CLOCK {
            link.peer_heard_once_more(sample).await;
            link.clock.move_forward(SPEC_HEARING_SAMPLE_INTERVAL);
            sampled_at_the_clocks_reading(&link.clock, sample).await;
        }

        link.register.close_silent_of(card);

        assert_eq!(link.dialed.close_reason(), None);
        assert!(!one_of_is_doubted(&link.register, card));
    }

    #[tokio::test]
    async fn spec_3_8_a_request_that_failed_beside_a_rebind_tells_nothing_of_a_card_heard_since_it_was_made_though_no_sample_counted_it()
     {
        let mut link = heard_since_the_last_sample().await;
        let card = card_of(CLIENT_SEED);
        let client = DirectClient::new(
            link.this_node.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            link.register.clone(),
        );
        link.register.hear_what_reached(card);
        link.clock.move_forward(SILENCE_UNDERSHOT_BY);
        client.follow(link.this_node.endpoint().clone());
        let watched = client.watched_endpoint();

        link.peer_heard_once_more(1).await;
        link.clock.move_forward(PROBE_TIMEOUT);

        assert!(!client.tells_of(card, &watched));
    }

    const SETTLED_WAIT: Duration = Duration::from_secs(5);

    /// What a test reads of one connection a register holds.
    pub struct HeldConnectionFacts {
        pub id: ConnectionId,
        /// Whether this process dialed or accepted it, none once it closed.
        pub direction: Option<Direction>,
        pub reports_a_selected_path: bool,
    }

    impl HeldConnections {
        /// Counts what has reached each connection to or from the card until now as heard, so that a clock moved on right after finds them silent since.
        pub fn hear_what_reached(&self, card: wire::WirePublicKey) {
            let now = self.monotonic.now();
            if let Some(of_card) = self.held().get_mut(&card) {
                of_card.read_hearing(now);
            }
        }

        /// The facts of each connection to or from the card the register holds, in the order held.
        #[must_use]
        pub fn held_connection_facts_of(
            &self,
            card: wire::WirePublicKey,
        ) -> Vec<HeldConnectionFacts> {
            self.held()
                .get(&card)
                .into_iter()
                .flat_map(|of_card| &of_card.connections)
                .map(|held_connection| HeldConnectionFacts {
                    id: held_connection.id,
                    direction: held_connection
                        .connection
                        .upgrade()
                        .map(|live| Direction::of(live.side())),
                    reports_a_selected_path: held_connection.reports_a_selected_path(),
                })
                .collect()
        }
    }

    impl HeldConnection {
        /// Whether the connection is open and one of its paths is the one iroh selected to reach the card's endpoint.
        fn reports_a_selected_path(&self) -> bool {
            self.connection
                .upgrade()
                .is_some_and(|live| live.paths().iter().any(|path| path.is_selected()))
        }
    }

    /// Whether each connection to or from the card the register holds reports a path iroh selected, in the order held.
    fn selected_path_reported_by_each_held_of(
        register: &HeldConnections,
        card: wire::WirePublicKey,
    ) -> Vec<bool> {
        register
            .held_connection_facts_of(card)
            .into_iter()
            .map(|held| held.reports_a_selected_path)
            .collect()
    }

    /// Whether the register holds connections to or from the card and has heard from the peer on every one of them at or after the instant.
    fn every_held_of_heard_since(
        register: &HeldConnections,
        card: wire::WirePublicKey,
        since: tokio::time::Instant,
    ) -> bool {
        register.held().get(&card).is_some_and(|of_card| {
            !of_card.connections.is_empty()
                && of_card
                    .connections
                    .iter()
                    .all(|held_connection| held_connection.last_heard >= since)
        })
    }

    /// Dials the peer node on the protocol from this node and returns the dialed connection with the one the peer accepted.
    async fn dialed_and_accepted(
        this_node: &NodeEndpoint,
        peer_node: &NodeEndpoint,
        alpn: &[u8],
    ) -> (Connection, Connection) {
        let (dialed, accepted) = tokio::join!(
            this_node
                .endpoint()
                .connect(peer_node.endpoint().id(), alpn),
            async {
                let incoming = peer_node
                    .endpoint()
                    .next_dial_from(&this_node.endpoint().sockets_dialed_from())
                    .await
                    .unwrap();
                incoming.accept().unwrap().await
            }
        );
        (dialed.unwrap(), accepted.unwrap())
    }

    /// How many times a test sets a scenario up again when iroh's selection of paths, read right after the setup, is not the one the scenario needs.
    pub const RESTART_ATTEMPTS: usize = 16;

    /// A connection of each protocol between two fresh nodes, with each end's register and the instant they opened.
    struct ConnectionsOnSelectedPaths {
        this_register: HeldConnections,
        peer_register: HeldConnections,
        opened_at: tokio::time::Instant,
        _this_node: NodeEndpoint,
        _peer_node: NodeEndpoint,
        _open: Vec<(Connection, Connection)>,
    }

    /// One connection of each protocol opened between two fresh nodes, set up again until both ends report a selected path as each connection opens, failing by the setup's name after `RESTART_ATTEMPTS` attempts.
    async fn connections_of_each_protocol_opened_on_selected_paths() -> ConnectionsOnSelectedPaths {
        let expected_when_opened = vec![
            (vec![true], vec![true]),
            (vec![true, true], vec![true, true]),
        ];
        for _ in 0..RESTART_ATTEMPTS {
            let this_register = unrecorded_register();
            let peer_register = unrecorded_register();
            let this_node = bind_node_holding(SERVER_SEED, this_register.clone()).await;
            let peer_node = bind_node_holding(CLIENT_SEED, peer_register.clone()).await;
            this_node.replace_address(peer_node.endpoint().addr());
            let opened_at = tokio::time::Instant::now();
            let mut reported_when_opened = Vec::new();
            let mut open = Vec::new();
            for alpn in [DIRECT_ALPN, GOSSIP_ALPN] {
                open.push(dialed_and_accepted(&this_node, &peer_node, alpn).await);
                reported_when_opened.push((
                    selected_path_reported_by_each_held_of(&this_register, card_of(CLIENT_SEED)),
                    selected_path_reported_by_each_held_of(&peer_register, card_of(SERVER_SEED)),
                ));
            }
            if reported_when_opened == expected_when_opened {
                return ConnectionsOnSelectedPaths {
                    this_register,
                    peer_register,
                    opened_at,
                    _this_node: this_node,
                    _peer_node: peer_node,
                    _open: open,
                };
            }
        }
        panic!(
            "setup: iroh reported no selected path at an end as a connection opened in each of {RESTART_ATTEMPTS} attempts"
        )
    }

    #[tokio::test]
    async fn spec_3_8_a_healthy_connection_of_each_protocol_reports_a_selected_path_at_both_ends_when_it_opens_and_three_keep_alive_intervals_later()
     {
        let opened = connections_of_each_protocol_opened_on_selected_paths().await;
        let (this_register, peer_register) = (&opened.this_register, &opened.peer_register);

        let heard_since = opened
            .opened_at
            .checked_add(SILENCE_OF_A_GONE_PROCESS)
            .unwrap();
        let heard_through_three_keep_alive_intervals = timeout(SETTLED_WAIT, async {
            while !(every_held_of_heard_since(this_register, card_of(CLIENT_SEED), heard_since)
                && every_held_of_heard_since(peer_register, card_of(SERVER_SEED), heard_since))
            {
                tokio::task::yield_now().await;
            }
        })
        .await;
        let reported_three_keep_alive_intervals_later = (
            selected_path_reported_by_each_held_of(this_register, card_of(CLIENT_SEED)),
            selected_path_reported_by_each_held_of(peer_register, card_of(SERVER_SEED)),
        );

        assert!(
            heard_through_three_keep_alive_intervals.is_ok(),
            "the peers were not heard on every connection {SILENCE_OF_A_GONE_PROCESS:?} after it opened, within {SETTLED_WAIT:?}"
        );
        assert_eq!(
            reported_three_keep_alive_intervals_later,
            (vec![true, true], vec![true, true])
        );
    }

    const HEARING_NOTED_WAIT: Duration = Duration::from_secs(5);

    /// Moves the clock on one hearing sample interval at a time until the register has noted every datagram each connection to or from the card has received, so a silence read later starts at the last of them, failing by name when it has not within the wait.
    async fn wait_until_every_datagram_of_is_noted(
        register: &HeldConnections,
        card: wire::WirePublicKey,
        clock: &StandingClock,
    ) {
        let noted = timeout(HEARING_NOTED_WAIT, async {
            while !register.held().get(&card).is_some_and(|of_card| {
                of_card.connections.iter().all(|held_connection| {
                    held_connection.connection.upgrade().is_some_and(|live| {
                        live.stats().udp_rx.datagrams == held_connection.datagrams_heard
                    })
                })
            }) {
                clock.move_forward(SPEC_HEARING_SAMPLE_INTERVAL);
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(
            noted.is_ok(),
            "the register did not note every datagram of the card's connections within {HEARING_NOTED_WAIT:?}"
        );
    }

    /// Moves the clock the test sets on by as long as a gone process is silent.
    fn move_past_the_silence_of_a_gone_process(clock: &StandingClock) {
        clock.move_forward(SILENCE_OF_A_GONE_PROCESS);
    }

    /// The longest a test waits for a stream left unfinished on a connection to end, the server's wake for its read timeout to be asked of the test's clock included.
    const UNFINISHED_STREAM_ENDS_WITHIN: Duration =
        WAKE_ASKED_WAIT.saturating_add(DIRECT_ANSWER_WAIT);

    /// How far a test moves its clock before it opens a stream, so that the deadline the server asks for the stream's read differs from every deadline it asked for an earlier request.
    const READ_DEADLINE_KEPT_APART: Duration = Duration::from_millis(1);

    /// How a stream left unfinished on the connection after one byte ends: reset at the server's read timeout, which the clock is moved to once the server has asked it for that wake, while the connection stays open, or lost at its close; none when the closed connection took no stream.
    async fn unfinished_stream_end(
        connection: &Connection,
        clock: &StandingClock,
    ) -> Option<Result<Vec<u8>, ReadToEndError>> {
        clock.move_forward(READ_DEADLINE_KEPT_APART);
        let opened_at = clock.now();
        let (mut send, mut recv) = connection.open_bi().await.ok()?;
        send.write_all(&[0]).await.ok()?;
        let mut read = std::pin::pin!(recv.read_to_end(WIRE_LIMIT_BYTES));
        tokio::select! {
            ended = &mut read => Some(ended),
            () = the_server_asked_the_clock_for_its_read_timeout(clock, opened_at) => {
                clock.move_forward(SPEC_SERVER_READ_TIMEOUT);
                Some(read.await)
            }
        }
    }

    #[tokio::test]
    async fn spec_3_8_closing_a_restarted_cards_gone_connections_keeps_its_new_one_and_the_next_dial_reaches_the_new_process()
     {
        let clock = StandingClock::standing_now();
        let Rig { link, .. } = rig_over(
            RecordingHost::with_card(card_of(SERVER_SEED)),
            clock.monotonic(),
        )
        .await;
        connection_from_a_process_that_vanished(link.server_node.endpoint().addr()).await;
        wait_until_every_datagram_of_is_noted(
            &link.server_node.held_connections(),
            card_of(CLIENT_SEED),
            &clock,
        )
        .await;
        move_past_the_silence_of_a_gone_process(&clock);
        let restarted = link
            .client_node
            .endpoint()
            .connect(link.server_node.endpoint().id(), DIRECT_ALPN)
            .await
            .unwrap();
        raw_exchange(&restarted, &sealed_message_to_server(&keys()))
            .await
            .unwrap();
        let register = link.server_node.held_connections();
        let held_before = connections_held_from(&link.server_node, card_of(CLIENT_SEED));

        register.close_silent_of(card_of(CLIENT_SEED));
        let restarted_stream_end = answered_within(
            UNFINISHED_STREAM_ENDS_WITHIN,
            "end of a stream left unfinished on the restarted connection",
            unfinished_stream_end(&restarted, &clock),
        )
        .await
        .or_fail_the_test();
        let restarted_closed = restarted.close_reason();

        assert_eq!(held_before, 2);
        assert_eq!(
            connections_held_from(&link.server_node, card_of(CLIENT_SEED)),
            1
        );
        assert_eq!(restarted_closed, None);
        assert_eq!(
            restarted_stream_end.as_ref().and_then(reset_code_of),
            Some(VarInt::from_u32(READ_TIMEOUT_RESET_CODE_ON_THE_WIRE)),
            "a stream left unfinished on the restarted connection ended {restarted_stream_end:?}"
        );
        assert_the_server_dials_back_to_the_restarted_process(&link).await;
    }

    /// Fails unless the server's gossip dial to the restarted process connects, and the process accepts it, within the direct answer wait.
    async fn assert_the_server_dials_back_to_the_restarted_process(link: &Link) {
        let dialed_back = timeout(DIRECT_ANSWER_WAIT, async {
            tokio::join!(
                link.server_node
                    .endpoint()
                    .connect(link.client_node.endpoint().id(), GOSSIP_ALPN),
                async {
                    let incoming = link
                        .client_node
                        .endpoint()
                        .next_dial_from(&link.server_node.endpoint().sockets_dialed_from())
                        .await?;
                    incoming.accept().ok()?.await.ok()
                }
            )
        })
        .await;
        assert!(
            matches!(&dialed_back, Ok((Ok(_), Some(_)))),
            "the server's dial back to the restarted process did not connect within {DIRECT_ANSWER_WAIT:?}: {dialed_back:?}"
        );
    }

    /// A server holding a stalled and a healthy connection of the client's card, each exchanged on, with the stalled one as the server accepted it.
    struct StalledAndHealthyConnections {
        rig: Rig,
        stalled: Connection,
        accepted_stalled: Connection,
        healthy: Connection,
    }

    /// A fresh server and two connections of the client's card to it, set up again until iroh reports a selected path on both held connections, failing by the setup's name after `RESTART_ATTEMPTS` attempts.
    async fn stalled_and_healthy_connections_on_selected_paths() -> StalledAndHealthyConnections {
        for _ in 0..RESTART_ATTEMPTS {
            let rig = rig().await;
            let stalled = raw_connection(&rig).await;
            raw_exchange(&stalled, &sealed_message_to_server(&keys()))
                .await
                .unwrap();
            let accepted_stalled =
                connections_held_open_from(&rig.link.server_node, card_of(CLIENT_SEED))
                    .swap_remove(0);
            let healthy = raw_connection(&rig).await;
            raw_exchange(&healthy, &sealed_message_to_server(&keys()))
                .await
                .unwrap();
            let reported = selected_path_reported_by_each_held_of(
                &rig.link.server_node.held_connections(),
                card_of(CLIENT_SEED),
            );
            if reported == [true, true] {
                return StalledAndHealthyConnections {
                    rig,
                    stalled,
                    accepted_stalled,
                    healthy,
                };
            }
        }
        panic!(
            "setup: iroh reported no selected path on a held connection of the card in each of {RESTART_ATTEMPTS} attempts"
        )
    }

    #[tokio::test]
    async fn spec_3_8_a_live_card_whose_other_connection_reports_a_selected_path_keeps_it_when_its_stalled_connection_closes()
     {
        let StalledAndHealthyConnections {
            rig,
            stalled,
            accepted_stalled,
            healthy,
        } = stalled_and_healthy_connections_on_selected_paths().await;
        let register = rig.link.server_node.held_connections();

        stall_the_held(&register, card_of(CLIENT_SEED), &accepted_stalled);
        register.close_silent_of(card_of(CLIENT_SEED));
        let stalled_closed = timeout(DIRECT_ANSWER_WAIT, stalled.closed()).await;
        let healthy_still_answers = still_answers(&healthy).await;

        assert!(
            matches!(
                &stalled_closed,
                Ok(ConnectionError::ApplicationClosed(close))
                    if close.error_code == VarInt::from_u32(SUPERSEDED_CONNECTION_CLOSE_CODE)
            ),
            "{stalled_closed:?}"
        );
        assert!(
            healthy_still_answers,
            "the healthy connection did not answer after its card's stalled one closed"
        );
    }

    const LIVE_CARD_HEARD_WAIT: Duration = Duration::from_secs(10);
    const LIVE_CARD_HEARD_WAITS_A_DIVERGENT_SELECTION_IS_GIVEN: u32 = 10;
    /// How long a divergent selection is given, one live-card-heard wait for each of the waits it is given.
    const DIVERGENT_SELECTION_WAIT: Duration =
        LIVE_CARD_HEARD_WAIT.saturating_mul(LIVE_CARD_HEARD_WAITS_A_DIVERGENT_SELECTION_IS_GIVEN);

    /// The node's address on the loopback interface, at the port its endpoint bound.
    fn address_on_loopback(node: &NodeEndpoint) -> iroh::EndpointAddr {
        let address = node.endpoint().addr();
        iroh::EndpointAddr::from_parts(
            address.id,
            address.ip_addrs().map(|socket| {
                iroh::TransportAddr::Ip(std::net::SocketAddr::new(
                    std::net::Ipv4Addr::LOCALHOST.into(),
                    socket.port(),
                ))
            }),
        )
    }

    /// Two live nodes, the peer's card held in this node's register, with the connection this node dialed and the one it accepted from the peer, each with its other end.
    struct LiveCard {
        register: HeldConnections,
        this_node: NodeEndpoint,
        peer_node: NodeEndpoint,
        dialed: (Connection, Connection),
        accepted: (Connection, Connection),
    }

    /// A live card whose connections this node dialed on loopback and accepted from the network at once, each heard for as long as a gone process is silent after they opened, this node's events handed to the record.
    async fn live_card_dialed_on_loopback_and_accepted_from_the_network(
        record: &crate::event::RunRecord,
    ) -> LiveCard {
        let register = register_recording_to(Arc::clone(record));
        let this_node = bind_node_holding(SERVER_SEED, register.clone()).await;
        let peer_node = bind_node(CLIENT_SEED).await;
        this_node.replace_address(address_on_loopback(&peer_node));
        peer_node.replace_address(this_node.endpoint().addr());
        let opened_at = tokio::time::Instant::now();
        let (dialed, (accepted_at_peer, accepted)) = tokio::join!(
            dialed_and_accepted(&this_node, &peer_node, DIRECT_ALPN),
            dialed_and_accepted(&peer_node, &this_node, GOSSIP_ALPN)
        );
        let heard_since = opened_at.checked_add(SILENCE_OF_A_GONE_PROCESS).unwrap();
        let heard = timeout(LIVE_CARD_HEARD_WAIT, async {
            while !every_held_of_heard_since(&register, card_of(CLIENT_SEED), heard_since) {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(
            heard.is_ok(),
            "the live card was not heard on every connection {SILENCE_OF_A_GONE_PROCESS:?} after they opened, within {LIVE_CARD_HEARD_WAIT:?}"
        );
        LiveCard {
            register,
            this_node,
            peer_node,
            dialed,
            accepted: (accepted, accepted_at_peer),
        }
    }

    /// The live card once the connection this node dialed is on the path iroh selected and the one it accepted is not, set up afresh while iroh selects one path at both ends, failing by name when the wait for a divergent selection runs out first.
    async fn live_card_whose_accepted_connection_is_off_the_selected_path() -> LiveCard {
        let mut setups = 0_u32;
        found_within(
            DIVERGENT_SELECTION_WAIT,
            "divergent selection of paths at the two ends",
            async || {
                setups = setups.saturating_add(1);
                let live_card = live_card_dialed_on_loopback_and_accepted_from_the_network(
                    &record_dropping_every_event(),
                )
                .await;
                (held_on_a_selected_path(
                    &live_card.register,
                    card_of(CLIENT_SEED),
                    &live_card.dialed.0,
                ) && !held_on_a_selected_path(
                    &live_card.register,
                    card_of(CLIENT_SEED),
                    &live_card.accepted.0,
                ))
                .then_some(live_card)
            },
        )
        .await
        .unwrap_or_else(|missed| {
            panic!("{missed}: iroh selected one path at both ends in each of {setups} setups")
        })
    }

    /// A router serving the direct protocol on the node for a host holding the card of the seed.
    fn serving_the_direct_protocol(node: &NodeEndpoint, seed: u8) -> StartedRouter {
        node.endpoint().start_router(|protocols| {
            protocols.accept(
                DIRECT_ALPN,
                DirectServer::new(keys(), RecordingHost::with_card(card_of(seed)), node),
            )
        })
    }

    /// Whether the register holds the connection to or from the card on a path iroh selected.
    fn held_on_a_selected_path(
        register: &HeldConnections,
        card: wire::WirePublicKey,
        connection: &Connection,
    ) -> bool {
        register.held().get(&card).is_some_and(|of_card| {
            of_card.connections.iter().any(|held_connection| {
                held_connection.id == ConnectionId::of(connection)
                    && held_connection.reports_a_selected_path()
            })
        })
    }

    /// Takes the held connection as last heard from as long ago as a gone process is silent, with nothing come since, as a connection of a live process that stalled reads.
    fn stall_the_held(
        register: &HeldConnections,
        card: wire::WirePublicKey,
        connection: &Connection,
    ) {
        let stalled_since = tokio::time::Instant::now()
            .checked_sub(SILENCE_OF_A_GONE_PROCESS)
            .unwrap();
        register.hear_what_reached(card);
        for held_connection in &mut register.held().get_mut(&card).unwrap().connections {
            if held_connection.id == ConnectionId::of(connection) {
                held_connection.last_heard = stalled_since;
            }
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_live_card_whose_other_connection_reports_no_selected_path_keeps_it_when_this_side_dials_and_each_side_is_answered()
     {
        let live_card = live_card_whose_accepted_connection_is_off_the_selected_path().await;
        let this_node = live_card.this_node.endpoint().id();
        let peer = live_card.peer_node.endpoint().id();

        stall_the_held(
            &live_card.register,
            card_of(CLIENT_SEED),
            &live_card.dialed.0,
        );
        live_card.register.close_silent_of(card_of(CLIENT_SEED));
        let held_after_the_pass = connections_held_from(&live_card.this_node, card_of(CLIENT_SEED));
        let _routers = (
            serving_the_direct_protocol(&live_card.this_node, SERVER_SEED),
            serving_the_direct_protocol(&live_card.peer_node, CLIENT_SEED),
        );
        let answered_by_the_peer = DirectClient::new(
            live_card.this_node.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            unrecorded_register(),
        )
        .probe(peer, PROBE_NONCE)
        .await;
        let closed_at_the_card = live_card.accepted.1.close_reason();
        let answered_by_this_node = DirectClient::new(
            live_card.peer_node.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            unrecorded_register(),
        )
        .probe(this_node, PROBE_NONCE)
        .await;

        assert_eq!(
            held_after_the_pass, 1,
            "the live card's heard connection was closed with its stalled one"
        );
        assert_eq!(closed_at_the_card, None);
        assert_eq!(answered_by_the_peer.unwrap().nonce, PROBE_NONCE);
        assert_eq!(answered_by_this_node.unwrap().nonce, PROBE_NONCE);
    }

    #[tokio::test]
    async fn spec_3_8_an_introduce_from_a_restarted_process_closes_its_cards_gone_connection_and_keeps_the_one_it_arrived_on_whatever_path_iroh_selected()
     {
        let clock = StandingClock::standing_now();
        let Rig { link, .. } = rig_over(
            RecordingHost::with_card(card_of(SERVER_SEED)),
            clock.monotonic(),
        )
        .await;
        let server = link.server_node.endpoint().id();
        connection_from_a_process_that_vanished(link.server_node.endpoint().addr()).await;
        let gone = connections_held_open_from(&link.server_node, card_of(CLIENT_SEED));
        wait_until_every_datagram_of_is_noted(
            &link.server_node.held_connections(),
            card_of(CLIENT_SEED),
            &clock,
        )
        .await;
        move_past_the_silence_of_a_gone_process(&clock);

        let introduced = link
            .client
            .introduce(server, introduction_from_client())
            .await;
        let probed_on_the_same_connection = link.client.probe(server, PROBE_NONCE).await;

        assert!(
            matches!(introduced, Ok(IntroduceAck { .. })),
            "{introduced:?}"
        );
        assert_eq!(
            gone.iter()
                .map(Connection::close_reason)
                .collect::<Vec<_>>(),
            vec![Some(ConnectionError::LocallyClosed)]
        );
        assert_eq!(probed_on_the_same_connection.unwrap().nonce, PROBE_NONCE);
    }

    #[tokio::test]
    async fn spec_3_8_a_presence_after_an_introduce_keeps_the_introduces_connection_and_the_next_dial_reaches_the_new_process()
     {
        let clock = StandingClock::standing_now();
        let Rig { link, .. } = rig_over(
            RecordingHost::with_card(card_of(SERVER_SEED)),
            clock.monotonic(),
        )
        .await;
        let server = link.server_node.endpoint().id();
        let register = link.server_node.held_connections();
        connection_from_a_process_that_vanished(link.server_node.endpoint().addr()).await;
        wait_until_every_datagram_of_is_noted(&register, card_of(CLIENT_SEED), &clock).await;
        move_past_the_silence_of_a_gone_process(&clock);
        link.client
            .introduce(server, introduction_from_client())
            .await
            .unwrap();
        let introduces_connection =
            connections_held_open_from(&link.server_node, card_of(CLIENT_SEED));

        register.close_silent_of(card_of(CLIENT_SEED));

        assert_eq!(introduces_connection.len(), 1);
        assert_eq!(introduces_connection[0].close_reason(), None);
        assert_the_server_dials_back_to_the_restarted_process(&link).await;
    }

    /// A quarter of QUIC's first probe timeout, 999 ms under noq's initial round-trip estimate of 333 ms, which a dial whose first flight went to a gone process's path waits before it sends again.
    const ANSWERED_WITHOUT_A_RESEND_WITHIN: Duration = Duration::from_millis(250);

    /// A member that held a connection from a vanished process of the client's card, and the client restarted under that card, serving the direct protocol, after its Introduce to the member.
    struct RestartedProcessIntroduced {
        link: Link,
        member: Arc<DirectClient>,
        introduced: Result<IntroduceAck, DirectError>,
        _restarted_serving: StartedRouter,
    }

    /// The member's server over the host built from the member's own client, a connection from a vanished process of the client's card held past a gone process's silence, then the restarted client's Introduce.
    async fn restarted_process_introduced_to_a_member<Host: DirectHost>(
        host_of: impl FnOnce(Arc<DirectClient>) -> Host,
    ) -> RestartedProcessIntroduced {
        let clock = StandingClock::standing_now();
        let register = HeldConnections::new(clock.monotonic(), dropping_transport());
        let member_node = bind_node_holding(SERVER_SEED, register.clone()).await;
        let member = Arc::new(DirectClient::new(
            member_node.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            register.clone(),
        ));
        let server = DirectServer::new(keys(), host_of(Arc::clone(&member)), &member_node);
        let link = link_on(member_node, server, ClientTimeouts::SPEC).await;
        let restarted_serving = serving_the_direct_protocol(&link.client_node, CLIENT_SEED);
        connection_from_a_process_that_vanished(link.server_node.endpoint().addr()).await;
        wait_until_every_datagram_of_is_noted(&register, card_of(CLIENT_SEED), &clock).await;
        move_past_the_silence_of_a_gone_process(&clock);

        let introduced = link
            .client
            .introduce(link.server_node.endpoint().id(), introduction_from_client())
            .await;
        RestartedProcessIntroduced {
            link,
            member,
            introduced,
            _restarted_serving: restarted_serving,
        }
    }

    /// The restarted process introduced to a member that applies its Introduce alone.
    async fn restarted_process_introduced() -> RestartedProcessIntroduced {
        restarted_process_introduced_to_a_member(|_member| {
            RecordingHost::with_card(card_of(SERVER_SEED))
        })
        .await
    }

    #[tokio::test]
    async fn spec_3_15_test_18_a_members_probe_between_a_restarted_introduce_and_the_presence_is_answered_off_the_gone_path()
     {
        let restart = restarted_process_introduced().await;

        let started = Instant::now();
        let probed = members_probe_of_the_restarted(&restart).await;
        let took = started.elapsed();

        assert!(
            matches!(restart.introduced, Ok(IntroduceAck { .. })),
            "{:?}",
            restart.introduced
        );
        assert_eq!(probed.unwrap().nonce, PROBE_NONCE);
        assert!(
            took < ANSWERED_WITHOUT_A_RESEND_WITHIN,
            "the member's probe of the restarted process was answered in {took:?}"
        );
    }

    #[tokio::test]
    async fn a_file_goes_to_a_member_point_13_a_request_by_an_open_path_is_recorded_with_its_way_though_iroh_selected_none()
     {
        let (record, mut recorded) = recorded_events();

        let served = found_within(
            DIVERGENT_SELECTION_WAIT,
            "message served over an open path that iroh did not select",
            async || {
                let live_card =
                    live_card_dialed_on_loopback_and_accepted_from_the_network(&record).await;
                let _serving = serving_the_direct_protocol(&live_card.this_node, SERVER_SEED);
                let peer = DirectClient::new(
                    live_card.peer_node.endpoint().clone(),
                    keys(),
                    ClientTimeouts::SPEC,
                    unrecorded_register(),
                );
                let sent = peer
                    .send_transfer(
                        live_card.this_node.endpoint().id(),
                        message_to(card_of(SERVER_SEED), BODY),
                    )
                    .await;
                let selected = selected_path_reported_by_each_held_of(
                    &live_card.register,
                    card_of(CLIENT_SEED),
                );
                let served = next_recorded_meeting(
                    &mut recorded,
                    "direct.request_served",
                    |fields| field(fields, "kind") == Some(&serde_json::Value::from("message")),
                    DIRECT_ANSWER_WAIT,
                )
                .await
                .or_fail_the_test();
                assert!(sent.is_ok(), "{sent:?}");
                (selected.last() == Some(&false)).then_some(served)
            },
        )
        .await
        .or_fail_the_test();

        assert_eq!(
            field(&served, "way"),
            Some(&serde_json::Value::from("direct"))
        );
    }

    /// The member's probe of the restarted process, or failing by name when no answer comes within the wait.
    async fn members_probe_of_the_restarted(
        restart: &RestartedProcessIntroduced,
    ) -> Result<ProbeAck, DirectError> {
        answered_within(
            DIRECT_ANSWER_WAIT,
            "the member's probe of the restarted process",
            restart
                .member
                .probe(restart.link.client_node.endpoint().id(), PROBE_NONCE),
        )
        .await
        .or_fail_the_test()
    }

    /// The restarted process's probe of the member, or failing by name when no answer comes within the wait.
    async fn restarted_processs_probe_of_the_member(
        restart: &RestartedProcessIntroduced,
    ) -> Result<ProbeAck, DirectError> {
        answered_within(
            DIRECT_ANSWER_WAIT,
            "the restarted process's probe of the member",
            restart.link.client.probe(
                restart.link.server_node.endpoint().id(),
                PROBE_NONCE_REVERSED,
            ),
        )
        .await
        .or_fail_the_test()
    }

    #[tokio::test]
    async fn spec_3_15_test_18_dial_layer_after_a_restarted_processs_introduce_the_members_probe_of_it_and_then_its_probe_of_the_member_are_answered()
     {
        let restart = restarted_process_introduced().await;

        let answered_by_the_restarted = members_probe_of_the_restarted(&restart).await;
        let answered_by_the_member = restarted_processs_probe_of_the_member(&restart).await;

        assert_eq!(answered_by_the_restarted.unwrap().nonce, PROBE_NONCE);
        assert_eq!(answered_by_the_member.unwrap().nonce, PROBE_NONCE_REVERSED);
    }

    #[tokio::test]
    async fn spec_3_15_test_18_dial_layer_after_a_restarted_processs_introduce_its_probe_of_the_member_and_then_the_members_probe_of_it_are_answered()
     {
        let restart = restarted_process_introduced().await;

        let answered_by_the_member = restarted_processs_probe_of_the_member(&restart).await;
        let answered_by_the_restarted = members_probe_of_the_restarted(&restart).await;

        assert_eq!(answered_by_the_member.unwrap().nonce, PROBE_NONCE_REVERSED);
        assert_eq!(answered_by_the_restarted.unwrap().nonce, PROBE_NONCE);
    }

    /// The member's probe of the introducing process, running.
    type StartedProbe = tokio::task::JoinHandle<Result<ProbeAck, DirectError>>;

    /// A host that, as it applies an Introduce, reads whether each connection of the introducer reports a selected path, then polls the member's probe of the introducing process once, before the answer is written, and leaves the probe running.
    struct HostProbingTheIntroducerWhileAnswering {
        recording: RecordingHost,
        member: Arc<DirectClient>,
        started_probe: Arc<Mutex<Option<StartedProbe>>>,
        reported_before_the_probe_is_polled: Arc<Mutex<Option<Vec<bool>>>>,
    }

    impl DirectHost for HostProbingTheIntroducerWhileAnswering {
        fn is_stopping(&self) -> bool {
            self.recording.is_stopping()
        }

        fn own_card(&self) -> Option<wire::WirePublicKey> {
            self.recording.own_card()
        }

        fn is_attached(&self) -> bool {
            self.recording.is_attached()
        }

        fn receive_message(&self, sender: wire::WirePublicKey, message: Message) -> bool {
            self.recording.receive_message(sender, message)
        }

        fn receive_file(
            &self,
            _sender: wire::WirePublicKey,
            _file: wire::SentFile,
        ) -> impl Future<Output = Result<bool, AckRefusal>> + Send {
            std::future::ready(Err(AckRefusal::Refused))
        }

        fn has_arrived(&self, _sender: wire::WirePublicKey, _transfer: wire::MessageId) -> bool {
            false
        }

        fn receive_introduce(
            &self,
            sender: wire::WirePublicKey,
            introduce: wire::Introduce,
        ) -> IntroduceAck {
            *self.reported_before_the_probe_is_polled.lock().unwrap() = Some(
                selected_path_reported_by_each_held_of(&self.member.register, sender),
            );
            let member = Arc::clone(&self.member);
            let introducer = EndpointId::from_bytes(sender.as_bytes()).unwrap();
            let mut probe = Box::pin(async move { member.probe(introducer, PROBE_NONCE).await });
            let started = match probe
                .as_mut()
                .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
            {
                std::task::Poll::Ready(answered) => tokio::spawn(std::future::ready(answered)),
                std::task::Poll::Pending => tokio::spawn(probe),
            };
            *self.started_probe.lock().unwrap() = Some(started);
            self.recording.receive_introduce(sender, introduce)
        }
    }

    /// A restart whose Introduce the host answered while the member's probe of the restarted process ran, with the host that recorded the Introduce and that probe.
    struct RestartProbedWhileAnswering {
        restart: RestartedProcessIntroduced,
        recording: RecordingHost,
        probe: StartedProbe,
    }

    /// The restart set up again over a fresh member until the host read no selected path from the card's connections as it applied the Introduce, failing by the setup's name after `RESTART_ATTEMPTS` attempts.
    async fn restart_probed_while_answering_with_the_gone_path_unselected()
    -> RestartProbedWhileAnswering {
        for _ in 0..RESTART_ATTEMPTS {
            let recording = RecordingHost::with_card(card_of(SERVER_SEED));
            let started_probe = Arc::new(Mutex::new(None));
            let reported_before_the_probe_is_polled = Arc::new(Mutex::new(None));
            let restart = restarted_process_introduced_to_a_member(|member| {
                HostProbingTheIntroducerWhileAnswering {
                    recording: recording.clone(),
                    member,
                    started_probe: Arc::clone(&started_probe),
                    reported_before_the_probe_is_polled: Arc::clone(
                        &reported_before_the_probe_is_polled,
                    ),
                }
            })
            .await;
            let reported = reported_before_the_probe_is_polled
                .lock()
                .unwrap()
                .take()
                .expect("the host was never handed the introduce, so it read no reports");
            let probe = started_probe
                .lock()
                .unwrap()
                .take()
                .expect("the host was never handed the introduce, so it started no probe");
            if reported == [false] {
                return RestartProbedWhileAnswering {
                    restart,
                    recording,
                    probe,
                };
            }
            probe.abort();
        }
        panic!(
            "setup: iroh selected the restarted process's path before the host read it while answering the introduce in each of {RESTART_ATTEMPTS} attempts"
        )
    }

    #[tokio::test]
    async fn spec_3_8_a_restarted_process_reads_its_introduce_ack_though_the_member_starts_a_request_to_it_while_answering()
     {
        let RestartProbedWhileAnswering {
            restart,
            recording,
            probe,
        } = restart_probed_while_answering_with_the_gone_path_unselected().await;
        let ack = restart.introduced.unwrap_or_else(|failure| {
            panic!("the restarted process read no answer to its introduce: {failure:?}")
        });
        assert_eq!(
            ack,
            IntroduceAck {
                mac: ack.mac,
                ..own_introduction(false)
            }
        );

        let probed = answered_within(
            DIRECT_ANSWER_WAIT,
            "the probe the member started while answering the introduce",
            probe,
        )
        .await
        .or_fail_the_test();

        let introduced = recording.introduced.lock().unwrap().clone();
        assert_eq!(introduced.len(), 1);
        assert_eq!(introduced[0].0, card_of(CLIENT_SEED));
        assert_eq!(introduced[0].1.handle.as_deref(), Some(SENDER_HANDLE));
        assert_eq!(probed.unwrap().unwrap().nonce, PROBE_NONCE);
    }

    #[tokio::test]
    async fn spec_3_8_an_introduce_keeps_the_connection_it_arrived_on_even_one_that_reads_as_gone()
    {
        let Rig { link, .. } = rig_over(
            RecordingHost::with_card(card_of(SERVER_SEED)),
            clock_reading_every_connection_as_gone(),
        )
        .await;
        let server = link.server_node.endpoint().id();

        let introduced = link
            .client
            .introduce(server, introduction_from_client())
            .await;
        let probed_on_the_same_connection = link.client.probe(server, PROBE_NONCE).await;

        assert!(
            matches!(introduced, Ok(IntroduceAck { .. })),
            "{introduced:?}"
        );
        assert_eq!(probed_on_the_same_connection.unwrap().nonce, PROBE_NONCE);
    }

    const NOT_AN_ANNOUNCED_HANDLE: &str = "Alice";
    const DIRECT_ANSWER_WAIT: Duration = Duration::from_secs(5);

    async fn introduce_beside_an_earlier_connection(
        introduction: wire::Introduce,
    ) -> (Rig, Result<IntroduceAck, DirectError>, Connection, bool) {
        let rig = rig_over(
            RecordingHost::with_card(card_of(SERVER_SEED)),
            clock_reading_every_connection_as_gone(),
        )
        .await;
        let earlier = raw_connection(&rig).await;
        raw_exchange(&earlier, &sealed_message_to_server(&keys()))
            .await
            .unwrap();

        let introduced = rig
            .link
            .client
            .introduce(rig.link.server_node.endpoint().id(), introduction)
            .await;
        let answered_on_the_earlier_connection = still_answers(&earlier).await;
        (rig, introduced, earlier, answered_on_the_earlier_connection)
    }

    /// Whether a Message sent on the connection after the server's last answer is acknowledged, within the wait for a direct answer: any close the server made before that answer reaches the connection first.
    #[must_use]
    async fn still_answers(connection: &Connection) -> bool {
        timeout(DIRECT_ANSWER_WAIT, async {
            let (mut send, mut recv) = connection.open_bi().await.ok()?;
            send.write_all(&sealed_message_to_server(&keys()))
                .await
                .ok()?;
            send.finish().ok()?;
            let answer = recv.read_to_end(WIRE_LIMIT_BYTES).await.ok()?;
            open_response(&keys(), &answer).ok()
        })
        .await
        .ok()
        .flatten()
        .is_some_and(|response| {
            matches!(
                response,
                Response::MessageAck(MessageAck { accepted: true, .. })
            )
        })
    }

    #[tokio::test]
    async fn spec_3_8_an_introduce_whose_announced_handle_does_not_match_is_dropped_before_any_connection_closes()
     {
        let (rig, introduced, earlier, answered_on_the_earlier_connection) =
            introduce_beside_an_earlier_connection(wire::Introduce {
                handle: Some(NOT_AN_ANNOUNCED_HANDLE.to_owned()),
                ..introduction_from_client()
            })
            .await;

        assert_eq!(introduced, Err(DirectError::Refused));
        assert!(
            answered_on_the_earlier_connection,
            "the earlier connection did not answer after the dropped introduce: {:?}",
            earlier.close_reason()
        );
        assert_eq!(earlier.close_reason(), None);
        assert_eq!(rig.host.introduced.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn spec_3_5_an_introduce_whose_public_is_over_the_cap_is_dropped_before_any_connection_closes()
     {
        let (rig, introduced, earlier, answered_on_the_earlier_connection) =
            introduce_beside_an_earlier_connection(wire::Introduce {
                public: public_mapping_of_bytes(SPEC_PUBLIC_CAP_BYTES + 1),
                ..introduction_from_client()
            })
            .await;

        assert_eq!(introduced, Err(DirectError::Refused));
        assert!(
            answered_on_the_earlier_connection,
            "the earlier connection did not answer after the dropped introduce: {:?}",
            earlier.close_reason()
        );
        assert_eq!(earlier.close_reason(), None);
        assert_eq!(rig.host.introduced.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn spec_3_6_introduce_is_answered_with_the_hosts_introduction_and_applied_for_the_sender()
    {
        let rig = rig().await;
        rig.host.attached.store(true, Ordering::SeqCst);

        let ack = rig
            .link
            .client
            .introduce(
                rig.link.server_node.endpoint().id(),
                introduction_from_client(),
            )
            .await
            .unwrap();

        assert_eq!(
            ack,
            IntroduceAck {
                mac: ack.mac,
                ..own_introduction(true)
            }
        );
        assert_ne!(ack.mac, ZERO_MAC);
        let introduced = rig.host.introduced.lock().unwrap().clone();
        assert_eq!(introduced.len(), 1);
        assert_eq!(introduced[0].0, card_of(CLIENT_SEED));
        assert_eq!(introduced[0].1.handle.as_deref(), Some(SENDER_HANDLE));
    }

    #[tokio::test]
    async fn spec_3_14_a_node_without_a_card_refuses_every_message_and_answers_probe_and_introduce()
    {
        let Rig { host, link } =
            rig_over(RecordingHost::without_card(), Arc::new(RuntimeClock)).await;
        let server = link.server_node.endpoint().id();

        let to_server_id = link
            .client
            .send_transfer(server, message_to(card_of(SERVER_SEED), BODY))
            .await
            .unwrap();
        let to_client_card = link
            .client
            .send_transfer(server, message_to(card_of(CLIENT_SEED), BODY))
            .await
            .unwrap();
        let probed = link.client.probe(server, PROBE_NONCE).await.unwrap();
        let introduced = link
            .client
            .introduce(server, introduction_from_client())
            .await;

        assert_eq!(to_server_id, refusal_ack(&ErrorCode::Refused));
        assert_eq!(to_client_card, refusal_ack(&ErrorCode::Refused));
        assert_eq!(host.received().len(), 0);
        assert_eq!(probed.nonce, PROBE_NONCE);
        assert_eq!(introduced.unwrap().handle.as_deref(), Some(OWN_HANDLE));
        assert_eq!(host.introduced.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn spec_3_9_probe_and_introduce_go_unanswered_while_the_process_is_stopping() {
        let rig = rig().await;
        rig.host.stopping.store(true, Ordering::SeqCst);
        let server = rig.link.server_node.endpoint().id();

        let probed = rig.link.client.probe(server, PROBE_NONCE).await;
        let introduced = rig
            .link
            .client
            .introduce(server, introduction_from_client())
            .await;

        assert_eq!(probed, Err(DirectError::Refused));
        assert_eq!(introduced, Err(DirectError::Refused));
        assert_eq!(rig.host.introduced.lock().unwrap().len(), 0);
    }

    /// The two questions a member puts to a session, neither of which carries a message.
    #[derive(Debug, Clone, Copy)]
    enum Asked {
        Probe,
        Introduce,
    }

    impl Asked {
        const EVERY: [Self; 2] = [Self::Probe, Self::Introduce];

        /// How long after its connection was asked for the answer is due, where the dial takes no time.
        const fn answer_due_within(self) -> Duration {
            match self {
                Self::Probe => SPEC_PROBE_TIMEOUT,
                Self::Introduce => SPEC_ACK_TIMEOUT,
            }
        }

        /// How long the question has been under way when a session refuses it, so late that a dial begun then may outlast its answer's time.
        const fn refused_after(self) -> Duration {
            self.answer_due_within().saturating_sub(REFUSED_BEFORE_DUE)
        }

        /// The answer of a session that is there.
        fn answer(self) -> StreamScript {
            StreamScript::Reply(self.sealed_answer())
        }

        /// The bytes of that answer.
        fn sealed_answer(self) -> Vec<u8> {
            match self {
                Self::Probe => sealed_probe_ack(PROBE_NONCE),
                Self::Introduce => {
                    seal_response(&keys(), Response::IntroduceAck(own_introduction(false))).unwrap()
                }
            }
        }

        /// Puts the question to the peer for a client that holds a later session of its card or does not.
        async fn put_to(
            self,
            peer: EndpointId,
            client: &DirectClient,
            a_later_session_is_held: bool,
        ) -> Result<(), DirectError> {
            match self {
                Self::Probe => client
                    .probe_past_a_leaving_session(peer, PROBE_NONCE, || a_later_session_is_held)
                    .await
                    .map(drop),
                Self::Introduce => client
                    .introduce_once_connected(
                        peer,
                        || a_later_session_is_held,
                        introduction_from_client,
                    )
                    .await
                    .map(drop),
            }
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_question_turned_away_once_let_in_goes_once_more_where_a_later_session_is_held_and_ends_at_a_second_refusal()
     {
        let reset = || (StreamScript::Reset, DirectError::Refused);
        let closed = || (StreamScript::ConnectionClosed, DirectError::AnswerLost);
        for asked in Asked::EVERY {
            for ((turned_away, failure), refusals, a_later_session_is_held, times_put) in [
                (reset(), 1, true, 2),
                (reset(), 2, true, 2),
                (reset(), 1, false, 1),
                (closed(), 1, true, 2),
                (closed(), 2, true, 2),
                (closed(), 1, false, 1),
            ] {
                let case = format!(
                    "{asked:?}, {refusals} times {turned_away:?}, later held: {a_later_session_is_held}"
                );
                let answered = if refusals < times_put {
                    Ok(())
                } else {
                    Err(failure)
                };
                let mut script = vec![turned_away; refusals];
                script.push(asked.answer());
                let server = ScriptedServer::following(script);
                let link = link_to(server.clone(), ClientTimeouts::SPEC).await;
                let peer = link.server_node.endpoint().id();

                let outcome = asked
                    .put_to(peer, &link.client, a_later_session_is_held)
                    .await;

                assert_eq!(outcome, answered, "{case}");
                assert_eq!(server.streams_taken(), times_put, "{case}");
            }
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_question_refused_at_its_dial_and_then_by_the_session_that_let_it_in_ends_there()
     {
        for asked in Asked::EVERY {
            let server = ScriptedServer::following(vec![StreamScript::Reset, asked.answer()]);
            let link = link_to(server.clone(), ClientTimeouts::SPEC).await;
            let refusing_once = bind_node(SERVER_SEED).await;
            link.client_node
                .replace_address(address_on_loopback(&refusing_once));
            let peer = refusing_once.endpoint().id();
            let serving = tokio::spawn({
                let server = server.clone();
                let clients_sockets = link.client_node.endpoint().sockets_dialed_from();
                async move {
                    let refusing = refusing_once.endpoint();
                    let refused = refusing.next_dial_from(&clients_sockets).await;
                    refused.unwrap().refuse();
                    while let Some(let_in) = refusing.next_dial_from(&clients_sockets).await {
                        let server = server.clone();
                        tokio::spawn(async move { server.accept(let_in.await.unwrap()).await });
                    }
                }
            });

            let outcome = asked.put_to(peer, &link.client, true).await;

            assert_eq!(outcome, Err(DirectError::Refused), "{asked:?}");
            assert_eq!(server.streams_taken(), 1, "{asked:?}");
            serving.abort();
        }
    }

    #[tokio::test]
    async fn spec_3_6_client_reports_a_reset_stream_as_refused() {
        let rig = rig().await;
        let other_keys = NetworkKeys::derive(&NetworkSecret::from_bytes(OTHER_NETWORK_SECRET));
        let client_under_another_secret = DirectClient::new(
            rig.link.client_node.endpoint().clone(),
            other_keys,
            ClientTimeouts::SPEC,
            unrecorded_register(),
        );

        let outcome = client_under_another_secret
            .send_transfer(
                rig.link.server_node.endpoint().id(),
                message_to(card_of(SERVER_SEED), BODY),
            )
            .await;

        assert_eq!(outcome, Err(DirectError::Refused));
    }

    #[derive(Debug, Clone)]
    pub enum StreamScript {
        Silent,
        Reply(Vec<u8>),
        Reset,
        ResetOnceTold(Arc<tokio::sync::Notify>),
        ReplyOnceTold(Arc<tokio::sync::Notify>, Vec<u8>),
        ConnectionClosed,
    }

    #[derive(Debug, Clone)]
    pub struct ScriptedServer {
        script: Vec<StreamScript>,
        connections: Arc<AtomicUsize>,
        connections_let_in: usize,
        streams: Arc<AtomicUsize>,
    }

    impl ScriptedServer {
        pub fn replying(reply: Option<Vec<u8>>) -> Self {
            Self::following(vec![
                reply.map_or(StreamScript::Silent, StreamScript::Reply),
            ])
        }

        fn following(script: Vec<StreamScript>) -> Self {
            Self {
                script,
                connections: Arc::new(AtomicUsize::new(0)),
                connections_let_in: usize::MAX,
                streams: Arc::new(AtomicUsize::new(0)),
            }
        }

        /// A server that follows the script on the first connection and refuses every dial after it.
        fn letting_in_once(script: Vec<StreamScript>) -> Self {
            Self {
                connections_let_in: 1,
                ..Self::following(script)
            }
        }

        /// What a router does with a dial for this server.
        fn meets_a_dial(&self) -> IncomingFilterOutcome {
            if self.connections() < self.connections_let_in {
                IncomingFilterOutcome::Accept
            } else {
                IncomingFilterOutcome::Reject
            }
        }

        fn next_script(&self) -> StreamScript {
            let index = self.streams.fetch_add(1, Ordering::SeqCst);
            self.script
                .get(index)
                .or_else(|| self.script.last())
                .unwrap()
                .clone()
        }

        /// Answers each stream of the connection by the script until the connection ends.
        async fn serving(self, connection: Connection) {
            self.accept(connection).await.unwrap();
        }

        fn connections(&self) -> usize {
            self.connections.load(Ordering::SeqCst)
        }

        fn streams_taken(&self) -> usize {
            self.streams.load(Ordering::SeqCst)
        }
    }

    impl ProtocolHandler for ScriptedServer {
        async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
            self.connections.fetch_add(1, Ordering::SeqCst);
            while let Ok((mut send, mut recv)) = connection.accept_bi().await {
                let script = self.next_script();
                let arrived_on = connection.clone();
                tokio::spawn(async move {
                    recv.read_to_end(WIRE_LIMIT_BYTES).await.unwrap();
                    match script {
                        StreamScript::Reply(bytes) => {
                            send.write_all(&bytes).await.unwrap();
                            send.finish().unwrap();
                        }
                        StreamScript::Reset => {
                            send.reset(VarInt::from_u32(UNANSWERED_RESET_CODE_ON_THE_WIRE))
                                .unwrap();
                        }
                        StreamScript::ResetOnceTold(told) => {
                            told.notified().await;
                            send.reset(VarInt::from_u32(UNANSWERED_RESET_CODE_ON_THE_WIRE))
                                .unwrap();
                        }
                        StreamScript::ReplyOnceTold(told, bytes) => {
                            told.notified().await;
                            send.write_all(&bytes).await.unwrap();
                            send.finish().unwrap();
                        }
                        StreamScript::ConnectionClosed => {
                            arrived_on.close(VarInt::from_u32(0), b"");
                        }
                        StreamScript::Silent => std::future::pending().await,
                    }
                });
            }
            Ok(())
        }
    }

    fn sealed_probe_ack(nonce: Nonce) -> Vec<u8> {
        seal_response(
            &keys(),
            Response::ProbeAck(ProbeAck {
                v: Version::CURRENT,
                nonce,
                attached: false,
                mac: ZERO_MAC,
            }),
        )
        .unwrap()
    }

    const MESSAGE_ID_REVERSED: [u8; 16] = reversed(MESSAGE_ID);

    /// The acknowledgement of a peer that took the message of the id and has a client attached.
    const fn accepting_ack(id: wire::MessageId) -> MessageAck {
        MessageAck {
            v: Version::CURRENT,
            id,
            accepted: true,
            attached: true,
            reason: None,
        }
    }

    fn sealed_accepting_message_ack(id: wire::MessageId) -> Vec<u8> {
        seal_response(&keys(), Response::MessageAck(accepting_ack(id))).unwrap()
    }

    #[tokio::test]
    async fn spec_3_6_a_message_ack_for_another_id_is_a_failed_send() {
        let server =
            ScriptedServer::replying(Some(sealed_accepting_message_ack(MESSAGE_ID_REVERSED)));
        let link = link_to(server, ClientTimeouts::SPEC).await;

        let outcome = link
            .client
            .send_transfer(
                link.server_node.endpoint().id(),
                message_to(card_of(SERVER_SEED), BODY),
            )
            .await;

        assert_eq!(outcome, Err(DirectError::MessageAckIdMismatch));
    }

    #[tokio::test]
    async fn spec_3_6_an_answer_to_a_question_is_a_failed_send() {
        let answers = [
            sealed_probe_ack(PROBE_NONCE),
            seal_response(&keys(), Response::IntroduceAck(own_introduction(false))).unwrap(),
        ];
        for answer in answers {
            let link = link_to(ScriptedServer::replying(Some(answer)), ClientTimeouts::SPEC).await;

            let outcome = link
                .client
                .send_transfer(
                    link.server_node.endpoint().id(),
                    message_to(card_of(SERVER_SEED), BODY),
                )
                .await;

            assert_eq!(outcome, Err(DirectError::UnexpectedAck));
        }
    }

    #[tokio::test]
    async fn spec_3_6_probe_ack_with_another_nonce_is_a_failed_probe() {
        let server = ScriptedServer::replying(Some(sealed_probe_ack(PROBE_NONCE_REVERSED)));
        let link = link_to(server, ClientTimeouts::SPEC).await;

        let outcome = link
            .client
            .probe(link.server_node.endpoint().id(), PROBE_NONCE)
            .await;

        assert_eq!(outcome, Err(DirectError::ProbeNonceMismatch));
    }

    #[tokio::test]
    async fn spec_3_6_probe_ack_with_another_networks_mac_is_a_failed_probe() {
        let other_keys = NetworkKeys::derive(&NetworkSecret::from_bytes(OTHER_NETWORK_SECRET));
        let forged = seal_response(
            &other_keys,
            Response::ProbeAck(ProbeAck {
                v: Version::CURRENT,
                nonce: PROBE_NONCE,
                attached: false,
                mac: ZERO_MAC,
            }),
        )
        .unwrap();
        let link = link_to(ScriptedServer::replying(Some(forged)), ClientTimeouts::SPEC).await;

        let outcome = link
            .client
            .probe(link.server_node.endpoint().id(), PROBE_NONCE)
            .await;

        assert!(matches!(outcome, Err(DirectError::InvalidAck(_))));
    }

    #[tokio::test]
    async fn spec_3_14_probe_without_an_ack_fails_when_its_clock_reads_the_probe_timeout_and_not_a_millisecond_before()
     {
        let clock = StandingClock::standing_now();
        let called_at = clock.now();
        let server = ScriptedServer::replying(None);
        let link = link_to(server.clone(), ClientTimeouts::SPEC).await;
        let client = Arc::new(DirectClient::new(
            link.client_node.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            HeldConnections::new(clock.monotonic(), dropping_transport()),
        ));
        let peer = link.server_node.endpoint().id();
        let probing = tokio::spawn({
            let client = Arc::clone(&client);
            async move { client.probe(peer, PROBE_NONCE).await }
        });
        clock
            .asked_to_wake("the probe timeout", called_at + SPEC_PROBE_TIMEOUT)
            .await;
        found_within(
            WAKE_ASKED_WAIT,
            "probe request taken by the unanswering server",
            async || (server.streams_taken() == 1).then_some(()),
        )
        .await
        .or_fail_the_test();

        clock.move_forward(SPEC_PROBE_TIMEOUT.saturating_sub(ONE_MILLISECOND_SHORT));
        tokio::task::yield_now().await;
        assert!(!probing.is_finished());
        clock.move_forward(ONE_MILLISECOND_SHORT);
        let outcome = answered_within(WAKE_ASKED_WAIT, "end of the unanswered probe", probing)
            .await
            .or_fail_the_test()
            .unwrap();

        assert_eq!(outcome, Err(DirectError::Timeout));
    }

    #[tokio::test]
    async fn spec_3_14_message_without_an_ack_times_out_after_the_ack_timeout() {
        let link = link_to(ScriptedServer::replying(None), ClientTimeouts::SPEC).await;

        let started = Instant::now();
        let outcome = link
            .client
            .send_transfer(
                link.server_node.endpoint().id(),
                message_to(card_of(SERVER_SEED), BODY),
            )
            .await;
        let waited = started.elapsed();

        assert_eq!(outcome, Err(DirectError::Timeout));
        assert!(SPEC_ACK_TIMEOUT <= waited && waited < SPEC_ACK_TIMEOUT + TIMEOUT_SLACK);
    }

    const TIMEOUTS_PAST_THE_CLOCK_S_REACH: ClientTimeouts = ClientTimeouts {
        connect: Duration::MAX,
        ack: Duration::MAX,
        probe: Duration::MAX,
    };

    #[tokio::test]
    async fn spec_3_14_timeouts_past_the_clock_s_reach_wait_for_the_ack_instead_of_failing_at_once()
    {
        let server = ScriptedServer::following(vec![
            StreamScript::Reply(sealed_probe_ack(PROBE_NONCE)),
            StreamScript::Reply(sealed_accepting_message_ack(MESSAGE_ID)),
        ]);
        let link = link_to(server, TIMEOUTS_PAST_THE_CLOCK_S_REACH).await;
        let peer = link.server_node.endpoint().id();

        let probed = link.client.probe(peer, PROBE_NONCE).await;
        let sent = link
            .client
            .send_transfer(peer, message_to(card_of(SERVER_SEED), BODY))
            .await;

        assert_eq!(probed.map(|ack| ack.nonce), Ok(PROBE_NONCE));
        assert_eq!(sent.map(|ack| ack.id), Ok(MESSAGE_ID));
    }

    fn point_the_server_at_a_silent_socket(link: &Link) -> std::net::UdpSocket {
        let black_hole = std::net::UdpSocket::bind(LOOPBACK_ANY_PORT).unwrap();
        link.client_node
            .replace_address(iroh::EndpointAddr::from_parts(
                link.server_node.endpoint().id(),
                [iroh::TransportAddr::Ip(black_hole.local_addr().unwrap())],
            ));
        black_hole
    }

    #[tokio::test]
    async fn spec_3_14_dial_to_an_unanswering_address_is_unreachable_after_the_connect_timeout() {
        let link = link_to(ScriptedServer::replying(None), ClientTimeouts::SPEC).await;
        let _black_hole = point_the_server_at_a_silent_socket(&link);

        let started = Instant::now();
        let outcome = link
            .client
            .send_transfer(
                link.server_node.endpoint().id(),
                message_to(card_of(SERVER_SEED), BODY),
            )
            .await;
        let waited = started.elapsed();

        assert_eq!(outcome, Err(DirectError::Unreachable));
        assert!(SPEC_CONNECT_TIMEOUT <= waited && waited < SPEC_CONNECT_TIMEOUT + TIMEOUT_SLACK);
    }

    /// Binds the card's node at the placement, measuring on the clock.
    async fn bind_placed(
        card: SecretKey,
        clock: MonotonicClock,
        placement: EndpointPlacement,
    ) -> NodeEndpoint {
        NodeEndpoint::bind(
            card,
            *keys().gate_key(),
            crate::net::way_to_relays::WayOut::default(),
            |nonce: &mut [u8; KEY_LEN]| *nonce = [0; KEY_LEN],
            |_reason| {},
            HeldConnections::new(clock, dropping_transport()),
            placement,
        )
        .await
        .unwrap()
    }

    /// Another estafette, of a network with a host, listening at the port.
    async fn stranger_at(port: u16, seed: u64) -> SessionHere {
        SessionHere::placed(
            card_with_ports_of_its_own(seed),
            Arc::new(RuntimeClock),
            EndpointPlacement::OnEveryAddress(ChosenPlacement {
                udp_port: std::num::NonZeroU16::new(port),
                ..ChosenPlacement::default()
            }),
        )
        .await
    }

    /// How long a look on a clock the test moves may take that nothing but the runtime holds up.
    const LOOK_ENDS_WITHIN: Duration = Duration::from_secs(30);
    /// How long a send may take that nothing but the runtime holds up, longer than the connect timeout of one on the runtime's clock.
    const SEND_ENDS_WITHIN: Duration = Duration::from_secs(15);

    /// A session with the client its sends go through, and what it receives.
    struct SessionHere {
        client: DirectClient,
        host: RecordingHost,
        node: NodeEndpoint,
        _router: StartedRouter,
    }

    impl SessionHere {
        /// Starts the session of the card in a network without a host, on the clock.
        async fn of(card: SecretKey, clock: MonotonicClock) -> Self {
            Self::placed(card, clock, EndpointPlacement::OnLoopbackAlone).await
        }

        /// Starts the session of the card at the placement, on the clock.
        async fn placed(
            card: SecretKey,
            clock: MonotonicClock,
            placement: EndpointPlacement,
        ) -> Self {
            let host = RecordingHost::with_card(card.public().into());
            let node = bind_placed(card, clock, placement).await;
            let server = DirectServer::new(keys(), host.clone(), &node);
            Self {
                client: DirectClient::new(
                    node.endpoint().clone(),
                    keys(),
                    ClientTimeouts::SPEC,
                    node.held_connections(),
                ),
                host,
                _router: node
                    .endpoint()
                    .start_router(|protocols| protocols.accept(DIRECT_ALPN, server)),
                node,
            }
        }

        /// Sends the card one message, failing the test by name when the send does not end, on whatever clock the session measures.
        async fn send(&self, card: iroh::PublicKey) -> Result<MessageAck, DirectError> {
            answered_within(
                SEND_ENDS_WITHIN,
                "end of the send",
                self.client
                    .send_transfer(card, message_to(card.into(), BODY)),
            )
            .await
            .or_fail_the_test()
        }

        /// Tells the session that the card listened at the port of its own counted from 0, as the card announced it.
        fn heard_of_the_card_at(&self, card: iroh::PublicKey, port: usize) {
            self.node.replace_address(iroh::EndpointAddr::from_parts(
                card,
                [iroh::TransportAddr::Ip(
                    loopback_ports_of(&card)[port].socket(),
                )],
            ));
        }

        /// The one socket the session listens at.
        fn socket(&self) -> std::net::SocketAddr {
            self.node.endpoint().direct_addresses()[0]
        }
    }

    /// The bodies the host received, in the order received.
    fn bodies_received(host: &RecordingHost) -> Vec<String> {
        host.received()
            .into_iter()
            .map(|(_sender, message)| message.body)
            .collect()
    }

    /// The dials a stranger hears of one send before the test has the moved session dial the sender: the one to the port that session left, the look for it at that port, and the first after the look.
    const DIALS_LOST_TO_THE_STRANGER: usize = 3;

    #[tokio::test]
    async fn network_on_one_machine_decision_4_a_send_goes_on_past_a_stranger_at_the_port_the_session_left_until_the_session_is_reached_and_delivers_once()
     {
        let runtime_clock = || -> MonotonicClock { Arc::new(RuntimeClock) };
        let sender = SessionHere::of(card_with_ports_of_its_own(301), runtime_clock()).await;
        let stranger = SessionHere::of(card_with_ports_of_its_own(302), runtime_clock()).await;
        let moved_card = card_with_ports_of_its_own(303);
        let moved_key = moved_card.public();
        let held = HeldPorts::of(&moved_key);
        let moved = SessionHere::of(moved_card, runtime_clock()).await;
        let contested = held.contested((0, stranger.socket()), (1, moved.socket()));
        sender.heard_of_the_card_at(moved_key, 0);

        let (sent, dialed) = tokio::join!(sender.send(moved_key), async {
            contested
                .stranger_heard(
                    DIALS_LOST_TO_THE_STRANGER,
                    &sender.node.endpoint().sockets_dialed_from(),
                )
                .await;
            moved
                .node
                .endpoint()
                .connect(sender.node.endpoint().addr(), DIRECT_ALPN)
                .await
        });

        assert_eq!(sent.map(|ack| ack.accepted), Ok(true));
        assert_eq!(bodies_received(&moved.host), [BODY]);
        assert_eq!(bodies_received(&stranger.host), Vec::<String>::new());
        drop(dialed);
    }

    /// How long a look for a session waits after each of its first dials that another key answered, in their order.
    const BUILT_GROWING_PAUSES_MS: [u64; 4] = [20, 40, 80, 160];
    /// How long it waits after each later one.
    const BUILT_LONGEST_PAUSE_MS: u64 = 320;
    /// How long a look for a session goes on, whoever began it.
    const BUILT_LOOK_LASTS: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn network_on_one_machine_decision_4_a_look_that_loses_every_dial_to_a_stranger_dials_again_after_longer_pauses_until_it_ends_by_itself_after_five_seconds()
     {
        let runtime_clock = || -> MonotonicClock { Arc::new(RuntimeClock) };
        let looking = SessionHere::of(card_with_ports_of_its_own(306), runtime_clock()).await;
        let stranger = SessionHere::of(card_with_ports_of_its_own(307), runtime_clock()).await;
        let moved_card = card_with_ports_of_its_own(308);
        let moved_key = moved_card.public();
        let held = HeldPorts::of(&moved_key);
        let moved = SessionHere::of(moved_card, runtime_clock()).await;
        let _contested = held.contested((0, stranger.socket()), (1, moved.socket()));
        looking.heard_of_the_card_at(moved_key, 0);
        let clock = StandingClock::standing_now();
        let looks_clock = clock.monotonic();
        let ends_at = later_by(clock.now(), BUILT_LOOK_LASTS);
        let mut expected = BTreeSet::from([ends_at]);

        let (found, ()) = tokio::join!(
            answered_within(
                LOOK_ENDS_WITHIN,
                "end of the look",
                looking.node.endpoint().connect_to_session_here(
                    moved_key,
                    DIRECT_ALPN,
                    &looks_clock
                ),
            ),
            async {
                let pauses = BUILT_GROWING_PAUSES_MS
                    .into_iter()
                    .chain(std::iter::repeat(BUILT_LONGEST_PAUSE_MS));
                for pause in pauses.map(Duration::from_millis) {
                    let next_dial_at = later_by(clock.now(), pause);
                    expected.insert(next_dial_at);
                    clock
                        .asked_exactly("the look's end and its pauses", &expected)
                        .await;
                    clock.move_forward(pause.min(ends_at.saturating_duration_since(clock.now())));
                    if next_dial_at >= ends_at {
                        break;
                    }
                }
            }
        );

        assert!(found.or_fail_the_test().is_none());
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_4_a_send_reaches_a_session_that_moved_to_another_port_of_its_card_when_the_one_it_left_is_silent()
     {
        let clock = StandingClock::standing_an_hour_ahead();
        let sender = SessionHere::of(card_with_ports_of_its_own(304), clock.monotonic()).await;
        let moved_card = card_with_ports_of_its_own(305);
        let moved_key = moved_card.public();
        let _left_silent =
            std::net::UdpSocket::bind(loopback_ports_of(&moved_key)[0].socket()).unwrap();
        let moved = SessionHere::of(moved_card, clock.monotonic()).await;
        sender.heard_of_the_card_at(moved_key, 0);

        let (sent, ()) = tokio::join!(
            sender.send(moved_key),
            clock.moved_by_the_span_a_waiter_waits(
                "the first flight unanswered",
                BUILT_PATH_ANSWERED_WITHIN,
            )
        );

        assert_eq!(sent.map(|ack| ack.accepted), Ok(true));
        assert_eq!(bodies_received(&moved.host), [BODY]);
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_4_a_card_nobody_runs_is_unreachable_at_the_connect_timeout_beside_strangers_and_at_once_when_they_hold_all_its_ports()
     {
        for (strangers, [senders_seed, absents_seed], strangers_seeds) in [
            (1, [311, 312], [313, 314, 315]),
            (2, [321, 322], [323, 324, 325]),
            (3, [331, 332], [333, 334, 335]),
        ] {
            let clock = StandingClock::standing_an_hour_ahead();
            let sender =
                SessionHere::of(card_with_ports_of_its_own(senders_seed), clock.monotonic()).await;
            let absent = card_with_ports_of_its_own(absents_seed).public();
            let _listening = join_all(
                loopback_ports_of(&absent)
                    .into_iter()
                    .zip(strangers_seeds)
                    .take(strangers)
                    .map(|(port, seed)| stranger_at(port.socket().port(), seed)),
            )
            .await;
            sender.heard_of_the_card_at(absent, 0);

            let sent = if strangers < 3 {
                let (sent, ()) = tokio::join!(
                    sender.send(absent),
                    clock.moved_by_the_span_a_waiter_waits(
                        "the connect timeout",
                        SPEC_CONNECT_TIMEOUT
                    )
                );
                sent
            } else {
                sender.send(absent).await
            };

            assert_eq!(sent, Err(DirectError::Unreachable), "{strangers} strangers");
        }
    }

    const PROBE_FAILURE_SLACK: Duration = Duration::from_millis(500);

    #[tokio::test]
    async fn spec_3_6_probe_of_an_unanswering_address_with_no_held_connection_fails_within_the_probe_timeout()
     {
        let link = link_to(ScriptedServer::replying(None), ClientTimeouts::SPEC).await;
        let _black_hole = point_the_server_at_a_silent_socket(&link);

        let started = Instant::now();
        let outcome = link
            .client
            .probe(link.server_node.endpoint().id(), PROBE_NONCE)
            .await;
        let waited = started.elapsed();

        assert_eq!(outcome, Err(DirectError::Unreachable));
        assert!(
            SPEC_PROBE_TIMEOUT <= waited && waited < SPEC_PROBE_TIMEOUT + PROBE_FAILURE_SLACK,
            "the probe failed after {waited:?}"
        );
    }

    const HANDSHAKE_HELD_FOR: Duration = Duration::from_secs(2);
    const PROBE_TIMEOUT_LEFT_AFTER_THE_HANDSHAKE: Duration =
        SPEC_PROBE_TIMEOUT.saturating_sub(HANDSHAKE_HELD_FOR);
    /// The longest the probe's dial takes to reach the stand-in server.
    const DIAL_ARRIVED_WITHIN: Duration = Duration::from_secs(5);
    /// The longest a probe call or its stand-in server takes to act on a clock reading it waits for, well inside the probe timeout, so a probe timed on the runtime's clock cannot end within it.
    const ACTED_ON_THE_READING_WITHIN: Duration = Duration::from_secs(1);

    /// How far a stand-in server has gone with the one probe it answers, each step reached after the one before.
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum ProbeServed {
        NotYetDialed,
        Dialed,
        ProbeRead,
    }

    /// Notes the dial, holds the handshake until the clock reads the release, notes that it has read the probe, then holds the probe's ack until the probe call has returned.
    async fn answer_one_probe_after_the_call_returned(
        server: BoundEndpoint,
        clock: MonotonicClock,
        handshake_released_at: tokio::time::Instant,
        seen: Arc<watch::Sender<ProbeServed>>,
        call_returned: tokio::sync::oneshot::Receiver<()>,
        dialers: Vec<std::net::SocketAddr>,
    ) {
        let incoming = server.next_dial_from(&dialers).await.unwrap();
        seen.send_replace(ProbeServed::Dialed);
        clock.reached(handshake_released_at).await;
        let connection = incoming.accept().unwrap().await.unwrap();
        let (mut send, mut recv) = connection.accept_bi().await.unwrap();
        recv.read_to_end(WIRE_LIMIT_BYTES).await.unwrap();
        seen.send_replace(ProbeServed::ProbeRead);
        let _returned_or_dropped = call_returned.await;
        if send.write_all(&sealed_probe_ack(PROBE_NONCE)).await.is_ok() {
            let _finished_after_the_probe_timeout = send.finish();
        }
        connection.closed().await;
    }

    #[tokio::test]
    async fn spec_3_6_a_probe_ack_arriving_after_the_probe_timeout_of_the_call_is_a_failed_probe() {
        let clock = StandingClock::standing_now();
        let server_node = bind_node(SERVER_SEED).await;
        let client_node = bind_node(CLIENT_SEED).await;
        client_node.replace_address(server_node.endpoint().addr());
        let client = DirectClient::new(
            client_node.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            HeldConnections::new(clock.monotonic(), dropping_transport()),
        );
        let called = clock.now();
        let seen = Arc::new(watch::Sender::new(ProbeServed::NotYetDialed));
        let (call_returned, answer_after_the_call) = tokio::sync::oneshot::channel();
        let _answering = tokio::spawn(answer_one_probe_after_the_call_returned(
            server_node.endpoint().clone(),
            clock.monotonic(),
            called + HANDSHAKE_HELD_FOR,
            Arc::clone(&seen),
            answer_after_the_call,
            client_node.endpoint().sockets_dialed_from(),
        ));
        let peer = server_node.endpoint().id();
        let probing = tokio::spawn(async move { client.probe(peer, PROBE_NONCE).await });

        found_within(
            DIAL_ARRIVED_WITHIN,
            "dial of the probe reaching a server",
            async || (*seen.borrow() >= ProbeServed::Dialed).then_some(()),
        )
        .await
        .or_fail_the_test();
        clock.move_forward(HANDSHAKE_HELD_FOR);
        found_within(
            ACTED_ON_THE_READING_WITHIN,
            "probe read by the server, counted from the clock reading the handshake's hold past the call",
            async || (*seen.borrow() >= ProbeServed::ProbeRead).then_some(()),
        )
        .await
        .or_fail_the_test();
        assert!(
            !probing.is_finished(),
            "the probe ended before the clock read the probe timeout past the call"
        );
        clock.move_forward(PROBE_TIMEOUT_LEFT_AFTER_THE_HANDSHAKE);
        found_within(
            ACTED_ON_THE_READING_WITHIN,
            "probe ended, counted from the clock reading the probe timeout past the call",
            async || probing.is_finished().then_some(()),
        )
        .await
        .or_fail_the_test();
        let outcome = probing.await.unwrap();
        let _answering_gone = call_returned.send(());

        assert_eq!(outcome, Err(DirectError::Timeout));
    }

    /// Takes the one Message of the first connection and answers nothing on it, then leaves every later dial unanswered.
    async fn leave_every_dial_after_the_first_unanswered(
        server: BoundEndpoint,
        taken: tokio::sync::oneshot::Sender<()>,
        dialers: Vec<std::net::SocketAddr>,
    ) {
        let connection = server
            .next_dial_from(&dialers)
            .await
            .unwrap()
            .await
            .unwrap();
        let (_unanswered, mut recv) = connection.accept_bi().await.unwrap();
        recv.read_to_end(WIRE_LIMIT_BYTES).await.unwrap();
        taken.send(()).unwrap();
        connection.closed().await;
    }

    #[tokio::test]
    async fn spec_3_14_a_message_times_out_at_its_ack_timeout_though_a_later_one_dials_the_member()
    {
        let clock = StandingClock::standing_now();
        let register = HeldConnections::new(clock.monotonic(), dropping_transport());
        let client_node = bind_node_holding(CLIENT_SEED, register.clone()).await;
        let server_node = bind_node(SERVER_SEED).await;
        client_node.replace_address(server_node.endpoint().addr());
        let peer = server_node.endpoint().id();
        let client = Arc::new(DirectClient::new(
            client_node.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            register,
        ));
        let (taken, first_taken) = tokio::sync::oneshot::channel();
        let _serving = tokio::spawn(leave_every_dial_after_the_first_unanswered(
            server_node.endpoint().clone(),
            taken,
            client_node.endpoint().sockets_dialed_from(),
        ));
        let sender = Arc::clone(&client);
        let first = tokio::spawn(async move {
            sender
                .send_transfer(peer, message_to(card_of(SERVER_SEED), BODY))
                .await
        });
        answered_within(DIRECT_ANSWER_WAIT, "first Message taken", first_taken)
            .await
            .or_fail_the_test()
            .unwrap();
        client.drop_connection_held_or_dialed(peer).await;
        clock.move_forward(SPEC_ACK_TIMEOUT.saturating_sub(ONE_MILLISECOND_SHORT));
        let mut later =
            Box::pin(client.send_transfer(peer, message_to(card_of(SERVER_SEED), BODY)));
        assert!(answered_at_once(&mut later).await.is_none());

        clock.move_forward(ONE_MILLISECOND_SHORT);
        let answered = answered_within(
            DIRECT_ANSWER_WAIT,
            "the end of a Message whose ack is due",
            first,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(answered, Err(DirectError::Timeout));
        assert!(answered_at_once(&mut later).await.is_none());
    }

    #[tokio::test]
    async fn spec_3_6_requests_to_one_peer_share_one_connection() {
        let server = ScriptedServer::replying(Some(sealed_accepting_message_ack(MESSAGE_ID)));
        let link = link_to(server.clone(), ClientTimeouts::SPEC).await;

        link.answers_a_message().await;
        link.answers_a_message().await;

        assert_eq!(server.connections(), 1);
    }

    /// The first try of the Message that `message_to` makes with `BODY`.
    const FIRST_TRY_OF_THE_MESSAGE: TransferSummary = TransferSummary {
        kind: TransferKind::Message,
        id: MESSAGE_ID,
        bytes: BODY.len(),
        is_second_try: false,
    };

    /// Asks the peer of the rig by one request of the kind and requires its answer.
    async fn require_answered(rig: &Rig, request: RequestSummary) {
        let client = &rig.link.client;
        let peer = rig.link.server_node.endpoint().id();
        let failure = match request {
            RequestSummary::Probe => client.probe(peer, PROBE_NONCE).await.err(),
            RequestSummary::Introduce => client
                .introduce(peer, introduction_from_client())
                .await
                .err(),
            RequestSummary::Transfer(_) => client
                .send_transfer(peer, message_to(card_of(SERVER_SEED), BODY))
                .await
                .err(),
        };
        assert_eq!(failure, None, "{request:?}");
    }

    #[tokio::test]
    async fn a_dead_member_5_a_connection_that_probes_alone_have_used_closes_at_both_ends_and_one_that_carried_more_stays()
     {
        const PROBE: RequestSummary = RequestSummary::Probe;
        const INTRODUCE: RequestSummary = RequestSummary::Introduce;
        const MESSAGE: RequestSummary = RequestSummary::Transfer(FIRST_TRY_OF_THE_MESSAGE);
        let one_after_the_other: [(&[RequestSummary], usize); 6] = [
            (&[PROBE], 0),
            (&[PROBE, PROBE], 0),
            (&[INTRODUCE, PROBE], 1),
            (&[MESSAGE, PROBE], 1),
            (&[PROBE, INTRODUCE, PROBE], 1),
            (&[PROBE, MESSAGE, PROBE], 1),
        ];
        for (requests, stay_open) in one_after_the_other {
            let rig = rig().await;
            for request in requests {
                require_answered(&rig, *request).await;
            }
            require_open_at_both_ends(&rig, stay_open, requests).await;
        }
        for taken_beside_it in [INTRODUCE, MESSAGE] {
            let rig = rig().await;
            tokio::join!(
                require_answered(&rig, PROBE),
                require_answered(&rig, taken_beside_it)
            );
            require_open_at_both_ends(&rig, 1, &[PROBE, taken_beside_it]).await;
        }
    }

    /// Requires that so many connections between the two ends of the rig are open once the last request over them has been answered.
    async fn require_open_at_both_ends(rig: &Rig, expected: usize, requests: &[RequestSummary]) {
        for (node, card) in [
            (&rig.link.client_node, card_of(SERVER_SEED)),
            (&rig.link.server_node, card_of(CLIENT_SEED)),
        ] {
            found_within(
                CLOSE_KNOWN_WAIT,
                &format!("{expected} connections open after {requests:?}"),
                async || (connections_held_open_from(node, card).len() == expected).then_some(()),
            )
            .await
            .or_fail_the_test();
        }
        let peer = rig.link.server_node.endpoint().id();
        assert_eq!(
            usize::from(rig.link.client.slot_of(peer).held().is_some()),
            expected,
            "{requests:?}"
        );
    }

    #[tokio::test]
    async fn spec_3_6_a_failed_request_drops_the_held_connection_so_the_next_dials_afresh() {
        let server = ScriptedServer::replying(None);
        let short_acks = ClientTimeouts {
            ack: SHORT_TIMEOUT,
            ..ClientTimeouts::SPEC
        };
        let link = link_to(server.clone(), short_acks).await;
        let peer = link.server_node.endpoint().id();

        let first = link
            .client
            .send_transfer(peer, message_to(card_of(SERVER_SEED), BODY))
            .await;
        let second = link
            .client
            .send_transfer(peer, message_to(card_of(SERVER_SEED), BODY))
            .await;

        assert_eq!(first, Err(DirectError::Timeout));
        assert_eq!(second, Err(DirectError::Timeout));
        assert_eq!(server.connections(), 2);
    }

    #[tokio::test]
    async fn spec_3_8_dropping_the_held_connection_makes_the_next_request_dial_afresh() {
        let server = ScriptedServer::replying(Some(sealed_accepting_message_ack(MESSAGE_ID)));
        let link = link_to(server.clone(), ClientTimeouts::SPEC).await;
        let peer = link.server_node.endpoint().id();

        link.answers_a_message().await;
        link.client.drop_connection_held_or_dialed(peer).await;
        link.answers_a_message().await;

        assert_eq!(server.connections(), 2);
    }

    #[tokio::test]
    async fn spec_3_10_no_later_connection_takes_the_id_of_one_that_a_failed_request_still_tells() {
        let server = ScriptedServer::following(vec![StreamScript::Reset]);
        let link = link_to(server, ClientTimeouts::SPEC).await;
        let peer = link.server_node.endpoint().id();
        let mut failed: Vec<CarriedRequest> = Vec::new();

        for _request in 0..REQUESTS_UNTIL_AN_ID_COMES_AGAIN {
            let request = link
                .client
                .put_over_a_connection(
                    peer,
                    Question::Probe(PROBE_NONCE),
                    SecondTry::due_when(|| false),
                    AckDue::FromTheCall(SPEC_PROBE_TIMEOUT),
                )
                .await
                .unwrap();
            assert_eq!(request.response, Err(DirectError::Refused));
            assert!(
                failed
                    .iter()
                    .all(|earlier| earlier.connection_id != request.connection_id)
            );
            failed.push(request);
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_dial_that_ends_as_a_stop_drops_every_connection_leaves_none_held() {
        let server = ScriptedServer::replying(Some(sealed_probe_ack(PROBE_NONCE)));
        let link = link_to(server.clone(), ClientTimeouts::SPEC).await;
        let peer = link.server_node.endpoint().id();
        let slot = link.client.slot_of(peer);
        let locked = slot.lock_dialing().await;
        let mut dialing = Box::pin(link.client.dialed_into(
            &locked,
            peer,
            Stay::PastItsRequest,
            AnsweredByAnother::GoesOn,
        ));
        assert!(answered_at_once(&mut dialing).await.is_none());

        link.client.wind_down();
        link.client.drop_all_held_connections(EndedFor::Stop);
        dialing.await.unwrap();
        drop(locked);

        assert!(slot.held().is_none());
    }

    const CLOSE_KNOWN_WAIT: Duration = Duration::from_secs(5);
    const CONNECT_TIMEOUT_SLACK: Duration = Duration::from_millis(500);

    /// Whether the client's held connection to the peer reads closed within the wait, waited for without a sleep.
    #[must_use]
    async fn held_connection_known_closed_within(
        client: &DirectClient,
        peer: EndpointId,
        within: Duration,
    ) -> bool {
        timeout(within, async {
            while client
                .slot_of(peer)
                .held()
                .as_ref()
                .is_none_or(|held| held.connection.close_reason().is_none())
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .is_ok()
    }

    #[tokio::test]
    async fn spec_3_10_a_request_after_a_live_peer_closed_the_held_connection_dials_afresh_and_is_answered()
     {
        let server = ScriptedServer::replying(Some(sealed_accepting_message_ack(MESSAGE_ID)));
        let server_node = bind_node_holding(
            SERVER_SEED,
            HeldConnections::new(
                clock_reading_every_connection_as_gone(),
                dropping_transport(),
            ),
        )
        .await;
        let link = link_on(server_node, server.clone(), ClientTimeouts::SPEC).await;
        let peer = link.server_node.endpoint().id();
        link.answers_a_message().await;

        let register = link.server_node.held_connections();
        register.hear_what_reached(card_of(CLIENT_SEED));
        register.close_silent_of(card_of(CLIENT_SEED));
        let known_closed =
            held_connection_known_closed_within(&link.client, peer, CLOSE_KNOWN_WAIT).await;
        link.answers_a_message().await;

        assert!(
            known_closed,
            "the client did not learn of the peer's close within {CLOSE_KNOWN_WAIT:?}"
        );
        assert_eq!(server.connections(), 2);
    }

    #[tokio::test]
    async fn spec_3_10_a_request_to_a_gone_peer_whose_held_connection_reads_closed_is_unreachable_within_the_connect_timeout_and_empties_the_slot()
     {
        let server = ScriptedServer::replying(Some(sealed_accepting_message_ack(MESSAGE_ID)));
        let link = link_to(server, ClientTimeouts::SPEC).await;
        let peer = link.server_node.endpoint().id();
        link.answers_a_message().await;

        closed_within_the_documented_latency(link.server_node.endpoint().close()).await;
        let known_closed =
            held_connection_known_closed_within(&link.client, peer, CLOSE_KNOWN_WAIT).await;
        let started = tokio::time::Instant::now();
        let sent = link
            .client
            .send_transfer(peer, message_to(card_of(SERVER_SEED), BODY))
            .await;
        let answered_after = started.elapsed();
        let slot_left_empty = link.client.slot_of(peer).held().is_none();

        assert!(
            known_closed,
            "the client did not learn of the peer's close within {CLOSE_KNOWN_WAIT:?}"
        );
        assert_eq!(
            sent,
            Err(DirectError::Unreachable),
            "after {answered_after:?}"
        );
        assert!(
            answered_after <= SPEC_CONNECT_TIMEOUT.saturating_add(CONNECT_TIMEOUT_SLACK),
            "answered after {answered_after:?}"
        );
        assert!(slot_left_empty);
    }

    #[tokio::test]
    async fn spec_3_8_after_a_rebind_the_client_dials_afresh_from_the_new_endpoint() {
        let server = ScriptedServer::replying(Some(sealed_accepting_message_ack(MESSAGE_ID)));
        let link = link_to(server.clone(), ClientTimeouts::SPEC).await;
        let peer = link.server_node.endpoint().id();
        link.answers_a_message().await;

        link.client.release_endpoint().await;
        let client_node = link
            .client_node
            .released()
            .await
            .bind(&BTreeSet::new())
            .await
            .unwrap();
        link.client.follow(client_node.endpoint().clone());
        let sent_afterwards = link
            .client
            .send_transfer(peer, message_to(card_of(SERVER_SEED), BODY))
            .await;

        assert!(sent_afterwards.is_ok_and(|ack| ack.accepted));
        assert_eq!(server.connections(), 2);
    }

    #[tokio::test]
    async fn spec_3_8_a_client_whose_endpoint_a_rebind_let_go_reaches_no_peer_and_keeps_the_address_it_was_reached_at_last()
     {
        let server = ScriptedServer::replying(Some(sealed_probe_ack(PROBE_NONCE)));
        let link = link_to(server, ClientTimeouts::SPEC).await;
        let peer = link.server_node.endpoint().id();
        let address = link.client.own_address();

        link.client.release_endpoint().await;

        assert_eq!(
            link.client.probe(peer, PROBE_NONCE).await,
            Err(DirectError::Unreachable)
        );
        assert_ne!(address.direct(), []);
        assert_eq!(link.client.own_address(), address);
    }

    #[tokio::test]
    async fn spec_3_8_a_rebind_lets_go_of_its_endpoint_only_once_the_dial_from_it_has_ended() {
        let link = link_to(ScriptedServer::replying(None), ClientTimeouts::SPEC).await;
        let _silent_socket = point_the_server_at_a_silent_socket(&link);
        let mut dialing = Box::pin(
            link.client
                .probe(link.server_node.endpoint().id(), PROBE_NONCE),
        );
        assert!(answered_at_once(&mut dialing).await.is_none());

        let mut releasing = Box::pin(link.client.release_endpoint());
        assert!(answered_at_once(&mut releasing).await.is_none());
        closed_within_the_documented_latency(link.client_node.endpoint().close()).await;
        let (dialed, ()) = answered_within(
            DIRECT_ANSWER_WAIT,
            "the release of an endpoint whose dial has ended",
            async { tokio::join!(dialing, releasing) },
        )
        .await
        .or_fail_the_test();

        assert_eq!(dialed, Err(DirectError::Unreachable));
    }

    /// A client on a clock the test moves, linked to a server, whose endpoint a rebind has closed and not yet let go, with the events it records.
    struct RebindBegun {
        clock: StandingClock,
        events: tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        client: DirectClient,
        client_node: NodeEndpoint,
        server_node: NodeEndpoint,
        _router: StartedRouter,
    }

    impl RebindBegun {
        /// A client on the link's own endpoint, its rebind begun and that endpoint closed.
        async fn on(
            Link {
                client_node,
                server_node,
                _router: router,
                ..
            }: Link,
        ) -> Self {
            let clock = StandingClock::standing_now();
            let (record, events) = recorded_events();
            let client = DirectClient::new(
                client_node.endpoint().clone(),
                keys(),
                ClientTimeouts::SPEC,
                HeldConnections::new(clock.monotonic(), TransportRecord::new(record, test_salt())),
            );
            client.begin_rebind();
            closed_within_the_documented_latency(client_node.endpoint().close()).await;
            Self {
                clock,
                events,
                client,
                client_node,
                server_node,
                _router: router,
            }
        }
    }

    /// The connection each request the events tell of was sent over.
    fn connections_sent_over(
        events: &mut tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
    ) -> Vec<serde_json::Value> {
        std::iter::from_fn(|| events.try_recv().ok())
            .filter(|(name, _fields)| *name == REQUEST_SENT)
            .map(|(_name, fields)| field(&fields, "connection").unwrap().clone())
            .collect()
    }

    /// Ends the client's rebind: the closed endpoint is let go of, and the client follows the fresh one bound in its place, which is returned.
    async fn rebound(client: &DirectClient, closed: NodeEndpoint) -> NodeEndpoint {
        answered_within(
            DIRECT_ANSWER_WAIT,
            "the client's release of the closed endpoint",
            client.release_endpoint(),
        )
        .await
        .or_fail_the_test();
        let fresh = closed
            .released()
            .await
            .bind(&BTreeSet::new())
            .await
            .unwrap();
        client.follow(fresh.endpoint().clone());
        fresh
    }

    /// Waits until the client dials the peer, whose slot it then holds locked.
    async fn dial_begun(client: &DirectClient, peer: EndpointId) {
        found_within(
            DIRECT_ANSWER_WAIT,
            "dial of the peer from the fresh endpoint",
            async || {
                client
                    .slot_of(peer)
                    .dialing
                    .try_lock()
                    .is_err()
                    .then_some(())
            },
        )
        .await
        .or_fail_the_test();
    }

    /// The length of each body, which tells the Messages of one rebind apart.
    fn lengths_of(bodies: &[String]) -> Vec<usize> {
        bodies.iter().map(String::len).collect()
    }

    /// How many Messages to one member a test calls during one rebind.
    const MESSAGES_OF_ONE_REBIND: usize = 20;
    /// How much shorter each Message of one rebind is than the one called before it, so that a datagram ends amid many of them and a later one is sooner whole.
    const BYTES_EACH_LATER_MESSAGE_IS_SHORTER_BY: usize = 500;

    #[tokio::test]
    async fn spec_3_10_messages_called_one_after_another_in_a_rebind_reach_their_receiver_in_that_order()
     {
        let Rig { host, link } = rig().await;
        let mut begun = RebindBegun::on(link).await;
        let peer = begun.server_node.endpoint().id();
        let bodies: Vec<String> = (0..MESSAGES_OF_ONE_REBIND)
            .map(|call| {
                "x".repeat((MESSAGES_OF_ONE_REBIND - call) * BYTES_EACH_LATER_MESSAGE_IS_SHORTER_BY)
            })
            .collect();
        let mut sending = Vec::new();
        for body in &bodies {
            let mut one = Box::pin(
                begun
                    .client
                    .send_transfer(peer, message_to(card_of(SERVER_SEED), body)),
            );
            assert!(answered_at_once(&mut one).await.is_none());
            sending.push(one);
        }

        let (acks, _fresh) = answered_within(
            DIRECT_ANSWER_WAIT,
            "the answers of all Messages a rebind held up",
            async {
                tokio::join!(crate::stream_items::join_all(sending), async {
                    let fresh = rebound(&begun.client, begun.client_node).await;
                    dial_begun(&begun.client, peer).await;
                    begun.client.drop_connection_held_or_dialed(peer).await;
                    fresh
                })
            },
        )
        .await
        .or_fail_the_test();

        assert!(acks.iter().all(Result::is_ok), "{acks:?}");
        let arrived: Vec<String> = host
            .received()
            .into_iter()
            .map(|(_sender, message)| message.body)
            .collect();
        assert_eq!(lengths_of(&arrived), lengths_of(&bodies));
        let sent_over = connections_sent_over(&mut begun.events);
        assert_eq!(
            sent_over,
            vec![sent_over[0].clone(); MESSAGES_OF_ONE_REBIND]
        );
    }

    #[tokio::test]
    async fn spec_3_10_a_message_whose_rebind_outlasts_the_connect_timeout_from_its_call_is_unreachable_then_and_not_a_millisecond_before()
     {
        let begun =
            RebindBegun::on(link_to(ScriptedServer::replying(None), ClientTimeouts::SPEC).await)
                .await;
        let peer = begun.server_node.endpoint().id();
        let mut sending = Box::pin(
            begun
                .client
                .send_transfer(peer, message_to(card_of(SERVER_SEED), BODY)),
        );
        assert!(answered_at_once(&mut sending).await.is_none());

        begun
            .clock
            .move_forward(SPEC_CONNECT_TIMEOUT.saturating_sub(ONE_MILLISECOND_SHORT));
        assert!(answered_at_once(&mut sending).await.is_none());
        begun.clock.move_forward(ONE_MILLISECOND_SHORT);
        let answered = answered_within(
            DIRECT_ANSWER_WAIT,
            "the end of a Message whose rebind goes on",
            sending,
        )
        .await
        .or_fail_the_test();

        assert_eq!(answered, Err(DirectError::Unreachable));
    }

    #[tokio::test]
    async fn spec_3_8_a_probe_called_in_a_rebind_is_unreachable_at_once() {
        let link = link_to(ScriptedServer::replying(None), ClientTimeouts::SPEC).await;
        let begun = RebindBegun::on(link).await;

        let answered = answered_within(
            DIRECT_ANSWER_WAIT,
            "the end of a Probe on a clock that stands",
            begun
                .client
                .probe(begun.server_node.endpoint().id(), PROBE_NONCE),
        )
        .await
        .or_fail_the_test();

        assert_eq!(answered, Err(DirectError::Unreachable));
    }

    #[tokio::test]
    async fn spec_3_10_a_message_whose_dial_its_own_sessions_rebind_ends_is_dialed_again_from_the_fresh_endpoint()
     {
        let accepting = sealed_accepting_message_ack(MESSAGE_ID);
        let link = link_to(
            ScriptedServer::replying(Some(accepting)),
            ClientTimeouts::SPEC,
        )
        .await;
        let peer = link.server_node.endpoint().id();
        let silent_socket = point_the_server_at_a_silent_socket(&link);
        let mut sending = Box::pin(
            link.client
                .send_transfer(peer, message_to(card_of(SERVER_SEED), BODY)),
        );
        assert!(answered_at_once(&mut sending).await.is_none());

        let (answered, _fresh) = tokio::join!(sending, async {
            link.client.begin_rebind();
            closed_within_the_documented_latency(link.client_node.endpoint().close()).await;
            link.client_node
                .replace_address(link.server_node.endpoint().addr());
            rebound(&link.client, link.client_node).await
        });

        assert_eq!(answered.map(|ack| ack.id), Ok(MESSAGE_ID));
        drop(silent_socket);
    }

    /// How many streams a peer lets this side hold open at once on one connection, the default of iroh's QUIC.
    const CONCURRENT_STREAM_LIMIT: usize = 100;

    /// Asserts that a Message whose connection a rebind ends before it has left is answered by what the peer replies to it on the fresh endpoint.
    async fn assert_answered_by_the_fresh_endpoint_alone(reply: MessageAck) {
        let mut script = vec![StreamScript::Silent; CONCURRENT_STREAM_LIMIT];
        script.push(StreamScript::Reply(
            seal_response(&keys(), Response::MessageAck(reply.clone())).unwrap(),
        ));
        let server = ScriptedServer::following(script);
        let link = link_to(server.clone(), ClientTimeouts::SPEC).await;
        let peer = link.server_node.endpoint().id();
        let mut taking_every_stream = crate::stream_items::join_all(
            (0..CONCURRENT_STREAM_LIMIT).map(|_| link.client.probe(peer, PROBE_NONCE)),
        );
        tokio::select! {
            answers = &mut taking_every_stream => panic!("a silent server answered: {answers:?}"),
            () = streams_taken_by(&server, CONCURRENT_STREAM_LIMIT) => {}
        }
        let mut sending = Box::pin(
            link.client
                .send_transfer(peer, message_to(card_of(SERVER_SEED), BODY)),
        );
        assert!(answered_at_once(&mut sending).await.is_none());

        let (answered, _fresh) = tokio::join!(sending, async {
            link.client.begin_rebind();
            closed_within_the_documented_latency(link.client_node.endpoint().close()).await;
            rebound(&link.client, link.client_node).await
        });

        assert_eq!(answered, Ok(reply));
        assert_eq!(server.streams_taken(), CONCURRENT_STREAM_LIMIT + 1);
    }

    #[tokio::test]
    async fn spec_3_10_a_message_a_rebind_ends_the_connection_of_before_it_has_left_goes_out_by_the_fresh_endpoint()
     {
        assert_answered_by_the_fresh_endpoint_alone(accepting_ack(MESSAGE_ID)).await;
    }

    #[tokio::test]
    async fn spec_3_10_a_message_refused_that_had_not_left_before_the_rebind_is_told_refused() {
        assert_answered_by_the_fresh_endpoint_alone(refusal_ack(&ErrorCode::Refused)).await;
    }

    #[tokio::test]
    async fn spec_3_10_a_message_whose_answer_a_rebind_cuts_off_is_sent_again_once_by_the_fresh_endpoint()
     {
        let accepting = StreamScript::Reply(sealed_accepting_message_ack(MESSAGE_ID));
        let UnderWay {
            server,
            client,
            sending,
            _nodes: [client_node, _server_node],
            _router,
            ..
        } = message_under_way_to(vec![StreamScript::Silent, accepting]).await;

        client.begin_rebind();
        closed_within_the_documented_latency(client_node.endpoint().close()).await;
        let _fresh = rebound(&client, client_node).await;
        let answered = answered_within(
            DIRECT_ANSWER_WAIT,
            "the end of a Message whose answer a rebind cut off",
            sending,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(answered.map(|ack| ack.id), Ok(MESSAGE_ID));
        assert_eq!(server.streams_taken(), 2);
    }

    #[tokio::test]
    async fn spec_3_10_a_message_refused_once_sent_again_fails_as_the_one_that_may_have_been_taken()
    {
        let refusing = seal_response(
            &keys(),
            Response::MessageAck(refusal_ack(&ErrorCode::Refused)),
        )
        .unwrap();
        assert_fails_as_the_one_that_may_have_been_taken(StreamScript::Reply(refusing)).await;
    }

    #[tokio::test]
    async fn five_tools_decision_2_a_message_reset_once_sent_again_fails_as_the_one_that_may_have_been_taken()
     {
        assert_fails_as_the_one_that_may_have_been_taken(StreamScript::Reset).await;
    }

    /// Requires that a Message whose first answer a rebind cut off, and whose repeat the peer turns away by the script, fails as one nobody can know of.
    async fn assert_fails_as_the_one_that_may_have_been_taken(turned_away: StreamScript) {
        let UnderWay {
            server,
            client,
            sending,
            _nodes: [client_node, server_node],
            _router,
            ..
        } = message_under_way_to(vec![StreamScript::Silent, turned_away]).await;
        let peer = server_node.endpoint().id();

        client.begin_rebind();
        closed_within_the_documented_latency(client_node.endpoint().close()).await;
        let _fresh = rebound(&client, client_node).await;
        let answered = answered_within(
            DIRECT_ANSWER_WAIT,
            "the end of a Message whose repeat is refused",
            sending,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(answered, Err(DirectError::AnswerLost));
        assert_eq!(server.streams_taken(), 2);
        assert!(client.slot_of(peer).held().is_none());
    }

    #[tokio::test]
    async fn spec_3_10_a_message_that_never_left_once_sent_again_fails_as_the_one_that_may_have_been_taken()
     {
        let UnderWay {
            client,
            sending,
            _nodes: [client_node, server_node],
            _router,
            ..
        } = message_under_way_to(vec![StreamScript::Silent]).await;
        let peer = server_node.endpoint().id();
        let granting_no_stream = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .secret_key(SecretKey::from_bytes(&[SERVER_SEED; KEY_LEN]))
            .alpns(vec![DIRECT_ALPN.to_vec()])
            .transport_config(
                iroh::endpoint::QuicTransportConfig::builder()
                    .max_concurrent_bidi_streams(VarInt::from_u32(0))
                    .build(),
            )
            .bind()
            .await
            .unwrap();
        client_node.replace_address(granting_no_stream.addr());

        client.begin_rebind();
        closed_within_the_documented_latency(client_node.endpoint().close()).await;
        let (_fresh, let_in) = tokio::join!(rebound(&client, client_node), async {
            granting_no_stream.accept().await.unwrap().await.unwrap()
        });
        found_within(
            DIRECT_ANSWER_WAIT,
            "the connection the Message is sent again over",
            async || client.slot_of(peer).held().is_some().then_some(()),
        )
        .await
        .or_fail_the_test();
        let_in.close(VarInt::from_u32(0), b"");
        let answered = answered_within(
            DIRECT_ANSWER_WAIT,
            "the end of a Message whose repeat never left",
            sending,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(answered, Err(DirectError::AnswerLost));
    }

    #[tokio::test]
    async fn spec_3_10_a_message_refused_once_a_rebind_has_begun_is_not_sent_again() {
        let refuse = Arc::new(tokio::sync::Notify::new());
        let refusing = StreamScript::ResetOnceTold(Arc::clone(&refuse));
        let accepting = StreamScript::Reply(sealed_accepting_message_ack(MESSAGE_ID));
        let UnderWay {
            server,
            client,
            sending,
            _nodes: [client_node, server_node],
            _router,
            ..
        } = message_under_way_to(vec![refusing, accepting]).await;
        let peer = server_node.endpoint().id();

        client.begin_rebind();
        refuse.notify_one();
        found_within(
            DIRECT_ANSWER_WAIT,
            "the client's drop of the connection the Message was refused on",
            async || client.slot_of(peer).held().is_none().then_some(()),
        )
        .await
        .or_fail_the_test();
        closed_within_the_documented_latency(client_node.endpoint().close()).await;
        let _fresh = rebound(&client, client_node).await;
        let answered = answered_within(
            DIRECT_ANSWER_WAIT,
            "the end of a Message refused in a rebind",
            sending,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(server.streams_taken(), 1);
        assert_eq!(answered, Err(DirectError::Refused));
    }

    #[tokio::test]
    async fn spec_3_8_a_probe_whose_answer_a_rebind_cuts_off_is_not_sent_again() {
        let UnderWay {
            server,
            client,
            sending,
            _nodes: [client_node, _server_node],
            _router,
            ..
        } = under_way_to(vec![StreamScript::Silent], |client, peer| async move {
            client.probe(peer, PROBE_NONCE).await
        })
        .await;

        client.begin_rebind();
        closed_within_the_documented_latency(client_node.endpoint().close()).await;
        let _fresh = rebound(&client, client_node).await;
        let answered = answered_within(
            DIRECT_ANSWER_WAIT,
            "the end of a Probe whose answer a rebind cut off",
            sending,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(answered, Err(DirectError::AnswerLost));
        assert_eq!(server.streams_taken(), 1);
    }

    #[tokio::test]
    async fn spec_3_6_concurrent_first_requests_to_one_peer_dial_once() {
        let server = ScriptedServer::replying(Some(sealed_probe_ack(PROBE_NONCE)));
        let link = link_to(server.clone(), ClientTimeouts::SPEC).await;
        let peer = link.server_node.endpoint().id();

        let (first, second) = tokio::join!(
            link.client.probe(peer, PROBE_NONCE),
            link.client.probe(peer, PROBE_NONCE)
        );

        assert!(first.is_ok() && second.is_ok());
        assert_eq!(server.connections(), 1);
    }

    const FIRST_REQUEST_PROBE_TIMEOUT: Duration = Duration::from_millis(600);
    const FIRST_REQUEST_RETURNED_WAIT: Duration =
        FIRST_REQUEST_PROBE_TIMEOUT.saturating_add(TIMEOUT_SLACK);

    #[tokio::test]
    async fn spec_3_6_a_failure_on_an_old_connection_leaves_the_newer_connection_held() {
        let server = ScriptedServer::following(vec![
            StreamScript::Silent,
            StreamScript::Reset,
            StreamScript::Reply(sealed_accepting_message_ack(MESSAGE_ID)),
            StreamScript::Reply(sealed_probe_ack(PROBE_NONCE)),
        ]);
        let timeouts = ClientTimeouts {
            probe: FIRST_REQUEST_PROBE_TIMEOUT,
            ..ClientTimeouts::SPEC
        };
        let link = link_to(server.clone(), timeouts).await;
        let peer = link.server_node.endpoint().id();
        let (first_returned, first_return) = tokio::sync::oneshot::channel();

        let (slow_first, later) = tokio::join!(
            async {
                let outcome = link.client.probe(peer, PROBE_NONCE).await;
                let _waited_on_or_not = first_returned.send(());
                outcome
            },
            async {
                found_within(
                    FIRST_REQUEST_PROBE_TIMEOUT,
                    "stream of the first request taken by the server",
                    async || (server.streams_taken() >= 1).then_some(()),
                )
                .await
                .or_fail_the_test();
                let reset = link
                    .client
                    .send_transfer(peer, message_to(card_of(SERVER_SEED), BODY))
                    .await;
                link.answers_a_message().await;
                let first_returned_in_time = matches!(
                    timeout(FIRST_REQUEST_RETURNED_WAIT, first_return).await,
                    Ok(Ok(()))
                );
                assert!(
                    first_returned_in_time,
                    "the first request did not return within {FIRST_REQUEST_RETURNED_WAIT:?}"
                );
                let on_newer = link.client.probe(peer, PROBE_NONCE).await;
                (reset, on_newer)
            }
        );

        assert_eq!(slow_first, Err(DirectError::Timeout));
        assert_eq!(later.0, Err(DirectError::Refused));
        assert!(later.1.is_ok(), "{:?}", later.1);
        assert_eq!(server.connections(), 2);
    }

    const STALLED_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
    const STALLED_PROBE_SLACK: Duration = Duration::from_millis(500);

    #[tokio::test]
    async fn spec_3_14_a_probe_stalled_before_its_stream_opens_times_out_within_the_probe_timeout()
    {
        let server = ScriptedServer::replying(None);
        let timeouts = ClientTimeouts {
            probe: STALLED_PROBE_TIMEOUT,
            ..ClientTimeouts::SPEC
        };
        let link = link_to(server.clone(), timeouts).await;
        let peer = link.server_node.endpoint().id();
        let client = Arc::new(link.client);
        let mut holding_every_stream = tokio::task::JoinSet::new();
        for _ in 0..CONCURRENT_STREAM_LIMIT {
            let client = Arc::clone(&client);
            holding_every_stream.spawn(async move { client.probe(peer, PROBE_NONCE).await });
        }
        let awaited = format!("{CONCURRENT_STREAM_LIMIT} streams taken by the server");
        found_within(STALLED_PROBE_TIMEOUT, &awaited, async || {
            (server.streams_taken() >= CONCURRENT_STREAM_LIMIT).then_some(())
        })
        .await
        .unwrap_or_else(|missed| panic!("{missed}: {}", server.streams_taken()));

        let stalled = tokio::time::timeout(
            STALLED_PROBE_TIMEOUT + STALLED_PROBE_SLACK,
            client.probe(peer, PROBE_NONCE),
        )
        .await;

        assert_eq!(stalled, Ok(Err(DirectError::Timeout)));
    }

    const INVALID_UTF8: [u8; 2] = [0xff, 0xfe];
    const BODY_BEFORE_CORRUPTION: &str = "ab";

    #[tokio::test]
    async fn spec_3_6_message_whose_body_is_not_utf8_fails_the_decode_and_resets_the_stream() {
        let rig = rig().await;
        let connection = raw_connection(&rig).await;
        let mut request_bytes = seal_request(
            &keys(),
            Request::Message(message_to(card_of(SERVER_SEED), BODY_BEFORE_CORRUPTION)),
        )
        .unwrap();
        let body_start = request_bytes
            .windows(BODY_BEFORE_CORRUPTION.len())
            .position(|window| window == BODY_BEFORE_CORRUPTION.as_bytes())
            .unwrap();
        request_bytes[body_start..body_start + INVALID_UTF8.len()].copy_from_slice(&INVALID_UTF8);

        let outcome = raw_exchange(&connection, &request_bytes).await;

        assert_eq!(
            reset_code_of(&outcome),
            Some(VarInt::from_u32(UNANSWERED_RESET_CODE_ON_THE_WIRE))
        );
        assert_eq!(rig.host.received().len(), 0);
    }

    const SPEC_TOO_LARGE_CODE: &str = "too_large";
    const SPEC_REFUSED_CODE: &str = "refused";
    const UNLISTED_REFUSAL_REASON: &str = "a reason estafette never writes";
    const SPEC_NOT_WRITTEN_CODE: &str = "not_written";
    const ACK_REFUSALS_APART: usize = 4;
    const SERVED_OUTCOMES_APART: usize = 2;
    const ACK_READ_FAILURES_APART: usize = 3;
    const UNANSWERED_RESET_CODE: u32 = 3;

    fn message_ack(accepted: bool, reason: Option<&str>) -> MessageAck {
        MessageAck {
            v: Version::CURRENT,
            id: MESSAGE_ID,
            accepted,
            attached: false,
            reason: reason.map(str::to_owned),
        }
    }

    #[test]
    fn observability_decision_9_an_acknowledgements_reason_is_read_as_one_that_estafette_writes_or_as_none()
     {
        let cases = [
            (Some(SPEC_TOO_LARGE_CODE), Some(AckRefusal::TooLarge)),
            (Some(SPEC_REFUSED_CODE), Some(AckRefusal::Refused)),
            (Some(SPEC_NOT_WRITTEN_CODE), Some(AckRefusal::NotWritten)),
            (Some(UNLISTED_REFUSAL_REASON), None),
            (None, None),
        ];

        assert_each_arm(&cases, |reason| AckRefusal::of(*reason), ACK_REFUSALS_APART);
    }

    #[test]
    fn observability_decision_9_every_reason_that_estafette_does_not_write_reads_as_none() {
        let named = [
            SPEC_TOO_LARGE_CODE,
            SPEC_REFUSED_CODE,
            SPEC_NOT_WRITTEN_CODE,
        ];
        for case in 0..CATCH_ALL_CASES {
            let reason = text_beside(&named, &mut Draws::seeded(case));
            if named.contains(&reason.as_str()) {
                continue;
            }
            assert_eq!(AckRefusal::of(Some(&reason)), None, "reason {reason:?}");
        }
    }

    #[test]
    fn observability_decision_9_a_message_acknowledgement_is_read_as_acknowledged_or_refused_with_its_code()
     {
        let cases = [
            (message_ack(true, None), SentOutcome::Acknowledged),
            (
                message_ack(false, Some(SPEC_TOO_LARGE_CODE)),
                SentOutcome::Refused(Some(AckRefusal::TooLarge)),
            ),
            (message_ack(false, None), SentOutcome::Refused(None)),
        ];

        assert_each_arm(&cases, SentOutcome::of_message_ack, cases.len());
    }

    #[test]
    fn observability_decision_9_each_response_served_is_read_as_answered_or_as_a_refused_message() {
        let cases = [
            (
                Response::MessageAck(message_ack(true, None)),
                ServedOutcome::Answered,
            ),
            (
                Response::MessageAck(message_ack(false, Some(SPEC_REFUSED_CODE))),
                ServedOutcome::Refused(Some(AckRefusal::Refused)),
            ),
            (
                Response::ProbeAck(ProbeAck {
                    v: Version::CURRENT,
                    nonce: PROBE_NONCE,
                    attached: false,
                    mac: ZERO_MAC,
                }),
                ServedOutcome::Answered,
            ),
            (
                Response::IntroduceAck(own_introduction(false)),
                ServedOutcome::Answered,
            ),
        ];

        assert_each_arm(&cases, ServedOutcome::of, SERVED_OUTCOMES_APART);
    }

    #[test]
    fn a_file_goes_to_a_member_point_13_each_request_is_read_as_its_kind_and_what_it_carries_with_its_id_and_bytes()
     {
        let message = message_to(card_of(SERVER_SEED), BODY);
        let file = file_to(card_of(SERVER_SEED));
        let bytes = file.contents.len();
        let cases = [
            (
                Request::Message(message),
                RequestSummary::Transfer(FIRST_TRY_OF_THE_MESSAGE),
            ),
            (
                Request::File(file),
                RequestSummary::Transfer(TransferSummary {
                    kind: TransferKind::File,
                    bytes,
                    ..FIRST_TRY_OF_THE_MESSAGE
                }),
            ),
            (
                Request::Probe(Probe {
                    v: Version::CURRENT,
                    nonce: PROBE_NONCE,
                    mac: ZERO_MAC,
                }),
                RequestSummary::Probe,
            ),
            (
                Request::Introduce(introduction_from_client()),
                RequestSummary::Introduce,
            ),
        ];

        assert_each_arm(
            &cases,
            |request| RequestSummary::of_arrived(request, |_transfer| false),
            cases.len(),
        );
        assert_eq!(
            RequestSummary::of_arrived(&cases[0].0, |transfer| transfer == MESSAGE_ID),
            RequestSummary::Transfer(TransferSummary {
                is_second_try: true,
                ..FIRST_TRY_OF_THE_MESSAGE
            })
        );
    }

    /// A request whose stream did not open, take every byte and finish reached nobody whole, since the peer reads a request to its end.
    #[test]
    fn member_wishes_decision_2_a_request_that_did_not_leave_whole_is_unreachable() {
        let not_written = [
            WriteError::ConnectionLost(ConnectionError::Reset),
            WriteError::Stopped(VarInt::from_u32(UNANSWERED_RESET_CODE)),
            WriteError::ClosedStream,
            WriteError::ZeroRttRejected,
        ];

        assert_eq!(
            DirectError::from(ConnectionError::TimedOut),
            DirectError::Unreachable
        );
        for failure in not_written {
            assert_eq!(DirectError::from(failure), DirectError::Unreachable);
        }
    }

    #[test]
    fn observability_decision_9_each_way_reading_an_acknowledgement_fails_is_read_as_the_failure_it_is()
     {
        let cases = [
            (ReadToEndError::TooLong, DirectError::OversizedAck),
            (
                ReadToEndError::Read(ReadError::Reset(VarInt::from_u32(UNANSWERED_RESET_CODE))),
                DirectError::Refused,
            ),
            (
                ReadToEndError::Read(ReadError::ConnectionLost(ConnectionError::Reset)),
                DirectError::AnswerLost,
            ),
            (
                ReadToEndError::Read(ReadError::ClosedStream),
                DirectError::AnswerLost,
            ),
            (
                ReadToEndError::Read(ReadError::ZeroRttRejected),
                DirectError::AnswerLost,
            ),
        ];

        assert_each_arm(
            &cases,
            |failure| DirectError::from(failure.clone()),
            ACK_READ_FAILURES_APART,
        );
    }

    /// The longest a test waits for a connection to report a selected path, or for the register to forget one that closed.
    const REGISTER_FOLLOWS_WITHIN: Duration = Duration::from_secs(10);

    /// A peer that never restarted, with a direct connection dialed to one of its two addresses and a gossip connection it dialed over the other, the direct one closed since.
    struct PeerOfTwoAddresses {
        this_node: NodeEndpoint,
        peer: Link,
        gossip: Connection,
        _gossip_at_the_peer: Connection,
    }

    /// Sets up the peer of two addresses, its two connections dialed at the same time and each on a selected path before the direct one closed.
    async fn peer_of_two_addresses() -> PeerOfTwoAddresses {
        let clock = StandingClock::standing_now();
        let this_node = bind_node_holding(
            CLIENT_SEED,
            HeldConnections::new(clock.monotonic(), dropping_transport()),
        )
        .await;
        let Rig { link: peer, .. } = rig_over(
            RecordingHost::with_card(card_of(SERVER_SEED)),
            clock.monotonic(),
        )
        .await;
        let (peer_id, peer_card) = (peer.server_node.endpoint().id(), card_of(SERVER_SEED));
        let announced = |node: &NodeEndpoint| {
            node.endpoint()
                .addr()
                .ip_addrs()
                .find(|address| address.is_ipv4())
                .copied()
                .unwrap()
        };
        let on_loopback = std::net::SocketAddr::from((
            std::net::Ipv4Addr::LOCALHOST,
            announced(&this_node).port(),
        ));
        this_node.replace_address(
            iroh::EndpointAddr::new(peer_id).with_ip_addr(announced(&peer.server_node)),
        );
        peer.server_node.replace_address(
            iroh::EndpointAddr::new(this_node.endpoint().id()).with_ip_addr(on_loopback),
        );
        let accepting = this_node.endpoint().clone();
        let (direct, dialed_by_the_peer, gossip) = tokio::join!(
            this_node.endpoint().connect(peer_id, DIRECT_ALPN),
            peer.server_node
                .endpoint()
                .connect(accepting.id(), GOSSIP_ALPN),
            async {
                let peers_sockets = peer.server_node.endpoint().sockets_dialed_from();
                let incoming = accepting.next_dial_from(&peers_sockets).await.unwrap();
                incoming.accept().unwrap().await
            }
        );
        let direct = direct.unwrap();
        let register = this_node.held_connections();
        found_within(
            REGISTER_FOLLOWS_WITHIN,
            "a selected path of the direct connection",
            async || held_on_a_selected_path(&register, peer_card, &direct).then_some(()),
        )
        .await
        .or_fail_the_test();
        direct.close(VarInt::from_u32(0), b"");
        drop(direct);
        found_within(
            REGISTER_FOLLOWS_WITHIN,
            "the register without the closed direct connection",
            async || (register.held_connection_facts_of(peer_card).len() == 1).then_some(()),
        )
        .await
        .or_fail_the_test();
        PeerOfTwoAddresses {
            this_node,
            peer,
            gossip: gossip.unwrap(),
            _gossip_at_the_peer: dialed_by_the_peer.unwrap(),
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_send_to_a_peer_of_two_addresses_that_never_restarted_closes_none_of_its_connections()
     {
        for _ in 0..RESTART_ATTEMPTS {
            let PeerOfTwoAddresses {
                this_node,
                peer,
                gossip,
                _gossip_at_the_peer,
            } = peer_of_two_addresses().await;
            let client = DirectClient::new(
                this_node.endpoint().clone(),
                keys(),
                ClientTimeouts::SPEC,
                this_node.held_connections(),
            );

            let answered = client
                .introduce(peer.server_node.endpoint().id(), introduction_from_client())
                .await;

            assert!(answered.is_ok(), "{:?}", answered.err());
            assert_eq!(gossip.close_reason(), None);
        }
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_4_a_look_finds_a_cards_next_process_and_closes_no_living_connection_of_it()
     {
        let card = card_with_ports_of_its_own(309);
        let card_key = card.public();
        let clock = StandingClock::standing_now();
        let looking = SessionHere::of(card_with_ports_of_its_own(310), clock.monotonic()).await;
        let register = looking.node.held_connections();
        connection_from_a_vanished_process_of(card.clone(), looking.node.endpoint().addr()).await;
        wait_until_every_datagram_of_is_noted(&register, card_key.into(), &clock).await;
        move_past_the_silence_of_a_gone_process(&clock);
        let next_process = SessionHere::of(card, Arc::new(RuntimeClock)).await;
        next_process
            .node
            .replace_address(looking.node.endpoint().addr());
        next_process
            .client
            .introduce(looking.node.endpoint().id(), introduction_from_client())
            .await
            .unwrap();
        let living = connection_held_of(
            &next_process.node.held_connections(),
            looking.node.endpoint().id().into(),
        );

        let found = answered_within(
            LOOK_ENDS_WITHIN,
            "end of the look",
            looking.node.endpoint().connect_to_session_here(
                card_key,
                DIRECT_ALPN,
                &clock.monotonic(),
            ),
        )
        .await
        .or_fail_the_test();

        assert!(found.is_some());
        assert_eq!(living.close_reason(), None);
    }

    /// How long a path may go unanswered as built, which spec:450 leaves to the implementer.
    pub const BUILT_PATH_ANSWERED_WITHIN: Duration = Duration::from_millis(900);

    #[tokio::test]
    async fn spec_3_8_a_dial_a_living_peer_is_slow_to_accept_closes_no_connection_on_the_path_iroh_selected()
     {
        let clock = StandingClock::standing_now();
        let this_node = bind_node_holding(
            CLIENT_SEED,
            HeldConnections::new(clock.monotonic(), dropping_transport()),
        )
        .await;
        let slow_peer = bind_node(SERVER_SEED).await;
        this_node.replace_address(slow_peer.endpoint().addr());
        let (gossip, _gossip_at_the_peer) =
            dialed_and_accepted(&this_node, &slow_peer, GOSSIP_ALPN).await;
        let register = this_node.held_connections();
        found_within(
            REGISTER_FOLLOWS_WITHIN,
            "a selected path of the gossip connection",
            async || {
                held_on_a_selected_path(&register, card_of(SERVER_SEED), &gossip).then_some(())
            },
        )
        .await
        .or_fail_the_test();
        let client = DirectClient::new(
            this_node.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            register,
        );

        let the_peer_accepts_late = async {
            clock
                .moved_by_the_span_a_waiter_waits(
                    "the first answer to a dial",
                    BUILT_PATH_ANSWERED_WITHIN,
                )
                .await;
            let dialed = slow_peer
                .endpoint()
                .next_dial_from(&this_node.endpoint().sockets_dialed_from())
                .await
                .unwrap();
            let dialed = dialed.accept().unwrap().await.unwrap();
            dialed.accept_bi().await.unwrap();
        };
        tokio::select! {
            answered = client.introduce(slow_peer.endpoint().id(), introduction_from_client()) => {
                panic!("a peer that answers no request answered: {:?}", answered.err())
            }
            asked = answered_within(
                DIRECT_ANSWER_WAIT,
                "request on the connection accepted late",
                the_peer_accepts_late,
            ) => asked.or_fail_the_test(),
        }

        assert_eq!(gossip.close_reason(), None);
    }

    #[tokio::test]
    async fn spec_3_8_a_gossip_dial_after_the_presence_of_a_restarted_card_reaches_the_new_process()
    {
        let clock = StandingClock::standing_now();
        let Rig { link, .. } = rig_over(
            RecordingHost::with_card(card_of(SERVER_SEED)),
            clock.monotonic(),
        )
        .await;
        let register = link.server_node.held_connections();
        connection_from_a_process_that_vanished(link.server_node.endpoint().addr()).await;
        wait_until_every_datagram_of_is_noted(&register, card_of(CLIENT_SEED), &clock).await;
        move_past_the_silence_of_a_gone_process(&clock);
        link.client
            .introduce(link.server_node.endpoint().id(), introduction_from_client())
            .await
            .unwrap();
        register.close_silent_of(card_of(CLIENT_SEED));

        let connected = timeout(
            DIRECT_ANSWER_WAIT,
            dialed_and_accepted(&link.server_node, &link.client_node, GOSSIP_ALPN),
        )
        .await;

        assert!(
            connected.is_ok(),
            "the gossip dial did not reach the new process within {DIRECT_ANSWER_WAIT:?}"
        );
    }

    /// A client whose clock the test moves, with a request of its own under way over a connection to a scripted server, which has taken it and not answered.
    struct UnderWay<Answer> {
        clock: StandingClock,
        register: HeldConnections,
        server: ScriptedServer,
        connected_at: tokio::time::Instant,
        client: Arc<DirectClient>,
        sending: tokio::task::JoinHandle<Result<Answer, DirectError>>,
        _nodes: [NodeEndpoint; 2],
        _router: StartedRouter,
    }

    /// Sends a Message to a server that follows the script, and returns once the server has taken its stream.
    async fn message_under_way_to(script: Vec<StreamScript>) -> UnderWay<MessageAck> {
        under_way_to(script, |client, peer| async move {
            client
                .send_transfer(peer, message_to(card_of(SERVER_SEED), BODY))
                .await
        })
        .await
    }

    /// Makes the request to a server that follows the script, and returns once the server has taken its stream.
    async fn under_way_to<Answer: Send + 'static, Answering>(
        script: Vec<StreamScript>,
        request: impl FnOnce(Arc<DirectClient>, EndpointId) -> Answering,
    ) -> UnderWay<Answer>
    where
        Answering: Future<Output = Result<Answer, DirectError>> + Send + 'static,
    {
        under_way_to_server(ScriptedServer::following(script), request).await
    }

    /// Makes the request to the server, and returns once the server has taken its stream.
    async fn under_way_to_server<Answer: Send + 'static, Answering>(
        server: ScriptedServer,
        request: impl FnOnce(Arc<DirectClient>, EndpointId) -> Answering,
    ) -> UnderWay<Answer>
    where
        Answering: Future<Output = Result<Answer, DirectError>> + Send + 'static,
    {
        let clock = StandingClock::standing_now();
        let register = HeldConnections::new(clock.monotonic(), dropping_transport());
        let client_node = bind_node_holding(CLIENT_SEED, register.clone()).await;
        let server_node = bind_node(SERVER_SEED).await;
        let router = server_node.endpoint().start_router(|protocols| {
            let meeting = server.clone();
            protocols
                .incoming_filter(Arc::new(move |_dial| meeting.meets_a_dial()))
                .accept(DIRECT_ALPN, server.clone())
        });
        client_node.replace_address(server_node.endpoint().addr());
        let peer = server_node.endpoint().id();
        let client = Arc::new(DirectClient::new(
            client_node.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            register.clone(),
        ));
        let connected_at = clock.now();
        let sending = tokio::spawn(request(Arc::clone(&client), peer));
        streams_taken_by(&server, 1).await;
        UnderWay {
            clock,
            register,
            server,
            connected_at,
            client,
            sending,
            _nodes: [client_node, server_node],
            _router: router,
        }
    }

    /// Waits until the server has taken as many streams.
    pub async fn streams_taken_by(server: &ScriptedServer, streams: usize) {
        found_within(
            DIRECT_ANSWER_WAIT,
            &format!("stream {streams} taken by the scripted server"),
            async || (server.streams_taken() >= streams).then_some(()),
        )
        .await
        .or_fail_the_test();
    }

    impl<Answer> UnderWay<Answer> {
        /// Takes the connection the request went out on for one of a process that is gone, as the news of the card's next process does.
        fn told_of_the_next_process(&self) {
            self.register.hear_what_reached(card_of(SERVER_SEED));
            move_past_the_silence_of_a_gone_process(&self.clock);
            self.register.close_silent_of(card_of(SERVER_SEED));
        }
    }

    /// The one live connection to or from the card the register holds.
    fn connection_held_of(register: &HeldConnections, card: wire::WirePublicKey) -> Connection {
        let live = connections_open_with(register, card);
        assert_eq!(live.len(), 1);
        live[0].clone()
    }

    /// How long a Message has been under way when the news of its receiver's next process comes, about as long as a session takes to announce itself.
    const NEWS_COMES_AFTER: Duration = Duration::from_secs(3);
    /// How long before its answer is due a question is refused, less than a dial may take.
    const REFUSED_BEFORE_DUE: Duration = Duration::from_secs(1);

    #[tokio::test]
    async fn spec_3_10_a_message_sent_again_to_the_next_process_waits_no_longer_than_its_first_acknowledgement_was_due()
     {
        let under_way =
            message_under_way_to(vec![StreamScript::Silent, StreamScript::Silent]).await;
        under_way.clock.move_forward(NEWS_COMES_AFTER);

        under_way.told_of_the_next_process();
        streams_taken_by(&under_way.server, 2).await;
        let first_due = under_way.connected_at.checked_add(ACK_TIMEOUT).unwrap();
        under_way.clock.move_late_past(first_due);
        let answered = answered_within(
            DIRECT_ANSWER_WAIT,
            "the end of a Message whose acknowledgement is overdue",
            under_way.sending,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(answered, Err(DirectError::Timeout));
        assert_eq!(under_way.server.connections(), 2);
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_question_put_once_more_waits_no_longer_than_its_first_answer_was_due()
     {
        for asked in Asked::EVERY {
            let refuses = Arc::new(tokio::sync::Notify::new());
            let under_way = under_way_to(
                vec![
                    StreamScript::ResetOnceTold(Arc::clone(&refuses)),
                    StreamScript::Silent,
                ],
                |client, peer| async move { asked.put_to(peer, &client, true).await },
            )
            .await;
            let answer_due = later_by(under_way.connected_at, asked.answer_due_within());
            under_way.clock.move_forward(asked.refused_after());

            refuses.notify_one();
            streams_taken_by(&under_way.server, 2).await;
            under_way.clock.move_late_past(answer_due);
            let answered = answered_within(
                DIRECT_ANSWER_WAIT,
                "the end of a question whose answer is overdue",
                under_way.sending,
            )
            .await
            .or_fail_the_test()
            .unwrap();

            assert_eq!(answered, Err(DirectError::Timeout), "{asked:?}");
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_question_waits_out_the_news_of_a_later_session_on_a_link_heard_since_its_last_sample_and_goes_once_more_when_refused()
     {
        for asked in Asked::EVERY {
            let refuses = Arc::new(tokio::sync::Notify::new());
            let under_way = under_way_to(
                vec![
                    StreamScript::ResetOnceTold(Arc::clone(&refuses)),
                    asked.answer(),
                ],
                |client, peer| async move { asked.put_to(peer, &client, true).await },
            )
            .await;
            let link = connection_held_of(&under_way.register, card_of(SERVER_SEED));
            a_datagram_from_the_peer_is_past_the_heard_count(
                &under_way.register,
                card_of(SERVER_SEED),
                1,
            )
            .await;

            under_way.clock.move_forward(SILENCE_OF_A_GONE_PROCESS);
            under_way.register.close_silent_of(card_of(SERVER_SEED));
            let closed_at_the_news = link.close_reason();
            refuses.notify_one();
            let answered = answered_within(
                DIRECT_ANSWER_WAIT,
                "answer of the later session to a question the earlier one refused",
                under_way.sending,
            )
            .await
            .or_fail_the_test()
            .unwrap();

            assert_eq!(closed_at_the_news, None, "{asked:?}");
            assert_eq!(answered, Ok(()), "{asked:?}");
            assert_eq!(under_way.server.streams_taken(), 2, "{asked:?}");
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_question_let_in_once_and_refused_from_then_on_ends_when_its_first_answer_was_due()
     {
        for asked in Asked::EVERY {
            let refuses = Arc::new(tokio::sync::Notify::new());
            let under_way = under_way_to_server(
                ScriptedServer::letting_in_once(vec![StreamScript::ResetOnceTold(Arc::clone(
                    &refuses,
                ))]),
                |client, peer| async move { asked.put_to(peer, &client, true).await },
            )
            .await;
            let answer_due = later_by(under_way.connected_at, asked.answer_due_within());
            under_way.clock.move_forward(asked.refused_after());
            let first_pause_over = later_by(
                under_way.clock.now(),
                Duration::from_millis(BUILT_GROWING_PAUSES_MS[0]),
            );

            refuses.notify_one();
            under_way
                .clock
                .asked_to_wake(
                    "the pause after the second dial was refused",
                    first_pause_over,
                )
                .await;
            under_way.clock.move_late_past(answer_due);
            let answered = answered_within(
                DIRECT_ANSWER_WAIT,
                "end of a refused question whose first answer is overdue",
                under_way.sending,
            )
            .await
            .or_fail_the_test()
            .unwrap();

            assert_eq!(answered, Err(DirectError::Refused), "{asked:?}");
            assert_eq!(under_way.server.streams_taken(), 1, "{asked:?}");
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_message_is_sent_again_once_alone() {
        let under_way =
            message_under_way_to(vec![StreamScript::Silent, StreamScript::Silent]).await;
        under_way.told_of_the_next_process();
        streams_taken_by(&under_way.server, 2).await;

        under_way.told_of_the_next_process();
        let answered = answered_within(
            DIRECT_ANSWER_WAIT,
            "the end of a Message closed upon twice",
            under_way.sending,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(answered, Err(DirectError::AnswerLost));
        assert_eq!(under_way.server.connections(), 2);
    }

    #[tokio::test]
    async fn spec_3_10_a_message_whose_held_connection_this_side_closes_while_its_receiver_is_heard_goes_once_more_over_a_fresh_dial()
     {
        let accepting = StreamScript::Reply(sealed_accepting_message_ack(MESSAGE_ID));
        let under_way = under_way_to(
            vec![accepting.clone(), StreamScript::Silent, accepting],
            |client, peer| async move {
                client
                    .send_transfer(peer, message_to(card_of(SERVER_SEED), BODY))
                    .await
                    .unwrap();
                client
                    .send_transfer(peer, message_to(card_of(SERVER_SEED), BODY))
                    .await
            },
        )
        .await;
        streams_taken_by(&under_way.server, 2).await;

        under_way.register.close_superseded(vec![connection_held_of(
            &under_way.register,
            card_of(SERVER_SEED),
        )]);
        let answered = answered_within(
            DIRECT_ANSWER_WAIT,
            "the end of a Message whose held connection was closed",
            under_way.sending,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(answered, Ok(accepting_ack(MESSAGE_ID)));
        assert_eq!(under_way.server.connections(), 2);
    }

    #[tokio::test]
    async fn spec_3_10_a_message_whose_own_dials_connection_this_side_closes_while_its_receiver_is_heard_is_not_sent_again()
     {
        let accepting = StreamScript::Reply(sealed_accepting_message_ack(MESSAGE_ID));
        let under_way = message_under_way_to(vec![StreamScript::Silent, accepting]).await;

        under_way.register.close_superseded(vec![connection_held_of(
            &under_way.register,
            card_of(SERVER_SEED),
        )]);
        let answered = answered_within(
            DIRECT_ANSWER_WAIT,
            "the end of a Message whose connection was closed",
            under_way.sending,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(answered, Err(DirectError::AnswerLost));
        assert_eq!(under_way.server.connections(), 1);
    }

    #[tokio::test]
    async fn spec_3_8_a_probe_whose_connection_is_closed_for_a_gone_process_is_not_sent_again_where_no_later_session_is_held()
     {
        let under_way = under_way_to(vec![StreamScript::Silent], |client, peer| async move {
            client.probe(peer, PROBE_NONCE).await
        })
        .await;

        under_way.told_of_the_next_process();
        let answered = answered_within(
            DIRECT_ANSWER_WAIT,
            "the end of a Probe whose connection was closed",
            under_way.sending,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(answered, Err(DirectError::AnswerLost));
        assert_eq!(under_way.server.connections(), 1);
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_question_whose_connection_is_closed_for_a_gone_process_is_put_once_more_where_a_later_session_is_held()
     {
        for asked in Asked::EVERY {
            let under_way = under_way_to(
                vec![StreamScript::Silent, asked.answer()],
                move |client, peer| async move { asked.put_to(peer, &client, true).await },
            )
            .await;

            under_way.told_of_the_next_process();
            let answered = answered_within(
                DIRECT_ANSWER_WAIT,
                "the end of a question whose connection was closed for a gone process",
                under_way.sending,
            )
            .await
            .or_fail_the_test()
            .unwrap();

            assert_eq!(answered, Ok(()), "{asked:?}");
            assert_eq!(under_way.server.connections(), 2, "{asked:?}");
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_question_whose_doubted_link_the_last_silent_sample_closes_is_put_once_more_where_a_later_session_is_held()
     {
        for asked in Asked::EVERY {
            let under_way = under_way_to(
                vec![StreamScript::Silent, asked.answer()],
                move |client, peer| async move { asked.put_to(peer, &client, true).await },
            )
            .await;
            let card = card_of(SERVER_SEED);
            let link = connection_held_of(&under_way.register, card);
            a_datagram_from_the_peer_is_past_the_heard_count(&under_way.register, card, 1).await;

            under_way.clock.move_forward(SILENCE_OF_A_GONE_PROCESS);
            under_way.register.close_silent_of(card);
            let closed_at_the_news = link.close_reason();
            for _sample in 0..=SAMPLES_IN_THE_SILENCE_OF_A_GONE_PROCESS {
                under_way.register.sample_hearing_of(
                    card,
                    ConnectionId::of(&link),
                    under_way.clock.now(),
                );
            }
            let answered = answered_within(
                DIRECT_ANSWER_WAIT,
                "the end of a question whose doubted link was closed",
                under_way.sending,
            )
            .await
            .or_fail_the_test()
            .unwrap();

            assert_eq!(closed_at_the_news, None, "{asked:?}");
            assert_eq!(answered, Ok(()), "{asked:?}");
            assert_eq!(under_way.server.connections(), 2, "{asked:?}");
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_message_that_cannot_be_sent_again_fails_as_the_one_that_may_have_been_taken()
     {
        let under_way = message_under_way_to(vec![StreamScript::Silent]).await;

        under_way.told_of_the_next_process();
        under_way.client.release_endpoint().await;
        under_way
            .clock
            .moved_by_the_span_a_waiter_waits(
                "a connection for the Message sent again",
                SPEC_CONNECT_TIMEOUT,
            )
            .await;
        let answered = answered_within(
            DIRECT_ANSWER_WAIT,
            "the end of a Message with no endpoint left to send it again from",
            under_way.sending,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(answered, Err(DirectError::AnswerLost));
        assert_eq!(under_way.server.connections(), 1);
    }

    /// Waits until a flight of a dial from the sockets reaches the test's socket, passing over the datagrams of a connection that stands.
    async fn flight_of_a_dial_reached(
        at: &tokio::net::UdpSocket,
        dialers: &[std::net::SocketAddr],
    ) {
        answered_within(DIAL_ARRIVES_WITHIN, "flight of a dial", async {
            loop {
                let mut first_byte = [0];
                let (_length, from) = at.recv_from(&mut first_byte).await.unwrap();
                if came_from_one_of(dialers, from) && is_of_a_dial(&first_byte) {
                    return;
                }
            }
        })
        .await
        .or_fail_the_test();
    }

    /// A socket of the test at the address of the selected path of a connection whose process has vanished.
    async fn socket_in_place_of_the_vanished(connection: &Connection) -> tokio::net::UdpSocket {
        let vanished = connection
            .paths()
            .iter()
            .find(iroh::endpoint::Path::is_selected)
            .map(|path| path.remote_addr().clone());
        let Some(TransportAddr::Ip(socket)) = vanished else {
            panic!("the vanished process was reached at {vanished:?}");
        };
        tokio::net::UdpSocket::bind(socket).await.unwrap()
    }

    /// A router on the member's node that answers each stream, under the direct protocol as the member and under gossip's by a script.
    fn serving_each_protocol(node: &NodeEndpoint) -> StartedRouter {
        node.endpoint().start_router(|protocols| {
            protocols
                .accept(
                    DIRECT_ALPN,
                    DirectServer::new(keys(), RecordingHost::with_card(card_of(SERVER_SEED)), node),
                )
                .accept(
                    GOSSIP_ALPN,
                    ScriptedServer::replying(Some(sealed_accepting_message_ack(MESSAGE_ID))),
                )
        })
    }

    /// How long a connection may be silent before it ends where its peer asked for less than the program's 10 s, which an unanswered dial goes on for.
    const SILENCE_THAT_ENDS_A_CONNECTION_MS: VarInt = VarInt::from_u32(1000);

    /// A member on a clock the test moves that holds the connections of a vanished process of the client's card.
    struct HoldingTheVanished {
        clock: StandingClock,
        register: HeldConnections,
        node: NodeEndpoint,
        serving: StartedRouter,
    }

    impl HoldingTheVanished {
        /// The member with one connection of the vanished process, which soon ends of itself, since that process has asked for no longer a silence than `SILENCE_THAT_ENDS_A_CONNECTION_MS`.
        async fn one_connection_that_times_out() -> Self {
            Self::connections_ended_by(DIRECT_ALPN, 1, Some(SILENCE_THAT_ENDS_A_CONNECTION_MS))
                .await
        }

        /// The member with so many connections of the vanished process under the protocol, set up afresh until iroh has them all on the selected path, failing by the setup's name after `RESTART_ATTEMPTS` attempts.
        async fn connections(alpn: &'static [u8], connections: usize) -> Self {
            Self::connections_ended_by(alpn, connections, None).await
        }

        /// The member set up as `connections` does, the vanished process having asked for the silence that ends a connection, or for the program's own.
        async fn connections_ended_by(
            alpn: &'static [u8],
            connections: usize,
            silence_ms: Option<VarInt>,
        ) -> Self {
            for _ in 0..RESTART_ATTEMPTS {
                let clock = StandingClock::standing_now();
                let register = HeldConnections::new(clock.monotonic(), dropping_transport());
                let node = bind_node_holding(SERVER_SEED, register.clone()).await;
                let serving = serving_each_protocol(&node);
                connections_from_a_vanished_process_of(
                    SecretKey::from_bytes(&[CLIENT_SEED; KEY_LEN]),
                    node.endpoint().addr(),
                    alpn,
                    connections,
                    silence_ms,
                )
                .await;
                wait_until_every_datagram_of_is_noted(&register, card_of(CLIENT_SEED), &clock)
                    .await;
                let on_the_selected_path =
                    selected_path_reported_by_each_held_of(&register, card_of(CLIENT_SEED));
                if on_the_selected_path == vec![true; connections] {
                    return Self {
                        clock,
                        register,
                        node,
                        serving,
                    };
                }
            }
            panic!(
                "setup: iroh had not every connection of the vanished process on the selected path in any of {RESTART_ATTEMPTS} attempts"
            )
        }
    }

    /// A member on a clock the test moves with a request under way to a card, whose dial has gone to the path of a vanished process of that card, since a connection of that process still stood.
    struct DialedToAVanishedProcess<Answer> {
        clock: StandingClock,
        register: HeldConnections,
        called_at: tokio::time::Instant,
        asking: tokio::task::JoinHandle<Result<Answer, DirectError>>,
        in_place_of_the_vanished: tokio::net::UdpSocket,
        node: NodeEndpoint,
        _serving: StartedRouter,
    }

    impl<Answer: Send + 'static> DialedToAVanishedProcess<Answer> {
        /// The member's request to the client's card, one connection of whose vanished process still stands and whose next process is said to be reached at the address, once the first flight of its dial has reached the port of the vanished one.
        async fn by<Answering>(
            next_process: iroh::EndpointAddr,
            request: impl FnOnce(Arc<DirectClient>, EndpointId) -> Answering,
        ) -> Self
        where
            Answering: Future<Output = Result<Answer, DirectError>> + Send + 'static,
        {
            Self::beside(
                HoldingTheVanished::connections(DIRECT_ALPN, 1).await,
                next_process,
                request,
            )
            .await
        }

        /// The request of the member that holds connections of the vanished process, once the first flight of its dial has reached that one's port.
        async fn beside<Answering>(
            HoldingTheVanished {
                clock,
                register,
                node,
                serving,
            }: HoldingTheVanished,
            next_process: iroh::EndpointAddr,
            request: impl FnOnce(Arc<DirectClient>, EndpointId) -> Answering,
        ) -> Self
        where
            Answering: Future<Output = Result<Answer, DirectError>> + Send + 'static,
        {
            let dialed_to = connections_open_with(&register, card_of(CLIENT_SEED))
                .into_iter()
                .find(|connection| {
                    held_on_a_selected_path(&register, card_of(CLIENT_SEED), connection)
                })
                .unwrap();
            let in_place_of_the_vanished = socket_in_place_of_the_vanished(&dialed_to).await;
            drop(dialed_to);
            let card = next_process.id;
            node.replace_address(next_process);
            let client = Arc::new(DirectClient::new(
                node.endpoint().clone(),
                keys(),
                ClientTimeouts::SPEC,
                register.clone(),
            ));
            let called_at = clock.now();
            let asking = tokio::spawn(request(client, card));
            flight_of_a_dial_reached(
                &in_place_of_the_vanished,
                &node.endpoint().sockets_dialed_from(),
            )
            .await;
            Self {
                clock,
                register,
                called_at,
                asking,
                in_place_of_the_vanished,
                node,
                _serving: serving,
            }
        }

        /// Closes the vanished process's connection, as the news of the card's next process does.
        fn told_of_the_next_process(&self) {
            move_past_the_silence_of_a_gone_process(&self.clock);
            self.register.close_silent_of(card_of(CLIENT_SEED));
        }

        /// What the request ends with.
        async fn answered(self) -> Result<Answer, DirectError> {
            answered_within(
                DIRECT_ANSWER_WAIT,
                "end of a request whose dial went to a vanished process",
                self.asking,
            )
            .await
            .or_fail_the_test()
            .unwrap()
        }
    }

    /// The next process of the client's card, serving the script, and where it is reached.
    async fn next_process_of_the_card(
        script: Vec<StreamScript>,
    ) -> (ScriptedServer, iroh::EndpointAddr, StartedRouter) {
        let server = ScriptedServer::following(script);
        let node = bind_node(CLIENT_SEED).await;
        let serving = node
            .endpoint()
            .start_router(|protocols| protocols.accept(DIRECT_ALPN, server.clone()));
        (server, node.endpoint().addr(), serving)
    }

    #[tokio::test]
    async fn spec_3_10_a_message_or_a_file_whose_dial_went_to_a_killed_process_reaches_the_next_one_once_the_killed_ones_connection_closes()
     {
        for (transfer, of_the_killed) in [
            Transfer::from(message_to(card_of(CLIENT_SEED), BODY)),
            Transfer::File(file_to(card_of(CLIENT_SEED))),
        ]
        .into_iter()
        .flat_map(|transfer| [(transfer.clone(), DIRECT_ALPN), (transfer, GOSSIP_ALPN)])
        {
            let case = format!(
                "{:?}, {}",
                transfer.envelope().kind,
                String::from_utf8_lossy(of_the_killed)
            );
            let (server, next_process, _serving) =
                next_process_of_the_card(vec![StreamScript::Reply(sealed_accepting_message_ack(
                    MESSAGE_ID,
                ))])
                .await;
            let sent = DialedToAVanishedProcess::beside(
                HoldingTheVanished::connections(of_the_killed, 1).await,
                next_process,
                |client, card| async move { client.send_transfer(card, transfer).await },
            )
            .await;

            sent.told_of_the_next_process();
            let answered = sent.answered().await;

            assert_eq!(answered, Ok(accepting_ack(MESSAGE_ID)), "{case}");
            assert_eq!(server.streams_taken(), 1, "{case}");
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_message_or_a_file_dialed_anew_waits_for_a_connection_no_longer_than_its_first_dial_had()
     {
        for transfer in [
            Transfer::from(message_to(card_of(CLIENT_SEED), BODY)),
            Transfer::File(file_to(card_of(CLIENT_SEED))),
        ] {
            let case = format!("{:?}", transfer.envelope().kind);
            let silent = tokio::net::UdpSocket::bind(LOOPBACK_ANY_PORT)
                .await
                .unwrap();
            let next_process =
                iroh::EndpointAddr::new(SecretKey::from_bytes(&[CLIENT_SEED; KEY_LEN]).public())
                    .with_ip_addr(silent.local_addr().unwrap());
            let sent = DialedToAVanishedProcess::by(next_process, |client, card| async move {
                client.send_transfer(card, transfer).await
            })
            .await;

            sent.told_of_the_next_process();
            flight_of_a_dial_reached(&silent, &sent.node.endpoint().sockets_dialed_from()).await;
            sent.clock
                .move_late_past(later_by(sent.called_at, SPEC_CONNECT_TIMEOUT));
            let answered = sent.answered().await;

            assert_eq!(answered, Err(DirectError::Unreachable), "{case}");
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_question_whose_dial_went_to_a_killed_process_is_answered_by_the_next_one_once_the_killed_ones_connection_closes()
     {
        for asked in Asked::EVERY {
            let (server, next_process, _serving) =
                next_process_of_the_card(vec![asked.answer()]).await;
            let put = DialedToAVanishedProcess::by(next_process, move |client, card| async move {
                asked.put_to(card, &client, false).await
            })
            .await;

            put.told_of_the_next_process();
            let answered = put.answered().await;

            assert_eq!(answered, Ok(()), "{asked:?}");
            assert_eq!(server.streams_taken(), 1, "{asked:?}");
        }
    }

    /// How long no flight comes before one that a dial repeats, less than the second noq waits before it, in which a dial that anybody answers has ended.
    const PAUSE_OF_AN_UNANSWERED_DIAL: Duration = Duration::from_millis(500);

    #[tokio::test]
    async fn spec_3_10_a_message_whose_dial_begun_anew_went_to_a_killed_process_too_is_dialed_no_third_time()
     {
        let (server, next_process, _serving) = next_process_of_the_card(vec![StreamScript::Reply(
            sealed_accepting_message_ack(MESSAGE_ID),
        )])
        .await;
        let holding = HoldingTheVanished::connections(DIRECT_ALPN, 1).await;
        connection_from_a_process_that_vanished(holding.node.endpoint().addr()).await;
        let mut sent =
            DialedToAVanishedProcess::beside(holding, next_process, |client, card| async move {
                client
                    .send_transfer(card, message_to(card_of(CLIENT_SEED), BODY))
                    .await
            })
            .await;
        let (dialed_first, dialed_next): (Vec<Connection>, Vec<Connection>) =
            connections_open_with(&sent.register, card_of(CLIENT_SEED))
                .into_iter()
                .partition(|connection| {
                    held_on_a_selected_path(&sent.register, card_of(CLIENT_SEED), connection)
                });
        for connection in &dialed_first {
            close_for_a_gone_process(&sent.register, connection);
        }
        found_within(
            REGISTER_FOLLOWS_WITHIN,
            "the other vanished process's connection on the selected path",
            async || {
                held_on_a_selected_path(&sent.register, card_of(CLIENT_SEED), &dialed_next[0])
                    .then_some(())
            },
        )
        .await
        .or_fail_the_test();
        let in_its_place = socket_in_place_of_the_vanished(&dialed_next[0]).await;
        let dialed_from = sent.node.endpoint().sockets_dialed_from();
        flight_of_a_dial_reached(&in_its_place, &dialed_from).await;

        for connection in &dialed_next {
            close_for_a_gone_process(&sent.register, connection);
        }
        let mut last_flight = Instant::now();
        let mut pause = Duration::ZERO;
        while pause < PAUSE_OF_AN_UNANSWERED_DIAL {
            tokio::select! {
                answered = &mut sent.asking => panic!("the Message was dialed a third time: {answered:?}"),
                () = flight_of_a_dial_reached(&in_its_place, &dialed_from) => {
                    pause = last_flight.elapsed();
                    last_flight = Instant::now();
                }
            }
        }
        sent.clock
            .move_late_past(later_by(sent.called_at, SPEC_CONNECT_TIMEOUT));
        let answered = sent.answered().await;

        assert_eq!(answered, Err(DirectError::Unreachable));
        assert_eq!(server.connections(), 0);
    }

    #[tokio::test]
    async fn spec_3_10_a_message_whose_dial_went_to_a_killed_process_is_dialed_anew_once_the_last_of_its_connections_closes()
     {
        let (server, next_process, _serving) = next_process_of_the_card(vec![StreamScript::Reply(
            sealed_accepting_message_ack(MESSAGE_ID),
        )])
        .await;
        let sent = DialedToAVanishedProcess::beside(
            HoldingTheVanished::connections(DIRECT_ALPN, 2).await,
            next_process,
            |client, card| async move {
                client
                    .send_transfer(card, message_to(card_of(CLIENT_SEED), BODY))
                    .await
            },
        )
        .await;
        let mut of_the_vanished = connections_open_with(&sent.register, card_of(CLIENT_SEED));

        let last = of_the_vanished.pop().unwrap();
        for connection in &of_the_vanished {
            close_for_a_gone_process(&sent.register, connection);
        }
        flight_of_a_dial_reached(
            &sent.in_place_of_the_vanished,
            &sent.node.endpoint().sockets_dialed_from(),
        )
        .await;
        close_for_a_gone_process(&sent.register, &last);
        let answered = sent.answered().await;

        assert_eq!(answered, Ok(accepting_ack(MESSAGE_ID)));
        assert_eq!(server.streams_taken(), 1);
    }

    /// A request of any kind that a member makes of a card's session.
    #[derive(Debug, Clone, Copy)]
    enum OneRequest {
        Message,
        File,
        Question(Asked),
    }

    impl OneRequest {
        const EVERY: [Self; 4] = [
            Self::Message,
            Self::File,
            Self::Question(Asked::Probe),
            Self::Question(Asked::Introduce),
        ];

        /// How long after its call the request waits for a connection.
        const fn connection_due_within(self) -> Duration {
            match self {
                Self::Question(Asked::Probe) => SPEC_PROBE_TIMEOUT,
                Self::Message | Self::File | Self::Question(Asked::Introduce) => {
                    SPEC_CONNECT_TIMEOUT
                }
            }
        }

        /// The answer of a session that is there.
        fn answer(self) -> StreamScript {
            match self {
                Self::Message | Self::File => {
                    StreamScript::Reply(sealed_accepting_message_ack(MESSAGE_ID))
                }
                Self::Question(asked) => asked.answer(),
            }
        }

        /// Makes the request of the card for a client that holds a later session of it or does not.
        async fn put_to(
            self,
            card: EndpointId,
            client: &DirectClient,
            a_later_session_is_held: bool,
        ) -> Result<(), DirectError> {
            let transfer = match self {
                Self::Message => Transfer::from(message_to(card_of(CLIENT_SEED), BODY)),
                Self::File => Transfer::File(file_to(card_of(CLIENT_SEED))),
                Self::Question(asked) => {
                    return asked.put_to(card, client, a_later_session_is_held).await;
                }
            };
            client.send_transfer(card, transfer).await.map(drop)
        }
    }

    /// The next dial of the member that reaches the node, failing the test when none does.
    async fn dial_reaching(node: &NodeEndpoint, member: &NodeEndpoint) -> iroh::endpoint::Incoming {
        answered_within(
            DIAL_ARRIVES_WITHIN,
            "dial of the member",
            node.endpoint()
                .next_dial_from(&member.endpoint().sockets_dialed_from()),
        )
        .await
        .or_fail_the_test()
        .unwrap()
    }

    /// A member on a clock the test moves whose request has two dials under way, each waiting at the card's one living session for the end the test gives it.
    struct DialedTwice {
        clock: StandingClock,
        called_at: tokio::time::Instant,
        request: OneRequest,
        asking: tokio::task::JoinHandle<Result<(), DirectError>>,
        client: Arc<DirectClient>,
        member: NodeEndpoint,
        session: NodeEndpoint,
        server: ScriptedServer,
    }

    impl DialedTwice {
        /// The request to the card of a client that holds a later session of it or does not, with its two dials in the order begun, the second begun as the last connection on the first one's path closed for a gone process and gone to the address beside the session's too.
        async fn by(
            request: OneRequest,
            a_later_session_is_held: bool,
            beside_the_session: Option<iroh::EndpointAddr>,
        ) -> (Self, [iroh::endpoint::Incoming; 2]) {
            let clock = StandingClock::standing_now();
            let register = HeldConnections::new(clock.monotonic(), dropping_transport());
            let member = bind_node_holding(SERVER_SEED, register.clone()).await;
            let session = bind_node(CLIENT_SEED).await;
            let mut known = session.endpoint().addr();
            member.replace_address(known.clone());
            let (earlier, _earlier_at_the_session) =
                dialed_and_accepted(&member, &session, DIRECT_ALPN).await;
            found_within(
                REGISTER_FOLLOWS_WITHIN,
                "the earlier connection on the selected path",
                async || {
                    held_on_a_selected_path(&register, card_of(CLIENT_SEED), &earlier).then_some(())
                },
            )
            .await
            .or_fail_the_test();
            known.addrs.extend(
                beside_the_session
                    .into_iter()
                    .flat_map(|beside| beside.addrs),
            );
            member.replace_address(known);
            let client = Arc::new(DirectClient::new(
                member.endpoint().clone(),
                keys(),
                ClientTimeouts::SPEC,
                register.clone(),
            ));
            let called_at = clock.now();
            let asking = tokio::spawn({
                let client = client.clone();
                let card = session.endpoint().id();
                async move { request.put_to(card, &client, a_later_session_is_held).await }
            });
            let begun_first = dial_reaching(&session, &member).await;
            close_for_a_gone_process(&register, &earlier);
            let begun_second = dial_reaching(&session, &member).await;
            let dialed = Self {
                clock,
                called_at,
                request,
                asking,
                client,
                member,
                session,
                server: ScriptedServer::following(vec![request.answer()]),
            };
            (dialed, [begun_first, begun_second])
        }

        /// Lets the dial in, whose request the session answers.
        fn let_in(&self, dial: iroh::endpoint::Incoming) {
            let server = self.server.clone();
            tokio::spawn(async move {
                if let Ok(connection) = dial.await {
                    server.accept(connection).await.unwrap();
                }
            });
        }

        /// Has the first pause after a refused dial pass.
        async fn the_pause_passes(&self) {
            let pause = Duration::from_millis(BUILT_GROWING_PAUSES_MS[0]);
            self.clock
                .asked_to_wake(
                    "the pause after a refused dial",
                    later_by(self.clock.now(), pause),
                )
                .await;
            self.clock.move_forward(pause);
        }

        /// The dial begun once the first pause after a refused one has passed.
        async fn next_dial(&self) -> iroh::endpoint::Incoming {
            self.the_pause_passes().await;
            dial_reaching(&self.session, &self.member).await
        }

        /// What the request ends with, and how many of its tries the session took.
        async fn answered(self) -> Answered {
            let answered = answered_within(
                DIRECT_ANSWER_WAIT,
                "end of a request with two dials",
                self.asking,
            )
            .await
            .or_fail_the_test()
            .unwrap();
            (answered, self.server.streams_taken())
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_request_whose_second_dial_a_stranger_answers_is_answered_over_its_first() {
        for request in OneRequest::EVERY {
            let stranger = bind_node(ANOTHER_SEED).await;
            let (dialed, [begun_first, _begun_second]) =
                DialedTwice::by(request, false, Some(stranger.endpoint().addr())).await;
            let turned_from_the_stranger = answered_within(
                DIAL_ARRIVES_WITHIN,
                "end of the dial at the stranger",
                dial_reaching(&stranger, &dialed.member).await.into_future(),
            )
            .await
            .or_fail_the_test();
            assert!(turned_from_the_stranger.is_err(), "{request:?}");

            dialed.let_in(begun_first);
            let answered = dialed.answered().await;

            assert_eq!(answered, ANSWERED, "{request:?}");
        }
    }

    /// What happens to a request while its two dials are under way.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Happens {
        FirstLetIn,
        FirstRefused,
        SecondLetIn,
        SecondRefused,
        NextBegins,
        NextBeginsAtOnce,
        NextLetIn,
        TimeOver,
        WoundDown,
        EndpointClosed,
        PausePasses,
    }

    /// The events of a request with two dials, in their order.
    type Order = &'static [Happens];
    /// What a request ends with, and how many of its tries the session took.
    type Answered = (Result<(), DirectError>, usize);

    /// Each order of events with what the request is answered whose two dials meet it.
    async fn answered_after_each(
        request: OneRequest,
        a_later_session_is_held: bool,
        orders: &[(Order, Answered)],
    ) -> Vec<(Order, Answered)> {
        let mut told = Vec::new();
        for (order, _expected) in orders {
            let (dialed, [begun_first, begun_second]) =
                DialedTwice::by(request, a_later_session_is_held, None).await;
            let (mut begun_first, mut begun_second) = (Some(begun_first), Some(begun_second));
            let mut begun_next = None;
            for happens in *order {
                match happens {
                    Happens::FirstLetIn => dialed.let_in(begun_first.take().unwrap()),
                    Happens::FirstRefused => begun_first.take().unwrap().refuse(),
                    Happens::SecondLetIn => dialed.let_in(begun_second.take().unwrap()),
                    Happens::SecondRefused => begun_second.take().unwrap().refuse(),
                    Happens::NextBegins => begun_next = Some(dialed.next_dial().await),
                    Happens::NextBeginsAtOnce => {
                        begun_next = Some(dial_reaching(&dialed.session, &dialed.member).await);
                    }
                    Happens::NextLetIn => dialed.let_in(begun_next.take().unwrap()),
                    Happens::TimeOver => dialed.clock.move_late_past(later_by(
                        dialed.called_at,
                        dialed.request.connection_due_within(),
                    )),
                    Happens::WoundDown => dialed.client.wind_down(),
                    Happens::EndpointClosed => dialed.member.endpoint().close().await,
                    Happens::PausePasses => dialed.the_pause_passes().await,
                }
            }
            told.push((*order, dialed.answered().await));
        }
        told
    }

    const ANSWERED: Answered = (Ok(()), 1);
    const UNREACHABLE: Answered = (Err(DirectError::Unreachable), 0);

    #[tokio::test]
    async fn spec_3_8_a_question_with_two_dials_is_answered_by_the_first_that_connects_and_unreachable_once_both_have_ended_or_its_time_is_over()
     {
        let orders: [(Order, Answered); 15] = [
            (&[Happens::FirstLetIn], ANSWERED),
            (&[Happens::SecondLetIn], ANSWERED),
            (&[Happens::FirstRefused, Happens::SecondLetIn], ANSWERED),
            (&[Happens::SecondRefused, Happens::FirstLetIn], ANSWERED),
            (
                &[Happens::FirstRefused, Happens::SecondRefused],
                UNREACHABLE,
            ),
            (
                &[Happens::SecondRefused, Happens::FirstRefused],
                UNREACHABLE,
            ),
            (&[Happens::FirstRefused, Happens::TimeOver], UNREACHABLE),
            (&[Happens::SecondRefused, Happens::TimeOver], UNREACHABLE),
            (&[Happens::TimeOver], UNREACHABLE),
            (&[Happens::FirstRefused, Happens::WoundDown], UNREACHABLE),
            (&[Happens::SecondRefused, Happens::WoundDown], UNREACHABLE),
            (&[Happens::WoundDown], UNREACHABLE),
            (
                &[Happens::FirstRefused, Happens::EndpointClosed],
                UNREACHABLE,
            ),
            (
                &[Happens::SecondRefused, Happens::EndpointClosed],
                UNREACHABLE,
            ),
            (&[Happens::EndpointClosed], UNREACHABLE),
        ];
        for asked in Asked::EVERY {
            let told = answered_after_each(OneRequest::Question(asked), false, &orders).await;

            assert_eq!(told, orders, "{asked:?}");
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_message_or_a_file_with_two_dials_takes_the_first_that_connects_and_dials_again_past_a_refusal_beside_the_one_that_runs()
     {
        let orders: [(Order, Answered); 19] = [
            (&[Happens::FirstLetIn], ANSWERED),
            (&[Happens::SecondLetIn], ANSWERED),
            (&[Happens::FirstRefused, Happens::SecondLetIn], ANSWERED),
            (&[Happens::SecondRefused, Happens::FirstLetIn], ANSWERED),
            (
                &[
                    Happens::FirstRefused,
                    Happens::SecondRefused,
                    Happens::NextBegins,
                    Happens::NextLetIn,
                ],
                ANSWERED,
            ),
            (
                &[
                    Happens::SecondRefused,
                    Happens::FirstRefused,
                    Happens::NextBegins,
                    Happens::NextLetIn,
                ],
                ANSWERED,
            ),
            (
                &[
                    Happens::FirstRefused,
                    Happens::NextBegins,
                    Happens::NextLetIn,
                ],
                ANSWERED,
            ),
            (
                &[
                    Happens::SecondRefused,
                    Happens::NextBegins,
                    Happens::NextLetIn,
                ],
                ANSWERED,
            ),
            (
                &[
                    Happens::FirstRefused,
                    Happens::NextBegins,
                    Happens::SecondLetIn,
                ],
                ANSWERED,
            ),
            (
                &[
                    Happens::SecondRefused,
                    Happens::NextBegins,
                    Happens::FirstLetIn,
                ],
                ANSWERED,
            ),
            (&[Happens::FirstRefused, Happens::TimeOver], UNREACHABLE),
            (&[Happens::SecondRefused, Happens::TimeOver], UNREACHABLE),
            (&[Happens::TimeOver], UNREACHABLE),
            (&[Happens::FirstRefused, Happens::WoundDown], UNREACHABLE),
            (&[Happens::SecondRefused, Happens::WoundDown], UNREACHABLE),
            (&[Happens::WoundDown], UNREACHABLE),
            (
                &[
                    Happens::FirstRefused,
                    Happens::EndpointClosed,
                    Happens::PausePasses,
                ],
                UNREACHABLE,
            ),
            (
                &[
                    Happens::SecondRefused,
                    Happens::EndpointClosed,
                    Happens::PausePasses,
                ],
                UNREACHABLE,
            ),
            (
                &[Happens::EndpointClosed, Happens::PausePasses],
                UNREACHABLE,
            ),
        ];
        for request in [OneRequest::Message, OneRequest::File] {
            let told = answered_after_each(request, false, &orders).await;

            assert_eq!(told, orders, "{request:?}");
        }
    }

    /// The orders in which a leaving session refuses one of a question's two dials while a later one is held, with what the question is answered.
    const ORDERS_PAST_A_LEAVING_SESSION: [(Order, Answered); 12] = [
        (
            &[
                Happens::FirstRefused,
                Happens::NextBeginsAtOnce,
                Happens::NextLetIn,
            ],
            ANSWERED,
        ),
        (
            &[
                Happens::FirstRefused,
                Happens::NextBeginsAtOnce,
                Happens::SecondLetIn,
            ],
            ANSWERED,
        ),
        (
            &[
                Happens::FirstRefused,
                Happens::NextBeginsAtOnce,
                Happens::SecondRefused,
                Happens::NextBegins,
                Happens::NextLetIn,
            ],
            ANSWERED,
        ),
        (
            &[
                Happens::FirstRefused,
                Happens::NextBeginsAtOnce,
                Happens::TimeOver,
            ],
            UNREACHABLE,
        ),
        (
            &[
                Happens::FirstRefused,
                Happens::NextBeginsAtOnce,
                Happens::WoundDown,
            ],
            UNREACHABLE,
        ),
        (
            &[
                Happens::FirstRefused,
                Happens::NextBeginsAtOnce,
                Happens::EndpointClosed,
                Happens::PausePasses,
            ],
            UNREACHABLE,
        ),
        (
            &[
                Happens::SecondRefused,
                Happens::NextBeginsAtOnce,
                Happens::NextLetIn,
            ],
            ANSWERED,
        ),
        (
            &[
                Happens::SecondRefused,
                Happens::NextBeginsAtOnce,
                Happens::FirstLetIn,
            ],
            ANSWERED,
        ),
        (
            &[
                Happens::SecondRefused,
                Happens::NextBeginsAtOnce,
                Happens::FirstRefused,
                Happens::NextBegins,
                Happens::NextLetIn,
            ],
            ANSWERED,
        ),
        (
            &[
                Happens::SecondRefused,
                Happens::NextBeginsAtOnce,
                Happens::TimeOver,
            ],
            UNREACHABLE,
        ),
        (
            &[
                Happens::SecondRefused,
                Happens::NextBeginsAtOnce,
                Happens::WoundDown,
            ],
            UNREACHABLE,
        ),
        (
            &[
                Happens::SecondRefused,
                Happens::NextBeginsAtOnce,
                Happens::EndpointClosed,
                Happens::PausePasses,
            ],
            UNREACHABLE,
        ),
    ];

    #[tokio::test]
    async fn doubled_key_decision_11_a_question_one_of_whose_dials_a_leaving_session_refuses_goes_on_to_the_later_one_beside_the_other()
     {
        for asked in Asked::EVERY {
            let told = answered_after_each(
                OneRequest::Question(asked),
                true,
                &ORDERS_PAST_A_LEAVING_SESSION,
            )
            .await;

            assert_eq!(told, ORDERS_PAST_A_LEAVING_SESSION, "{asked:?}");
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_request_whose_dial_went_to_a_killed_process_reaches_the_next_one_once_the_killed_ones_connection_times_out()
     {
        for request in OneRequest::EVERY {
            let (server, next_process, _serving) =
                next_process_of_the_card(vec![request.answer()]).await;
            let put = DialedToAVanishedProcess::beside(
                HoldingTheVanished::one_connection_that_times_out().await,
                next_process,
                |client, card| async move { request.put_to(card, &client, false).await },
            )
            .await;

            let answered = put.answered().await;

            assert_eq!(answered, Ok(()), "{request:?}");
            assert_eq!(server.streams_taken(), 1, "{request:?}");
        }
    }

    /// A member's dial that waits at the card's one living session, on the path of a connection to that session that still stands.
    struct DialOnThePathOfAConnection {
        register: HeldConnections,
        client: DirectClient,
        member: NodeEndpoint,
        session: NodeEndpoint,
        earlier: Connection,
        earlier_at_the_session: Connection,
        begun_first: iroh::endpoint::Incoming,
        dialing: tokio::task::JoinHandle<Result<Connection, iroh::endpoint::ConnectError>>,
    }

    impl DialOnThePathOfAConnection {
        /// The dial, once its first flight has reached the session.
        async fn begun() -> Self {
            let register = unrecorded_register();
            let member = bind_node_holding(SERVER_SEED, register.clone()).await;
            let session = bind_node(CLIENT_SEED).await;
            member.replace_address(session.endpoint().addr());
            let (earlier, earlier_at_the_session) =
                dialed_and_accepted(&member, &session, DIRECT_ALPN).await;
            found_within(
                REGISTER_FOLLOWS_WITHIN,
                "the earlier connection on the selected path",
                async || {
                    held_on_a_selected_path(&register, card_of(CLIENT_SEED), &earlier).then_some(())
                },
            )
            .await
            .or_fail_the_test();
            let client = DirectClient::new(
                member.endpoint().clone(),
                keys(),
                ClientTimeouts::SPEC,
                register.clone(),
            );
            let dialing = tokio::spawn({
                let endpoint = member.endpoint().clone();
                let card = session.endpoint().id();
                async move { endpoint.connect(card, DIRECT_ALPN).await }
            });
            let begun_first = dial_reaching(&session, &member).await;
            Self {
                register,
                client,
                member,
                session,
                earlier,
                earlier_at_the_session,
                begun_first,
                dialing,
            }
        }

        /// Tells why this side is about to end the connection.
        fn tells(&self, why: EndedFor) {
            self.register.say_the_end_of(&self.earlier, why);
        }

        /// Closes the connection at this side.
        fn closes(&self) {
            self.earlier.close(VarInt::from_u32(0), b"");
        }

        /// Closes the connection at the session.
        fn closes_at_the_session(&self) {
            self.earlier_at_the_session.close(VarInt::from_u32(0), b"");
        }
    }

    /// What this side can have said of a connection that still stands.
    const SAID_OF_ONE_THAT_STANDS: [Option<EndedFor>; 7] = [
        None,
        Some(EndedFor::FailedRequest),
        Some(EndedFor::EndedProbe),
        Some(EndedFor::CardsWord),
        Some(EndedFor::Rebind),
        Some(EndedFor::Stop),
        Some(EndedFor::LaterSession),
    ];

    #[tokio::test]
    async fn spec_3_10_a_message_is_dialed_anew_once_the_connection_on_its_path_times_out_whatever_this_side_said_of_it()
     {
        for said in SAID_OF_ONE_THAT_STANDS {
            let (server, next_process, _serving) =
                next_process_of_the_card(vec![OneRequest::Message.answer()]).await;
            let put = DialedToAVanishedProcess::beside(
                HoldingTheVanished::one_connection_that_times_out().await,
                next_process,
                |client, card| async move {
                    OneRequest::Message.put_to(card, &client, false).await
                },
            )
            .await;
            if let Some(why) = said {
                put.register.say_the_end_of(
                    &connection_held_of(&put.register, card_of(CLIENT_SEED)),
                    why,
                );
            }

            let answered = put.answered().await;

            assert_eq!(answered, Ok(()), "{said:?}");
            assert_eq!(server.streams_taken(), 1, "{said:?}");
        }
    }

    /// How the connection on a dial's path ends.
    type Ending = fn(&DialOnThePathOfAConnection);

    #[tokio::test]
    async fn spec_3_8_a_dial_is_begun_anew_at_every_end_of_the_connection_on_its_path_but_one_for_a_reason_of_this_sides_own()
     {
        let by_the_peer = SAID_OF_ONE_THAT_STANDS.map(|said| {
            let ending: Ending = DialOnThePathOfAConnection::closes_at_the_session;
            ("its peer", said, ending)
        });
        let by_this_side = [
            None,
            Some(EndedFor::GoneProcess),
            Some(EndedFor::FailedRequest),
            Some(EndedFor::EndedProbe),
        ]
        .map(|said| {
            let ending: Ending = DialOnThePathOfAConnection::closes;
            ("this side", said, ending)
        });
        for (ended_by, said, end) in by_the_peer.into_iter().chain(by_this_side) {
            let under_way = DialOnThePathOfAConnection::begun().await;
            if let Some(why) = said {
                under_way.tells(why);
            }

            end(&under_way);

            let begun_anew = answered_within(
                DIAL_ARRIVES_WITHIN,
                &format!("dial begun anew at an end by {ended_by}, {said:?} said"),
                under_way
                    .session
                    .endpoint()
                    .next_dial_from(&under_way.member.endpoint().sockets_dialed_from()),
            )
            .await
            .or_fail_the_test();
            assert!(begun_anew.is_some(), "{ended_by}, {said:?}");
        }
    }

    #[tokio::test]
    async fn spec_3_8_the_last_reason_said_of_an_end_counts_but_after_a_gone_process_or_the_whole_endpoint()
     {
        const EVERY_REASON: [EndedFor; 7] = [
            EndedFor::GoneProcess,
            EndedFor::FailedRequest,
            EndedFor::EndedProbe,
            EndedFor::CardsWord,
            EndedFor::Rebind,
            EndedFor::Stop,
            EndedFor::LaterSession,
        ];
        let register = unrecorded_register();
        let member = bind_node_holding(SERVER_SEED, register.clone()).await;
        let session = bind_node(CLIENT_SEED).await;
        member.replace_address(session.endpoint().addr());
        let says = |connection: &Connection, why| {
            if why == EndedFor::GoneProcess {
                close_for_a_gone_process(&register, connection);
            } else {
                register.say_the_end_of(connection, why);
            }
        };
        for (first, stays) in [
            (EndedFor::GoneProcess, true),
            (EndedFor::FailedRequest, false),
            (EndedFor::EndedProbe, false),
            (EndedFor::CardsWord, false),
            (EndedFor::Rebind, true),
            (EndedFor::Stop, true),
            (EndedFor::LaterSession, true),
        ] {
            for later in EVERY_REASON {
                let (connection, _at_the_session) =
                    dialed_and_accepted(&member, &session, DIRECT_ALPN).await;
                let end = register.end_of(&connection);

                says(&connection, first);
                says(&connection, later);

                let expected = if stays { first } else { later };
                assert_eq!(end.told(), Some(expected), "{first:?}, then {later:?}");
            }
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_dial_is_not_begun_anew_where_its_cards_word_a_rebind_a_stop_or_a_later_session_ends_the_connection_on_its_path()
     {
        let endings: [(&str, Ending); 4] = [
            ("its card's word", |under_way| {
                under_way.tells(EndedFor::CardsWord);
                under_way.closes();
            }),
            ("a rebind", |under_way| {
                under_way.client.begin_rebind();
                under_way.closes();
            }),
            ("a stop", |under_way| {
                under_way.client.drop_all_held_connections(EndedFor::Stop);
                under_way.closes();
            }),
            ("a later session", |under_way| {
                under_way
                    .client
                    .drop_all_held_connections(EndedFor::LaterSession);
                under_way.closes();
            }),
        ];
        for (ended_by, end) in endings {
            let under_way = DialOnThePathOfAConnection::begun().await;
            end(&under_way);
            found_within(
                REGISTER_FOLLOWS_WITHIN,
                "register without the ended connection",
                async || {
                    connections_open_with(&under_way.register, card_of(CLIENT_SEED))
                        .is_empty()
                        .then_some(())
                },
            )
            .await
            .or_fail_the_test();

            let _next_of_the_test = tokio::spawn({
                let endpoint = under_way.member.endpoint().clone();
                let card = under_way.session.endpoint().id();
                async move { endpoint.connect(card, GOSSIP_ALPN).await }
            });
            let mut next = dial_reaching(&under_way.session, &under_way.member)
                .await
                .accept()
                .unwrap();

            assert_eq!(next.alpn().await.unwrap(), GOSSIP_ALPN, "{ended_by}");
            assert!(!under_way.dialing.is_finished(), "{ended_by}");
            drop(under_way.begun_first);
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_dial_is_begun_anew_where_one_connection_on_its_path_ended_for_a_reason_of_this_sides_own_and_another_did_not()
     {
        let (server, next_process, _serving) =
            next_process_of_the_card(vec![OneRequest::Message.answer()]).await;
        let sent = DialedToAVanishedProcess::beside(
            HoldingTheVanished::connections(DIRECT_ALPN, 2).await,
            next_process,
            |client, card| async move { OneRequest::Message.put_to(card, &client, false).await },
        )
        .await;
        let of_the_vanished = connections_open_with(&sent.register, card_of(CLIENT_SEED));
        let [for_a_rebind, for_a_gone_process] = of_the_vanished.as_slice() else {
            panic!("the member holds {of_the_vanished:?}");
        };

        close_for_a_gone_process(&sent.register, for_a_gone_process);
        sent.register.say_the_end_of(for_a_rebind, EndedFor::Rebind);
        for_a_rebind.close(VarInt::from_u32(0), b"");
        let answered = sent.answered().await;

        assert_eq!(answered, Ok(()));
        assert_eq!(server.streams_taken(), 1);
    }

    /// A member on a clock the test moves, whose client reaches the client card's one living session.
    struct MemberOfOneSession {
        clock: StandingClock,
        register: HeldConnections,
        client: Arc<DirectClient>,
        member: NodeEndpoint,
        session: NodeEndpoint,
    }

    impl MemberOfOneSession {
        async fn bound() -> Self {
            let clock = StandingClock::standing_now();
            let register = HeldConnections::new(clock.monotonic(), dropping_transport());
            let member = bind_node_holding(SERVER_SEED, register.clone()).await;
            let session = bind_node(CLIENT_SEED).await;
            member.replace_address(session.endpoint().addr());
            let client = Arc::new(DirectClient::new(
                member.endpoint().clone(),
                keys(),
                ClientTimeouts::SPEC,
                register.clone(),
            ));
            Self {
                clock,
                register,
                client,
                member,
                session,
            }
        }

        /// The member's request to the session, begun now.
        fn put(&self, request: OneRequest) -> tokio::task::JoinHandle<Result<(), DirectError>> {
            let client = self.client.clone();
            let card = self.session.endpoint().id();
            tokio::spawn(async move { request.put_to(card, &client, false).await })
        }

        /// A request under way over the one connection of the member, once the session has taken its stream, which it meets as scripted.
        async fn under_way(
            &self,
            request: OneRequest,
            script: StreamScript,
        ) -> tokio::task::JoinHandle<Result<(), DirectError>> {
            let server = ScriptedServer::following(vec![script]);
            let under_way = self.put(request);
            let dialed = dial_reaching(&self.session, &self.member)
                .await
                .await
                .unwrap();
            tokio::spawn(server.clone().serving(dialed));
            streams_taken_by(&server, 1).await;
            found_within(
                REGISTER_FOLLOWS_WITHIN,
                "the request's connection on the selected path",
                async || {
                    let held = connections_open_with(&self.register, card_of(CLIENT_SEED)).pop()?;
                    held_on_a_selected_path(&self.register, card_of(CLIENT_SEED), &held)
                        .then_some(())
                },
            )
            .await
            .or_fail_the_test();
            under_way
        }

        /// Has the client say, by the call the program makes, why every connection it holds is about to end.
        async fn says(&self, why: SaidOfEach) {
            match why {
                SaidOfEach::CardsWord => {
                    self.register.close_silent_of(card_of(CLIENT_SEED));
                    self.client
                        .drop_connection_held_or_dialed(self.session.endpoint().id())
                        .await;
                }
                SaidOfEach::Rebind => self.client.begin_rebind(),
                SaidOfEach::Stop => self.client.drop_all_held_connections(EndedFor::Stop),
                SaidOfEach::LaterSession => self
                    .client
                    .drop_all_held_connections(EndedFor::LaterSession),
            }
        }
    }

    /// What this side can say of its connections while requests over them are under way.
    #[derive(Debug, Clone, Copy)]
    enum SaidOfEach {
        CardsWord,
        Rebind,
        Stop,
        LaterSession,
    }

    #[tokio::test]
    async fn spec_3_10_a_request_dialed_beside_one_let_go_of_at_a_cards_word_is_dialed_anew_once_that_one_fails()
     {
        for request in OneRequest::EVERY {
            let one = MemberOfOneSession::bound().await;
            let unanswered = one
                .under_way(OneRequest::Message, StreamScript::Silent)
                .await;
            let fails_at = later_by(one.clock.now(), SPEC_ACK_TIMEOUT);
            one.says(SaidOfEach::CardsWord).await;
            one.clock
                .move_forward(SPEC_ACK_TIMEOUT.saturating_sub(REFUSED_BEFORE_DUE));
            let called_at = one.clock.now();
            let asking = one.put(request);
            let _begun_first = dial_reaching(&one.session, &one.member).await;

            one.clock.move_late_past(fails_at);
            let unanswered = answered_within(
                DIRECT_ANSWER_WAIT,
                "end of the request let go of",
                unanswered,
            )
            .await
            .or_fail_the_test()
            .unwrap();
            let begun_second = dial_reaching(&one.session, &one.member).await;
            let dialed = DialedTwice {
                clock: one.clock,
                called_at,
                request,
                asking,
                client: one.client,
                member: one.member,
                session: one.session,
                server: ScriptedServer::following(vec![request.answer()]),
            };
            dialed.let_in(begun_second);
            let answered = dialed.answered().await;

            assert_eq!(unanswered, Err(DirectError::Timeout), "{request:?}");
            assert_eq!(answered, ANSWERED, "{request:?}");
        }
    }

    #[tokio::test]
    async fn spec_3_8_the_register_is_told_why_the_client_lets_go_of_a_connection() {
        let refused = |told| StreamScript::ResetOnceTold(told);
        let introduced = |told| StreamScript::ReplyOnceTold(told, Asked::Introduce.sealed_answer());
        let probed = |told| StreamScript::ReplyOnceTold(told, Asked::Probe.sealed_answer());
        let requests: [(Asked, OnceTold, Option<SaidOfEach>, Option<EndedFor>); 11] = [
            (
                Asked::Introduce,
                refused,
                None,
                Some(EndedFor::FailedRequest),
            ),
            (Asked::Introduce, introduced, None, None),
            (Asked::Probe, probed, None, Some(EndedFor::EndedProbe)),
            (
                Asked::Introduce,
                refused,
                Some(SaidOfEach::CardsWord),
                Some(EndedFor::FailedRequest),
            ),
            (
                Asked::Introduce,
                introduced,
                Some(SaidOfEach::CardsWord),
                Some(EndedFor::CardsWord),
            ),
            (
                Asked::Probe,
                probed,
                Some(SaidOfEach::CardsWord),
                Some(EndedFor::CardsWord),
            ),
            (
                Asked::Introduce,
                refused,
                Some(SaidOfEach::Rebind),
                Some(EndedFor::Rebind),
            ),
            (
                Asked::Probe,
                probed,
                Some(SaidOfEach::Rebind),
                Some(EndedFor::Rebind),
            ),
            (
                Asked::Introduce,
                refused,
                Some(SaidOfEach::Stop),
                Some(EndedFor::Stop),
            ),
            (
                Asked::Introduce,
                introduced,
                Some(SaidOfEach::Stop),
                Some(EndedFor::Stop),
            ),
            (
                Asked::Introduce,
                refused,
                Some(SaidOfEach::LaterSession),
                Some(EndedFor::LaterSession),
            ),
        ];
        let mut told = Vec::new();
        for (asked, ends, meanwhile, _expected) in requests {
            let one = MemberOfOneSession::bound().await;
            let ends_now = Arc::new(tokio::sync::Notify::new());
            let under_way = one
                .under_way(OneRequest::Question(asked), ends(Arc::clone(&ends_now)))
                .await;
            let end = one
                .register
                .end_of(&connection_held_of(&one.register, card_of(CLIENT_SEED)));
            if let Some(why) = meanwhile {
                one.says(why).await;
            }

            ends_now.notify_one();
            drop(
                answered_within(DIRECT_ANSWER_WAIT, "end of the question", under_way)
                    .await
                    .or_fail_the_test()
                    .unwrap(),
            );

            told.push(end.told());
        }

        assert_eq!(told, requests.map(|(_, _, _, expected)| expected));
    }

    /// How a session meets a question once the test tells it.
    type OnceTold = fn(Arc<tokio::sync::Notify>) -> StreamScript;
}
