use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use iroh::address_lookup::{AddressLookup, Error as AddressLookupError, Item, MemoryLookup};
use iroh::endpoint::{
    Builder, ConnectError, ConnectingError, Connection, ConnectionError, QuicTransportConfig,
    QuicTransportConfigBuilder, RelayStatus, Side, TransportErrorCode, VarInt, presets,
};
use iroh::metrics::SocketMetrics;
use iroh::protocol::{Router, RouterBuilder};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayConfig, RelayMap, RelayMode, RelayUrl, SecretKey,
    TransportAddr, Watcher,
};
use iroh_gossip::ALPN as GOSSIP_ALPN;
use iroh_gossip::Gossip;
use tokio::task::JoinError;

use super::direct::{ClientTimeouts, HeldConnections, SUPERSEDED_CONNECTION_CLOSE_REASON};
use super::gate::{
    FillGateNonce, GATE_REFUSAL_REASON, GateNonce, NetworkSecretGate, ReportGateClosing,
};
use super::placement::{
    AnnouncedAddresses, ChosenPlacement, EndpointNotBound, EndpointPlacement, PortsHad,
    bind_on_loopback,
};
use super::session_finder::SessionFinder;
use super::way_to_relays::{WayOut, WayToRelays, WebProxy};
use crate::clock::{MonotonicClock, MonotonicTime, before_deadline, later_by, paused_for};
use crate::crypto::GateKey;
use crate::event::{RunRecord, ShortId, TransportEvent};
use crate::stream_items::{BoxStream, FuturesUnordered, StreamExt};
use crate::trace::LocationSalt;
use crate::wire::Addr;

pub use super::gate::{GateFailure, GateFailureReason};

pub const DIRECT_ALPN: &[u8] = b"estafette/direct/1";
const QUIC_IDLE_TIMEOUT_MILLIS: VarInt = VarInt::from_u32(10_000);
const QUIC_KEEP_ALIVES_PER_IDLE_TIMEOUT: u64 = 20;
pub const QUIC_KEEP_ALIVE_INTERVAL: Duration = Duration::from_millis(
    QUIC_IDLE_TIMEOUT_MILLIS.into_inner() / QUIC_KEEP_ALIVES_PER_IDLE_TIMEOUT,
);
const LOCATION_HASH_BYTES: usize = 8;
/// The longest a router's shutdown or an endpoint's close is awaited, which is also the departure wait: the longest wait at exit the limits table names.
pub(crate) const SHUTDOWN_BOUND: Duration = Duration::from_millis(5000);
/// The longest the close of an endpoint being let go is awaited where the next one takes any port, time for the peers that still answer; a router that shut down has closed it already.
const LAST_CLOSE_WAIT: Duration = Duration::from_millis(500);

/// How long the first dial that did not reach its card is followed by none, each later one twice as long as the one before.
const FIRST_PAUSE_BETWEEN_DIALS: Duration = Duration::from_millis(20);
/// The longest a dial that did not reach its card is followed by none, so a session that reaches this one meanwhile is dialed soon after.
const LONGEST_PAUSE_BETWEEN_DIALS: Duration = Duration::from_millis(320);

/// The pauses between the dials of one card made again, each twice as long as the one before up to the longest.
pub(crate) struct DialPauses {
    next: Duration,
}

impl Default for DialPauses {
    fn default() -> Self {
        Self {
            next: FIRST_PAUSE_BETWEEN_DIALS,
        }
    }
}

impl DialPauses {
    /// How long the next pause lasts.
    pub(crate) fn next(&mut self) -> Duration {
        let pause = self.next;
        self.next = pause.saturating_add(pause).min(LONGEST_PAUSE_BETWEEN_DIALS);
        pause
    }
}

/// How long a look for a card's session goes on, whoever began it: as long as a send may take to connect, so no send outlasts its look.
const LOOK_LASTS: Duration = ClientTimeouts::SPEC.connect;

/// A dial under way.
type Dial<'dials> = Pin<Box<dyn Future<Output = Result<Connection, ConnectError>> + Send + 'dials>>;

/// The dials of one address under one ALPN that run beside each other, of which the end of one never ends another and the first that connects is used.
pub(crate) struct Dials<'dials> {
    endpoint: &'dials BoundEndpoint,
    target: EndpointAddr,
    alpn: &'dials [u8],
    running: FuturesUnordered<Dial<'dials>>,
}

impl Dials<'_> {
    /// Dials the card beside the dials that run; on an endpoint with no other way to look for the card's session it dials again after each answer that is not that session for as long as it is awaited, so the caller bounds it; none once the last dial has failed and none is made again.
    pub(crate) async fn going_on(&mut self, clock: &MonotonicClock) -> Option<Connection> {
        if self.endpoint.session_finder.is_some() {
            self.one_more(|_| false).await.ok()
        } else {
            self.past_refusals(clock).await
        }
    }

    /// Dials the address beside the dials that run, and again after a growing pause each time an answer ends a handshake, as another key's or a leaving session's does, for as long as it is awaited, while those that still run go on; none once the last dial has failed any other way.
    async fn past_refusals(&mut self, clock: &MonotonicClock) -> Option<Connection> {
        let mut pauses = DialPauses::default();
        loop {
            match self.one_more(is_a_handshake_ended_by_an_answer).await {
                Ok(connection) => return Some(connection),
                Err(failure) if is_a_handshake_ended_by_an_answer(&failure) => {
                    tokio::select! {
                        biased;
                        connection = self.connected() => return Some(connection),
                        () = paused_for(&**clock, pauses.next()) => {}
                    }
                }
                Err(_unanswered) => return None,
            }
        }
    }

    /// Dials the address beside the dials that run, and once more when iroh has left the path that dial went to for a gone process before any was answered, since iroh repeats a dial's flights ever more rarely and sends a new one by another path at once; the first that connects is returned.
    ///
    /// # Errors
    /// The iroh connect error the closure waits for no other dial after, or else that of the dial that ended last.
    pub(crate) async fn one_more(
        &mut self,
        mut ends_the_wait: impl FnMut(&ConnectError) -> bool,
    ) -> Result<Connection, ConnectError> {
        let path_left = self
            .endpoint
            .connections
            .path_left_by_a_gone_process_of(self.target.id.into());
        self.begin();
        tokio::select! {
            biased;
            ended = self.ended(&mut ends_the_wait) => return ended,
            () = path_left => self.begin(),
        }
        self.ended(&mut ends_the_wait).await
    }

    /// Begins a dial beside those that run.
    fn begin(&mut self) {
        let endpoint = self.endpoint;
        self.running.push(Box::pin(
            endpoint.iroh.connect(self.target.clone(), self.alpn),
        ));
    }

    /// What the dials that run end with: the first that connects, or the failure the closure waits for no other after, or else the last one's; never ends where none runs.
    async fn ended(
        &mut self,
        mut ends_the_wait: impl FnMut(&ConnectError) -> bool,
    ) -> Result<Connection, ConnectError> {
        while let Some(ended) = self.running.next().await {
            match ended {
                Err(ref failure) if !ends_the_wait(failure) && !self.running.is_empty() => {}
                Ok(_) | Err(_) => return ended,
            }
        }
        std::future::pending().await
    }

    /// The first of the dials that run to connect; never ends where none does.
    async fn connected(&mut self) -> Connection {
        while let Some(ended) = self.running.next().await {
            if let Ok(connection) = ended {
                return connection;
            }
        }
        std::future::pending().await
    }
}

/// What binding a node's endpoint yields, which every command that binds one awaits.
pub(crate) type EndpointBinding =
    Pin<Box<dyn Future<Output = Result<NodeEndpoint, EndpointNotBound>> + Send>>;

/// The node's iroh endpoint, gated on the network secret for every gossip connection, with everything a rebind binds the next one with.
pub struct NodeEndpoint {
    endpoint: BoundEndpoint,
    binding: Binding,
}

/// What every endpoint of the node is bound with, kept across rebinds: the card key, where it is placed, the ports the last one had unless its user chose one or it is on loopback alone, the address lookup the node feeds, the relay map it holds the relays in use in, the way to the relays, and the gate's key, nonce source, closing sink and connection register, the source and the sink shared with each gate a rebind builds.
#[derive(Clone)]
pub(crate) struct Binding {
    secret_key: SecretKey,
    placement: EndpointPlacement,
    ports_had: PortsHad,
    address_lookup: MemoryLookup,
    relay_map: RelayMap,
    way_to_relays: Arc<WayToRelays>,
    gate_key: GateKey,
    fill_nonce: FillGateNonce,
    report_gate_closing: ReportGateClosing,
    connections: HeldConnections,
}

impl NodeEndpoint {
    /// Binds an endpoint under the key where the placement says, with the relays of the way out and going out to them that way, the fed lookup and the relays of the known hosts as its only address sources, and the network secret gate on every gossip connection, which hands each closing reason to the sink and holds every connection it lets through in the register.
    ///
    /// # Errors
    /// `EndpointNotBound` when another process holds the chosen port or no socket can be bound.
    pub async fn bind(
        secret_key: SecretKey,
        gate_key: GateKey,
        way_out: WayOut,
        fill_nonce: impl Fn(&mut GateNonce) + Send + Sync + 'static,
        report_gate_closing: impl Fn(GateFailure) + Send + Sync + 'static,
        connections: HeldConnections,
        placement: EndpointPlacement,
    ) -> Result<Self, EndpointNotBound> {
        let known_relays: BTreeSet<RelayUrl> = way_out.relays.into_iter().collect();
        Binding {
            secret_key,
            placement,
            ports_had: PortsHad::default(),
            address_lookup: MemoryLookup::new(),
            relay_map: known_relays.iter().cloned().collect(),
            way_to_relays: way_out.way_to_relays,
            gate_key,
            fill_nonce: Arc::new(fill_nonce),
            report_gate_closing: Arc::new(report_gate_closing),
            connections,
        }
        .bind(&known_relays)
        .await
    }

    /// Closes the endpoint, a no-op when a router's shutdown has closed it already, giving it up when the close outlasts the last close wait, and lets its sockets go once no one else holds it, keeping what the next one is bound with (spec 3.8, Rebind).
    pub(crate) async fn released(self) -> Binding {
        let ports_had = PortsHad::of(&self.endpoint.iroh.bound_sockets());
        let_go(self.endpoint.iroh).await;
        Binding {
            ports_had: self.binding.placement.lets_a_rebind_keep(ports_had),
            ..self.binding
        }
    }

    /// The longest the close of this endpoint is awaited before its process binds one for another node: long enough for an unanswered dial to end where its user chose the port, which the next one needs too, and no longer than any endpoint's last close where the next one takes any port.
    pub(crate) const fn close_wait_before_another(&self) -> Duration {
        match &self.binding.placement {
            EndpointPlacement::OnEveryAddress(chosen) if chosen.udp_port.is_some() => {
                SHUTDOWN_BOUND
            }
            EndpointPlacement::OnEveryAddress(_) | EndpointPlacement::OnLoopbackAlone => {
                LAST_CLOSE_WAIT
            }
        }
    }

    /// The register holding every connection this endpoint and each endpoint it rebinds to lets through, of any protocol, dialed or accepted.
    #[must_use]
    pub(crate) fn held_connections(&self) -> HeldConnections {
        self.binding.connections.clone()
    }

    /// Records each home relay's connection status, as the node reads it.
    pub(crate) fn record_home_relays(&self, statuses: &[RelayStatus]) {
        for status in statuses {
            self.record(|transport| TransportEvent::HomeRelay {
                location: transport.locate(&TransportAddr::Relay(status.url().clone())),
                connected: status.is_connected(),
            });
        }
    }

    /// Hands the transport event, built against the transport record, to the record the endpoint's register holds.
    pub(crate) fn record<Recorded: Into<crate::event::Event>>(
        &self,
        event: impl FnOnce(&TransportRecord) -> Recorded,
    ) {
        self.binding.connections.record(event);
    }

    /// The bound endpoint the gossip layer and the direct protocol run on, which offers no relay edit of its own.
    #[must_use]
    pub const fn endpoint(&self) -> &BoundEndpoint {
        &self.endpoint
    }

    /// Replaces, never merges, the fed entry of the address's card; a dial by card id goes there, and to the relays of the known hosts too where it names none.
    pub fn replace_address(&self, address: EndpointAddr) {
        self.binding.address_lookup.set_endpoint_info(address);
    }

    /// The address the lookup holds for the node, if any.
    #[must_use]
    pub(crate) fn address_of(&self, id: EndpointId) -> Option<EndpointAddr> {
        self.binding
            .address_lookup
            .get_endpoint_info(id)
            .map(EndpointAddr::from)
    }

    /// Whether the endpoint is placed where no other machine can reach it, and so is to go out to no relay.
    pub(crate) const fn is_on_loopback_alone(&self) -> bool {
        match &self.binding.placement {
            EndpointPlacement::OnEveryAddress(_) => false,
            EndpointPlacement::OnLoopbackAlone => true,
        }
    }

    /// Has the relay map hold every known relay in use and no other, a held relay keeping its entry, and recording each edit; one on loopback alone goes out to no relay and holds none.
    pub(crate) async fn hold_relays_in_use(&self, known: &KnownRelays) {
        for (edit, relay) in self.binding.relay_map_edits(known) {
            match edit {
                RelayMapEdit::Added => {
                    let entry = Arc::new(RelayConfig::from(relay.clone()));
                    self.endpoint.iroh.insert_relay(relay, entry).await;
                }
                RelayMapEdit::Removed => {
                    self.endpoint.iroh.remove_relay(&relay).await;
                }
            }
        }
    }

    /// The web proxy a node that knows the relays reaches them through, if any, whether or not the relay map holds each of them still.
    #[must_use]
    pub(crate) fn web_proxy_to(&self, relays: &BTreeSet<RelayUrl>) -> Option<WebProxy> {
        self.binding.way_to_relays.web_proxy_to(relays).cloned()
    }
}

/// A bound iroh endpoint as every caller outside the relay guard sees it: it dials, names itself and carries gossip and routers, and offers no relay edit of its own.
#[derive(Clone)]
pub struct BoundEndpoint {
    iroh: Endpoint,
    announced: AnnouncedAddresses,
    session_finder: Option<SessionFinder>,
    connections: HeldConnections,
}

impl BoundEndpoint {
    /// The endpoint as callers outside the relay guard see it, with the addresses its user has it announce, on loopback alone what finds the sessions of this machine, and the register of every connection its gate lets through.
    const fn of(
        iroh: Endpoint,
        announced: AnnouncedAddresses,
        session_finder: Option<SessionFinder>,
        connections: HeldConnections,
    ) -> Self {
        Self {
            iroh,
            announced,
            session_finder,
            connections,
        }
    }

    /// The id the endpoint is reached by.
    #[must_use]
    pub fn id(&self) -> EndpointId {
        self.iroh.id()
    }

    /// The address the endpoint is reached at now.
    #[must_use]
    pub fn addr(&self) -> EndpointAddr {
        self.iroh.addr()
    }

    /// The direct addresses the endpoint is reached at now, the ones its user has it announce first.
    #[must_use]
    pub(crate) fn direct_addresses(&self) -> Vec<SocketAddr> {
        self.announced.before(self.addr().ip_addrs().copied())
    }

    /// The wire form of the address the endpoint is reached at now, within the caps of spec 3.6, which drop no address its user has it announce.
    #[must_use]
    pub(crate) fn wire_addr(&self) -> Addr {
        Addr::from_endpoint_report(
            self.addr().relay_urls().map(ToString::to_string),
            self.direct_addresses(),
        )
    }

    /// Dials the address under the ALPN, and once more beside that dial when iroh has left the path it went to for a gone process before it was answered; the first of the two that connects is returned, and the end of one never ends the other.
    ///
    /// # Errors
    /// The iroh connect error of the dial that ended last.
    pub async fn connect(
        &self,
        target: impl Into<EndpointAddr>,
        alpn: &[u8],
    ) -> Result<Connection, ConnectError> {
        self.dials_of(target.into(), alpn).one_more(|_| false).await
    }

    /// The dials of the address under the ALPN, none begun yet.
    pub(crate) fn dials_of<'dials>(
        &'dials self,
        target: EndpointAddr,
        alpn: &'dials [u8],
    ) -> Dials<'dials> {
        Dials {
            endpoint: self,
            target,
            alpn,
            running: FuturesUnordered::new(),
        }
    }

    /// Looks for the card's session on this machine and connects to it under the ALPN, dialing the port where the session answers, the only one this endpoint is told of as the card's, asked for once, since asking before each dial was seen to lose more dials; none where no session answers as the card, once the clock reads the look's length past its reading now, or on an endpoint that is not on loopback alone.
    pub(crate) async fn connect_to_session_here(
        &self,
        card: EndpointId,
        alpn: &[u8],
        clock: &MonotonicClock,
    ) -> Option<Connection> {
        let finder = self.session_finder.as_ref()?;
        let look_ends_at = later_by(clock.now(), LOOK_LASTS);
        before_deadline(&**clock, Some(look_ends_at), async {
            let socket = finder.socket_answering_as(card).await?;
            let address = EndpointAddr::from_parts(card, [TransportAddr::Ip(socket)]);
            self.dials_of(address, alpn).past_refusals(clock).await
        })
        .await
        .flatten()
    }

    /// Each change of the endpoint's own address.
    #[must_use]
    pub(crate) fn watch_addr(&self) -> impl Watcher<Value = EndpointAddr> + use<> {
        self.iroh.watch_addr()
    }

    /// Each change of the endpoint's home relays and their connection status.
    #[must_use]
    pub(crate) fn home_relay_status(&self) -> impl Watcher<Value = Vec<RelayStatus>> + use<> {
        self.iroh.home_relay_status()
    }

    /// The counters iroh keeps for the endpoint's socket.
    #[must_use]
    pub(crate) fn socket_metrics(&self) -> &SocketMetrics {
        &self.iroh.metrics().socket
    }

    /// Closes the endpoint and with it every connection it has, which its peers learn at once, giving it up once the clock reads the bound past its reading now.
    pub(crate) async fn close_within(&self, bound: Duration, clock: &dyn MonotonicTime) {
        let deadline = later_by(clock.now(), bound);
        before_deadline(
            clock,
            Some(deadline),
            ending_the_look(self.session_finder.as_ref(), self.iroh.close()),
        )
        .await;
    }

    /// Closes the endpoint, however long that takes, and lets its sockets go, so its ports are free for the next one once nobody else holds it.
    pub(crate) async fn let_go(self) {
        ending_the_look(self.session_finder.as_ref(), self.iroh.close()).await;
        dropped_off_the_runtime(self.iroh).await;
    }

    /// Spawns a gossip instance that runs on this endpoint.
    #[must_use]
    pub fn spawn_gossip(&self) -> Gossip {
        Gossip::builder().spawn(self.iroh.clone())
    }

    /// Starts a router on this endpoint serving the protocols the closure registers.
    #[must_use]
    pub fn start_router(
        &self,
        register_protocols: impl FnOnce(RouterBuilder) -> RouterBuilder,
    ) -> StartedRouter {
        StartedRouter {
            router: register_protocols(Router::builder(self.iroh.clone())).spawn(),
            session_finder: self.session_finder.clone(),
        }
    }
}

/// A router serving protocols on a bound endpoint, which its holder shuts down within a bound and in no other way.
#[cfg_attr(test, derive(Clone))]
pub struct StartedRouter {
    router: Router,
    session_finder: Option<SessionFinder>,
}

/// Why a router's shutdown ended without finishing cleanly.
#[derive(Debug)]
pub enum RouterShutdownFailure {
    /// The router's task failed or was cancelled before it finished shutting down.
    TaskFailed(JoinError),
    /// The shutdown was still running at the bound, so the wait ended and the router's task with it.
    LeftAtItsBound { bound: Duration },
}

impl fmt::Display for RouterShutdownFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TaskFailed(failure) => failure.fmt(formatter),
            Self::LeftAtItsBound { bound } => write!(
                formatter,
                "the shutdown was still running at its bound of {} ms",
                bound.as_millis()
            ),
        }
    }
}

impl RouterShutdownFailure {
    /// The failure of a shutdown still running at the shutdown bound.
    pub(crate) const fn left_at_its_bound() -> Self {
        Self::LeftAtItsBound {
            bound: SHUTDOWN_BOUND,
        }
    }
}

impl StartedRouter {
    /// Shuts the router down, waiting for the shutdown to finish no longer than the shutdown bound and ending the router's task when the bound runs out.
    ///
    /// # Errors
    /// `RouterShutdownFailure` when the router's task failed or the shutdown was still running at the bound.
    pub async fn shut_down_within_bound(&self) -> Result<(), RouterShutdownFailure> {
        finished_or_left_at(SHUTDOWN_BOUND, within_the_bound(self.shut_down()).await)
    }

    /// Shuts the router down, waiting for the shutdown to finish until the clock reads the bound past its reading now and ending the router's task then.
    ///
    /// # Errors
    /// `RouterShutdownFailure` when the router's task failed or the shutdown was still running at the bound.
    pub(crate) async fn shut_down_within(
        &self,
        bound: Duration,
        clock: &dyn MonotonicTime,
    ) -> Result<(), RouterShutdownFailure> {
        let deadline = later_by(clock.now(), bound);
        finished_or_left_at(
            bound,
            before_deadline(clock, Some(deadline), self.shut_down()).await,
        )
    }

    /// Shuts the router down, waiting for as long as it takes.
    async fn shut_down(&self) -> Result<(), JoinError> {
        ending_the_look(self.session_finder.as_ref(), self.router.shutdown()).await
    }
}

/// How a router's shutdown awaited no longer than the bound ended, none being one that ran past it.
fn finished_or_left_at(
    bound: Duration,
    ended: Option<Result<(), JoinError>>,
) -> Result<(), RouterShutdownFailure> {
    ended.map_or(
        Err(RouterShutdownFailure::LeftAtItsBound { bound }),
        |finished| finished.map_err(RouterShutdownFailure::TaskFailed),
    )
}

/// Awaits the end of an endpoint while what finds the sessions of this machine for it, if anything does, closes on a task of its own, which nobody waits for, since its dials carry nothing a peer needs and drain for seconds where nobody answers.
async fn ending_the_look<Ended>(
    session_finder: Option<&SessionFinder>,
    end: impl Future<Output = Ended>,
) -> Ended {
    if let Some(finder) = session_finder.cloned() {
        tokio::spawn(async move { finder.close().await });
    }
    end.await
}

/// Whether an answer ended the handshake of the dial, and not its timeout.
fn is_a_handshake_ended_by_an_answer(failure: &ConnectError) -> bool {
    handshake_end_of(failure).is_some_and(|end| Close::of(end) != Close::IdleTimeout)
}

/// Whether what answered the dial closed the handshake itself before it showed any key, as a session that is leaving does, where another key fails this side's own check of it.
pub(super) fn is_refusal_of_a_leaving_session(failure: &ConnectError) -> bool {
    handshake_end_of(failure).is_some_and(|end| match end {
        ConnectionError::ConnectionClosed(close) => [
            TransportErrorCode::CONNECTION_REFUSED,
            TransportErrorCode::APPLICATION_ERROR,
        ]
        .contains(&close.error_code),
        ConnectionError::ApplicationClosed(_)
        | ConnectionError::VersionMismatch
        | ConnectionError::TransportError(_)
        | ConnectionError::Reset
        | ConnectionError::TimedOut
        | ConnectionError::LocallyClosed
        | ConnectionError::CidsExhausted => false,
    })
}

/// How the handshake of the dial ended, none for a dial that began none.
const fn handshake_end_of(failure: &ConnectError) -> Option<&ConnectionError> {
    match failure {
        ConnectError::Connection { source, .. }
        | ConnectError::Connecting {
            source: ConnectingError::ConnectionError { source, .. },
            ..
        } => Some(source),
        _ => None,
    }
}

/// Awaits the future for at most the shutdown bound, none when the bound ran out, so a wait that never ends is given up.
pub(crate) async fn within_the_bound<Output>(
    future: impl Future<Output = Output>,
) -> Option<Output> {
    tokio::time::timeout(SHUTDOWN_BOUND, future).await.ok()
}

/// Closes the endpoint and lets its sockets go once no one else holds it, awaiting its close no longer than the last close wait and then its drop no longer than the shutdown bound.
async fn let_go(endpoint: Endpoint) {
    drop(tokio::time::timeout(LAST_CLOSE_WAIT, endpoint.close()).await);
    dropped_off_the_runtime(endpoint).await;
}

/// Drops the endpoint on a thread outside the runtime, where a socket it is the last to hold is closed and not queued to be closed later, and awaits the end of that on a blocking thread, no longer than the shutdown bound even when none is free.
async fn dropped_off_the_runtime(endpoint: Endpoint) {
    let (dropped, once_dropped) = std::sync::mpsc::channel();
    drop(std::thread::Builder::new().spawn(move || {
        drop(endpoint);
        dropped.send(())
    }));
    let awaited = tokio::task::spawn_blocking(move || once_dropped.recv_timeout(SHUTDOWN_BOUND));
    drop(within_the_bound(awaited).await);
}

impl Binding {
    /// Has the relay map of the endpoint bound next hold every known relay in use and no other, recording each edit.
    pub(crate) fn hold_relays_in_use(&self, known: &KnownRelays) {
        for (edit, relay) in self.relay_map_edits(known) {
            match edit {
                RelayMapEdit::Added => {
                    let entry = Arc::new(RelayConfig::from(relay.clone()));
                    self.relay_map.insert(relay, entry);
                }
                RelayMapEdit::Removed => {
                    self.relay_map.remove(&relay);
                }
            }
        }
    }

    /// Every edit that has the relay map hold the known relays in use and no other, each recorded with the known host the relay belongs to and where it is; none on loopback alone.
    fn relay_map_edits(&self, known: &KnownRelays) -> Vec<(RelayMapEdit, RelayUrl)> {
        let is_in_use = |relay: &RelayUrl| known.get(relay).is_some_and(|known| known.is_in_use);
        let added = known
            .keys()
            .filter(|relay| is_in_use(relay) && !self.relay_map.contains(relay))
            .map(|relay| (RelayMapEdit::Added, relay.clone()));
        let removed = self
            .relay_map
            .urls::<Vec<RelayUrl>>()
            .into_iter()
            .filter(|relay| !is_in_use(relay))
            .map(|relay| (RelayMapEdit::Removed, relay));
        let edits: Vec<(RelayMapEdit, RelayUrl)> = match &self.placement {
            EndpointPlacement::OnEveryAddress(_) => added.chain(removed).collect(),
            EndpointPlacement::OnLoopbackAlone => Vec::new(),
        };
        for (edit, relay) in &edits {
            self.connections
                .record(|transport| TransportEvent::RelayMapEdited {
                    edit: *edit,
                    host: known.get(relay).map(|known| known.host),
                    location: transport.locate(&TransportAddr::Relay(relay.clone())),
                });
        }
        edits
    }

    /// Binds an endpoint where the placement says, on every address keeping the ports the last one had, and going out to its relays the way of a node that knows the relays given, since the relay map may have lost one.
    ///
    /// # Errors
    /// `EndpointNotBound` when another process holds the chosen port or no socket can be bound.
    pub(crate) async fn bind(
        &self,
        known_relays: &BTreeSet<RelayUrl>,
    ) -> Result<NodeEndpoint, EndpointNotBound> {
        let (bound, session_finder) = Box::pin(async {
            match &self.placement {
                EndpointPlacement::OnEveryAddress(chosen) => self
                    .bind_on_every_address(chosen, known_relays)
                    .await
                    .map(|bound| (bound, None)),
                EndpointPlacement::OnLoopbackAlone => {
                    let bound = bind_on_loopback(&self.secret_key.public(), || {
                        self.unplaced_builder(known_relays)
                    })
                    .await?;
                    Ok((bound, Some(SessionFinder::bind().await?)))
                }
            }
        })
        .await?;
        Ok(NodeEndpoint {
            endpoint: BoundEndpoint::of(
                bound,
                self.placement.announced(),
                session_finder,
                self.connections.clone(),
            ),
            binding: self.clone(),
        })
    }

    /// Binds an endpoint on every address of the machine, on the ports the last one had or where its user chose when there was none, letting go of an endpoint short of a held port before the next one asks for the ports it got and for any in place of the held one.
    ///
    /// # Errors
    /// `EndpointNotBound` when another process holds the chosen port or no socket can be bound.
    async fn bind_on_every_address(
        &self,
        chosen: &ChosenPlacement,
        known_relays: &BTreeSet<RelayUrl>,
    ) -> Result<Endpoint, EndpointNotBound> {
        let mut asked = self.ports_had;
        loop {
            let bound = chosen
                .bind(self.unplaced_builder(known_relays), |builder| {
                    asked.asked_of(builder)
                })
                .await;
            let got = bound
                .as_ref()
                .map_or_else(|_refusal| PortsHad::default(), |bound| asked.got_by(bound));
            if got == asked {
                return bound;
            }
            if let Ok(short_of_a_port) = bound {
                let_go(short_of_a_port).await;
            }
            asked = got;
        }
    }

    /// The builder of an endpoint with the key, gate, relay map and way to the known relays, and the fed lookup and the relays of the known hosts as its only address sources, bound nowhere yet.
    fn unplaced_builder(&self, known_relays: &BTreeSet<RelayUrl>) -> Builder {
        let gate = NetworkSecretGate::new(
            self.gate_key,
            self.secret_key.public(),
            Arc::clone(&self.fill_nonce),
            Arc::clone(&self.report_gate_closing),
            self.connections.clone(),
        );
        self.way_to_relays.taken_by(
            Endpoint::builder(presets::Minimal)
                .secret_key(self.secret_key.clone())
                .alpns(vec![DIRECT_ALPN.to_vec(), GOSSIP_ALPN.to_vec()])
                .relay_mode(RelayMode::Custom(self.relay_map.clone()))
                .transport_config(quic_transport_config().build())
                .address_lookup(self.address_lookup.clone())
                .address_lookup(RelaysOfTheKnownHosts {
                    fed: self.address_lookup.clone(),
                    relay_map: self.relay_map.clone(),
                })
                .hooks(gate),
            known_relays,
        )
    }
}

/// The provenance of what the relays of the known hosts say of a card, which tells it from what the node was fed.
const RELAYS_OF_THE_KNOWN_HOSTS_PROVENANCE: &str = "relays_of_the_known_hosts";

/// What a node knows of the relay of a known host: whose it is, and whether it is in use, which it is until it is down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KnownRelay {
    pub(crate) host: ShortId,
    pub(crate) is_in_use: bool,
}

/// Every relay of the known hosts.
pub(crate) type KnownRelays = BTreeMap<RelayUrl, KnownRelay>;

/// Names the relays of the known hosts for a card whose fed address names none, since a session tells others of itself before it knows its own relay.
#[derive(Debug)]
struct RelaysOfTheKnownHosts {
    fed: MemoryLookup,
    relay_map: RelayMap,
}

impl AddressLookup for RelaysOfTheKnownHosts {
    /// The relays in use now, as where the card may be reached, none when there is none or the fed address names a relay.
    fn resolve(&self, card: EndpointId) -> Option<BoxStream<Result<Item, AddressLookupError>>> {
        let fed = self.fed.get_endpoint_info(card).map(EndpointAddr::from);
        let relays: Vec<RelayUrl> = self.relay_map.urls();
        if relays.is_empty() || fed.is_some_and(|fed| fed.relay_urls().next().is_some()) {
            return None;
        }
        let at_the_relays =
            EndpointAddr::from_parts(card, relays.into_iter().map(TransportAddr::Relay));
        let found = MemoryLookup::with_provenance(RELAYS_OF_THE_KNOWN_HOSTS_PROVENANCE);
        found.add_endpoint_info(at_the_relays);
        found.resolve(card)
    }
}

/// The QUIC transport config, still open to change, with the idle timeout of spec 3.14 and the keep-alive interval.
fn quic_transport_config() -> QuicTransportConfigBuilder {
    QuicTransportConfig::builder()
        .keep_alive_interval(QUIC_KEEP_ALIVE_INTERVAL)
        .max_idle_timeout(Some(QUIC_IDLE_TIMEOUT_MILLIS.into()))
}

/// The run record a process hands its transport, with the salt that hides every network location it records.
#[derive(Clone)]
pub struct TransportRecord {
    record: RunRecord,
    salt: LocationSalt,
}

impl TransportRecord {
    /// The record that writes to the run record and hashes each location under the salt.
    #[must_use]
    pub fn new(record: RunRecord, salt: LocationSalt) -> Self {
        Self { record, salt }
    }

    /// Hands the event to the run record.
    pub fn record(&self, event: impl Into<crate::event::Event>) {
        (self.record)(event.into());
    }

    /// The location of the address as this process's events file carries it.
    #[must_use]
    pub fn locate(&self, address: &TransportAddr) -> Location {
        Location::of(address, &self.salt)
    }
}

/// The salted hash of a network location: alike for one location under one salt, and never the location itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocationHash([u8; LOCATION_HASH_BYTES]);

impl LocationHash {
    /// The first bytes of the keyed hash of the location's text under the salt.
    #[must_use]
    pub fn of(salt: &LocationSalt, location_text: &str) -> Self {
        let mut hash = [0; LOCATION_HASH_BYTES];
        for (byte, hashed) in hash
            .iter_mut()
            .zip(salt.keyed_hash(location_text.as_bytes()).as_bytes())
        {
            *byte = *hashed;
        }
        Self(hash)
    }

    /// The hash as lowercase hex.
    #[must_use]
    pub fn hex(self) -> String {
        data_encoding::HEXLOWER.encode(&self.0)
    }
}

/// How a path reaches its peer: straight over IP, through a relay, or over any other transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocationKind {
    Direct,
    Relay,
    Other,
}

impl LocationKind {
    /// The kind of the path that leads to a transport address.
    #[must_use]
    pub(crate) const fn of(address: &TransportAddr) -> Self {
        match address {
            TransportAddr::Ip(_) => Self::Direct,
            TransportAddr::Relay(_) => Self::Relay,
            _ => Self::Other,
        }
    }

    /// The word the events file and the peers tool write the kind as.
    #[must_use]
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Relay => "relay",
            Self::Other => "other",
        }
    }
}

/// A network location as an events file may carry it: its kind, its port, and its salted hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    pub kind: LocationKind,
    pub port: Option<u16>,
    pub hash: LocationHash,
}

impl Location {
    /// The location of a transport address, hashed under the salt.
    #[must_use]
    pub fn of(address: &TransportAddr, salt: &LocationSalt) -> Self {
        let (port, text) = match address {
            TransportAddr::Ip(socket) => (Some(socket.port()), socket.to_string()),
            TransportAddr::Relay(relay) => (relay.port_or_known_default(), relay.to_string()),
            other => (None, format!("{other:?}")),
        };
        Self {
            kind: LocationKind::of(address),
            port,
            hash: LocationHash::of(salt, &text),
        }
    }
}

/// The identifier iroh gives a connection for its whole life, the `conn_id` of iroh's own trace lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionId(usize);

impl ConnectionId {
    /// The identifier iroh gave the connection.
    #[must_use]
    pub(crate) fn of(connection: &Connection) -> Self {
        Self(connection.stable_id())
    }

    /// The identifier as the number iroh's trace lines print.
    #[must_use]
    pub(crate) const fn value(self) -> usize {
        self.0
    }
}

/// Whether this side dialed a connection or accepted it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Dialed,
    Accepted,
}

impl Direction {
    /// The direction of a connection this process is the given side of.
    #[must_use]
    pub const fn of(side: Side) -> Self {
        match side {
            Side::Client => Self::Dialed,
            Side::Server => Self::Accepted,
        }
    }
}

/// The protocol a connection carries: the direct protocol, gossip, or any other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Direct,
    Gossip,
    Other,
}

impl Protocol {
    /// The protocol a connection negotiated under the ALPN.
    #[must_use]
    pub fn of(alpn: &[u8]) -> Self {
        if alpn == DIRECT_ALPN {
            Self::Direct
        } else if alpn == GOSSIP_ALPN {
            Self::Gossip
        } else {
            Self::Other
        }
    }
}

/// A close reason estafette itself writes, or any other reason by its length alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    Superseded,
    Gate,
    Unlisted { bytes: usize },
}

impl CloseReason {
    /// The reason of these close reason bytes.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        if bytes == SUPERSEDED_CONNECTION_CLOSE_REASON {
            Self::Superseded
        } else if bytes == GATE_REFUSAL_REASON {
            Self::Gate
        } else {
            Self::Unlisted { bytes: bytes.len() }
        }
    }
}

impl fmt::Display for CloseReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Superseded => formatter.write_str("the reason superseded"),
            Self::Gate => formatter.write_str("the reason gate"),
            Self::Unlisted { bytes } => write!(formatter, "a reason of {bytes} bytes"),
        }
    }
}

/// How a connection closed: by this side, by the peer with a code and reason, by a reset, at the idle timeout, or by a transport failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Close {
    ThisSide,
    Peer { code: u64, reason: CloseReason },
    PeerReset,
    IdleTimeout,
    TransportFailure,
}

impl Close {
    /// The close iroh reports for a connection.
    #[must_use]
    pub fn of(error: &ConnectionError) -> Self {
        match error {
            ConnectionError::LocallyClosed => Self::ThisSide,
            ConnectionError::ApplicationClosed(close) => Self::Peer {
                code: close.error_code.into_inner(),
                reason: CloseReason::of(&close.reason),
            },
            ConnectionError::ConnectionClosed(close) => Self::Peer {
                code: u64::from(close.error_code),
                reason: CloseReason::of(&close.reason),
            },
            ConnectionError::Reset => Self::PeerReset,
            ConnectionError::TimedOut => Self::IdleTimeout,
            ConnectionError::VersionMismatch
            | ConnectionError::TransportError(_)
            | ConnectionError::CidsExhausted => Self::TransportFailure,
        }
    }
}

impl fmt::Display for Close {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ThisSide => formatter.write_str("closed by this side"),
            Self::Peer { code, reason } => {
                write!(
                    formatter,
                    "closed by the peer with code {code} and {reason}"
                )
            }
            Self::PeerReset => formatter.write_str("reset by the peer"),
            Self::IdleTimeout => formatter.write_str("timed out"),
            Self::TransportFailure => formatter.write_str("failed in the transport"),
        }
    }
}

/// What happened to a path of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathChange {
    Opened,
    Closed,
    Selected,
}

/// Why the node rebinds: it heard no gossip payload for the deaf timeout, or its join gained no neighbor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebindCause {
    Deaf,
    JoinGainedNoNeighbor,
}

/// What an edit did to the relay map: it added a relay the map did not hold, or removed one it held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayMapEdit {
    Added,
    Removed,
}

/// When a snapshot of the counters was taken: at start, at a rebind before its old endpoint closes, once a rebind's fresh endpoint and gossip are in place, at an interval, or at stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotMoment {
    Start,
    Rebind,
    Rebound,
    Interval,
    Stop,
}

/// The counters iroh keeps for the socket and for gossip, each named for its group and field, read at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CounterSnapshot {
    moment: SnapshotMoment,
    counters: Vec<(&'static str, u64)>,
}

/// Reads each named counter field of a metrics group under its group's name.
macro_rules! counters_of {
    ($group:literal, $metrics:expr, [$($field:ident),* $(,)?]) => {
        [$((concat!($group, ".", stringify!($field)), $metrics.$field.get())),*]
    };
}

impl CounterSnapshot {
    /// A snapshot of no counters, for a process that has no endpoint yet.
    #[must_use]
    pub(crate) const fn without_endpoint(moment: SnapshotMoment) -> Self {
        Self {
            moment,
            counters: Vec::new(),
        }
    }

    /// Every counter iroh keeps for an endpoint's socket and for a gossip instance, read now.
    #[must_use]
    pub(crate) fn read(
        moment: SnapshotMoment,
        socket: &iroh::metrics::SocketMetrics,
        gossip: &iroh_gossip::metrics::Metrics,
    ) -> Self {
        let mut counters = counters_of!(
            "socket",
            socket,
            [
                update_direct_addrs,
                send_ipv4,
                send_ipv6,
                send_relay,
                recv_data_relay,
                recv_data_custom,
                recv_data_ipv4,
                recv_data_ipv6,
                recv_datagrams,
                recv_gro_datagrams,
                relay_home_change,
                relay_conns_success,
                relay_conns_failed,
                relay_conns_closed,
                relay_conns_ratelimited,
                holepunch_attempts,
                paths_direct,
                paths_relay,
                paths_custom,
                num_conns_direct,
                num_conns_opened,
                num_conns_closed,
                transport_ip_paths_added,
                transport_ip_paths_removed,
                transport_relay_paths_added,
                transport_relay_paths_removed,
                transport_custom_paths_added,
                transport_custom_paths_removed,
                actor_tick_main,
                actor_tick_msg,
                actor_tick_re_stun,
                actor_tick_portmap_changed,
                actor_tick_direct_addr_heartbeat,
                actor_link_change,
                actor_tick_other
            ]
        )
        .to_vec();
        counters.extend(counters_of!(
            "gossip",
            gossip,
            [
                msgs_ctrl_sent,
                msgs_ctrl_recv,
                msgs_data_sent,
                msgs_data_recv,
                msgs_data_sent_size,
                msgs_data_recv_size,
                msgs_ctrl_sent_size,
                msgs_ctrl_recv_size,
                neighbor_up,
                neighbor_down,
                actor_tick_main,
                actor_tick_rx,
                actor_tick_endpoint,
                actor_tick_dialer,
                actor_tick_dialer_success,
                actor_tick_dialer_failure,
                actor_tick_in_event_rx,
                actor_tick_timers
            ]
        ));
        Self { moment, counters }
    }

    /// When the counters were read.
    #[must_use]
    pub(crate) const fn moment(&self) -> SnapshotMoment {
        self.moment
    }

    /// Each counter's name under its group, with the count read, socket counters first.
    #[must_use]
    pub(crate) fn counters(&self) -> &[(&'static str, u64)] {
        &self.counters
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::Cell;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
    use std::num::{NonZeroU16, NonZeroU32, NonZeroU64};
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use iroh::address_lookup::AddressLookupServices;
    use iroh::endpoint::{
        ConnectError, ConnectOptions, ConnectWithOptsError, ConnectingError, Connection,
        ConnectionError, EndpointHooks, ReadExactError, WriteError,
    };
    use iroh::protocol::{AcceptError, ProtocolHandler};
    use iroh::{EndpointId, TransportAddr};
    use tokio::time::timeout;
    use tracing::Dispatch;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::Registry;
    use tracing_subscriber::filter::LevelFilter;
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

    use super::*;
    use crate::clock::RuntimeClock;
    use crate::crypto::{KEY_LEN, NetworkKeys, NetworkSecret};
    use crate::drawn_units::{CATCH_ALL_CASES, DrawnUnit, bytes_beside};
    use crate::each_arm::assert_each_arm;
    use crate::event::ShortId;
    use crate::event::test_fixtures::{
        RELAY_MAP_EDITED, bind_failure_on_a_taken_socket, cancelled_task_failure,
    };
    use crate::net::direct::tests::{
        close_for_a_gone_process, connections_open_with, dropping_transport,
    };
    use crate::net::placement::tests::card_with_ports_of_its_own;
    use crate::net::placement::{AnnouncedAddress, HeldPort, bind_on_loopback_socket};
    use crate::port_for_one_test::port_for_one_test;
    use crate::seeded_draws::Draws;
    use crate::stream_items::StreamExt;
    use crate::test_clocks::StandingClock;
    use crate::test_waits::{
        DIAL_ARRIVES_WITHIN, LOOPBACK_ANY_PORT, OrFailTheTest, answered_within, first_heard_from,
        found_within, next_dial_from, unexpectedly_found_within,
    };

    /// The program's transport config, but for a connection that no silence of its peer closes.
    fn ended_by_no_silence() -> QuicTransportConfig {
        quic_transport_config().max_idle_timeout(None).build()
    }

    impl NodeEndpoint {
        /// The relay map the endpoint dials through, shared, so a test reads each relay it gains or loses without editing it.
        pub(crate) fn relay_map(&self) -> RelayMap {
            self.binding.relay_map.clone()
        }

        /// The lookup the node is fed addresses into, shared, so a test says where the node finds another while it runs.
        pub(crate) fn fed_lookup(&self) -> MemoryLookup {
            self.binding.address_lookup.clone()
        }

        /// The node bound again on that one socket alone, giving up a path it hears nothing on for the span.
        pub(crate) async fn bound_again_on(
            self,
            socket: SocketAddr,
            path_given_up_after: Duration,
        ) -> Self {
            let binding = self.released().await;
            let builder = binding.unplaced_builder(&BTreeSet::new()).transport_config(
                quic_transport_config()
                    .default_path_max_idle_timeout(path_given_up_after)
                    .build(),
            );
            let endpoint = bind_on_loopback_socket(builder, socket).await.unwrap();
            Self {
                endpoint: BoundEndpoint::of(
                    endpoint,
                    AnnouncedAddresses::default(),
                    None,
                    binding.connections.clone(),
                ),
                binding,
            }
        }
    }

    impl ConnectionId {
        /// The identifier a test gives a connection that does not exist, as iroh's trace lines print it.
        pub(crate) const fn numbered(number: usize) -> Self {
            Self(number)
        }
    }

    impl BoundEndpoint {
        /// Whether the endpoint has been closed.
        pub(crate) fn is_closed(&self) -> bool {
            self.iroh.is_closed()
        }

        /// The addresses the endpoint's sockets are bound to.
        pub(crate) fn bound_sockets(&self) -> Vec<std::net::SocketAddr> {
            self.iroh.bound_sockets()
        }

        /// Every socket a dial of the endpoint leaves from, those that look for a session included, which tells its dials from those of any other process that reach the same port.
        pub(crate) fn sockets_dialed_from(&self) -> Vec<SocketAddr> {
            let looking = self.session_finder.iter().flat_map(SessionFinder::sockets);
            self.bound_sockets().into_iter().chain(looking).collect()
        }

        /// Waits for the next connection attempt a peer makes to the endpoint.
        pub(crate) fn accept(&self) -> iroh::endpoint::Accept<'_> {
            self.iroh.accept()
        }

        /// The next dial through a relay or from a sender's port, every other passed over, and none once the endpoint is closed.
        pub(crate) async fn next_dial_from(
            &self,
            senders: &[SocketAddr],
        ) -> Option<iroh::endpoint::Incoming> {
            next_dial_from(&self.iroh, senders).await
        }

        /// Closes the endpoint.
        pub(crate) async fn close(&self) {
            self.iroh.close().await;
        }

        /// The address lookup the endpoint dials by.
        pub(crate) fn address_lookup(
            &self,
        ) -> Result<&iroh::address_lookup::AddressLookupServices, iroh::endpoint::EndpointError>
        {
            self.iroh.address_lookup()
        }

        /// Puts the relay in the endpoint's map past the guard, so a test shows what the guard keeps out.
        pub(crate) async fn insert_relay_past_the_guard(
            &self,
            relay: RelayUrl,
            entry: Arc<RelayConfig>,
        ) -> Option<Arc<RelayConfig>> {
            self.iroh.insert_relay(relay, entry).await
        }

        /// Dials the address on a connection that starts from the round trip given, the one a connection is left with whose last answer lay unread while its machine slept.
        pub(crate) async fn connect_over_a_round_trip_of(
            &self,
            round_trip: Duration,
            target: EndpointAddr,
        ) -> Result<Connection, ConnectError> {
            let slow = QuicTransportConfig::builder()
                .initial_rtt(round_trip)
                .build();
            let options = ConnectOptions::new().with_transport_config(slow);
            Ok(self
                .iroh
                .connect_with_opts(target, DIRECT_ALPN, options)
                .await?
                .await?)
        }

        /// Dials the peer on a connection that no silence of either end closes, where the peer accepts it the same way.
        pub(crate) async fn connect_ended_by_no_silence(
            &self,
            target: EndpointId,
            alpn: &[u8],
        ) -> Connection {
            let options = ConnectOptions::new().with_transport_config(ended_by_no_silence());
            self.iroh
                .connect_with_opts(target, alpn, options)
                .await
                .expect("a dial begun")
                .await
                .expect("a dial connected")
        }

        /// Accepts the next dial from the sockets on a connection that no silence of either end closes, where the dialer made it the same way.
        pub(crate) async fn accept_ended_by_no_silence(
            &self,
            senders: &[SocketAddr],
            alpn: &[u8],
        ) -> Connection {
            let server_config = self
                .iroh
                .create_server_config_builder(vec![alpn.to_vec()])
                .set_transport_config(ended_by_no_silence())
                .build();
            self.next_dial_from(senders)
                .await
                .expect("a dial before the endpoint closed")
                .accept_with(Arc::new(server_config))
                .expect("a dial still there to accept")
                .await
                .expect("an accepted dial connected")
        }

        /// Has the endpoint count the address among its own, as one mapped to it from outside.
        pub(crate) async fn gain_an_address(&self, address: SocketAddr) {
            self.iroh.add_external_addr(address).await;
        }

        /// Has the endpoint count an address it gained so among its own no more.
        pub(crate) async fn lose_an_address(&self, address: SocketAddr) {
            self.iroh.remove_external_addr(&address).await;
        }

        /// Takes the relay out of the endpoint's map past the guard, returning its entry if the map held it.
        pub(crate) async fn remove_relay_past_the_guard(
            &self,
            relay: &RelayUrl,
        ) -> Option<Arc<RelayConfig>> {
            self.iroh.remove_relay(relay).await
        }
    }

    impl StartedRouter {
        /// Whether the router has been told to shut down.
        pub(crate) fn is_shut_down(&self) -> bool {
            self.router.is_shutdown()
        }
    }

    const TESTED_PORT: u16 = 4242;
    const PORT_RETRIED_EVERY: Duration = Duration::from_millis(1000);
    const SPEC_DIRECT_ALPN: &[u8] = b"estafette/direct/1";
    const SPEC_GATE_KEY_CONTEXT: &str = "messaging gate v1";
    const SPEC_GATE_TIMEOUT: Duration = Duration::from_millis(3000);
    const SPEC_GATE_TIMEOUT_WITH_SLACK: Duration = Duration::from_millis(4000);
    const JUST_UNDER: Duration = Duration::from_millis(1);
    const GATE_STILL_OPEN_FOR: Duration = Duration::from_millis(500);
    const GATE_CLOSE_WAIT: Duration = Duration::from_secs(5);
    const KEEP_ALIVES_SENT_WHILE_THE_PEER_LIVES: u32 = 12;
    const PEER_LIFE_WAIT_MARGIN_FACTOR: u32 = 2;
    const PEER_LIFE_WAIT: Duration = QUIC_KEEP_ALIVE_INTERVAL
        .saturating_mul(KEEP_ALIVES_SENT_WHILE_THE_PEER_LIVES * PEER_LIFE_WAIT_MARGIN_FACTOR);

    const SPEC_QUIC_IDLE_TIMEOUT_RENDERED: &str = "max_idle_timeout: Some(10000)";
    const SPEC_QUIC_IDLE_TIMEOUT_EARLIEST: Duration = Duration::from_secs(9);
    const SPEC_QUIC_IDLE_TIMEOUT_LATEST: Duration = Duration::from_secs(11);
    const MEMBER_SEED: u8 = 1;
    const SECOND_MEMBER_SEED: u8 = 2;
    const OUTSIDER_SEED: u8 = 3;
    const SPEC_PEER_SEED: u8 = 4;
    const SILENT_PEER_SEED: u8 = 5;
    const STRANGER_SEED: u8 = 6;
    /// The round trip a stranger takes for granted until it has measured one, short so that closing its unanswered dial takes milliseconds.
    const STRANGERS_FIRST_GUESS_OF_A_ROUND_TRIP: Duration = Duration::from_millis(1);
    const VANISHING_PEER_SEED: u8 = 7;
    const SPEC_PEER_NONCE: [u8; KEY_LEN] = *b"0123456789abcdefghijklmnopqrstuv";
    const NONCE_DRAW_SPREAD: u8 = 0x9D;
    const CONNECTIONS_EACH_DRAWING_A_NONCE: u8 = 2;
    const GATE_CLOSE_CODE_ON_THE_WIRE: u32 = 403;
    const GATE_CLOSE_REASON_ON_THE_WIRE: &[u8] = b"gate";
    const NONCE_CUT_SHORT: &[u8] = b"short";
    const NO_STREAMS_GRANTED: VarInt = VarInt::from_u32(0);
    const PEER_CLOSE_CODE: VarInt = VarInt::from_u32(77);
    const PEER_CLOSE_REASON: &[u8] = b"gone before the challenge";
    const MEMBER_SECRET: [u8; KEY_LEN] = [21; KEY_LEN];
    const OUTSIDER_SECRET: [u8; KEY_LEN] = [12; KEY_LEN];
    const FIRST_STREAM_BYTES: &[u8] = b"the first stream after the gate";
    const FIRST_HOST_RELAY: &str = "https://relay-one.estafette.invalid/";
    const SECOND_HOST_RELAY: &str = "https://relay-two.estafette.invalid/";
    const UNKNOWN_HOST_RELAY: &str = "https://relay-unknown.estafette.invalid/";
    const LOCAL_DIAL_WAIT: Duration = Duration::from_millis(2000);
    pub const QUIC_IDLE_TIMEOUT: Duration =
        Duration::from_millis(QUIC_IDLE_TIMEOUT_MILLIS.into_inner());
    const UNANSWERED_DIAL_IDLE_TIMEOUTS: u32 = 2;
    /// Past the QUIC idle timeout, which ends a dial whose handshake no packet answers.
    const UNANSWERED_DIAL_ENDS_WITHIN: Duration =
        QUIC_IDLE_TIMEOUT.saturating_mul(UNANSWERED_DIAL_IDLE_TIMEOUTS);
    const PEER_STOP_CODE: VarInt = VarInt::from_u32(59);

    /// How a handler's shutdown fails.
    #[derive(Debug, Clone, Copy)]
    enum FailedShutdown {
        NeverEnds,
        Panics,
    }

    /// A direct-protocol handler that accepts every connection and fails its shutdown.
    #[derive(Debug)]
    struct HandlerWhoseShutdownFails(FailedShutdown);

    impl ProtocolHandler for HandlerWhoseShutdownFails {
        fn accept(
            &self,
            _connection: Connection,
        ) -> impl Future<Output = Result<(), AcceptError>> + Send {
            std::future::ready(Ok(()))
        }

        async fn shutdown(&self) {
            match self.0 {
                FailedShutdown::NeverEnds => std::future::pending::<()>().await,
                FailedShutdown::Panics => panic!("the handler's shutdown failed"),
            }
        }
    }

    /// The name of the event a rebind or a host's stop records for a router shutdown that failed.
    pub const ROUTER_SHUTDOWN_FAILED_EVENT: &str = "transport.router_shutdown_failed";

    /// The standard error line of a router shutdown still running at the bound, which a rebind or a host's stop records.
    pub fn router_shutdown_left_at_its_bound_line(bound: Duration) -> String {
        format!(
            "the old endpoint's listeners did not shut down cleanly before the rebind: the shutdown was still running at its bound of {} ms",
            bound.as_millis()
        )
    }

    /// How far past a deadline set on the paused clock tokio's timer may fire, which rounds a deadline up to its next millisecond.
    const TIMER_TICK: Duration = Duration::from_millis(1);

    /// Fails unless the paused clock read the shutdown bound, or within one millisecond after it, between a wait's start and its end.
    #[track_caller]
    pub fn assert_ended_at_the_shutdown_bound(elapsed: Duration) {
        assert!(
            (SHUTDOWN_BOUND..=SHUTDOWN_BOUND.saturating_add(TIMER_TICK)).contains(&elapsed),
            "ended after {elapsed:?}, not at the bound {SHUTDOWN_BOUND:?}"
        );
    }

    /// A router on the endpoint whose shutdown never ends.
    pub fn router_whose_shutdown_never_ends(endpoint: &BoundEndpoint) -> StartedRouter {
        endpoint.start_router(|protocols| {
            protocols.accept(
                DIRECT_ALPN,
                HandlerWhoseShutdownFails(FailedShutdown::NeverEnds),
            )
        })
    }

    /// A router on the endpoint whose shutdown ends in its task's panic.
    pub fn router_whose_shutdown_panics(endpoint: &BoundEndpoint) -> StartedRouter {
        endpoint.start_router(|protocols| {
            protocols.accept(
                DIRECT_ALPN,
                HandlerWhoseShutdownFails(FailedShutdown::Panics),
            )
        })
    }

    /// The nonce a node's source fills at its `draw`-th gate challenge: no two bytes alike, and no two draws alike.
    fn drawn_nonce(draw: u8) -> GateNonce {
        std::array::from_fn(|index| {
            u8::try_from(index).unwrap() ^ draw.wrapping_mul(NONCE_DRAW_SPREAD)
        })
    }

    fn gate_key_of(secret: [u8; KEY_LEN]) -> GateKey {
        *NetworkKeys::derive(&NetworkSecret::from_bytes(secret)).gate_key()
    }

    async fn bind_node(seed: u8, secret: [u8; KEY_LEN]) -> NodeEndpoint {
        bind_node_with_relays(seed, secret, Vec::new()).await
    }

    async fn bind_node_with_relays(
        seed: u8,
        secret: [u8; KEY_LEN],
        relays: Vec<RelayUrl>,
    ) -> NodeEndpoint {
        bind_node_reporting_to(seed, secret, relays, |_ignored_reason: GateFailure| {}).await
    }

    async fn bind_node_reporting_to(
        seed: u8,
        secret: [u8; KEY_LEN],
        relays: Vec<RelayUrl>,
        report_gate_closing: impl Fn(GateFailure) + Send + Sync + 'static,
    ) -> NodeEndpoint {
        bind_node_holding(
            seed,
            secret,
            relays,
            report_gate_closing,
            crate::net::direct::tests::unrecorded_register(),
        )
        .await
    }

    async fn bind_node_holding(
        seed: u8,
        secret: [u8; KEY_LEN],
        relays: Vec<RelayUrl>,
        report_gate_closing: impl Fn(GateFailure) + Send + Sync + 'static,
        connections: HeldConnections,
    ) -> NodeEndpoint {
        let draws = AtomicU8::new(0);
        NodeEndpoint::bind(
            SecretKey::from_bytes(&[seed; KEY_LEN]),
            gate_key_of(secret),
            crate::net::way_to_relays::WayOut {
                relays,
                way_to_relays: Arc::default(),
            },
            move |nonce: &mut [u8; KEY_LEN]| {
                *nonce = drawn_nonce(draws.fetch_add(1, Ordering::SeqCst));
            },
            report_gate_closing,
            connections,
            crate::net::placement::EndpointPlacement::default(),
        )
        .await
        .unwrap()
    }

    async fn bind_node_recording_gate_closings(
        seed: u8,
        secret: [u8; KEY_LEN],
    ) -> (NodeEndpoint, Arc<Mutex<Vec<GateFailure>>>) {
        let closing_reasons = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&closing_reasons);
        let node = bind_node_reporting_to(seed, secret, Vec::new(), move |reason| {
            sink.lock().unwrap().push(reason);
        })
        .await;
        (node, closing_reasons)
    }

    fn relay_url(text: &str) -> RelayUrl {
        text.parse().unwrap()
    }

    const LOOKUPS_END_WITHIN: Duration = Duration::from_secs(10);
    const DIRECT_ADDRESS_NOBODY_HOLDS: SocketAddr =
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 7842);

    /// The address the fed lookup, and no other, gives for the card, none when the card was never fed.
    pub async fn fed_address_looked_up(
        lookups: &AddressLookupServices,
        card: EndpointId,
    ) -> Option<EndpointAddr> {
        let mut answers = std::pin::pin!(lookups.resolve(card));
        while let Some(answer) = answers.next().await {
            if let Ok(Ok(item)) = answer
                && item.provenance() == MemoryLookup::PROVENANCE
            {
                return Some(item.into_endpoint_addr());
            }
        }
        None
    }

    /// Every address the lookups of the endpoint find for the card once all have answered, none when no lookup answers for it.
    pub async fn addresses_looked_up(
        endpoint: &BoundEndpoint,
        card: EndpointId,
    ) -> Option<BTreeSet<TransportAddr>> {
        let lookups = endpoint.address_lookup().unwrap();
        let mut answers = std::pin::pin!(lookups.resolve(card));
        answered_within(
            LOOKUPS_END_WITHIN,
            "end of the lookups of the card",
            async {
                let mut found: Option<BTreeSet<TransportAddr>> = None;
                while let Some(answer) = answers.next().await {
                    if let Ok(item) = answer {
                        found
                            .get_or_insert_default()
                            .extend(item.unwrap().into_endpoint_addr().addrs);
                    }
                }
                found
            },
        )
        .await
        .or_fail_the_test()
    }

    /// A node bound on loopback alone, with no relay, as a session of a network without a host is.
    async fn bind_node_on_loopback_alone(seed: u8) -> NodeEndpoint {
        Binding {
            placement: EndpointPlacement::OnLoopbackAlone,
            ..bind_node(seed, MEMBER_SECRET).await.released().await
        }
        .bind(&BTreeSet::new())
        .await
        .unwrap()
    }

    /// The connection of the next dial through a relay or from a dialer's socket.
    async fn accept_next(
        acceptor: &Endpoint,
        dialers: Vec<SocketAddr>,
    ) -> Result<Connection, ConnectingError> {
        next_dial_from(acceptor, &dialers).await.unwrap().await
    }

    /// As `accept_next`, on a bound endpoint.
    async fn accept_next_of(
        acceptor: &BoundEndpoint,
        dialers: Vec<SocketAddr>,
    ) -> Result<Connection, ConnectingError> {
        accept_next(&acceptor.iroh, dialers).await
    }

    async fn dial_bound(
        dialer: &BoundEndpoint,
        acceptor: &BoundEndpoint,
        alpn: &[u8],
    ) -> (
        Result<Connection, ConnectError>,
        Result<Connection, ConnectingError>,
    ) {
        tokio::join!(
            dialer.connect(acceptor.addr(), alpn),
            accept_next_of(acceptor, dialer.sockets_dialed_from())
        )
    }

    #[tokio::test]
    async fn spec_3_6_relay_map_holds_the_relays_of_the_known_hosts() {
        let host_relays = vec![relay_url(FIRST_HOST_RELAY), relay_url(SECOND_HOST_RELAY)];
        let member = bind_node_with_relays(MEMBER_SEED, MEMBER_SECRET, host_relays.clone()).await;

        for relay in &host_relays {
            assert!(
                member
                    .endpoint
                    .remove_relay_past_the_guard(relay)
                    .await
                    .is_some()
            );
        }
        assert!(
            member
                .endpoint
                .remove_relay_past_the_guard(&relay_url(UNKNOWN_HOST_RELAY))
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn spec_3_6_a_router_serving_gossip_on_the_bound_endpoint_shuts_down_within_the_bound() {
        let member = bind_node(MEMBER_SEED, MEMBER_SECRET).await;

        let gossip = member.endpoint().spawn_gossip();
        let router = member
            .endpoint()
            .start_router(|protocols| protocols.accept(GOSSIP_ALPN, gossip));

        router.shut_down_within_bound().await.unwrap();
        assert!(member.endpoint().is_closed());
    }

    const CLOSED_WHILE_ASKING_SEED: u8 = 131;
    const SHUT_DOWN_WHILE_ASKING_SEED: u8 = 132;
    const NEVER_ANSWERING_CARD_SEED: u64 = 141;
    const SECOND_NEVER_ANSWERING_CARD_SEED: u64 = 142;
    /// How long each step of a session that stops while it looks for another may take, more than iroh gives a dial nobody answers to drain.
    const STOP_WHILE_ASKING_WITHIN: Duration = Duration::from_secs(10);

    #[tokio::test]
    async fn a_program_that_waits_for_a_session_hears_no_stranger_that_sends_to_its_port_first() {
        let program = tokio::net::UdpSocket::bind(LOOPBACK_ANY_PORT)
            .await
            .unwrap();
        let [stranger, session] =
            [(); 2].map(|()| std::net::UdpSocket::bind(LOOPBACK_ANY_PORT).unwrap());
        for sender in [&stranger, &session] {
            sender.send_to(&[0], program.local_addr().unwrap()).unwrap();
        }
        let session = session.local_addr().unwrap();

        let heard = answered_within(
            STOP_WHILE_ASKING_WITHIN,
            "datagram of the session",
            first_heard_from(&program, &[session]),
        )
        .await
        .or_fail_the_test();

        assert_eq!(heard, session);
    }

    /// The dial one endpoint makes of another, going on beside the test.
    fn dialing(
        dialer: &Endpoint,
        acceptor: &Endpoint,
    ) -> tokio::task::JoinHandle<Result<Connection, ConnectError>> {
        let (dialer, acceptor) = (dialer.clone(), acceptor.addr());
        tokio::spawn(async move { dialer.connect(acceptor, GOSSIP_ALPN).await })
    }

    /// The dial a stranger makes of the endpoint, once a datagram of it has been read there, so that it waits to be taken before any later one.
    async fn dial_of_a_stranger_waiting_at(
        acceptor: &Endpoint,
        stranger: &Endpoint,
    ) -> tokio::task::JoinHandle<Result<Connection, ConnectError>> {
        let read = || acceptor.metrics().socket.recv_datagrams.get();
        let read_before = read();
        let dial = dialing(stranger, acceptor);
        found_within(
            STOP_WHILE_ASKING_WITHIN,
            "datagram of the stranger's dial",
            async || (read() > read_before).then_some(()),
        )
        .await
        .or_fail_the_test();
        dial
    }

    #[tokio::test]
    async fn a_program_that_waits_for_a_dial_takes_none_that_a_stranger_made_first() {
        let acceptor = bind_plain_endpoint(MEMBER_SEED).await;
        let stranger = bind_plain_endpoint(STRANGER_SEED).await;
        let dialer = bind_plain_endpoint(SECOND_MEMBER_SEED).await;
        let _strangers_dial = dial_of_a_stranger_waiting_at(&acceptor, &stranger).await;
        let _dialers_dial = dialing(&dialer, &acceptor);

        let accepted = accept_next(&acceptor, dialer.bound_sockets())
            .await
            .unwrap();

        assert_eq!(accepted.remote_id(), dialer.id());
    }

    #[tokio::test]
    #[should_panic(expected = "no dial from the sockets it is awaited from within 60s")]
    async fn a_program_that_waits_for_a_dial_only_a_stranger_makes_fails_once_its_bound_ran_out() {
        let acceptor = bind_plain_endpoint(MEMBER_SEED).await;
        let stranger = plain_endpoint_builder(STRANGER_SEED)
            .transport_config(
                QuicTransportConfig::builder()
                    .initial_rtt(STRANGERS_FIRST_GUESS_OF_A_ROUND_TRIP)
                    .build(),
            )
            .bind()
            .await
            .unwrap();
        let dialer = bind_plain_endpoint(SECOND_MEMBER_SEED).await;
        let _strangers_dial = dial_of_a_stranger_waiting_at(&acceptor, &stranger).await;
        stranger.close().await;
        let dialers_sockets = dialer.bound_sockets();
        tokio::time::pause();

        tokio::join!(
            next_dial_from(&acceptor, &dialers_sockets),
            tokio::time::advance(DIAL_ARRIVES_WITHIN),
        );
    }

    /// A session on loopback alone in the middle of a look for the session of a card at whose first port a program answers nothing.
    struct AskingInVain {
        session: NodeEndpoint,
        asking: tokio::task::JoinHandle<Option<Connection>>,
        _never_answers: tokio::net::UdpSocket,
    }

    impl AskingInVain {
        async fn started(session_seed: u8, card_seed: u64) -> Self {
            let session = bind_node_on_loopback_alone(session_seed).await;
            let card = card_with_ports_of_its_own(card_seed).public();
            let first_port = crate::net::loopback::loopback_ports_of(&card)[0].socket();
            let never_answers = tokio::net::UdpSocket::bind(first_port).await.unwrap();
            let dialer = session.endpoint().clone();
            let asking = tokio::spawn(async move {
                let clock = StandingClock::standing_now().monotonic();
                dialer
                    .connect_to_session_here(card, DIRECT_ALPN, &clock)
                    .await
            });
            answered_within(
                STOP_WHILE_ASKING_WITHIN,
                "first packet of the session at the port that answers nothing",
                first_heard_from(&never_answers, &session.endpoint().sockets_dialed_from()),
            )
            .await
            .or_fail_the_test();
            Self {
                session,
                asking,
                _never_answers: never_answers,
            }
        }

        /// Requires the stop to end the look, and to end itself with the session's own endpoint and before the sockets that looked are done.
        async fn stops_without_waiting_for_its_look(self, stop: impl Future<Output = ()>) {
            answered_within(STOP_WHILE_ASKING_WITHIN, "end of the stop", stop)
                .await
                .or_fail_the_test();
            let finder = self.session.endpoint().session_finder.as_ref().unwrap();
            assert!(self.session.endpoint().is_closed());
            assert!(
                !finder.is_closed(),
                "the stop waited for the sockets that looked for a session"
            );
            let found = answered_within(
                STOP_WHILE_ASKING_WITHIN,
                "end of the look once the session stopped",
                self.asking,
            )
            .await
            .or_fail_the_test()
            .unwrap();
            assert!(found.is_none());
            found_within(
                STOP_WHILE_ASKING_WITHIN,
                "end of the close of the sockets that looked",
                async || finder.is_closed().then_some(()),
            )
            .await
            .or_fail_the_test();
        }
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_4_a_session_that_closes_while_it_looks_for_another_ends_the_look_and_waits_for_none_of_it()
     {
        let asking =
            AskingInVain::started(CLOSED_WHILE_ASKING_SEED, NEVER_ANSWERING_CARD_SEED).await;
        let closing = asking.session.endpoint().clone();

        asking
            .stops_without_waiting_for_its_look(async move {
                closing
                    .close_within(SHUTDOWN_BOUND, &StandingClock::standing_now())
                    .await;
            })
            .await;
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_4_a_router_shut_down_while_its_session_looks_for_another_ends_the_look_and_waits_for_none_of_it()
     {
        let asking = AskingInVain::started(
            SHUT_DOWN_WHILE_ASKING_SEED,
            SECOND_NEVER_ANSWERING_CARD_SEED,
        )
        .await;
        let router = asking
            .session
            .endpoint()
            .start_router(|protocols| protocols);

        asking
            .stops_without_waiting_for_its_look(async move {
                router.shut_down_within_bound().await.unwrap();
            })
            .await;
    }

    const BOUND_CASES: u64 = 200;

    #[tokio::test(start_paused = true)]
    async fn spec_3_8_a_wait_gives_its_output_when_it_ends_before_the_shutdown_bound_and_is_given_up_at_the_bound_otherwise()
     {
        let bound_millis = u64::try_from(SHUTDOWN_BOUND.as_millis()).unwrap();
        let drawn_millis = NonZeroU64::new(2 * bound_millis).unwrap();
        for case in 0..BOUND_CASES {
            let ends_after = Duration::from_millis(Draws::seeded(case).below(drawn_millis));
            let ending = async {
                drop(timeout(ends_after, std::future::pending::<()>()).await);
                case
            };

            let output = within_the_bound(ending).await;

            assert_eq!(
                output,
                (ends_after < SHUTDOWN_BOUND).then_some(case),
                "a wait ending after {ends_after:?}"
            );
        }
    }

    #[tokio::test]
    async fn spec_3_13_a_router_whose_shutdown_never_ends_is_left_at_the_shutdown_bound_and_not_before()
     {
        let member = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
        let router = router_whose_shutdown_never_ends(member.endpoint());
        tokio::time::pause();
        let started = tokio::time::Instant::now();
        let mut shutdown = std::pin::pin!(router.shut_down_within_bound());

        let before_the_bound =
            timeout(SHUTDOWN_BOUND.saturating_sub(JUST_UNDER), &mut shutdown).await;
        assert!(before_the_bound.is_err(), "returned before the bound");
        let at_the_bound = timeout(JUST_UNDER, &mut shutdown)
            .await
            .unwrap_or_else(|_elapsed| {
                panic!("no end of the shutdown at the bound {SHUTDOWN_BOUND:?}")
            });

        assert!(
            matches!(
                at_the_bound,
                Err(RouterShutdownFailure::LeftAtItsBound { bound }) if bound == SHUTDOWN_BOUND
            ),
            "{at_the_bound:?}"
        );
        assert_ended_at_the_shutdown_bound(started.elapsed());
    }

    #[tokio::test]
    async fn spec_3_6_gate_admits_both_dial_directions_between_holders_of_the_secret() {
        let first = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
        let second = bind_node(SECOND_MEMBER_SEED, MEMBER_SECRET).await;

        for (dialer, acceptor) in [(&first, &second), (&second, &first)] {
            let (dialed, accepted) =
                dial_bound(&dialer.endpoint, &acceptor.endpoint, GOSSIP_ALPN).await;
            let (dialed, accepted) = (dialed.unwrap(), accepted.unwrap());
            assert_eq!(dialed.remote_id(), acceptor.endpoint.id());
            assert_eq!(accepted.remote_id(), dialer.endpoint.id());

            let (mut send, _unused_recv) = dialed.open_bi().await.unwrap();
            send.write_all(FIRST_STREAM_BYTES).await.unwrap();
            send.finish().unwrap();
            let (_unused_send, mut recv) = accepted.accept_bi().await.unwrap();
            assert_eq!(
                recv.read_to_end(FIRST_STREAM_BYTES.len()).await.unwrap(),
                FIRST_STREAM_BYTES
            );
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_dial_that_has_reached_its_peer_is_answered_though_the_connection_on_its_path_closed_meanwhile()
     {
        let dialer = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
        let peer = bind_node(SECOND_MEMBER_SEED, MEMBER_SECRET).await;
        let (earlier, _earlier_at_the_peer) =
            dial_bound(&dialer.endpoint, &peer.endpoint, DIRECT_ALPN).await;
        let earlier = earlier.unwrap();
        let dialed_from = dialer.endpoint.sockets_dialed_from();

        let (connected, _at_the_peer) = tokio::join!(
            dialer.endpoint.connect(peer.endpoint.addr(), DIRECT_ALPN),
            async {
                let first = peer.endpoint.next_dial_from(&dialed_from).await.unwrap();
                close_for_a_gone_process(&dialer.held_connections(), &earlier);
                let begun_anew = peer.endpoint.next_dial_from(&dialed_from).await.unwrap();
                (first.await, begun_anew)
            }
        );

        assert!(connected.is_ok(), "{:?}", connected.err());
    }

    #[tokio::test]
    async fn spec_3_8_a_dial_is_not_begun_anew_where_the_connection_on_its_path_closed_while_the_process_there_runs()
     {
        for closed_by_the_dialer in [true, false] {
            let dialer = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
            let peer = bind_node(SECOND_MEMBER_SEED, MEMBER_SECRET).await;
            let (earlier, earlier_at_the_peer) =
                dial_bound(&dialer.endpoint, &peer.endpoint, DIRECT_ALPN).await;
            let (earlier, earlier_at_the_peer) = (earlier.unwrap(), earlier_at_the_peer.unwrap());
            let dialed_from = dialer.endpoint.sockets_dialed_from();
            let (connected, at_the_peer) = tokio::join!(
                dialer.endpoint.connect(peer.endpoint.addr(), DIRECT_ALPN),
                async {
                    let only = peer.endpoint.next_dial_from(&dialed_from).await.unwrap();
                    let closing = if closed_by_the_dialer {
                        &earlier
                    } else {
                        &earlier_at_the_peer
                    };
                    closing.close(VarInt::from_u32(0), b"");
                    found_within(
                        DIAL_ARRIVES_WITHIN,
                        "register without the closed one",
                        async || {
                            connections_open_with(
                                &dialer.held_connections(),
                                peer.endpoint.id().into(),
                            )
                            .is_empty()
                            .then_some(())
                        },
                    )
                    .await
                    .or_fail_the_test();
                    only.await
                }
            );
            let (_connected, _at_the_peer) = (connected.unwrap(), at_the_peer.unwrap());

            let next = answered_within(
                DIAL_ARRIVES_WITHIN,
                "the next dial, and no other before",
                async {
                    tokio::join!(
                        dialer.endpoint.connect(peer.endpoint.addr(), DIRECT_ALPN),
                        async {
                            let reached = peer.endpoint.next_dial_from(&dialed_from).await;
                            reached.unwrap().await
                        }
                    )
                },
            )
            .await
            .or_fail_the_test();

            assert!(
                matches!(next, (Ok(_), Ok(_))),
                "closed by the dialer: {closed_by_the_dialer}, {next:?}"
            );
        }
    }

    #[tokio::test]
    async fn spec_3_8_two_dials_that_both_fail_end_with_the_failure_of_the_one_that_ended_last() {
        let dialer = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
        let peer = bind_node(SECOND_MEMBER_SEED, MEMBER_SECRET).await;
        let stranger = bind_node(STRANGER_SEED, MEMBER_SECRET).await;
        let (earlier, _earlier_at_the_peer) =
            dial_bound(&dialer.endpoint, &peer.endpoint, DIRECT_ALPN).await;
        let earlier = earlier.unwrap();
        let dialed_from = dialer.endpoint.sockets_dialed_from();
        let mut peer_or_stranger = peer.endpoint.addr();
        peer_or_stranger
            .addrs
            .extend(stranger.endpoint.addr().addrs);

        let (connected, _begun_anew) = tokio::join!(
            dialer.endpoint.connect(peer_or_stranger, DIRECT_ALPN),
            async {
                let first = peer.endpoint.next_dial_from(&dialed_from).await.unwrap();
                close_for_a_gone_process(&dialer.held_connections(), &earlier);
                let begun_anew = peer.endpoint.next_dial_from(&dialed_from).await.unwrap();
                let at_the_stranger = stranger.endpoint.next_dial_from(&dialed_from).await;
                at_the_stranger.unwrap().await.unwrap_err();
                first.refuse();
                begun_anew
            }
        );

        let failure = connected.unwrap_err();
        assert!(is_refusal_of_a_leaving_session(&failure), "{failure:?}");
    }

    fn dial_is_locally_rejected(outcome: &Result<Connection, ConnectError>) -> bool {
        matches!(
            outcome,
            Err(ConnectError::Connecting {
                source: ConnectingError::LocallyRejected { .. },
                ..
            })
        )
    }

    fn accept_is_locally_rejected(outcome: &Result<Connection, ConnectingError>) -> bool {
        matches!(outcome, Err(ConnectingError::LocallyRejected { .. }))
    }

    fn is_the_gate_timeout(waited: Duration) -> bool {
        SPEC_GATE_TIMEOUT <= waited && waited < SPEC_GATE_TIMEOUT_WITH_SLACK
    }

    #[tokio::test]
    async fn spec_3_15_test_21_another_secret_is_closed_in_both_dial_directions() {
        let member = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
        let outsider = bind_node(OUTSIDER_SEED, OUTSIDER_SECRET).await;

        for (dialer, acceptor) in [(&member, &outsider), (&outsider, &member)] {
            let started = Instant::now();
            let (dialed, accepted) =
                dial_bound(&dialer.endpoint, &acceptor.endpoint, GOSSIP_ALPN).await;
            assert!(started.elapsed() < SPEC_GATE_TIMEOUT);
            assert!(dial_is_locally_rejected(&dialed));
            assert!(accept_is_locally_rejected(&accepted));
        }
    }

    fn plain_endpoint_builder(seed: u8) -> iroh::endpoint::Builder {
        Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::from_bytes(&[seed; KEY_LEN]))
            .alpns(vec![GOSSIP_ALPN.to_vec(), DIRECT_ALPN.to_vec()])
    }

    async fn bind_plain_endpoint(seed: u8) -> Endpoint {
        plain_endpoint_builder(seed).bind().await.unwrap()
    }

    /// A plain endpoint whose peers can open no bidirectional stream to it, so the gate's own challenge waits on the connection.
    async fn bind_plain_endpoint_granting_no_streams(seed: u8) -> Endpoint {
        plain_endpoint_builder(seed)
            .transport_config(
                QuicTransportConfig::builder()
                    .max_concurrent_bidi_streams(NO_STREAMS_GRANTED)
                    .build(),
            )
            .bind()
            .await
            .unwrap()
    }

    fn spec_gate_proof(
        secret: [u8; KEY_LEN],
        nonce: &[u8; KEY_LEN],
        verifier: EndpointId,
        prover: EndpointId,
    ) -> [u8; KEY_LEN] {
        let gate_key = blake3::derive_key(SPEC_GATE_KEY_CONTEXT, &secret);
        let message = [nonce.as_slice(), verifier.as_bytes(), prover.as_bytes()].concat();
        *blake3::keyed_hash(&gate_key, &message).as_bytes()
    }

    #[tokio::test]
    async fn spec_3_6_peer_speaking_the_spec_challenge_is_admitted_and_gets_the_spec_proof_under_a_fresh_nonce_each_connection()
     {
        let member = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
        let peer = bind_plain_endpoint(SPEC_PEER_SEED).await;
        let (member_id, peer_id) = (member.endpoint.id(), peer.id());

        for draw in 0..CONNECTIONS_EACH_DRAWING_A_NONCE {
            let speak_the_spec_gate = async {
                let connection = peer
                    .connect(member.endpoint.addr(), GOSSIP_ALPN)
                    .await
                    .unwrap();
                let (mut challenge_send, mut proof_recv) = connection.open_bi().await.unwrap();
                challenge_send.write_all(&SPEC_PEER_NONCE).await.unwrap();
                challenge_send.finish().unwrap();
                let mut proof_received = [0; KEY_LEN];
                proof_recv.read_exact(&mut proof_received).await.unwrap();

                let (mut answer_send, mut nonce_recv) = connection.accept_bi().await.unwrap();
                let mut member_nonce = [0; KEY_LEN];
                nonce_recv.read_exact(&mut member_nonce).await.unwrap();
                let answer = spec_gate_proof(MEMBER_SECRET, &member_nonce, member_id, peer_id);
                answer_send.write_all(&answer).await.unwrap();
                answer_send.finish().unwrap();
                (connection, proof_received, member_nonce)
            };
            let ((_open_connection, proof_received, member_nonce), accepted) = tokio::join!(
                speak_the_spec_gate,
                accept_next_of(&member.endpoint, peer.bound_sockets())
            );

            assert_eq!(
                proof_received,
                spec_gate_proof(MEMBER_SECRET, &SPEC_PEER_NONCE, peer_id, member_id)
            );
            assert_eq!(member_nonce, drawn_nonce(draw));
            assert_eq!(accepted.unwrap().remote_id(), peer_id);
        }
    }

    #[tokio::test]
    async fn spec_3_14_gate_timeout_closes_a_peer_that_never_answers_in_both_dial_directions() {
        let member = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
        let silent = bind_plain_endpoint(SILENT_PEER_SEED).await;

        let started = Instant::now();
        let (dialed, _held_by_silent) = tokio::join!(
            member.endpoint.connect(silent.addr(), GOSSIP_ALPN),
            accept_next(&silent, member.endpoint.sockets_dialed_from())
        );
        assert!(is_the_gate_timeout(started.elapsed()));
        assert!(dial_is_locally_rejected(&dialed));

        let started = Instant::now();
        let (closed_by_member, accepted) = tokio::join!(
            async {
                let connection = silent
                    .connect(member.endpoint.addr(), GOSSIP_ALPN)
                    .await
                    .unwrap();
                connection.closed().await
            },
            accept_next_of(&member.endpoint, silent.bound_sockets())
        );
        assert!(is_the_gate_timeout(started.elapsed()));
        assert!(accept_is_locally_rejected(&accepted));
        assert!(
            matches!(
                &closed_by_member,
                ConnectionError::ApplicationClosed(close)
                    if close.error_code == VarInt::from_u32(GATE_CLOSE_CODE_ON_THE_WIRE)
                        && close.reason.as_ref() == GATE_CLOSE_REASON_ON_THE_WIRE
            ),
            "{closed_by_member:?}"
        );
    }

    #[tokio::test]
    async fn spec_3_14_gate_timeout_ends_once_the_handed_clock_reads_the_timeout_past_the_gate_start()
     {
        let clock = StandingClock::standing_an_hour_ahead();
        let member = bind_node_holding(
            MEMBER_SEED,
            MEMBER_SECRET,
            Vec::new(),
            |_ignored_reason: GateFailure| {},
            HeldConnections::new(clock.monotonic(), dropping_transport()),
        )
        .await;
        let silent = bind_plain_endpoint(SILENT_PEER_SEED).await;
        let gate_deadline = later_by(clock.monotonic().now(), SPEC_GATE_TIMEOUT);
        let gate_closed = AtomicBool::new(false);

        let dial_to_the_silent_peer = async {
            let (dialed, _held_by_silent) = tokio::join!(
                member.endpoint.connect(silent.addr(), GOSSIP_ALPN),
                accept_next(&silent, member.endpoint.sockets_dialed_from())
            );
            gate_closed.store(true, Ordering::SeqCst);
            dialed
        };
        let handed_clock_moved_to_the_deadline = async {
            clock.asked_to_wake("the gate timeout", gate_deadline).await;
            clock.move_forward(SPEC_GATE_TIMEOUT.saturating_sub(JUST_UNDER));
            let closed_early = unexpectedly_found_within(GATE_STILL_OPEN_FOR, async || {
                gate_closed.load(Ordering::SeqCst).then_some(())
            })
            .await;
            assert!(
                closed_early.is_none(),
                "the gate closed {JUST_UNDER:?} before the handed clock read its timeout"
            );
            clock.move_forward(JUST_UNDER);
            found_within(
                GATE_CLOSE_WAIT,
                "the gate closing the connection once the handed clock reads its timeout",
                async || gate_closed.load(Ordering::SeqCst).then_some(()),
            )
            .await
            .or_fail_the_test();
        };
        let (dialed, ()) =
            tokio::join!(dial_to_the_silent_peer, handed_clock_moved_to_the_deadline);

        assert!(dial_is_locally_rejected(&dialed));
    }

    #[tokio::test]
    async fn spec_3_6_direct_alpn_accepts_any_node_id_without_the_gate() {
        let member = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
        let stranger = bind_plain_endpoint(STRANGER_SEED).await;

        let started = Instant::now();
        let (dialed, accepted) = tokio::join!(
            stranger.connect(member.endpoint.addr(), DIRECT_ALPN),
            accept_next_of(&member.endpoint, stranger.bound_sockets())
        );
        assert!(started.elapsed() < SPEC_GATE_TIMEOUT);
        let (dialed, accepted) = (dialed.unwrap(), accepted.unwrap());
        assert_eq!(accepted.remote_id(), stranger.id());
        assert_eq!(accepted.alpn(), SPEC_DIRECT_ALPN);
        assert_eq!(dialed.close_reason(), None);
        assert_eq!(
            dialed.remote_id(),
            SecretKey::from_bytes(&[MEMBER_SEED; KEY_LEN]).public()
        );
    }

    #[test]
    fn spec_3_14_quic_transport_config_sets_the_idle_timeout_to_10000_ms() {
        let rendered = format!("{:?}", quic_transport_config().build());

        assert!(
            rendered.contains(SPEC_QUIC_IDLE_TIMEOUT_RENDERED),
            "{SPEC_QUIC_IDLE_TIMEOUT_RENDERED} is not in {rendered}"
        );
    }

    #[tokio::test]
    async fn spec_3_14_quic_idle_timeout_closes_a_connection_whose_peer_vanished() {
        let member = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
        let member_addr = member.endpoint.addr();
        let (vanish, vanish_order) = tokio::sync::oneshot::channel::<()>();
        let (tell_sockets, peers_sockets) = tokio::sync::oneshot::channel();
        let vanishing_peer = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let peer_and_connection = runtime.block_on(async move {
                let peer = bind_plain_endpoint(VANISHING_PEER_SEED).await;
                tell_sockets.send(peer.bound_sockets()).unwrap();
                let connection = peer.connect(member_addr, DIRECT_ALPN).await.unwrap();
                let _ordered_or_dropped = vanish_order.await;
                (peer, connection)
            });
            runtime.shutdown_background();
            peer_and_connection
        });

        let accepted = accept_next_of(&member.endpoint, peers_sockets.await.unwrap())
            .await
            .unwrap();
        let keep_alives_before = accepted.stats().frame_tx.ping;
        let awaited =
            format!("{KEEP_ALIVES_SENT_WHILE_THE_PEER_LIVES} keep-alives sent to the live peer");
        found_within(PEER_LIFE_WAIT, &awaited, async || {
            (accepted.stats().frame_tx.ping
                >= keep_alives_before + u64::from(KEEP_ALIVES_SENT_WHILE_THE_PEER_LIVES))
            .then_some(())
        })
        .await
        .or_fail_the_test();
        vanish.send(()).unwrap();
        let _silenced_peer = tokio::task::spawn_blocking(move || vanishing_peer.join())
            .await
            .unwrap()
            .unwrap();
        let started = Instant::now();
        let closed = accepted.closed().await;
        let waited = started.elapsed();

        assert!(matches!(closed, ConnectionError::TimedOut));
        assert!(
            SPEC_QUIC_IDLE_TIMEOUT_EARLIEST <= waited && waited < SPEC_QUIC_IDLE_TIMEOUT_LATEST
        );
    }

    #[must_use]
    async fn dial_by_card_id(
        dialer: &NodeEndpoint,
        acceptor: &NodeEndpoint,
    ) -> Option<(Connection, Connection)> {
        let (dial_outcome, accept_outcome) = tokio::join!(
            timeout(
                LOCAL_DIAL_WAIT,
                dialer.endpoint.connect(acceptor.endpoint.id(), DIRECT_ALPN)
            ),
            timeout(
                LOCAL_DIAL_WAIT,
                accept_next_of(&acceptor.endpoint, dialer.endpoint.sockets_dialed_from())
            )
        );
        Some((dial_outcome.ok()?.ok()?, accept_outcome.ok()?.ok()?))
    }

    #[tokio::test]
    async fn spec_3_8_dial_by_card_id_reaches_the_address_the_node_fed() {
        let member = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
        let peer = bind_node(SECOND_MEMBER_SEED, MEMBER_SECRET).await;

        member.replace_address(peer.endpoint.addr());

        let (dialed, accepted) = dial_by_card_id(&member, &peer).await.expect(
            "the member dialed the peer by its card id and the peer accepted within LOCAL_DIAL_WAIT",
        );
        assert_eq!(dialed.remote_id(), peer.endpoint.id());
        assert_eq!(accepted.remote_id(), member.endpoint.id());
    }

    /// What stands at the address where a member looks for a card, by its seed and what it does with a dial.
    struct StandsThere {
        named: &'static str,
        seed: u8,
        meets: fn(iroh::endpoint::Incoming),
        leaves: bool,
    }

    #[tokio::test]
    async fn doubled_key_decision_11_a_leaving_session_is_told_by_its_refusal_from_a_stranger_that_shows_its_own_key()
     {
        for stands_there in [
            StandsThere {
                named: "end of a dial that the session refuses",
                seed: SECOND_MEMBER_SEED,
                meets: iroh::endpoint::Incoming::refuse,
                leaves: true,
            },
            StandsThere {
                named: "end of a dial whose session goes during the handshake",
                seed: SECOND_MEMBER_SEED,
                meets: |dial| drop(dial.accept()),
                leaves: true,
            },
            StandsThere {
                named: "end of a dial that another key answers",
                seed: STRANGER_SEED,
                meets: |dial| drop(tokio::spawn(dial.accept().unwrap())),
                leaves: false,
            },
        ] {
            let member = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
            let there = bind_node(stands_there.seed, MEMBER_SECRET).await;
            let card = SecretKey::from_bytes(&[SECOND_MEMBER_SEED; KEY_LEN]).public();
            let address = EndpointAddr::from_parts(card, there.endpoint.addr().addrs);

            let ended = answered_within(LOCAL_DIAL_WAIT, stands_there.named, async {
                tokio::select! {
                    dialed = member.endpoint.connect(address, DIRECT_ALPN) => dialed,
                    never = async {
                        loop {
                            (stands_there.meets)(there.endpoint.accept().await.unwrap());
                        }
                    } => never,
                }
            })
            .await
            .or_fail_the_test();

            let refusal = ended.unwrap_err();
            assert_eq!(
                is_refusal_of_a_leaving_session(&refusal),
                stands_there.leaves,
                "{}: {refusal:?}",
                stands_there.named
            );
        }
    }

    #[tokio::test]
    async fn spec_3_6_no_discovery_service_finds_a_card_the_node_never_fed() {
        let member = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
        let unfed = bind_node(SECOND_MEMBER_SEED, MEMBER_SECRET).await;

        let dialed = member
            .endpoint
            .connect(unfed.endpoint.id(), DIRECT_ALPN)
            .await;

        assert!(matches!(
            dialed,
            Err(ConnectError::Connect {
                source: ConnectWithOptsError::NoAddress { .. },
                ..
            })
        ));
        assert_eq!(member.endpoint.address_lookup().unwrap().len(), 2);
        assert_eq!(
            addresses_looked_up(&member.endpoint, unfed.endpoint.id()).await,
            None
        );
    }

    #[tokio::test]
    async fn spec_3_6_a_card_whose_fed_address_names_no_relay_is_looked_for_at_the_relays_of_the_known_hosts()
     {
        let known = relay_url(FIRST_HOST_RELAY);
        let direct = TransportAddr::Ip(DIRECT_ADDRESS_NOBODY_HOLDS);
        let at_the_known_relay = TransportAddr::Relay(known.clone());
        let at_its_own_relay = TransportAddr::Relay(relay_url(SECOND_HOST_RELAY));
        let both_known = vec![known.clone(), relay_url(SECOND_HOST_RELAY)];
        let at_both_known_relays = vec![at_the_known_relay.clone(), at_its_own_relay.clone()];
        for (fed, known_relays, found) in [
            (
                vec![],
                vec![known.clone()],
                vec![at_the_known_relay.clone()],
            ),
            (
                vec![direct.clone()],
                vec![known.clone()],
                vec![direct.clone(), at_the_known_relay],
            ),
            (
                vec![at_its_own_relay.clone()],
                vec![known],
                vec![at_its_own_relay],
            ),
            (vec![direct.clone()], vec![], vec![direct]),
            (vec![], both_known, at_both_known_relays),
        ] {
            let member = bind_node_with_relays(MEMBER_SEED, MEMBER_SECRET, known_relays).await;
            if !fed.is_empty() {
                member.replace_address(EndpointAddr::from_parts(tested_peer(), fed.clone()));
            }

            assert_eq!(
                addresses_looked_up(&member.endpoint, tested_peer()).await,
                Some(found.into_iter().collect()),
                "fed: {fed:?}"
            );
            assert_eq!(
                fed_address_looked_up(member.endpoint.address_lookup().unwrap(), tested_peer())
                    .await,
                (!fed.is_empty()).then(|| EndpointAddr::from_parts(tested_peer(), fed.clone())),
                "fed: {fed:?}"
            );
        }
    }

    #[tokio::test]
    async fn spec_3_6_a_card_is_looked_for_at_the_relays_the_map_holds_when_it_is_looked_for() {
        let held_at_binding = relay_url(FIRST_HOST_RELAY);
        let learned_later = relay_url(SECOND_HOST_RELAY);
        let member =
            bind_node_with_relays(MEMBER_SEED, MEMBER_SECRET, vec![held_at_binding.clone()]).await;
        assert_eq!(
            addresses_looked_up(&member.endpoint, tested_peer()).await,
            Some(BTreeSet::from([TransportAddr::Relay(
                held_at_binding.clone()
            )]))
        );

        member
            .hold_relays_in_use(&relays_of_one_host(&[(&held_at_binding, false)]))
            .await;
        assert_eq!(
            addresses_looked_up(&member.endpoint, tested_peer()).await,
            None
        );

        member
            .hold_relays_in_use(&relays_of_one_host(&[(&learned_later, true)]))
            .await;
        assert_eq!(
            addresses_looked_up(&member.endpoint, tested_peer()).await,
            Some(BTreeSet::from([TransportAddr::Relay(learned_later)]))
        );
    }

    /// The relays of one known host, each with whether it is in use.
    fn relays_of_one_host(relays: &[(&RelayUrl, bool)]) -> KnownRelays {
        relays
            .iter()
            .map(|&(relay, is_in_use)| {
                let known = KnownRelay {
                    host: ShortId::from(tested_peer()),
                    is_in_use,
                };
                (relay.clone(), known)
            })
            .collect()
    }

    #[tokio::test]
    async fn each_host_is_known_by_itself_5_an_endpoint_on_loopback_alone_holds_no_relay_of_a_known_host()
     {
        let learned = relay_url(FIRST_HOST_RELAY);
        let session = bind_node_on_loopback_alone(MEMBER_SEED).await;

        session
            .hold_relays_in_use(&relays_of_one_host(&[(&learned, true)]))
            .await;

        assert!(!session.relay_map().contains(&learned));
    }

    #[tokio::test]
    async fn spec_3_6_a_session_of_a_network_without_a_host_looks_for_a_card_never_fed_nowhere() {
        let session = bind_node_on_loopback_alone(MEMBER_SEED).await;

        assert_eq!(
            addresses_looked_up(&session.endpoint, tested_peer()).await,
            None
        );
        let dialed = session.endpoint.connect(tested_peer(), DIRECT_ALPN).await;

        assert!(matches!(
            dialed,
            Err(ConnectError::Connect {
                source: ConnectWithOptsError::NoAddress { .. },
                ..
            })
        ));
    }

    #[tokio::test]
    async fn spec_3_8_replacing_a_card_address_drops_the_old_one() {
        let member = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
        let peer = bind_node(SECOND_MEMBER_SEED, MEMBER_SECRET).await;
        let black_hole = std::net::UdpSocket::bind(LOOPBACK_ANY_PORT).unwrap();
        let unanswered_address = EndpointAddr::from_parts(
            peer.endpoint.id(),
            [TransportAddr::Ip(black_hole.local_addr().unwrap())],
        );

        member.replace_address(peer.endpoint.addr());
        member.replace_address(unanswered_address);
        let accepting = tokio::spawn({
            let peer = peer.endpoint.clone();
            let members_sockets = member.endpoint.sockets_dialed_from();
            async move { accept_next_of(&peer, members_sockets).await }
        });
        let dialed_through_the_unanswered_address = timeout(
            UNANSWERED_DIAL_ENDS_WITHIN,
            member.endpoint.connect(peer.endpoint.id(), DIRECT_ALPN),
        )
        .await
        .unwrap_or_else(|_elapsed| {
            panic!("the dial by card id did not end within {UNANSWERED_DIAL_ENDS_WITHIN:?}")
        });
        accepting.abort();
        assert!(
            dialed_through_the_unanswered_address.is_err(),
            "a dial by card id reached the peer though its only address is unanswered: {dialed_through_the_unanswered_address:?}"
        );

        member.replace_address(peer.endpoint.addr());
        assert!(dial_by_card_id(&member, &peer).await.is_some());
    }

    #[tokio::test]
    async fn each_host_is_known_by_itself_2_the_relay_map_loses_a_relay_that_is_down_and_gains_each_in_use()
     {
        let first_relay = relay_url(FIRST_HOST_RELAY);
        let second_relay = relay_url(SECOND_HOST_RELAY);
        let member =
            bind_node_with_relays(MEMBER_SEED, MEMBER_SECRET, vec![first_relay.clone()]).await;

        member
            .hold_relays_in_use(&relays_of_one_host(&[(&first_relay, false)]))
            .await;
        assert!(
            member
                .endpoint
                .remove_relay_past_the_guard(&first_relay)
                .await
                .is_none()
        );

        member
            .hold_relays_in_use(&relays_of_one_host(&[
                (&first_relay, true),
                (&second_relay, true),
            ]))
            .await;
        for relay in [&first_relay, &second_relay] {
            assert!(
                member
                    .endpoint
                    .remove_relay_past_the_guard(relay)
                    .await
                    .is_some()
            );
        }
    }

    #[tokio::test]
    async fn spec_3_8_removing_a_relay_the_map_does_not_hold_records_no_relay_map_edit_and_a_held_one_records_one()
     {
        let held_relay = relay_url(FIRST_HOST_RELAY);
        let (record, mut recorded) = crate::test_waits::recorded_events();
        let connections = HeldConnections::new(
            Arc::new(crate::clock::RuntimeClock),
            TransportRecord::new(record, crate::net::direct::tests::test_salt()),
        );
        let member = bind_node_holding(
            MEMBER_SEED,
            MEMBER_SECRET,
            vec![held_relay.clone()],
            |_ignored_reason: GateFailure| {},
            connections,
        )
        .await;
        crate::net::direct::tests::recorded_so_far(&mut recorded);

        let unheld_relay = relay_url(UNKNOWN_HOST_RELAY);
        member
            .hold_relays_in_use(&relays_of_one_host(&[
                (&unheld_relay, false),
                (&held_relay, true),
            ]))
            .await;
        let after_the_absent_relay = crate::net::direct::tests::recorded_so_far(&mut recorded);
        member
            .hold_relays_in_use(&relays_of_one_host(&[(&held_relay, false)]))
            .await;
        let after_the_held_relay = crate::net::direct::tests::recorded_so_far(&mut recorded);

        let edits = |events: &[crate::test_waits::RecordedEvent]| {
            events
                .iter()
                .filter(|(name, _fields)| *name == RELAY_MAP_EDITED)
                .count()
        };
        assert_eq!(
            edits(&after_the_absent_relay),
            0,
            "{after_the_absent_relay:?}"
        );
        assert_eq!(edits(&after_the_held_relay), 1, "{after_the_held_relay:?}");
        let (_name, held_edit_fields) = after_the_held_relay
            .iter()
            .find(|(name, _fields)| *name == RELAY_MAP_EDITED)
            .unwrap();
        assert_eq!(
            held_edit_fields.first(),
            Some(&("edit", serde_json::Value::from("removed"))),
            "{held_edit_fields:?}"
        );
    }

    #[tokio::test]
    async fn spec_3_8_adding_a_relay_the_map_holds_leaves_its_entry_untouched() {
        let first_relay = relay_url(FIRST_HOST_RELAY);
        let member =
            bind_node_with_relays(MEMBER_SEED, MEMBER_SECRET, vec![first_relay.clone()]).await;
        let entry_without_address_discovery = Arc::new(RelayConfig::new(first_relay.clone(), None));
        member
            .endpoint
            .insert_relay_past_the_guard(first_relay.clone(), entry_without_address_discovery)
            .await;

        member
            .hold_relays_in_use(&relays_of_one_host(&[(&first_relay, true)]))
            .await;

        let entry = member
            .endpoint
            .remove_relay_past_the_guard(&first_relay)
            .await
            .unwrap();
        assert_eq!(entry.quic, None);
    }

    /// Requires iroh's own address of the endpoint, which it offers a peer when it looks for a direct path, to hold every announced address.
    #[track_caller]
    fn assert_iroh_was_given(endpoint: &BoundEndpoint, announced: &[SocketAddr]) {
        let known_to_iroh: Vec<SocketAddr> = endpoint.addr().ip_addrs().copied().collect();
        for address in announced {
            assert!(
                known_to_iroh.contains(address),
                "{address} not among {known_to_iroh:?}"
            );
        }
    }

    #[tokio::test]
    async fn member_wishes_decision_10_an_endpoint_given_addresses_announces_them_first_in_their_order_before_and_after_a_rebind()
     {
        const ANNOUNCED: [&str; 2] = ["203.0.113.9:4001", "192.0.2.1:4003"];
        let announced: Vec<AnnouncedAddress> =
            ANNOUNCED.iter().map(|text| text.parse().unwrap()).collect();
        let sockets: Vec<SocketAddr> = ANNOUNCED.iter().map(|text| text.parse().unwrap()).collect();
        let node = NodeEndpoint::bind(
            SecretKey::from_bytes(&[MEMBER_SEED; KEY_LEN]),
            gate_key_of(MEMBER_SECRET),
            crate::net::way_to_relays::WayOut::default(),
            |nonce: &mut [u8; KEY_LEN]| *nonce = drawn_nonce(0),
            |_ignored_reason: GateFailure| {},
            crate::net::direct::tests::unrecorded_register(),
            EndpointPlacement::OnEveryAddress(ChosenPlacement {
                announced: AnnouncedAddresses::try_from(announced).unwrap(),
                ..ChosenPlacement::default()
            }),
        )
        .await
        .unwrap();
        assert!(node.endpoint.wire_addr().direct().starts_with(&sockets));
        assert_iroh_was_given(&node.endpoint, &sockets);

        let rebound = node.released().await.bind(&BTreeSet::new()).await.unwrap();

        assert!(rebound.endpoint.wire_addr().direct().starts_with(&sockets));
        assert_iroh_was_given(&rebound.endpoint, &sockets);
    }

    /// The sockets of the endpoint, the IPv4 one before the IPv6 one.
    fn sockets_by_family(endpoint: &BoundEndpoint) -> Vec<SocketAddr> {
        let mut sockets = endpoint.iroh.bound_sockets();
        sockets.sort_unstable();
        sockets
    }

    /// A socket of the address on a port no other running test of this user is given and no operating system hands out by itself.
    fn socket_of_its_own_on(address: IpAddr) -> SocketAddr {
        SocketAddr::from((address, port_for_one_test().get()))
    }

    /// A node bound on ports of its own, so whoever takes one of them while it is let go is the test.
    async fn bind_node_on_ports_of_its_own() -> NodeEndpoint {
        let handed_out = bind_node(MEMBER_SEED, MEMBER_SECRET).await;
        let of_its_own: Vec<SocketAddr> = sockets_by_family(&handed_out.endpoint)
            .iter()
            .map(|socket| socket_of_its_own_on(socket.ip()))
            .collect();
        let node = Binding {
            ports_had: PortsHad::of(&of_its_own),
            ..handed_out.released().await
        }
        .bind(&BTreeSet::new())
        .await
        .unwrap();
        assert_eq!(sockets_by_family(&node.endpoint), of_its_own);
        node
    }

    /// A socket that takes the port on the family of the other socket alone, refused while that one is open.
    fn taker_of_the_port_of(socket: &SocketAddr) -> std::io::Result<UdpSocket> {
        let loopback = match socket {
            SocketAddr::V4(_) => IpAddr::from(Ipv4Addr::LOCALHOST),
            SocketAddr::V6(_) => IpAddr::from(Ipv6Addr::LOCALHOST),
        };
        UdpSocket::bind((loopback, socket.port()))
    }

    /// Past the shutdown bound, by which a step of a rebind that waits for no queued socket close must have ended.
    const STEP_WITH_CLOSES_HELD_UP_WITHIN: Duration = SHUTDOWN_BOUND.saturating_mul(2);

    /// Runs the test on a runtime with a single blocking thread, which one wait keeps from every socket close queued on it.
    fn on_a_single_blocking_thread<Output>(test: impl Future<Output = Output>) -> Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap()
            .block_on(test)
    }

    /// Keeps the runtime's single blocking thread busy, so no socket close queued on it runs, until what it gives is dropped.
    fn queued_closes_held_up() -> std::sync::mpsc::Sender<()> {
        let (until_dropped, busy) = std::sync::mpsc::channel::<()>();
        drop(tokio::task::spawn_blocking(move || busy.recv()));
        until_dropped
    }

    #[test]
    fn a_rebind_keeps_its_ports_6_a_released_endpoint_has_closed_its_sockets_and_is_rebound_on_their_ports()
     {
        on_a_single_blocking_thread(async {
            let node = bind_node_on_ports_of_its_own().await;
            let had = sockets_by_family(&node.endpoint);
            let held_up = queued_closes_held_up();

            let released = answered_within(
                STEP_WITH_CLOSES_HELD_UP_WITHIN,
                "release of the endpoint while its blocking thread stays busy",
                node.released(),
            )
            .await
            .or_fail_the_test();

            let mut closed = had.clone();
            closed.retain(|socket| taker_of_the_port_of(socket).is_ok());
            assert_eq!(closed, had);
            drop(held_up);
            let rebound = released.bind(&BTreeSet::new()).await.unwrap();
            assert_eq!(sockets_by_family(&rebound.endpoint), had);
        });
    }

    /// A hook whose drop, and with it the drop of the endpoint that holds it, ends only once the other end of its channel is dropped.
    #[derive(Debug)]
    struct DropHeldUp(Mutex<std::sync::mpsc::Receiver<()>>);

    impl EndpointHooks for DropHeldUp {}

    impl Drop for DropHeldUp {
        fn drop(&mut self) {
            self.0.get_mut().unwrap().recv().unwrap_or_default();
        }
    }

    /// A node whose endpoint holds the hook, and so is dropped only once the hook lets it.
    async fn bind_node_with(drop_held_up: DropHeldUp) -> NodeEndpoint {
        let binding = bind_node(MEMBER_SEED, MEMBER_SECRET).await.released().await;
        let held_up = binding
            .unplaced_builder(&BTreeSet::new())
            .hooks(drop_held_up)
            .bind()
            .await
            .unwrap();
        NodeEndpoint {
            endpoint: BoundEndpoint::of(
                held_up,
                AnnouncedAddresses::default(),
                None,
                binding.connections.clone(),
            ),
            binding,
        }
    }

    #[test]
    fn a_rebind_keeps_its_ports_6_a_release_that_waits_for_the_drop_lets_another_task_of_its_runtime_run()
     {
        let (until_dropped, drop_held_up) = std::sync::mpsc::channel();
        let (release_awaited, at_the_other_tasks_turn) = std::sync::mpsc::channel();
        let member = std::thread::spawn(move || {
            on_a_single_blocking_thread(async {
                let old = bind_node_with(DropHeldUp(Mutex::new(drop_held_up))).await;
                old.endpoint
                    .close_within(SHUTDOWN_BOUND, &RuntimeClock)
                    .await;
                let released = Cell::new(false);
                tokio::join!(
                    biased;
                    async {
                        old.released().await;
                        released.set(true);
                    },
                    async { release_awaited.send(!released.get()).unwrap() },
                );
            });
        });

        let release_awaited = at_the_other_tasks_turn.recv_timeout(STEP_WITH_CLOSES_HELD_UP_WITHIN);

        drop(until_dropped);
        member.join().unwrap();
        assert_eq!(
            release_awaited,
            Ok(true),
            "whether the release still waited for the drop at the other task's turn"
        );
    }

    #[test]
    fn a_rebind_keeps_its_ports_6_an_old_endpoint_whose_drop_never_ends_holds_up_neither_the_rebind_past_its_bound_nor_the_runtimes_end()
     {
        let (until_dropped, drop_held_up) = std::sync::mpsc::channel();
        let (ended, once_ended) = std::sync::mpsc::channel();
        let member = std::thread::spawn(move || {
            let awaited_for = on_a_single_blocking_thread(async {
                let old = bind_node_with(DropHeldUp(Mutex::new(drop_held_up))).await;
                let began = Instant::now();
                let released = old.released().await;
                let awaited_for = began.elapsed();
                released.bind(&BTreeSet::new()).await.unwrap();
                awaited_for
            });
            ended.send(awaited_for).unwrap();
        });

        let awaited_for = once_ended.recv_timeout(STEP_WITH_CLOSES_HELD_UP_WITHIN);

        drop(until_dropped);
        member.join().unwrap();
        let awaited_for = awaited_for.unwrap_or_else(|_missed| {
            panic!(
                "no end of the rebind and of its runtime within {STEP_WITH_CLOSES_HELD_UP_WITHIN:?}"
            )
        });
        assert!(awaited_for >= SHUTDOWN_BOUND, "{awaited_for:?}");
    }

    /// The families whose port somebody takes, IPv4 before IPv6, in each case the rebind is to tell apart.
    const TAKEN_BY_FAMILY: [[bool; 2]; 3] = [[true, false], [false, true], [true, true]];

    /// The sockets of the families whose port is to be taken.
    fn sockets_to_take(had: &[SocketAddr], taken_by_family: [bool; 2]) -> Vec<SocketAddr> {
        had.iter()
            .zip(taken_by_family)
            .filter_map(|(socket, taken)| taken.then_some(*socket))
            .collect()
    }

    /// Whether the bind changed the port of each family the endpoint had, while no socket it queues to be closed is closed before it first waits.
    async fn families_changed_by_the_bind(released: Binding, had: &[SocketAddr]) -> Vec<bool> {
        let no_relays = BTreeSet::new();
        let held_up = queued_closes_held_up();
        let (rebound, ()) = tokio::join!(
            biased;
            answered_within(
                STEP_WITH_CLOSES_HELD_UP_WITHIN,
                "end of the bind whose blocking thread came free once it first waited",
                released.bind(&no_relays),
            ),
            async { drop(held_up) },
        );
        sockets_by_family(&rebound.or_fail_the_test().unwrap().endpoint)
            .iter()
            .zip(had)
            .map(|(has, had)| has != had)
            .collect()
    }

    #[test]
    fn a_rebind_keeps_its_ports_5_a_port_taken_meanwhile_gives_another_one_on_its_family_alone() {
        on_a_single_blocking_thread(async {
            for taken_by_family in TAKEN_BY_FAMILY {
                let node = bind_node_on_ports_of_its_own().await;
                let had = sockets_by_family(&node.endpoint);
                let released = node.released().await;
                let _takers: Vec<UdpSocket> = sockets_to_take(&had, taken_by_family)
                    .iter()
                    .map(|socket| taker_of_the_port_of(socket).unwrap())
                    .collect();

                let changed = families_changed_by_the_bind(released, &had).await;

                assert_eq!(changed, taken_by_family[..had.len()]);
            }
        });
    }

    /// A thief of the socket's port that waits for iroh's own line on the socket, which iroh writes the moment before it asks for the port.
    struct ThiefAtTheAsk {
        socket: SocketAddr,
        stolen: OnceLock<UdpSocket>,
    }

    impl<S: tracing::Subscriber> Layer<S> for ThiefAtTheAsk {
        fn on_event(&self, line: &tracing::Event<'_>, _context: Context<'_, S>) {
            let mut named = NamedSocket {
                sought: self.socket.to_string(),
                found: false,
            };
            line.record(&mut named);
            if named.found {
                self.stolen
                    .get_or_init(|| taker_of_the_port_of(&self.socket).unwrap());
            }
        }
    }

    /// Whether a line of iroh's names the socket sought.
    struct NamedSocket {
        sought: String,
        found: bool,
    }

    impl Visit for NamedSocket {
        fn record_debug(&mut self, _field: &Field, value: &dyn fmt::Debug) {
            self.found |= format!("{value:?}") == self.sought;
        }
    }

    /// A second listener beside the thieves, deaf to every line: with a single one in the process, `tracing` asks the thread that is first to write a line whether anybody listens, and holds that thread's no against every other.
    fn deaf_listener() -> Dispatch {
        Dispatch::new(Registry::default().with(LevelFilter::OFF))
    }

    #[test]
    fn a_rebind_keeps_its_ports_5_a_port_taken_the_moment_the_rebind_asks_for_it_gives_another_one_on_its_family_alone()
     {
        let _beside_the_thieves = deaf_listener();
        on_a_single_blocking_thread(async {
            for taken_by_family in TAKEN_BY_FAMILY {
                let node = bind_node_on_ports_of_its_own().await;
                let had = sockets_by_family(&node.endpoint);
                let released = node.released().await;
                let thieves: Vec<ThiefAtTheAsk> = sockets_to_take(&had, taken_by_family)
                    .into_iter()
                    .map(|socket| ThiefAtTheAsk {
                        socket,
                        stolen: OnceLock::new(),
                    })
                    .collect();
                let _thieves_at_work =
                    tracing::subscriber::set_default(Registry::default().with(thieves));

                let changed = families_changed_by_the_bind(released, &had).await;

                assert_eq!(changed, taken_by_family[..had.len()]);
            }
        });
    }

    #[tokio::test]
    async fn spec_3_8_a_rebound_endpoint_keeps_its_key_lookup_relay_map_and_gate_and_the_old_one_closes()
     {
        let added_relay = relay_url(SECOND_HOST_RELAY);
        let (member, recorded) =
            bind_node_recording_gate_closings(MEMBER_SEED, MEMBER_SECRET).await;
        let peer = bind_node(SECOND_MEMBER_SEED, MEMBER_SECRET).await;
        let outsider = bind_plain_endpoint(OUTSIDER_SEED).await;
        member.replace_address(peer.endpoint.addr());
        member
            .hold_relays_in_use(&relays_of_one_host(&[(&added_relay, true)]))
            .await;
        let before = member.endpoint.clone();

        let member = member
            .released()
            .await
            .bind(&BTreeSet::new())
            .await
            .unwrap();

        assert!(before.is_closed());
        assert!(!member.endpoint.is_closed());
        assert_eq!(member.endpoint.id(), before.id());
        assert!(
            member
                .endpoint
                .remove_relay_past_the_guard(&added_relay)
                .await
                .is_some()
        );
        let (dialed, accepted) = dial_by_card_id(&member, &peer).await.expect(
            "the member dialed the peer by its card id and the peer accepted within LOCAL_DIAL_WAIT",
        );
        assert_eq!(dialed.remote_id(), peer.endpoint.id());
        assert_eq!(accepted.remote_id(), member.endpoint.id());
        let (dialed, _held_by_outsider) = tokio::join!(
            member.endpoint.connect(outsider.addr(), GOSSIP_ALPN),
            accept_next(&outsider, member.endpoint.sockets_dialed_from())
        );
        assert!(dial_is_locally_rejected(&dialed));
        let closing = the_one_closing(&recorded);
        assert!(matches!(closing.reason, GateFailureReason::Timeout));
        assert_written_as(closing, outsider.id(), "dialed", "timeout");
    }

    #[track_caller]
    fn the_one_closing(recorded: &Mutex<Vec<GateFailure>>) -> GateFailure {
        let mut closings = recorded.lock().unwrap();
        assert_eq!(closings.len(), 1, "{closings:?}");
        closings.pop().unwrap()
    }

    /// What standard error says of a connection that ended before the other side proved the network's secret, up to the reason.
    const ENDED_EARLY_OPENING: &str = "a connection ended before the other side showed that it holds this network's secret. This is usual for about half a minute after a host or another member starts again. It is unusual when it goes on while none does: then the other side is no member, or has another secret (";

    /// Requires the closing's event to hold these fields and returns its line on standard error.
    #[track_caller]
    fn line_of_closing_written_as(
        closing: GateFailure,
        peer: EndpointId,
        direction: &str,
        reason: &str,
    ) -> String {
        let event = crate::event::Event::from(TransportEvent::GateClosed(closing));
        let written = event.fields();
        let (connection, rest) = written.split_first().unwrap();
        assert_eq!(connection.0, "connection");
        assert!(connection.1.is_u64(), "{connection:?}");
        assert_eq!(
            rest,
            [
                ("peer", serde_json::Value::from(ShortId::from(peer).text())),
                ("direction", serde_json::Value::from(direction)),
                ("reason", serde_json::Value::from(reason)),
            ]
        );
        let mut line = Vec::new();
        crate::event::write_run_record(&mut line, &event).unwrap();
        String::from_utf8(line).unwrap()
    }

    /// Requires the closing to be written with its connection's id, its peer, the side that opened it and the reason's word, in that order.
    #[track_caller]
    fn assert_written_as(closing: GateFailure, peer: EndpointId, direction: &str, reason: &str) {
        line_of_closing_written_as(closing, peer, direction, reason);
    }

    #[tokio::test]
    async fn spec_3_6_gate_reports_a_wrong_answer_as_the_reason_it_closed() {
        let (member, recorded) =
            bind_node_recording_gate_closings(MEMBER_SEED, MEMBER_SECRET).await;
        let outsider = bind_plain_endpoint(OUTSIDER_SEED).await;
        let (member_id, outsider_id) = (member.endpoint.id(), outsider.id());

        let answer_under_another_secret = async {
            let connection = outsider
                .connect(member.endpoint.addr(), GOSSIP_ALPN)
                .await
                .unwrap();
            let (mut answer_send, mut nonce_recv) = connection.accept_bi().await.unwrap();
            let mut member_nonce = [0; KEY_LEN];
            nonce_recv.read_exact(&mut member_nonce).await.unwrap();
            let answer = spec_gate_proof(OUTSIDER_SECRET, &member_nonce, member_id, outsider_id);
            answer_send.write_all(&answer).await.unwrap();
            answer_send.finish().unwrap();
            connection
        };
        let (_closed_connection, accepted) = tokio::join!(
            answer_under_another_secret,
            accept_next_of(&member.endpoint, outsider.bound_sockets())
        );

        assert!(accept_is_locally_rejected(&accepted));
        let closing = the_one_closing(&recorded);
        assert!(matches!(closing.reason, GateFailureReason::WrongProof));
        assert_written_as(closing, outsider_id, "accepted", "wrong_proof");
    }

    #[tokio::test]
    async fn spec_3_6_gate_reports_a_nonce_cut_short_as_the_stream_read_failure_it_closed_on() {
        let (member, recorded) =
            bind_node_recording_gate_closings(MEMBER_SEED, MEMBER_SECRET).await;
        let peer = bind_plain_endpoint(SPEC_PEER_SEED).await;

        let challenge_with_a_nonce_cut_short = async {
            let connection = peer
                .connect(member.endpoint.addr(), GOSSIP_ALPN)
                .await
                .unwrap();
            let (mut challenge_send, _proof_recv) = connection.open_bi().await.unwrap();
            challenge_send.write_all(NONCE_CUT_SHORT).await.unwrap();
            challenge_send.finish().unwrap();
            connection
        };
        let (_closed_connection, accepted) = tokio::join!(
            challenge_with_a_nonce_cut_short,
            accept_next_of(&member.endpoint, peer.bound_sockets())
        );

        assert!(accept_is_locally_rejected(&accepted));
        let closing = the_one_closing(&recorded);
        assert!(matches!(
            &closing.reason,
            GateFailureReason::StreamRead(ReadExactError::FinishedEarly(read)) if *read == NONCE_CUT_SHORT.len()
        ));
        assert_written_as(closing, peer.id(), "accepted", "stream_read");
    }

    #[tokio::test]
    async fn spec_3_6_gate_reports_a_proof_the_peer_stopped_reading_as_the_stream_write_failure_it_closed_on()
     {
        let (member, recorded) =
            bind_node_recording_gate_closings(MEMBER_SEED, MEMBER_SECRET).await;
        let peer = bind_plain_endpoint(SPEC_PEER_SEED).await;

        let challenge_then_stop_reading_the_proof = async {
            let connection = peer
                .connect(member.endpoint.addr(), GOSSIP_ALPN)
                .await
                .unwrap();
            let (mut challenge_send, mut proof_recv) = connection.open_bi().await.unwrap();
            proof_recv.stop(PEER_STOP_CODE).unwrap();
            challenge_send.write_all(&SPEC_PEER_NONCE).await.unwrap();
            challenge_send.finish().unwrap();
            connection
        };
        let (_closed_connection, accepted) = tokio::join!(
            challenge_then_stop_reading_the_proof,
            accept_next_of(&member.endpoint, peer.bound_sockets())
        );

        assert!(accept_is_locally_rejected(&accepted));
        let closing = the_one_closing(&recorded);
        assert!(matches!(
            &closing.reason,
            GateFailureReason::StreamWrite(WriteError::Stopped(code)) if *code == PEER_STOP_CODE
        ));
        assert_written_as(closing, peer.id(), "accepted", "stream_write");
    }

    #[tokio::test]
    async fn spec_3_14_gate_reports_the_timeout_as_the_reason_it_closed_on_a_silent_peer() {
        let (member, recorded) =
            bind_node_recording_gate_closings(MEMBER_SEED, MEMBER_SECRET).await;
        let silent = bind_plain_endpoint(SILENT_PEER_SEED).await;

        let (dialed, _held_by_silent) = tokio::join!(
            member.endpoint.connect(silent.addr(), GOSSIP_ALPN),
            accept_next(&silent, member.endpoint.sockets_dialed_from())
        );

        assert!(dial_is_locally_rejected(&dialed));
        let closing = the_one_closing(&recorded);
        assert!(matches!(closing.reason, GateFailureReason::Timeout));
        let line = line_of_closing_written_as(closing, silent.id(), "dialed", "timeout");
        assert!(line.starts_with(ENDED_EARLY_OPENING), "{line}");
    }

    #[tokio::test]
    async fn spec_3_6_gate_reports_a_peer_that_closes_before_the_challenge_as_the_transport_failure_it_closed_on()
     {
        let (member, recorded) =
            bind_node_recording_gate_closings(MEMBER_SEED, MEMBER_SECRET).await;
        let peer = bind_plain_endpoint_granting_no_streams(SPEC_PEER_SEED).await;

        let close_before_the_challenge = async {
            let connection = peer
                .connect(member.endpoint.addr(), GOSSIP_ALPN)
                .await
                .unwrap();
            connection.close(PEER_CLOSE_CODE, PEER_CLOSE_REASON);
            connection
        };
        let (_closed_connection, accepted) = tokio::join!(
            close_before_the_challenge,
            accept_next_of(&member.endpoint, peer.bound_sockets())
        );

        assert!(accept_is_locally_rejected(&accepted));
        let closing = the_one_closing(&recorded);
        assert!(matches!(
            &closing.reason,
            GateFailureReason::Transport(Close::Peer { code, reason: CloseReason::Unlisted { bytes } })
                if *code == u64::from(PEER_CLOSE_CODE) && *bytes == PEER_CLOSE_REASON.len()
        ));
        let line = line_of_closing_written_as(closing, peer.id(), "accepted", "transport");
        assert!(line.starts_with(ENDED_EARLY_OPENING), "{line}");
    }

    #[test]
    fn observability_decision_8_a_gate_closing_says_that_it_is_usual_after_a_restart_and_what_would_be_unusual()
     {
        let cases = [
            (
                GateFailureReason::Transport(Close::PeerReset),
                "the connection failed while opening or accepting the gate stream: ",
            ),
            (
                GateFailureReason::StreamWrite(WriteError::Stopped(PEER_STOP_CODE)),
                "the gate stream failed to write: ",
            ),
            (
                GateFailureReason::StreamFinish(iroh::endpoint::ClosedStream::default()),
                "the gate stream failed to finish: ",
            ),
            (
                GateFailureReason::StreamRead(ReadExactError::FinishedEarly(0)),
                "the gate stream failed to read: ",
            ),
        ];

        for (reason, reason_text) in cases {
            let mut record = Vec::new();
            crate::event::write_run_record(
                &mut record,
                &TransportEvent::GateClosed(tested_gate_failure(reason)).into(),
            )
            .unwrap();

            let line = String::from_utf8(record).unwrap();
            assert!(
                line.starts_with(&format!("{ENDED_EARLY_OPENING}{reason_text}")),
                "{line}"
            );
            assert!(line.ends_with(")\n"), "{line}");
        }
    }

    #[test]
    fn observability_decision_8_a_gate_closing_for_a_wrong_proof_says_that_a_stranger_was_kept_out()
    {
        let mut record = Vec::new();

        crate::event::write_run_record(
            &mut record,
            &TransportEvent::GateClosed(tested_gate_failure(GateFailureReason::WrongProof)).into(),
        )
        .unwrap();

        assert_eq!(
            String::from_utf8(record).unwrap(),
            "a connection was refused, since the other side does not hold this network's secret. This is unusual: it is no member of this network, or has the file of another network of the same name. It gets no messages\n"
        );
    }

    #[test]
    fn spec_3_6_a_gate_closing_appends_exactly_one_line_after_whatever_the_record_holds() {
        for case in 0..CATCH_ALL_CASES {
            let held = bytes_beside(&[b"held".as_slice()], &mut Draws::seeded(case));
            let mut record = held.clone();
            let closing = tested_gate_failure(GateFailureReason::Timeout);

            crate::event::write_run_record(
                &mut record,
                &TransportEvent::GateClosed(closing).into(),
            )
            .unwrap();

            let mut expected = held;
            expected.extend(ENDED_EARLY_OPENING.as_bytes());
            expected.extend(b"the gate timeout passed before both proofs)\n");
            assert_eq!(record, expected, "case {case}");
        }
    }

    #[tokio::test]
    async fn observability_decision_9_each_connection_the_gate_closes_is_written_under_an_id_of_its_own()
     {
        let (member, recorded) =
            bind_node_recording_gate_closings(MEMBER_SEED, MEMBER_SECRET).await;
        let first_peer = bind_plain_endpoint_granting_no_streams(SPEC_PEER_SEED).await;
        let second_peer = bind_plain_endpoint_granting_no_streams(SILENT_PEER_SEED).await;

        for peer in [&first_peer, &second_peer] {
            let close_before_the_challenge = async {
                let connection = peer
                    .connect(member.endpoint.addr(), GOSSIP_ALPN)
                    .await
                    .unwrap();
                connection.close(PEER_CLOSE_CODE, PEER_CLOSE_REASON);
                connection
            };
            let (_closed_connection, accepted) = tokio::join!(
                close_before_the_challenge,
                accept_next_of(&member.endpoint, peer.bound_sockets())
            );
            assert!(accept_is_locally_rejected(&accepted));
        }

        let closings = std::mem::take(&mut *recorded.lock().unwrap());
        let [first, second] = closings.as_slice() else {
            panic!("two closings were recorded: {closings:?}");
        };
        assert_ne!(first.connection, second.connection);
    }

    const HOSTILE_HEX_RUN: &str =
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const HOSTILE_CLOSE_REASON: &[u8] = b"\x1b[2J\r\nforged record 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\x07";
    const HOSTILE_PHRASE: &str = "forged record";
    const CONTROL_CHARACTERS: [char; 4] = ['\x1b', '\r', '\n', '\x07'];

    #[tokio::test]
    async fn spec_3_6_a_peer_that_closes_the_gate_with_a_hostile_reason_reaches_neither_standard_error_nor_the_events_fields()
     {
        let (member, recorded) =
            bind_node_recording_gate_closings(MEMBER_SEED, MEMBER_SECRET).await;
        let peer = bind_plain_endpoint_granting_no_streams(SPEC_PEER_SEED).await;

        let close_with_a_hostile_reason = async {
            let connection = peer
                .connect(member.endpoint.addr(), GOSSIP_ALPN)
                .await
                .unwrap();
            connection.close(PEER_CLOSE_CODE, HOSTILE_CLOSE_REASON);
            connection
        };
        let (_closed_connection, accepted) = tokio::join!(
            close_with_a_hostile_reason,
            accept_next_of(&member.endpoint, peer.bound_sockets())
        );
        assert!(accept_is_locally_rejected(&accepted));

        let closing = recorded.lock().unwrap().pop().unwrap();
        let event: crate::event::Event = TransportEvent::GateClosed(closing).into();
        let standard_error_line = event.run_record_line().unwrap();
        let events_fields = format!("{:?}", event.fields());
        for written in [&standard_error_line, &events_fields] {
            assert!(!written.contains(HOSTILE_HEX_RUN), "{written}");
            assert!(!written.contains(HOSTILE_PHRASE), "{written}");
        }
        assert!(
            !standard_error_line.contains(CONTROL_CHARACTERS),
            "{standard_error_line:?}"
        );
    }

    const VENDORED_GOSSIP_ALPN: &[u8] = b"/iroh-gossip/1";
    const SPEC_SUPERSEDED_CLOSE_REASON: &[u8] = b"superseded";
    const SPEC_GATE_CLOSE_REASON: &[u8] = b"gate";
    const UNLISTED_CLOSE_REASON: &[u8] = b"a reason estafette never writes";
    const UNLISTED_ALPN: &[u8] = b"h3";
    const SPEC_SUPERSEDED_CLOSE_CODE: u32 = 410;
    const PEER_TRANSPORT_CLOSE_CODE: u32 = 0x0a;
    const CLOSES_APART: usize = 6;
    const LONGEST_DRAWN_CUSTOM_DATA: NonZeroU64 = NonZeroU64::new(32).unwrap();
    const TRANSPORT_ID_BITS: NonZeroU32 = NonZeroU32::new(u64::BITS).unwrap();

    #[test]
    fn observability_decision_9_each_protocol_is_read_from_the_alpn_it_negotiated() {
        let cases = [
            (SPEC_DIRECT_ALPN, Protocol::Direct),
            (VENDORED_GOSSIP_ALPN, Protocol::Gossip),
            (UNLISTED_ALPN, Protocol::Other),
        ];

        assert_each_arm(&cases, |alpn| Protocol::of(alpn), cases.len());
    }

    #[test]
    fn observability_decision_9_every_alpn_but_the_direct_and_the_gossip_one_reads_as_another_protocol()
     {
        let named = [SPEC_DIRECT_ALPN, VENDORED_GOSSIP_ALPN];
        for case in 0..CATCH_ALL_CASES {
            let alpn = bytes_beside(&named, &mut Draws::seeded(case));
            if named.contains(&alpn.as_slice()) {
                continue;
            }
            assert_eq!(Protocol::of(&alpn), Protocol::Other, "alpn {alpn:?}");
        }
    }

    #[test]
    fn observability_decision_9_every_close_reason_estafette_does_not_write_reads_as_unlisted_by_its_length()
     {
        let named = [SPEC_SUPERSEDED_CLOSE_REASON, SPEC_GATE_CLOSE_REASON];
        for case in 0..CATCH_ALL_CASES {
            let reason = bytes_beside(&named, &mut Draws::seeded(case));
            if named.contains(&reason.as_slice()) {
                continue;
            }
            assert_eq!(
                CloseReason::of(&reason),
                CloseReason::Unlisted {
                    bytes: reason.len()
                },
                "reason {reason:?}"
            );
        }
    }

    #[test]
    fn observability_decision_9_a_close_reason_is_read_as_one_estafette_writes_or_by_its_length_alone()
     {
        let cases = [
            (SPEC_SUPERSEDED_CLOSE_REASON, CloseReason::Superseded),
            (SPEC_GATE_CLOSE_REASON, CloseReason::Gate),
            (
                UNLISTED_CLOSE_REASON,
                CloseReason::Unlisted {
                    bytes: UNLISTED_CLOSE_REASON.len(),
                },
            ),
        ];

        assert_each_arm(&cases, |reason| CloseReason::of(reason), cases.len());
    }

    #[test]
    fn observability_decision_9_each_close_iroh_reports_is_read_as_its_side_and_a_peers_close_with_its_code_and_reason()
     {
        let cases = [
            (ConnectionError::LocallyClosed, Close::ThisSide),
            (
                ConnectionError::ApplicationClosed(iroh::endpoint::ApplicationClose {
                    error_code: VarInt::from_u32(SPEC_SUPERSEDED_CLOSE_CODE),
                    reason: SPEC_SUPERSEDED_CLOSE_REASON.into(),
                }),
                Close::Peer {
                    code: u64::from(SPEC_SUPERSEDED_CLOSE_CODE),
                    reason: CloseReason::Superseded,
                },
            ),
            (
                ConnectionError::ConnectionClosed(iroh::endpoint::ConnectionClose::from(
                    iroh::endpoint::TransportError::new(
                        VarInt::from_u32(PEER_TRANSPORT_CLOSE_CODE).into(),
                        String::from_utf8(SPEC_GATE_CLOSE_REASON.to_vec()).unwrap(),
                    ),
                )),
                Close::Peer {
                    code: u64::from(PEER_TRANSPORT_CLOSE_CODE),
                    reason: CloseReason::Gate,
                },
            ),
            (ConnectionError::Reset, Close::PeerReset),
            (ConnectionError::TimedOut, Close::IdleTimeout),
            (ConnectionError::VersionMismatch, Close::TransportFailure),
            (
                ConnectionError::TransportError(iroh::endpoint::TransportError::new(
                    VarInt::from_u32(PEER_TRANSPORT_CLOSE_CODE).into(),
                    String::new(),
                )),
                Close::TransportFailure,
            ),
            (ConnectionError::CidsExhausted, Close::TransportFailure),
        ];

        assert_each_arm(&cases, Close::of, CLOSES_APART);
    }

    const SPEC_RELAY_PORT: u16 = 443;
    const TESTED_DIRECT_HOST: &str = "192.0.2.7";
    const TESTED_DIRECT_PORT: u16 = 7842;
    const CUSTOM_TRANSPORT_ID: u64 = 7;
    const CUSTOM_TRANSPORT_DATA: &[u8] = b"custom transport data";
    const OTHER_CUSTOM_TRANSPORT_DATA: &[u8] = b"other custom transport data";
    const TESTED_CONNECTION: usize = 7;
    const PEER_KEY_BYTE: u8 = 9;
    const MISSED_PATH_EVENTS: u64 = 5;
    const ELAPSED_MS: u64 = 12;
    const LOCATION_SALT_BYTE: u8 = 0xC3;
    const OTHER_LOCATION_SALT_BYTE: u8 = 0x3C;
    const DEFAULT_PORT_RELAY: &str = "https://relay.example/";
    const EXPLICIT_PORT_RELAY: &str = "https://relay.example:7843/";
    const EXPLICIT_RELAY_PORT: u16 = 7843;

    fn location_salt_of(byte: u8) -> LocationSalt {
        LocationSalt::from_random_bytes([byte; crate::trace::LOCATION_SALT_BYTES])
    }

    /// The first bytes of the blake3 keyed hash of the text under a salt of one repeated byte, built without `LocationHash::of`.
    fn spec_location_hash(salt_byte: u8, location_text: &str) -> LocationHash {
        let hashed = blake3::keyed_hash(
            &[salt_byte; crate::trace::LOCATION_SALT_BYTES],
            location_text.as_bytes(),
        );
        let mut first_bytes = [0; LOCATION_HASH_BYTES];
        first_bytes.copy_from_slice(&hashed.as_bytes()[..LOCATION_HASH_BYTES]);
        LocationHash(first_bytes)
    }

    fn tested_gate_failure(reason: GateFailureReason) -> GateFailure {
        GateFailure {
            connection: ConnectionId(TESTED_CONNECTION),
            peer: ShortId::from(tested_peer()),
            direction: Direction::Accepted,
            reason,
        }
    }

    fn tested_peer() -> EndpointId {
        SecretKey::from_bytes(&[PEER_KEY_BYTE; crate::crypto::KEY_LEN]).public()
    }

    #[test]
    fn observability_decision_6_each_kind_of_address_is_located_by_its_kind_its_port_and_the_salted_hash_of_its_text()
     {
        let custom = TransportAddr::Custom((CUSTOM_TRANSPORT_ID, CUSTOM_TRANSPORT_DATA).into());
        let direct_address_text = format!("{TESTED_DIRECT_HOST}:{TESTED_DIRECT_PORT}");
        for salt_byte in [LOCATION_SALT_BYTE, OTHER_LOCATION_SALT_BYTE] {
            let cases = [
                (
                    TransportAddr::Ip(direct_address_text.parse().unwrap()),
                    Location {
                        kind: LocationKind::Direct,
                        port: Some(TESTED_DIRECT_PORT),
                        hash: spec_location_hash(salt_byte, &direct_address_text),
                    },
                ),
                (
                    TransportAddr::Relay(DEFAULT_PORT_RELAY.parse().unwrap()),
                    Location {
                        kind: LocationKind::Relay,
                        port: Some(SPEC_RELAY_PORT),
                        hash: spec_location_hash(salt_byte, DEFAULT_PORT_RELAY),
                    },
                ),
                (
                    TransportAddr::Relay(EXPLICIT_PORT_RELAY.parse().unwrap()),
                    Location {
                        kind: LocationKind::Relay,
                        port: Some(EXPLICIT_RELAY_PORT),
                        hash: spec_location_hash(salt_byte, EXPLICIT_PORT_RELAY),
                    },
                ),
                (
                    custom.clone(),
                    Location {
                        kind: LocationKind::Other,
                        port: None,
                        hash: spec_location_hash(salt_byte, &format!("{custom:?}")),
                    },
                ),
            ];
            let salt = location_salt_of(salt_byte);

            assert_each_arm(&cases, |address| Location::of(address, &salt), cases.len());
        }
    }

    /// The lowest port a drawn relay takes, past the relay default, which a relay address leaves unwritten.
    const LOWEST_DRAWN_RELAY_PORT: u64 = 1024;
    const PORT_VALUES: NonZeroU64 = NonZeroU64::new(1 << u16::BITS).unwrap();
    const RELAY_PORT_VALUES: NonZeroU64 =
        NonZeroU64::new(PORT_VALUES.get() - LOWEST_DRAWN_RELAY_PORT).unwrap();

    #[test]
    fn observability_decision_6_every_ip_address_is_located_as_direct_with_its_port_by_the_salted_hash_of_its_text()
     {
        let salt = location_salt_of(LOCATION_SALT_BYTE);
        for case in 0..CATCH_ALL_CASES {
            let mut draws = Draws::seeded(case);
            let host = std::net::Ipv4Addr::new(
                u8::drawn(&mut draws),
                u8::drawn(&mut draws),
                u8::drawn(&mut draws),
                u8::drawn(&mut draws),
            );
            let port = u16::try_from(draws.below(PORT_VALUES)).unwrap();
            let address = std::net::SocketAddr::from((host, port));

            assert_eq!(
                Location::of(&TransportAddr::Ip(address), &salt),
                Location {
                    kind: LocationKind::Direct,
                    port: Some(port),
                    hash: spec_location_hash(LOCATION_SALT_BYTE, &format!("{host}:{port}")),
                },
                "address {address}"
            );
        }
    }

    #[test]
    fn observability_decision_6_every_relay_is_located_as_relay_with_its_port_by_the_salted_hash_of_its_text()
     {
        let salt = location_salt_of(LOCATION_SALT_BYTE);
        for case in 0..CATCH_ALL_CASES {
            let mut draws = Draws::seeded(case);
            let port =
                u16::try_from(LOWEST_DRAWN_RELAY_PORT + draws.below(RELAY_PORT_VALUES)).unwrap();
            let text = format!("https://relay.example:{port}/");

            assert_eq!(
                Location::of(&TransportAddr::Relay(text.parse().unwrap()), &salt),
                Location {
                    kind: LocationKind::Relay,
                    port: Some(port),
                    hash: spec_location_hash(LOCATION_SALT_BYTE, &text),
                },
                "relay {text}"
            );
        }
    }

    /// A custom transport address whose id has a drawn number of its high bits cleared and whose data is drawn.
    fn drawn_custom_address(draws: &mut Draws) -> TransportAddr {
        let cleared_high_bits =
            u32::try_from(draws.below(NonZeroU64::from(TRANSPORT_ID_BITS))).unwrap();
        let transport =
            draws.below(NonZeroU64::new(u64::MAX.checked_shr(cleared_high_bits).unwrap()).unwrap());
        let data: Vec<u8> = (0..draws.below(LONGEST_DRAWN_CUSTOM_DATA))
            .map(|_| u8::drawn(draws))
            .collect();
        TransportAddr::Custom((transport, data.as_slice()).into())
    }

    #[test]
    fn observability_decision_6_every_address_neither_ip_nor_relay_is_located_as_another_kind_with_no_port_by_the_salted_hash_of_its_text()
     {
        let salt = location_salt_of(LOCATION_SALT_BYTE);
        for case in 0..CATCH_ALL_CASES {
            let address = drawn_custom_address(&mut Draws::seeded(case));
            assert_eq!(
                Location::of(&address, &salt),
                Location {
                    kind: LocationKind::Other,
                    port: None,
                    hash: spec_location_hash(LOCATION_SALT_BYTE, &format!("{address:?}")),
                },
                "address {address:?}"
            );
        }
    }

    #[test]
    fn observability_decision_6_one_address_of_another_kind_is_located_by_the_same_hash_each_time()
    {
        let salt = location_salt_of(LOCATION_SALT_BYTE);
        for case in 0..CATCH_ALL_CASES {
            let address = drawn_custom_address(&mut Draws::seeded(case));
            let hash = Location::of(&address, &salt).hash;
            assert_eq!(
                hash,
                spec_location_hash(LOCATION_SALT_BYTE, &format!("{address:?}")),
                "address {address:?}"
            );
            assert_eq!(
                hash,
                Location::of(&address, &salt).hash,
                "address {address:?}"
            );
        }
    }

    #[test]
    fn observability_decision_6_two_addresses_of_another_kind_are_located_by_different_hashes() {
        let salt = location_salt_of(LOCATION_SALT_BYTE);
        let same_transport_other_data = [
            TransportAddr::Custom((CUSTOM_TRANSPORT_ID, CUSTOM_TRANSPORT_DATA).into()),
            TransportAddr::Custom((CUSTOM_TRANSPORT_ID, OTHER_CUSTOM_TRANSPORT_DATA).into()),
        ];
        assert_ne!(
            Location::of(&same_transport_other_data[0], &salt).hash,
            Location::of(&same_transport_other_data[1], &salt).hash,
            "addresses {same_transport_other_data:?}"
        );
        for case in 0..CATCH_ALL_CASES {
            let mut draws = Draws::seeded(case);
            let first = drawn_custom_address(&mut draws);
            let second = drawn_custom_address(&mut draws);
            if first != second {
                assert_ne!(
                    Location::of(&first, &salt).hash,
                    Location::of(&second, &salt).hash,
                    "addresses {first:?} and {second:?}"
                );
            }
        }
    }

    /// The transport events of a home relay, a relay probe, a relay map edit, a skipped known host and a router shutdown left at its bound, each with its name.
    fn relay_and_host_event_cases(location: Location) -> Vec<(crate::event::Event, &'static str)> {
        vec![
            (
                TransportEvent::HomeRelay {
                    location,
                    connected: true,
                }
                .into(),
                "transport.home_relay",
            ),
            (
                TransportEvent::RelayProbed {
                    location,
                    failure: None,
                }
                .into(),
                "transport.relay_probed",
            ),
            (
                TransportEvent::RelayMapEdited {
                    edit: RelayMapEdit::Added,
                    host: None,
                    location,
                }
                .into(),
                "transport.relay_map_edited",
            ),
            (
                TransportEvent::KnownHostSkipped(crate::node::SkippedHost {
                    index: 0,
                    reason: crate::node::HostUnparsed::Id,
                })
                .into(),
                "transport.known_host_skipped",
            ),
            (
                TransportEvent::RouterShutdownLeftAtItsBound {
                    bound: SHUTDOWN_BOUND,
                }
                .into(),
                "transport.router_shutdown_left_at_its_bound",
            ),
        ]
    }

    #[tokio::test]
    async fn observability_decision_11_each_transport_event_is_written_under_its_own_name() {
        let salt = crate::net::direct::tests::test_salt();
        let location = Location::of(
            &TransportAddr::Relay("https://relay.example/".parse().unwrap()),
            &salt,
        );
        let path_change = |change| TransportEvent::PathChanged {
            connection: ConnectionId(TESTED_CONNECTION),
            change,
            path: iroh::endpoint::PathId::ZERO,
            location,
            round_trip_ms: None,
        };
        let shutdown_failure = RouterShutdownFailure::TaskFailed(cancelled_task_failure().await);
        let bind_failure = bind_failure_on_a_taken_socket().await;
        let mut cases: Vec<(crate::event::Event, &str)> = vec![
            (
                crate::event::test_fixtures::rebinding(RebindCause::Deaf),
                "transport.rebinding",
            ),
            (
                TransportEvent::RebindHeld {
                    member_neighbors: std::num::NonZeroUsize::MIN,
                }
                .into(),
                "transport.rebind_held",
            ),
            (
                TransportEvent::ConnectionOpened {
                    connection: ConnectionId(TESTED_CONNECTION),
                    peer: ShortId::from(tested_peer()),
                    direction: Direction::Dialed,
                    protocol: Protocol::Direct,
                }
                .into(),
                "transport.connection_opened",
            ),
            (
                TransportEvent::ConnectionClosing {
                    connection: ConnectionId(TESTED_CONNECTION),
                    peer: ShortId::from(tested_peer()),
                    code: SPEC_SUPERSEDED_CLOSE_CODE,
                    reason: CloseReason::Superseded,
                }
                .into(),
                "transport.connection_closing",
            ),
            (
                TransportEvent::ConnectionClosed {
                    connection: ConnectionId(TESTED_CONNECTION),
                    close: Close::ThisSide,
                }
                .into(),
                "transport.connection_closed",
            ),
            (
                path_change(PathChange::Opened).into(),
                "transport.path_opened",
            ),
            (
                path_change(PathChange::Closed).into(),
                "transport.path_closed",
            ),
            (
                path_change(PathChange::Selected).into(),
                "transport.path_selected",
            ),
            (
                TransportEvent::PathEventsMissed {
                    connection: ConnectionId(TESTED_CONNECTION),
                    missed: MISSED_PATH_EVENTS,
                }
                .into(),
                "transport.path_events_missed",
            ),
            (
                TransportEvent::RouterShutdownFailed(shutdown_failure).into(),
                "transport.router_shutdown_failed",
            ),
            (
                TransportEvent::RebindFailed(bind_failure).into(),
                "transport.rebind_failed",
            ),
            (
                TransportEvent::PortAwaited {
                    held: HeldPort(NonZeroU16::new(TESTED_PORT).unwrap()),
                    retried_every: PORT_RETRIED_EVERY,
                }
                .into(),
                "transport.port_awaited",
            ),
            (
                TransportEvent::GateClosed(tested_gate_failure(GateFailureReason::WrongProof))
                    .into(),
                "transport.gate_closed",
            ),
        ];

        cases.extend(relay_and_host_event_cases(location));

        assert_each_arm(&cases, |event| event.name(), cases.len());
    }

    #[test]
    fn observability_decision_11_each_direct_event_is_written_under_its_own_name() {
        let cases: Vec<(crate::event::Event, &str)> = vec![
            (
                crate::event::DirectEvent::ContactFailed {
                    peer: tested_peer(),
                    reason: crate::net::direct::DirectError::Timeout,
                }
                .into(),
                "direct.contact_failed",
            ),
            (
                crate::event::DirectEvent::RequestSent(
                    crate::net::direct::SentRequest::OverAConnection {
                        request: crate::net::direct::RequestSummary::Probe,
                        peer: ShortId::from(tested_peer()),
                        connection: ConnectionId(TESTED_CONNECTION),
                        source: crate::net::direct::ConnectionSource::Dialed,
                        way: None,
                        outcome: crate::net::direct::SentOutcome::Acknowledged,
                        elapsed_ms: ELAPSED_MS,
                    },
                )
                .into(),
                "direct.request_sent",
            ),
            (
                crate::event::DirectEvent::RequestServed(
                    crate::net::direct::ServedRequest::Opened {
                        request: crate::net::direct::RequestSummary::Probe,
                        peer: ShortId::from(tested_peer()),
                        connection: ConnectionId(TESTED_CONNECTION),
                        way: None,
                        outcome: crate::net::direct::ServedOutcome::Answered,
                        elapsed_ms: ELAPSED_MS,
                    },
                )
                .into(),
                "direct.request_served",
            ),
        ];

        assert_each_arm(&cases, |event| event.name(), cases.len());
    }
}
