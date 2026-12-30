//! The session state machine of spec 3.9: Unclaimed, Claimed, Stopping, and the stopping sequence of spec 3.8.

use std::convert::Infallible;
use std::future::pending;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};

use crate::clock::{MonotonicClock, MonotonicTime, paused_for};
use crate::errors::ErrorCode;
use crate::event::{ProcessEvent, RunRecord};
use crate::handle::{Handle, LocalHandle};
use crate::net::endpoint::SHUTDOWN_BOUND;
use crate::next_change::next_change_of;
use crate::node::presence::Node;
use crate::session_keys::{ReleasedKeyLock, TakenKey};

const STANDARD_INPUT_CHUNK_BYTES: usize = 8192;

/// How long a stopping node stays up after handing over its Departure (spec 3.14).
pub const DEPARTURE_WAIT: Duration = SHUTDOWN_BOUND;

/// The departure wait and the close of the connections behind it, after which a session is told to ask again for the UDP port of one that ended.
pub const PORT_LET_GO_WITHIN: Duration = DEPARTURE_WAIT.saturating_add(SHUTDOWN_BOUND);

/// How long a stopping process that keeps to this machine and whose card another one has claimed gives its connections' close frames to leave before it exits, refusing until then every dial meant for that other process.
const CLOSE_FRAMES_LEAVE_WITHIN: Duration = Duration::from_millis(300);

/// A signal that starts Stopping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownSignal {
    Terminate,
    Interrupt,
    Hangup,
}

/// How the session ended: by a second signal before its stop was over, or once it stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    AtOnce,
    Stopped,
}

/// What ended the departure wait: the wait itself, run whole, or another process that took the card, seen at its lock or heard under its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DepartureWaitEnd {
    RanWhole,
    CardTakenAgain,
}

impl DepartureWaitEnd {
    /// The longest the node's process then waits for the close of its connections, short where the card is claimed and the node keeps to this machine, since a close frame to another machine can wait behind a slow way or be lost on one.
    const fn close_bound(self, keeps_to_this_machine: bool) -> Duration {
        match (self, keeps_to_this_machine) {
            (Self::CardTakenAgain, true) => CLOSE_FRAMES_LEAVE_WITHIN,
            (Self::CardTakenAgain, false) | (Self::RanWhole, _) => SHUTDOWN_BOUND,
        }
    }
}

/// The card this session claimed and the effective handle its node assigned itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedCard {
    pub card: Handle,
    pub handle: LocalHandle,
}

struct Claimed {
    node: Arc<Node>,
    key: TakenKey,
    identity: ClaimedCard,
}

enum Phase {
    Unclaimed,
    Claimed(Box<Claimed>),
    Stopping(Option<ClaimedCard>),
}

/// The one card this process claims for its life, and the end of that life.
pub struct Session {
    phase: Mutex<Phase>,
    /// Told of the claim, which stands in the phase alone.
    claimed: watch::Sender<()>,
    record: RunRecord,
    monotonic: MonotonicClock,
}

impl Session {
    /// A session in which no card is claimed, recording its claim and its stop to the run record and timing its departure wait on the monotonic clock.
    #[must_use]
    pub fn new(record: RunRecord, monotonic: MonotonicClock) -> Self {
        Self {
            phase: Mutex::new(Phase::Unclaimed),
            claimed: watch::Sender::default(),
            record,
            monotonic,
        }
    }

    /// Claims the card for the node that runs under the key taken, refusing a second claim as one that has joined already and a claim while Stopping as one of a session that is ending, and records the claim, leaving a refusal to the caller that answers it.
    ///
    /// # Errors
    /// `ErrorCode::AlreadyJoined` when a card is claimed, `ErrorCode::SessionEnding` when the session is stopping.
    pub(crate) fn claim(
        &self,
        card: Handle,
        node: Node,
        key: TakenKey,
    ) -> Result<Arc<Node>, ErrorCode> {
        let (node, identity) = self.claimed_by(card, node, key)?;
        self.record(ProcessEvent::Claimed(identity));
        Ok(node)
    }

    /// Takes the claim into the session while it is Unclaimed, returning the node and what the claim names.
    fn claimed_by(
        &self,
        card: Handle,
        node: Node,
        key: TakenKey,
    ) -> Result<(Arc<Node>, ClaimedCard), ErrorCode> {
        let mut phase = self.phase();
        match &*phase {
            Phase::Unclaimed => {
                let identity = ClaimedCard {
                    card,
                    handle: node.own_handle().clone(),
                };
                let node = Arc::new(node);
                *phase = Phase::Claimed(Box::new(Claimed {
                    node: Arc::clone(&node),
                    key,
                    identity: identity.clone(),
                }));
                drop(phase);
                self.claimed.send_replace(());
                Ok((node, identity))
            }
            Phase::Claimed(claimed) => Err(ErrorCode::AlreadyJoined {
                name: claimed.identity.card.clone(),
            }),
            Phase::Stopping(_) => Err(ErrorCode::SessionEnding),
        }
    }

    /// The card and handle this session claimed, kept while it stops, none before a claim.
    #[must_use]
    pub fn claimed_card(&self) -> Option<ClaimedCard> {
        match &*self.phase() {
            Phase::Unclaimed => None,
            Phase::Claimed(claimed) => Some(claimed.identity.clone()),
            Phase::Stopping(identity) => identity.clone(),
        }
    }

    /// The claimed node, for every tool but `join`.
    ///
    /// # Errors
    /// `ErrorCode::NotJoined` until a join succeeds, `ErrorCode::SessionEnding` once the session is stopping.
    pub fn node(&self) -> Result<Arc<Node>, ErrorCode> {
        self.joined().map(|(_claimed, node)| node)
    }

    /// The card and handle this session claimed with its node.
    ///
    /// # Errors
    /// As `node` gives them.
    pub(crate) fn joined(&self) -> Result<(ClaimedCard, Arc<Node>), ErrorCode> {
        match &*self.phase() {
            Phase::Unclaimed => Err(ErrorCode::NotJoined),
            Phase::Claimed(claimed) => Ok((claimed.identity.clone(), Arc::clone(&claimed.node))),
            Phase::Stopping(_) => Err(ErrorCode::SessionEnding),
        }
    }

    /// Ends once this session claims a card after this call, holding nothing of the session meanwhile.
    pub(crate) fn next_claim(&self) -> impl Future<Output = ()> + Send + use<> {
        next_change_of(&self.claimed)
    }

    /// Looks at the claimed node's linked card and waits for that look no longer than a reading may take, returning at once where a look is under way or no card is linked or claimed.
    pub async fn look_at_card(&self) {
        if let Ok(node) = self.node() {
            node.look_at_card(&*self.monotonic).await;
        }
    }

    /// Whether no card is claimed yet.
    pub fn is_unclaimed(&self) -> bool {
        matches!(*self.phase(), Phase::Unclaimed)
    }

    fn phase(&self) -> MutexGuard<'_, Phase> {
        self.phase.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hands the event to the run record.
    fn record(&self, event: ProcessEvent) {
        (self.record)(event.into());
    }

    /// Waits for the end of standard input or a signal, runs the stopping sequence of spec 3.8, and says how the session ended.
    pub async fn run_until_exit(
        &self,
        end_of_input: oneshot::Receiver<()>,
        mut signals: mpsc::UnboundedReceiver<ShutdownSignal>,
        departure_wait: Duration,
    ) -> Exit {
        self.first_stop(end_of_input, &mut signals).await;
        tokio::select! {
            () = self.stop(departure_wait) => Exit::Stopped,
            Some(signal) = signals.recv() => {
                self.record(ProcessEvent::SignalReceived { signal });
                Exit::AtOnce
            }
        }
    }

    /// Waits for the end of standard input or the first signal and records which came.
    async fn first_stop(
        &self,
        end_of_input: oneshot::Receiver<()>,
        signals: &mut mpsc::UnboundedReceiver<ShutdownSignal>,
    ) {
        let first = tokio::select! {
            _ended = end_of_input => ProcessEvent::InputEnded,
            Some(signal) = signals.recv() => ProcessEvent::SignalReceived { signal },
        };
        self.record(first);
    }

    /// Enters Stopping and has the claimed node leave the network, its keeper being handed the members met meanwhile and given up, which is recorded, where it outlasts that.
    async fn stop(&self, departure_wait: Duration) {
        let Some(claimed) = self.enter_stopping() else {
            return;
        };
        let node = Arc::clone(&claimed.node);
        let members_kept = async {
            Box::pin(node.hand_over_members_met()).await;
            pending::<Infallible>().await
        };
        tokio::select! {
            biased;
            () = self.leave(claimed, departure_wait) => {}
            never = members_kept => match never {},
        }
    }

    /// Leaves the network, handing the stop over unless the node has left the network to a later joined session of its card, letting its key go, rewriting the network configuration, dropping held connections, waits to depart and for the rewrite, ends the wait for the node and closes its connections, recording each step as it ends except the last two.
    async fn leave(&self, claimed: Box<Claimed>, departure_wait: Duration) {
        if claimed.node.start_stopping() {
            self.record(ProcessEvent::DepartureHandedOver);
        }
        let let_go = claimed.key.release();
        if !matches!(let_go, Ok(None)) {
            self.record(ProcessEvent::LockReleased);
        }
        let ((), (waited, end)) = tokio::join!(
            biased;
            claimed.node.rewrite_configuration_if_newer(&self.monotonic),
            async {
                claimed.node.drop_held_connections();
                self.record(ProcessEvent::HeldConnectionsDropped);
                self.wait_to_depart(claimed.node.successor_heard(), departure_wait, let_go)
                    .await
            }
        );
        claimed.node.end_departure_wait();
        self.record(ProcessEvent::DepartureWaitOver { waited });
        claimed
            .node
            .close_connections(
                end.close_bound(claimed.node.keeps_to_this_machine()),
                &*self.monotonic,
            )
            .await;
    }

    /// Waits the departure wait, or until another process has claimed the card or speaks under its key as one that joined later, whose connections this one's would stand in the way of, and says how long that took and which of the two ended it.
    async fn wait_to_depart(
        &self,
        successor_heard: impl Future<Output = ()>,
        departure_wait: Duration,
        let_go: io::Result<Option<ReleasedKeyLock>>,
    ) -> (Duration, DepartureWaitEnd) {
        let began = self.monotonic.now();
        let end = tokio::select! {
            () = paused_for(&*self.monotonic, departure_wait) => DepartureWaitEnd::RanWhole,
            () = claimed_again(let_go, &*self.monotonic) => DepartureWaitEnd::CardTakenAgain,
            () = successor_heard => DepartureWaitEnd::CardTakenAgain,
        };
        let waited = self
            .monotonic
            .now()
            .saturating_duration_since(began)
            .min(departure_wait);
        (waited, end)
    }

    /// Takes the claim out of the session and leaves it Stopping.
    fn enter_stopping(&self) -> Option<Box<Claimed>> {
        let mut phase = self.phase();
        match std::mem::replace(&mut *phase, Phase::Stopping(None)) {
            Phase::Claimed(claimed) => {
                *phase = Phase::Stopping(Some(claimed.identity.clone()));
                Some(claimed)
            }
            Phase::Unclaimed => None,
            Phase::Stopping(identity) => {
                *phase = Phase::Stopping(identity);
                None
            }
        }
    }
}

/// Waits until another process of this machine goes on as the member of the key let go, for ever where none can be seen to: after a failed release or a failed look at the lock, and with a key that had none.
async fn claimed_again(let_go: io::Result<Option<ReleasedKeyLock>>, clock: &dyn MonotonicTime) {
    let is_claim_seen = match let_go {
        Ok(Some(released)) => released.claimed_again(clock).await.is_ok(),
        Ok(None) | Err(_) => false,
    };
    if !is_claim_seen {
        pending::<()>().await;
    }
}

/// Copies standard input to the MCP server's input, buffering every unread chunk in memory, and notes the end of standard input the moment it is read or fails.
pub async fn forward_standard_input(
    input: impl AsyncRead + Unpin,
    server_input: impl AsyncWrite + Unpin,
    input_ended: oneshot::Sender<()>,
    record_failure: impl Fn(io::Error),
) {
    let (chunks, queued) = mpsc::unbounded_channel();
    tokio::join!(
        read_until_end(input, chunks, input_ended, record_failure),
        write_queued(queued, server_input)
    );
}

/// Queues each chunk read from the input and signals the end the moment the input ends, recording a failure to read it first.
async fn read_until_end(
    mut input: impl AsyncRead + Unpin,
    chunks: mpsc::UnboundedSender<Vec<u8>>,
    input_ended: oneshot::Sender<()>,
    record_failure: impl Fn(io::Error),
) {
    loop {
        let mut chunk = Vec::with_capacity(STANDARD_INPUT_CHUNK_BYTES);
        match input.read_buf(&mut chunk).await {
            Ok(0) => break,
            Err(failure) => {
                record_failure(failure);
                break;
            }
            Ok(_) => drop(chunks.send(chunk)),
        }
    }
    match input_ended.send(()) {
        Ok(()) | Err(()) => {}
    }
}

/// Writes the queued chunks to the server's input in order, then closes it, once the queue is closed and empty.
async fn write_queued(
    mut queued: mpsc::UnboundedReceiver<Vec<u8>>,
    mut server_input: impl AsyncWrite + Unpin,
) {
    while let Some(chunk) = queued.recv().await {
        if server_input.write_all(&chunk).await.is_err() {
            return;
        }
    }
    drop(server_input.shutdown().await);
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use std::time::Instant;

    use tokio::io::ReadBuf;
    use tokio::sync::Notify;
    use tokio::task::JoinHandle;

    use super::*;
    use crate::clock::{MILLIS_PER_SECOND, MonotonicClock, MonotonicTime, RuntimeClock, later_by};
    use crate::config::{Host, HostOrigin};
    use crate::event::{Event, RunRecord};
    use crate::net::direct::tests::{INTRODUCE_KIND, REQUEST_SENT, SPEC_DEAF_TIMEOUT};
    use crate::net::direct::{ClientTimeouts, DirectClient, GONE_PROCESS_SILENCE, HeldConnections};
    use crate::net::endpoint::{BoundEndpoint, DIRECT_ALPN, NodeEndpoint, TransportRecord};
    use crate::net::placement::{ChosenPlacement, EndpointPlacement};
    use crate::net::relay_check::RelayCheck;
    use crate::net::way_to_relays::WayOut;
    use crate::node::presence::tests::{
        DialingASilentPeer, ENTRY_CREATED, FIRST_HANDLE, FIRST_PUBLIC, FIRST_SEED,
        FIRST_TO_THE_RESTARTED_SECOND, HOST_RELAY, HOST_SEED, MARKER_HANDLE, MARKER_SEED,
        MOVED_HOST_RELAY, Member, MemberPlan, NEIGHBOR_DOWN, PAYLOAD_BROADCAST, PAYLOAD_WAIT,
        PORT_AWAITED, REBOUND_MOMENT, RESTARTED_SECOND_INBOX, ReplacedByAStranger, SECOND_HANDLE,
        SECOND_MARKER_SEED, SECOND_PUBLIC, SECOND_SEED, SPEC_OBSERVER_WAIT, Scratch,
        UNREACHABLE_KIND, UnansweredDial, WITNESS_HANDLE, WITNESS_SEED, Witness, bind,
        bind_holding, card, client_asking_for_every_frame, entry_held_now, inbox_frames_at,
        infrastructure_of, joined_and_asked_for_presence, keys, listed_within, member_reaching,
        moved_to_the_next_try, saved_host, settable_clock, short_peer_id, start_members,
        start_pair, start_witnessed, status_within,
    };
    use crate::node::{Delivery, Undelivered};
    use crate::peers::{Peer, Status};
    use crate::port_for_one_test::port_for_one_test;
    use crate::sidecar;
    use crate::stream_items::join_all;
    use crate::test_clocks::{CLAIM_LOOK_WAITER, StandingClock};
    use crate::test_relays::answered_by;
    use crate::test_waits::{
        BUILT_CLAIM_LOOK_INTERVAL, OrFailTheTest, PROBE_NONCE, RecordedEvent, WaitMissed,
        answered_at_once, answered_within, found_within, next_recorded_meeting,
        record_dropping_every_event, recorded_events, recorded_until, secret_key,
        unexpectedly_found_within, wall_clock_ms,
    };
    use crate::trace::Clock;
    use crate::wire::{Introduce, Payload, Version};

    const FIRST_CARD: &str = "first-card";
    const SECOND_CARD: &str = "second-card";
    const STALLED_SERVER_CAPACITY_BYTES: usize = 1;
    const TYPED_BEFORE_THE_END: &[u8] = b"a tool call the server is still answering";
    const END_NOTED_WITHIN: Duration = Duration::from_millis(500);
    const TEST_DEPARTURE_WAIT: Duration = Duration::from_millis(2500);
    const LONG_DEPARTURE_WAIT_MS: u64 = 60_000;
    const LONG_DEPARTURE_WAIT: Duration = Duration::from_millis(LONG_DEPARTURE_WAIT_MS);
    const SPEC_GONE_WITHIN: Duration = Duration::from_millis(1000);
    const STOPPING_STEP_RECORDED_WITHIN: Duration = Duration::from_millis(300);
    const EXITS_AT_ONCE_WITHIN: Duration = Duration::from_millis(1000);
    const SHORT_DEPARTURE_WAIT_MS: u64 = 800;
    const SHORT_DEPARTURE_WAIT: Duration = Duration::from_millis(SHORT_DEPARTURE_WAIT_MS);
    const DEPARTURE_HANDED_OVER: &str = "process.departure_handed_over";
    const LOCK_RELEASED: &str = "process.lock_released";
    const HELD_CONNECTIONS_DROPPED: &str = "process.held_connections_dropped";
    const DEPARTURE_WAIT_OVER: &str = "process.departure_wait_over";
    const TOPIC_CLOSED: &str = "gossip.topic_closed";
    /// A departure wait that outlasts the joins and attaches a test makes while stopping by more than `NOTHING_MORE_WITHIN`, so the time a stopping node is watched to send nothing ends at an event of its own.
    const WITNESSED_DEPARTURE_WAIT: Duration = Duration::from_secs(5);
    const PAYLOAD_ACCEPTED: &str = "gossip.payload_accepted";
    const TS_FIELD: &str = "ts";
    const PEER_FIELD: &str = "peer";
    const SENT_AFTER_EXIT: &str = "a message to a stopped member";
    const SENT_WHILE_STOPPING: &str = "a message to a stopping member";
    const CONFIG_SAVED_WITHIN: Duration = Duration::from_millis(1000);
    const CONNECTION_WAIT: Duration = Duration::from_secs(5);
    const CONNECTIONS_CLOSED_WITHIN: Duration = Duration::from_millis(1000);
    const NOTHING_MORE_WITHIN: Duration = Duration::from_millis(1500);
    const SOCKET_REMOVED_WITHIN: Duration = Duration::from_secs(2);
    /// The time a stopping process has waited, in milliseconds, when its looks at the lock tell a claim that came before the first.
    const LOOKS_THAT_TELL_A_CLAIM_MS: u64 = 200;
    const FIRST_MEMBER_PUBLIC: &[u8] = br#"{"role":"first"}"#;
    const EVERY_SHUTDOWN_SIGNAL: [ShutdownSignal; 3] = [
        ShutdownSignal::Terminate,
        ShutdownSignal::Interrupt,
        ShutdownSignal::Hangup,
    ];

    fn card_named(name: &str) -> Handle {
        name.parse().unwrap()
    }

    struct Run {
        input_ended: oneshot::Sender<()>,
        signals: mpsc::UnboundedSender<ShutdownSignal>,
        exit: JoinHandle<Exit>,
    }

    fn run(session: &Arc<Session>, departure_wait: Duration) -> Run {
        let (input_ended, ended) = oneshot::channel();
        let (signals, signals_received) = mpsc::unbounded_channel();
        let session = Arc::clone(session);
        let exit = tokio::spawn(async move {
            session
                .run_until_exit(ended, signals_received, departure_wait)
                .await
        });
        Run {
            input_ended,
            signals,
            exit,
        }
    }

    struct ClaimedSecond {
        first: Member,
        session: Arc<Session>,
        endpoint: BoundEndpoint,
        inbox_path: PathBuf,
        sidecar_path: PathBuf,
    }

    /// The pair started and the second member's card claimed in a session that records nothing and times its departure wait on a clock standing until the test moves it, once the first lists the second.
    async fn claimed_second(scratch: &Scratch) -> (ClaimedSecond, StandingClock) {
        claimed_second_recording_to(scratch, record_dropping_every_event()).await
    }

    /// The pair started and the second member's card claimed in a session recording to the run record and timing its departure wait on a clock standing until the test moves it, once the first lists the second.
    async fn claimed_second_recording_to(
        scratch: &Scratch,
        record: RunRecord,
    ) -> (ClaimedSecond, StandingClock) {
        let clock = StandingClock::standing_now();
        let second = claimed_second_timing_its_wait_on(scratch, record, clock.monotonic()).await;
        (second, clock)
    }

    /// The pair started and the second member's card claimed in a session recording to the run record and timing its departure wait on the monotonic clock, once the first lists the second.
    async fn claimed_second_timing_its_wait_on(
        scratch: &Scratch,
        record: RunRecord,
        monotonic: MonotonicClock,
    ) -> ClaimedSecond {
        let pair = start_pair(scratch).await;
        claimed_second_of(scratch, pair, record, monotonic).await
    }

    /// The second member of the pair, its card claimed in a session recording to the run record and timing its departure wait on the monotonic clock, once the first lists it.
    async fn claimed_second_of(
        scratch: &Scratch,
        (first, second): (Member, Member),
        record: RunRecord,
        monotonic: MonotonicClock,
    ) -> ClaimedSecond {
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        let (sidecar_path, lock) = scratch.locked_card(SECOND_SEED).await;
        let session = Arc::new(Session::new(record, monotonic));
        session
            .claim(card_named(SECOND_CARD), second.node, lock)
            .unwrap();
        ClaimedSecond {
            first,
            session,
            endpoint: second.endpoint,
            inbox_path: second.inbox_path,
            sidecar_path,
        }
    }

    /// A session timing its departure wait on a clock that stands where it is.
    fn session_on_a_standing_clock(record: RunRecord) -> Session {
        Session::new(record, StandingClock::standing_now().monotonic())
    }

    /// Moves the clock through the departure wait once the stopping session asks to be woken at its end.
    async fn pass_the_departure_wait(clock: &StandingClock, departure_wait: Duration) {
        clock
            .asked_to_wake("the departure wait", later_by(clock.now(), departure_wait))
            .await;
        clock.move_forward(departure_wait);
    }

    /// Every event recorded so far that the receiver has not handed out yet.
    fn recorded_so_far(
        received: &mut mpsc::UnboundedReceiver<RecordedEvent>,
    ) -> Vec<RecordedEvent> {
        std::iter::from_fn(|| received.try_recv().ok()).collect()
    }

    #[tokio::test]
    async fn observability_decision_9_each_step_of_the_stopping_sequence_is_recorded_once_in_the_order_of_spec_3_8()
     {
        let scratch = Scratch::new("stop-steps").await;
        let (record, mut recorded) = recorded_events();
        let (second, clock) = claimed_second_recording_to(&scratch, record).await;
        recorded_so_far(&mut recorded);
        let stopping = run(&second.session, SHORT_DEPARTURE_WAIT);

        stopping.input_ended.send(()).unwrap();
        pass_the_departure_wait(&clock, SHORT_DEPARTURE_WAIT).await;
        stopping.exit.await.unwrap();

        assert_eq!(
            recorded_so_far(&mut recorded),
            vec![
                ("process.input_ended", vec![]),
                ("process.departure_handed_over", vec![]),
                ("process.lock_released", vec![]),
                ("process.held_connections_dropped", vec![]),
                (
                    "process.departure_wait_over",
                    vec![("wait_ms", serde_json::Value::from(SHORT_DEPARTURE_WAIT_MS))]
                ),
            ]
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn observability_decision_9_the_input_that_starts_stopping_is_recorded_as_the_end_of_input_or_the_signal_by_name_spec_3_9()
     {
        let causes = [
            (
                Some(ShutdownSignal::Terminate),
                "process.signal_received",
                vec![("signal", serde_json::Value::from("SIGTERM"))],
            ),
            (
                Some(ShutdownSignal::Interrupt),
                "process.signal_received",
                vec![("signal", serde_json::Value::from("SIGINT"))],
            ),
            (
                Some(ShutdownSignal::Hangup),
                "process.signal_received",
                vec![("signal", serde_json::Value::from("SIGHUP"))],
            ),
            (None, "process.input_ended", vec![]),
        ];
        for (signal, name, fields) in causes {
            let (record, mut recorded) = recorded_events();
            let session = Arc::new(session_on_a_standing_clock(record));
            let stopping = run(&session, LONG_DEPARTURE_WAIT);

            match signal {
                Some(signal) => stopping.signals.send(signal).unwrap(),
                None => stopping.input_ended.send(()).unwrap(),
            }
            answered_within(
                EXITS_AT_ONCE_WITHIN,
                "exit of the stopping process",
                stopping.exit,
            )
            .await
            .or_fail_the_test()
            .unwrap();

            assert_eq!(
                recorded_so_far(&mut recorded),
                vec![(name, fields)],
                "{signal:?}"
            );
        }
    }

    #[tokio::test]
    async fn observability_decision_9_a_second_signal_that_ends_the_stop_at_once_is_recorded_after_the_steps_already_taken_spec_3_9()
     {
        let scratch = Scratch::new("second-signal-event").await;
        let (record, mut recorded) = recorded_events();
        let (second, _clock) = claimed_second_recording_to(&scratch, record).await;
        recorded_so_far(&mut recorded);
        let stopping = run(&second.session, LONG_DEPARTURE_WAIT);

        stopping.signals.send(ShutdownSignal::Interrupt).unwrap();
        let mut steps = Vec::new();
        for awaited in [
            "process.signal_received",
            "process.departure_handed_over",
            "process.lock_released",
            "process.held_connections_dropped",
        ] {
            let (before, fields) =
                recorded_until(&mut recorded, awaited, |_fields| true, EXITS_AT_ONCE_WITHIN)
                    .await
                    .or_fail_the_test();
            steps.extend(before);
            steps.push((awaited, fields));
        }
        stopping.signals.send(ShutdownSignal::Hangup).unwrap();
        let exit = answered_within(
            EXITS_AT_ONCE_WITHIN,
            "exit of the process stopped by hangup",
            stopping.exit,
        )
        .await
        .or_fail_the_test()
        .unwrap();
        steps.extend(recorded_so_far(&mut recorded));

        assert_eq!(exit, Exit::AtOnce);
        assert_eq!(
            steps,
            vec![
                (
                    "process.signal_received",
                    vec![("signal", serde_json::Value::from("SIGINT"))]
                ),
                ("process.departure_handed_over", vec![]),
                ("process.lock_released", vec![]),
                ("process.held_connections_dropped", vec![]),
                (
                    "process.signal_received",
                    vec![("signal", serde_json::Value::from("SIGHUP"))]
                ),
            ]
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn observability_decision_9_a_claim_is_recorded_with_the_card_and_the_handle_it_assigned_and_a_refused_claim_is_left_to_the_caller_to_record_spec_3_9()
     {
        let scratch = Scratch::new("claim-events").await;
        let (first, second) = start_pair(&scratch).await;
        let (_, first_lock) = scratch.locked_card(FIRST_SEED).await;
        let (_, second_lock) = scratch.locked_card(SECOND_SEED).await;
        let (record, mut recorded) = recorded_events();
        let session = session_on_a_standing_clock(record);
        let claimed_handle = first.node.own_handle().as_str().to_owned();

        session
            .claim(card_named(FIRST_CARD), first.node, first_lock)
            .unwrap();
        let refused = session.claim(card_named(SECOND_CARD), second.node, second_lock);

        assert_eq!(
            refused.err(),
            Some(ErrorCode::AlreadyJoined {
                name: card_named(FIRST_CARD)
            })
        );

        assert_eq!(
            recorded_so_far(&mut recorded),
            vec![(
                "process.claimed",
                vec![
                    ("card", serde_json::Value::from(FIRST_CARD)),
                    ("handle", serde_json::Value::from(claimed_handle)),
                ]
            )]
        );
        drop(scratch);
    }

    /// Whether a peer's status is gone.
    const fn is_gone(status: Status) -> bool {
        matches!(status, Status::Gone { .. })
    }

    async fn second_gone_at_first_within(
        first: &Member,
        within: Duration,
    ) -> Result<Peer, WaitMissed> {
        status_within(
            first,
            SECOND_SEED,
            "second member listed as gone by the first",
            is_gone,
            within,
        )
        .await
    }

    #[tokio::test]
    async fn spec_3_10_the_session_names_the_card_and_handle_it_claimed_before_and_after_it_stops()
    {
        let scratch = Scratch::new("claimed-card").await;
        let (claimed, clock) = claimed_second(&scratch).await;
        let expected = ClaimedCard {
            card: card_named(SECOND_CARD),
            handle: claimed.session.node().unwrap().own_handle().clone(),
        };
        assert_eq!(claimed.session.claimed_card(), Some(expected.clone()));
        assert_eq!(
            session_on_a_standing_clock(record_dropping_every_event()).claimed_card(),
            None
        );

        let run = run(&claimed.session, TEST_DEPARTURE_WAIT);
        run.input_ended.send(()).unwrap();
        pass_the_departure_wait(&clock, TEST_DEPARTURE_WAIT).await;
        run.exit.await.unwrap();

        assert_eq!(claimed.session.claimed_card(), Some(expected));
        drop(scratch);
    }

    #[test]
    fn spec_3_9_before_a_join_the_session_is_unclaimed_and_every_tool_gets_not_joined() {
        let session = session_on_a_standing_clock(record_dropping_every_event());

        assert_eq!(session.node().err(), Some(ErrorCode::NotJoined));
    }

    #[tokio::test]
    async fn spec_3_9_a_claim_in_claimed_is_bad_request_and_the_first_claim_stays() {
        let scratch = Scratch::new("claimed-twice").await;
        let (first, second) = start_pair(&scratch).await;
        let (_, first_lock) = scratch.locked_card(FIRST_SEED).await;
        let (_, second_lock) = scratch.locked_card(SECOND_SEED).await;
        let session = session_on_a_standing_clock(record_dropping_every_event());

        let claimed = session
            .claim(card_named(FIRST_CARD), first.node, first_lock)
            .unwrap();
        let second_claim = session.claim(card_named(SECOND_CARD), second.node, second_lock);

        assert_eq!(
            second_claim.err(),
            Some(ErrorCode::AlreadyJoined {
                name: card_named(FIRST_CARD)
            })
        );
        assert!(Arc::ptr_eq(&session.node().unwrap(), &claimed));
        drop(scratch);
    }

    fn no_record(_failure: io::Error) {}

    struct FailingInput(io::ErrorKind);

    impl AsyncRead for FailingInput {
        fn poll_read(
            self: Pin<&mut Self>,
            _context: &mut Context<'_>,
            _buffer: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Poll::Ready(Err(io::Error::from(self.0)))
        }
    }

    #[tokio::test]
    async fn spec_3_9_a_failed_read_of_standard_input_is_recorded_and_ends_the_input() {
        let (server_input, _server_reads) = tokio::io::duplex(STALLED_SERVER_CAPACITY_BYTES);
        let (input_ended, ended) = oneshot::channel();
        let recorded = std::sync::Mutex::new(Vec::new());

        forward_standard_input(
            FailingInput(io::ErrorKind::ConnectionReset),
            server_input,
            input_ended,
            |failure: io::Error| recorded.lock().unwrap().push(failure.kind()),
        )
        .await;

        assert_eq!(ended.await, Ok(()));
        assert_eq!(
            *recorded.lock().unwrap(),
            vec![io::ErrorKind::ConnectionReset]
        );
    }

    #[tokio::test]
    async fn spec_3_9_standard_input_reaches_the_server_in_order_and_its_end_closes_the_server_input()
     {
        let (mut standard_input, input) = tokio::io::duplex(TYPED_BEFORE_THE_END.len());
        let (server_input, mut server_reads) = tokio::io::duplex(TYPED_BEFORE_THE_END.len());
        let (input_ended, ended) = oneshot::channel();
        tokio::spawn(forward_standard_input(
            input,
            server_input,
            input_ended,
            no_record,
        ));

        tokio::io::AsyncWriteExt::write_all(&mut standard_input, TYPED_BEFORE_THE_END)
            .await
            .unwrap();
        drop(standard_input);
        let mut received = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut server_reads, &mut received)
            .await
            .unwrap();

        assert_eq!(received, TYPED_BEFORE_THE_END);
        assert_eq!(ended.await, Ok(()));
    }

    #[tokio::test]
    async fn spec_3_9_the_end_of_standard_input_is_noted_at_once_while_the_server_is_not_reading() {
        let (mut standard_input, input) = tokio::io::duplex(TYPED_BEFORE_THE_END.len());
        let (server_input, _server_not_reading) = tokio::io::duplex(STALLED_SERVER_CAPACITY_BYTES);
        let (input_ended, ended) = oneshot::channel();
        tokio::spawn(forward_standard_input(
            input,
            server_input,
            input_ended,
            no_record,
        ));

        tokio::io::AsyncWriteExt::write_all(&mut standard_input, TYPED_BEFORE_THE_END)
            .await
            .unwrap();
        drop(standard_input);

        let noted = answered_within(END_NOTED_WITHIN, "end of standard input noted", ended)
            .await
            .or_fail_the_test();
        assert_eq!(noted, Ok(()));
    }

    #[tokio::test]
    async fn test_4_a_member_stopped_at_the_end_of_input_is_seen_gone_within_1000_ms_and_a_send_to_it_is_unreachable()
     {
        let scratch = Scratch::new("t4-clean-stop").await;
        let (second, clock) = claimed_second(&scratch).await;
        let stopping = run(&second.session, TEST_DEPARTURE_WAIT);

        stopping.input_ended.send(()).unwrap();
        let gone = second_gone_at_first_within(&second.first, SPEC_GONE_WITHIN).await;
        pass_the_departure_wait(&clock, TEST_DEPARTURE_WAIT).await;
        let exit = stopping.exit.await.unwrap();
        drop(second.session);
        drop(second.endpoint);

        gone.or_fail_the_test();
        assert_eq!(exit, Exit::Stopped);
        assert_eq!(
            second
                .first
                .node
                .send(SECOND_HANDLE, SENT_AFTER_EXIT)
                .await
                .err()
                .map(ErrorCode::from),
            Some(ErrorCode::Unreachable)
        );
        drop(scratch);
    }

    /// Closes the second member's session and starts its card again that many times, each time as soon as the lock is free, on a clock that never reaches the end of a departure wait, and requires each stopping process to have ended at the next one's claim and the first member's message to reach the last one.
    async fn a_card_started_again_is_reached(tag: &str, times: u8) {
        let _apart_from_child_spawns =
            crate::test_waits::kept_apart_from_child_spawns_across_awaits().await;
        let scratch = Scratch::new(tag).await;
        let (record, mut recorded) = recorded_events();
        let (second, clock) = claimed_second_recording_to(&scratch, Arc::clone(&record)).await;
        let ClaimedSecond {
            first,
            mut session,
            mut endpoint,
            ..
        } = second;
        let mut inbox_of_the_last = None;
        for start in 0..times {
            let stopping = run(&session, LONG_DEPARTURE_WAIT);
            stopping.input_ended.send(()).unwrap();
            let lock = scratch.key_locks().taken_here(SECOND_SEED).await;
            clock.moved_through_the_looks_that_tell_a_claim().await;
            let exit = answered_within(
                CONNECTION_WAIT,
                "exit of the stopping process whose card another one claimed",
                stopping.exit,
            )
            .await
            .or_fail_the_test()
            .unwrap();
            assert_eq!(exit, Exit::Stopped);
            assert_eq!(
                recorded_so_far(&mut recorded).pop(),
                Some((
                    DEPARTURE_WAIT_OVER,
                    vec![(
                        "wait_ms",
                        serde_json::Value::from(LOOKS_THAT_TELL_A_CLAIM_MS)
                    )]
                ))
            );
            drop((session, endpoint));

            let next = member_reaching(
                &scratch,
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                    .with_hosts(&[FIRST_SEED]),
                &first.endpoint.addr(),
                RESTARTED_SECOND_INBOX.saturating_add(start),
            )
            .await;
            listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
                .await
                .or_fail_the_test();
            session = Arc::new(Session::new(Arc::clone(&record), clock.monotonic()));
            session
                .claim(card_named(SECOND_CARD), next.node, lock)
                .unwrap();
            endpoint = next.endpoint;
            inbox_of_the_last = Some(next.inbox_path);
        }

        let sent = first
            .node
            .send(SECOND_HANDLE, FIRST_TO_THE_RESTARTED_SECOND)
            .await;

        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(
            inbox_frames_at(&inbox_of_the_last.unwrap(), 1).await[0]["body"],
            FIRST_TO_THE_RESTARTED_SECOND
        );
        drop((session, endpoint));
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_message_reaches_a_session_closed_and_started_again_whose_stopping_process_ended_at_the_claim()
     {
        a_card_started_again_is_reached("closed-and-back", 1).await;
    }

    #[tokio::test]
    async fn spec_3_8_a_message_reaches_a_session_closed_and_started_again_twice_in_a_row() {
        a_card_started_again_is_reached("closed-twice", 2).await;
    }

    const CLOSE_WAITER: &str = "the close of a stopping process's connections";
    /// The time the close frames of a process that keeps to this machine have to leave, as built.
    const BUILT_CLOSE_FRAMES_LEAVE_WITHIN: Duration = Duration::from_millis(300);

    /// A stopping second member with one connection a peer holds and one dial nobody answers, whose close outlasts every wait of these tests, and the lock of its card, which the stop let go.
    struct StoppingWithAnUnansweredDial {
        second: ClaimedSecond,
        clock: StandingClock,
        exit: JoinHandle<Exit>,
        held_by_a_peer: iroh::endpoint::Connection,
        _peer: NodeEndpoint,
        _held_by_the_member: iroh::endpoint::Connection,
        unanswered: UnansweredDial,
    }

    /// The stopping second member and its peers placed as the members of a network are, on loopback alone where the network names no host.
    async fn stopping_with_an_unanswered_dial(
        scratch: &Scratch,
        placement: EndpointPlacement,
        departure_wait: Duration,
    ) -> StoppingWithAnUnansweredDial {
        let mut pair = start_members(
            scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_hosts(&[SECOND_SEED])
                    .placed(placement.clone()),
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                    .with_hosts(&[FIRST_SEED])
                    .placed(placement.clone()),
            ],
        )
        .await;
        let (second, first) = (pair.pop().unwrap(), pair.pop().unwrap());
        let clock = StandingClock::standing_now();
        let second = claimed_second_of(
            scratch,
            (first, second),
            record_dropping_every_event(),
            clock.monotonic(),
        )
        .await;
        let peer = bind_holding(
            WITNESS_SEED,
            crate::net::direct::tests::unrecorded_register(),
            placement,
            WayOut::default(),
        )
        .await;
        let (held_by_the_member, held_by_a_peer) = tokio::join!(
            second.endpoint.connect(peer.endpoint().addr(), DIRECT_ALPN),
            async {
                let second_members_sockets = second.endpoint.sockets_dialed_from();
                let incoming = peer
                    .endpoint()
                    .next_dial_from(&second_members_sockets)
                    .await;
                incoming.unwrap().await
            },
        );
        let unanswered = UnansweredDial::begun_from(&second.endpoint).await;
        let stopping = run(&second.session, departure_wait);
        stopping.input_ended.send(()).unwrap();
        second_gone_at_first_within(&second.first, SPEC_GONE_WITHIN)
            .await
            .or_fail_the_test();
        StoppingWithAnUnansweredDial {
            second,
            clock,
            exit: stopping.exit,
            held_by_a_peer: held_by_a_peer.unwrap(),
            _peer: peer,
            _held_by_the_member: held_by_the_member.unwrap(),
            unanswered,
        }
    }

    impl StoppingWithAnUnansweredDial {
        /// Requires the close to have reached the peer that holds a connection and to have ended the dial, then the stopping process to exit once its clock has read the bound of the close and not before the close asked for it, the close itself unfinished.
        async fn exits_at_the_bound_of_its_close(self, bound: Duration) {
            let told = answered_within(
                CONNECTION_WAIT,
                "close of the connection the peer holds",
                self.held_by_a_peer.closed(),
            )
            .await
            .or_fail_the_test();
            assert_eq!(
                told,
                iroh::endpoint::ConnectionError::ApplicationClosed(
                    iroh::endpoint::ApplicationClose {
                        error_code: iroh::endpoint::VarInt::from_u32(0),
                        reason: Vec::new().into(),
                    }
                )
            );
            answered_within(
                CONNECTION_WAIT,
                "end of the dial nobody answers once the close began",
                self.unanswered.dial,
            )
            .await
            .or_fail_the_test()
            .unwrap();
            self.clock
                .moved_by_the_span_a_waiter_waits(CLOSE_WAITER, bound)
                .await;
            let exit = answered_within(
                CONNECTION_WAIT,
                "exit of the stopping process at the bound of its close",
                self.exit,
            )
            .await
            .or_fail_the_test()
            .unwrap();

            assert_eq!(exit, Exit::Stopped);
            assert!(
                !self.second.endpoint.is_closed(),
                "the exit waited for the end of the close"
            );
        }
    }

    /// Requires a stopping process at the placement whose card another one claims to give its close the bound, though a dial of it never drains.
    async fn a_claimed_card_leaves_its_old_process_to_close_for(
        tag: &str,
        placement: EndpointPlacement,
        bound: Duration,
    ) {
        let _apart_from_child_spawns =
            crate::test_waits::kept_apart_from_child_spawns_across_awaits().await;
        let scratch = Scratch::new(tag).await;
        let stopping =
            stopping_with_an_unanswered_dial(&scratch, placement, LONG_DEPARTURE_WAIT).await;
        let _claimed_by_another = scratch.key_locks().taken_here(SECOND_SEED).await;
        stopping
            .clock
            .moved_through_the_looks_that_tell_a_claim()
            .await;

        stopping.exits_at_the_bound_of_its_close(bound).await;
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_stopping_process_of_a_network_without_a_host_whose_card_another_one_claimed_exits_300_ms_into_its_close_though_a_dial_never_drains()
     {
        a_claimed_card_leaves_its_old_process_to_close_for(
            "claimed-no-host",
            EndpointPlacement::OnLoopbackAlone,
            BUILT_CLOSE_FRAMES_LEAVE_WITHIN,
        )
        .await;
    }

    #[tokio::test]
    async fn spec_3_8_a_stopping_process_of_a_network_with_a_host_whose_card_another_one_claimed_gives_its_close_the_whole_shutdown_bound()
     {
        a_claimed_card_leaves_its_old_process_to_close_for(
            "claimed-host",
            EndpointPlacement::default(),
            SHUTDOWN_BOUND,
        )
        .await;
    }

    #[tokio::test]
    async fn spec_3_8_a_stopping_process_whose_card_nobody_claimed_gives_its_close_the_whole_shutdown_bound_with_a_host_or_without()
     {
        for (tag, placement) in [
            ("alone-host", EndpointPlacement::default()),
            ("alone-no-host", EndpointPlacement::OnLoopbackAlone),
        ] {
            let scratch = Scratch::new(tag).await;
            let stopping =
                stopping_with_an_unanswered_dial(&scratch, placement, TEST_DEPARTURE_WAIT).await;
            pass_the_departure_wait(&stopping.clock, TEST_DEPARTURE_WAIT).await;

            stopping
                .exits_at_the_bound_of_its_close(SHUTDOWN_BOUND)
                .await;
            drop(scratch);
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_stopping_process_whose_card_nobody_claimed_waits_the_whole_departure_wait_though_a_peer_closes_its_connections_as_superseded()
     {
        let scratch = Scratch::new("superseded-alone").await;
        let hearing = StandingClock::standing_now();
        let (at_the_first, mut transport) = recorded_events();
        let register = HeldConnections::new(
            hearing.monotonic(),
            TransportRecord::new(at_the_first, crate::net::direct::tests::test_salt()),
        );
        let mut pair = start_members(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .with_hosts(&[SECOND_SEED])
                    .with_register(register.clone()),
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                    .with_hosts(&[FIRST_SEED]),
            ],
        )
        .await;
        let (second, first) = (pair.pop().unwrap(), pair.pop().unwrap());
        let clock = StandingClock::standing_now();
        let (record, mut recorded) = recorded_events();
        let second = claimed_second_of(&scratch, (first, second), record, clock.monotonic()).await;
        let mut stopping = run(&second.session, LONG_DEPARTURE_WAIT);
        stopping.input_ended.send(()).unwrap();
        second_gone_at_first_within(&second.first, SPEC_GONE_WITHIN)
            .await
            .or_fail_the_test();

        register.hear_what_reached(card(SECOND_SEED));
        hearing.move_forward(GONE_PROCESS_SILENCE);
        register.close_silent_of(card(SECOND_SEED));
        next_recorded_meeting(
            &mut transport,
            "transport.connection_closing",
            |fields| {
                crate::net::direct::tests::field(fields, "reason")
                    == Some(&serde_json::Value::from("superseded"))
            },
            STOPPING_STEP_RECORDED_WITHIN,
        )
        .await
        .or_fail_the_test();
        let ended_early = unexpectedly_found_within(NOTHING_MORE_WITHIN, async || {
            stopping.exit.is_finished().then_some(())
        })
        .await;
        pass_the_departure_wait(&clock, LONG_DEPARTURE_WAIT).await;
        let exit = (&mut stopping.exit).await.unwrap();

        assert_eq!(ended_early, None);
        assert_eq!(exit, Exit::Stopped);
        assert_eq!(
            recorded_so_far(&mut recorded).pop(),
            Some((
                DEPARTURE_WAIT_OVER,
                vec![("wait_ms", serde_json::Value::from(LONG_DEPARTURE_WAIT_MS))]
            ))
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn test_4_with_a_tool_call_in_flight_when_standard_input_closes_the_departure_still_goes_out_within_1000_ms()
     {
        let scratch = Scratch::new("t4-in-flight").await;
        let (second, _clock) = claimed_second(&scratch).await;
        let (mut standard_input, input) = tokio::io::duplex(TYPED_BEFORE_THE_END.len());
        let (server_input, _server_busy_in_a_tool_call) =
            tokio::io::duplex(STALLED_SERVER_CAPACITY_BYTES);
        let (input_ended, ended) = oneshot::channel();
        tokio::spawn(forward_standard_input(
            input,
            server_input,
            input_ended,
            no_record,
        ));
        let (_signals, signals_received) = mpsc::unbounded_channel();
        let session = Arc::clone(&second.session);
        tokio::spawn(async move {
            session
                .run_until_exit(ended, signals_received, TEST_DEPARTURE_WAIT)
                .await
        });

        tokio::io::AsyncWriteExt::write_all(&mut standard_input, TYPED_BEFORE_THE_END)
            .await
            .unwrap();
        drop(standard_input);

        second_gone_at_first_within(&second.first, SPEC_GONE_WITHIN)
            .await
            .or_fail_the_test();
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_9_sigterm_starts_stopping_and_hands_the_departure_over() {
        let scratch = Scratch::new("sigterm").await;
        let (second, clock) = claimed_second(&scratch).await;
        let stopping = run(&second.session, SHORT_DEPARTURE_WAIT);

        stopping.signals.send(ShutdownSignal::Terminate).unwrap();
        let gone = second_gone_at_first_within(&second.first, SPEC_GONE_WITHIN).await;

        gone.or_fail_the_test();
        pass_the_departure_wait(&clock, SHORT_DEPARTURE_WAIT).await;
        stopping.exit.await.unwrap();
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_9_each_of_sigterm_sigint_and_sighup_starts_stopping() {
        for signal in EVERY_SHUTDOWN_SIGNAL {
            let session = Arc::new(session_on_a_standing_clock(record_dropping_every_event()));
            let stopping = run(&session, LONG_DEPARTURE_WAIT);

            stopping.signals.send(signal).unwrap();
            let exit = answered_within(
                EXITS_AT_ONCE_WITHIN,
                "exit of the process stopped by a signal",
                stopping.exit,
            )
            .await
            .or_fail_the_test()
            .unwrap();

            assert_eq!(exit, Exit::Stopped);
            assert_eq!(session.node().err(), Some(ErrorCode::SessionEnding));
        }
    }

    #[tokio::test]
    async fn spec_3_9_a_second_signal_exits_at_once_whatever_the_departure_wait() {
        let scratch = Scratch::new("second-signal").await;
        let (record, mut recorded) = recorded_events();
        let (second, _clock) = claimed_second_recording_to(&scratch, record).await;
        let stopping = run(&second.session, LONG_DEPARTURE_WAIT);

        stopping.signals.send(ShutdownSignal::Interrupt).unwrap();
        next_recorded_meeting(
            &mut recorded,
            HELD_CONNECTIONS_DROPPED,
            |_fields| true,
            STOPPING_STEP_RECORDED_WITHIN,
        )
        .await
        .or_fail_the_test();
        stopping.signals.send(ShutdownSignal::Hangup).unwrap();

        let exit = tokio::time::timeout(EXITS_AT_ONCE_WITHIN, stopping.exit)
            .await
            .unwrap_or_else(|_elapsed| {
                panic!(
                    "the process did not exit within {EXITS_AT_ONCE_WITHIN:?} of the second signal"
                )
            })
            .unwrap();
        assert_eq!(exit, Exit::AtOnce);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_9_a_second_signal_exits_at_once_while_the_node_loop_is_held_in_a_rebind() {
        let scratch = Scratch::new("signal-loop-held").await;
        let (record, mut recorded) = recorded_events();
        let mut held = member_on_a_standing_clock(
            &scratch,
            &record,
            &mut recorded,
            Arc::new(wall_clock_ms),
            placed_on_a_chosen_port(),
        )
        .await;
        let (_, lock) = scratch.locked_card(FIRST_SEED).await;
        let session = Arc::new(session_on_a_standing_clock(record));
        session
            .claim(card_named(FIRST_CARD), held.member.node, lock)
            .unwrap();
        hold_the_node_loop_at_its_bind(
            &held.clock,
            &mut held.probe_asked,
            &held.release_probe,
            &mut recorded,
        )
        .await;
        let stopping = run(&session, LONG_DEPARTURE_WAIT);

        stopping.signals.send(ShutdownSignal::Interrupt).unwrap();
        next_recorded_meeting(
            &mut recorded,
            HELD_CONNECTIONS_DROPPED,
            |_fields| true,
            CONNECTION_WAIT,
        )
        .await
        .or_fail_the_test();
        stopping.signals.send(ShutdownSignal::Hangup).unwrap();

        let exit = tokio::time::timeout(EXITS_AT_ONCE_WITHIN, stopping.exit)
            .await
            .unwrap_or_else(|_elapsed| {
                panic!(
                    "the process did not exit within {EXITS_AT_ONCE_WITHIN:?} of the second signal"
                )
            })
            .unwrap();
        assert_eq!(exit, Exit::AtOnce);
        drop(held.witness);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_the_process_exits_no_sooner_than_the_departure_wait_after_stopping_began() {
        let scratch = Scratch::new("wait-before-exit").await;
        let (second, clock) = claimed_second(&scratch).await;
        let stopping = run(&second.session, SHORT_DEPARTURE_WAIT);
        let began = clock.now();

        stopping.input_ended.send(()).unwrap();
        clock
            .asked_to_wake("the departure wait", later_by(began, SHORT_DEPARTURE_WAIT))
            .await;

        assert!(!stopping.exit.is_finished());
        clock.move_forward(SHORT_DEPARTURE_WAIT);
        stopping.exit.await.unwrap();
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_session_that_claimed_no_card_has_nothing_to_wait_for() {
        let session = Arc::new(session_on_a_standing_clock(record_dropping_every_event()));
        let stopping = run(&session, LONG_DEPARTURE_WAIT);

        stopping.input_ended.send(()).unwrap();

        let exit = answered_within(
            EXITS_AT_ONCE_WITHIN,
            "exit of the process that claimed no card",
            stopping.exit,
        )
        .await
        .or_fail_the_test()
        .unwrap();
        assert_eq!(exit, Exit::Stopped);
    }

    #[tokio::test]
    async fn spec_3_8_while_stopping_a_message_is_refused_and_a_probe_and_an_introduce_go_unanswered()
     {
        let scratch = Scratch::new("stopping-answers").await;
        let (record, mut recorded) = recorded_events();
        let (second, _clock) = claimed_second_recording_to(&scratch, record).await;
        let caller = bind(WITNESS_SEED).await;
        caller.replace_address(second.endpoint.addr());
        let client = DirectClient::new(
            caller.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            crate::net::direct::tests::unrecorded_register(),
        );
        let introduction = Introduce {
            v: Version::CURRENT,
            handle: None,
            public: Vec::new(),
            attached: false,
            addr: caller.endpoint().wire_addr(),
            mac: crate::payload::ZERO_MAC,
        };
        client
            .probe(second.endpoint.id(), PROBE_NONCE)
            .await
            .unwrap();
        let stopping = run(&second.session, TEST_DEPARTURE_WAIT);

        stopping.input_ended.send(()).unwrap();
        next_recorded_meeting(
            &mut recorded,
            DEPARTURE_HANDED_OVER,
            |_fields| true,
            STOPPING_STEP_RECORDED_WITHIN,
        )
        .await
        .or_fail_the_test();

        assert_eq!(
            second
                .first
                .node
                .send(SECOND_HANDLE, SENT_WHILE_STOPPING)
                .await
                .err()
                .map(ErrorCode::from),
            Some(ErrorCode::Refused)
        );
        client
            .probe(second.endpoint.id(), PROBE_NONCE)
            .await
            .unwrap_err();
        client
            .introduce(second.endpoint.id(), introduction)
            .await
            .unwrap_err();
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_the_sidecar_lock_is_released_while_the_departure_wait_runs() {
        let scratch = Scratch::new("lock-released").await;
        let _apart_from_child_spawns =
            crate::test_waits::kept_apart_from_child_spawns_across_awaits().await;
        let (record, mut recorded) = recorded_events();
        let (second, _clock) = claimed_second_recording_to(&scratch, record).await;
        assert!(sidecar::is_held(&second.sidecar_path).unwrap());
        let stopping = run(&second.session, TEST_DEPARTURE_WAIT);

        stopping.input_ended.send(()).unwrap();
        next_recorded_meeting(
            &mut recorded,
            LOCK_RELEASED,
            |_fields| true,
            STOPPING_STEP_RECORDED_WITHIN,
        )
        .await
        .or_fail_the_test();

        assert!(!sidecar::is_held(&second.sidecar_path).unwrap());
        assert!(!stopping.exit.is_finished());
        scratch.key_locks().taken_here(SECOND_SEED).await;
        drop(scratch);
    }

    /// Every event of a session of the second member that lives by the key and stops through its whole departure wait, which the first member hears of.
    async fn events_of_a_stop_nobody_shortens(
        tag: &str,
        key: impl AsyncFnOnce(&Scratch) -> TakenKey,
    ) -> Vec<RecordedEvent> {
        let scratch = Scratch::new(tag).await;
        let (first, second) = start_pair(&scratch).await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        let (record, mut recorded) = recorded_events();
        let clock = StandingClock::standing_now();
        let session = Arc::new(Session::new(record, clock.monotonic()));
        session
            .claim(card_named(SECOND_CARD), second.node, key(&scratch).await)
            .unwrap();
        recorded_so_far(&mut recorded);
        let stopping = run(&session, SHORT_DEPARTURE_WAIT);

        stopping.input_ended.send(()).unwrap();
        second_gone_at_first_within(&first, SPEC_GONE_WITHIN)
            .await
            .or_fail_the_test();
        pass_the_departure_wait(&clock, SHORT_DEPARTURE_WAIT).await;
        stopping.exit.await.unwrap();

        drop(scratch);
        recorded_so_far(&mut recorded)
    }

    #[tokio::test]
    async fn a_key_is_handed_in_point_1a_a_session_with_a_handed_key_that_nobody_takes_again_lets_its_lock_go_and_stops_through_its_whole_departure_wait()
     {
        let events = events_of_a_stop_nobody_shortens("handed-key-stop", async |scratch| {
            scratch.key_locks().taken_here(SECOND_SEED).await
        })
        .await;

        assert_eq!(
            events,
            vec![
                ("process.input_ended", vec![]),
                ("process.departure_handed_over", vec![]),
                ("process.lock_released", vec![]),
                ("process.held_connections_dropped", vec![]),
                (
                    "process.departure_wait_over",
                    vec![("wait_ms", serde_json::Value::from(SHORT_DEPARTURE_WAIT_MS))]
                ),
            ]
        );
    }

    #[tokio::test]
    async fn a_key_is_handed_in_point_1a_a_session_with_a_key_of_its_run_alone_stops_through_its_whole_departure_wait_and_lets_no_lock_go()
     {
        let events = events_of_a_stop_nobody_shortens("run-key-stop", async |_scratch| {
            TakenKey::OfThisRunAlone(secret_key(SECOND_SEED))
        })
        .await;

        assert_eq!(
            events,
            vec![
                ("process.input_ended", vec![]),
                ("process.departure_handed_over", vec![]),
                ("process.held_connections_dropped", vec![]),
                (
                    "process.departure_wait_over",
                    vec![("wait_ms", serde_json::Value::from(SHORT_DEPARTURE_WAIT_MS))]
                ),
            ]
        );
    }

    #[tokio::test]
    async fn a_key_is_handed_in_point_1a_a_stopping_session_takes_a_lock_on_the_key_file_of_its_card_for_no_claim_of_its_key()
     {
        let scratch = Scratch::new("key-file-lock").await;
        let _apart_from_child_spawns =
            crate::test_waits::kept_apart_from_child_spawns_across_awaits().await;
        let (record, mut recorded) = recorded_events();
        let (second, clock) = claimed_second_recording_to(&scratch, record).await;
        let stopping = run(&second.session, TEST_DEPARTURE_WAIT);
        stopping.input_ended.send(()).unwrap();
        let _taken_by_an_older_version = sidecar::claim(
            &second.sidecar_path,
            card(SECOND_SEED).as_bytes(),
            &RuntimeClock,
        )
        .await
        .unwrap();

        clock.moved_through_the_looks_that_tell_a_claim().await;
        clock
            .asked_to_wake(
                CLAIM_LOOK_WAITER,
                later_by(clock.now(), BUILT_CLAIM_LOOK_INTERVAL),
            )
            .await;
        clock.move_forward(TEST_DEPARTURE_WAIT);
        stopping.exit.await.unwrap();

        assert_eq!(
            recorded_so_far(&mut recorded).pop(),
            Some((
                DEPARTURE_WAIT_OVER,
                vec![(
                    "wait_ms",
                    serde_json::Value::from(
                        u64::try_from(TEST_DEPARTURE_WAIT.as_millis()).unwrap()
                    )
                )]
            ))
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_3_stopping_rewrites_the_configuration_when_a_held_record_is_newer_than_the_file()
     {
        let scratch = Scratch::new("config-on-stop").await;
        let (node_record, mut node_events) = recorded_events();
        let (member, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, SECOND_HANDLE, FIRST_MEMBER_PUBLIC)
                .with_hosts(&[HOST_SEED])
                .with_report(node_record),
            None,
        )
        .await;
        let record_ts = wall_clock_ms() / 1000;
        let (_, lock) = scratch.locked_card(FIRST_SEED).await;
        let session = Arc::new(session_on_a_standing_clock(record_dropping_every_event()));
        session
            .claim(card_named(FIRST_CARD), member.node, lock)
            .unwrap();
        witness
            .broadcast_as(
                HOST_SEED,
                infrastructure_of(HOST_SEED, HOST_RELAY, record_ts),
            )
            .await;
        let moved_record_ts = record_ts + 1;
        witness
            .broadcast_as(
                HOST_SEED,
                infrastructure_of(HOST_SEED, MOVED_HOST_RELAY, moved_record_ts),
            )
            .await;
        next_recorded_meeting(
            &mut node_events,
            PAYLOAD_ACCEPTED,
            |fields| fields.contains(&(TS_FIELD, serde_json::Value::from(moved_record_ts))),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        let before_stop = saved_host(&member.config_path, HOST_SEED);

        let stopping = run(&session, TEST_DEPARTURE_WAIT);
        stopping.input_ended.send(()).unwrap();
        next_recorded_meeting(
            &mut node_events,
            CONFIGURATION_REWRITE_DECIDED,
            |_fields| true,
            CONFIG_SAVED_WITHIN,
        )
        .await
        .or_fail_the_test();

        assert_eq!(before_stop.and_then(|host| host.ts), None);
        let saved = saved_host(&member.config_path, HOST_SEED).unwrap();
        assert_eq!(saved.ts, Some(moved_record_ts));
        assert!(matches!(saved.origin, HostOrigin::Configured));
        drop(witness);
        drop(scratch);
    }

    const CONFIGURATION_REWRITE_DECIDED: &str = "process.configuration_rewrite_decided";
    const WRITABLE_DIRECTORY_MODE: u32 = 0o755;
    const READ_ONLY_DIRECTORY_MODE: u32 = 0o555;

    /// Sets the directory's permission bits to the mode.
    fn set_mode(directory: &std::path::Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Every configuration rewrite a member's node records while its session stops, once the node heard a record of its configured host stamped at the ts given, if any, the file's directory set to the mode while it stops.
    async fn rewrites_recorded_when_stopping(
        tag: &str,
        host_record_ts_heard: Option<u64>,
        directory_mode_while_stopping: u32,
    ) -> Vec<RecordedEvent> {
        let scratch = Scratch::new(tag).await;
        let (node_record, mut node_events) = recorded_events();
        let (member, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, SECOND_HANDLE, FIRST_MEMBER_PUBLIC)
                .with_hosts(&[HOST_SEED])
                .with_report(node_record),
            None,
        )
        .await;
        let (_, lock) = scratch.locked_card(FIRST_SEED).await;
        let session_clock = StandingClock::standing_now();
        let session = Arc::new(Session::new(
            record_dropping_every_event(),
            session_clock.monotonic(),
        ));
        session
            .claim(card_named(FIRST_CARD), member.node, lock)
            .unwrap();
        if let Some(record_ts) = host_record_ts_heard {
            witness
                .broadcast_as(
                    HOST_SEED,
                    infrastructure_of(HOST_SEED, MOVED_HOST_RELAY, record_ts),
                )
                .await;
            next_recorded_meeting(
                &mut node_events,
                PAYLOAD_ACCEPTED,
                |fields| fields.contains(&(TS_FIELD, serde_json::Value::from(record_ts))),
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test();
        }
        let config_directory = member.config_path.parent().unwrap().to_owned();
        set_mode(&config_directory, directory_mode_while_stopping);

        let stopping = run(&session, TEST_DEPARTURE_WAIT);
        stopping.input_ended.send(()).unwrap();
        let first_rewrite_fields = next_recorded_meeting(
            &mut node_events,
            CONFIGURATION_REWRITE_DECIDED,
            |_fields| true,
            CONFIG_SAVED_WITHIN,
        )
        .await
        .or_fail_the_test();
        let first_rewrite = (CONFIGURATION_REWRITE_DECIDED, first_rewrite_fields);
        pass_the_departure_wait(&session_clock, TEST_DEPARTURE_WAIT).await;
        stopping.exit.await.unwrap();
        set_mode(&config_directory, WRITABLE_DIRECTORY_MODE);
        drop(witness);
        drop(scratch);
        std::iter::once(first_rewrite)
            .chain(
                recorded_so_far(&mut node_events)
                    .into_iter()
                    .filter(|(name, _fields)| *name == CONFIGURATION_REWRITE_DECIDED),
            )
            .collect()
    }

    /// The one rewrite event a stop records, with the outcome.
    fn rewritten_once(outcome: &str) -> Vec<RecordedEvent> {
        vec![(
            CONFIGURATION_REWRITE_DECIDED,
            vec![("outcome", serde_json::Value::from(outcome))],
        )]
    }

    #[tokio::test]
    async fn observability_decision_9_a_stop_whose_node_heard_no_newer_host_record_records_its_rewrite_once_as_not_needed_spec_3_3()
     {
        let rewrites =
            rewrites_recorded_when_stopping("rewrite-not-needed", None, WRITABLE_DIRECTORY_MODE)
                .await;

        assert_eq!(rewrites, rewritten_once("not_needed"));
    }

    #[tokio::test]
    async fn observability_decision_9_a_stop_whose_node_heard_a_newer_host_record_records_its_rewrite_once_as_saved_spec_3_3()
     {
        let rewrites = rewrites_recorded_when_stopping(
            "rewrite-saved",
            Some(wall_clock_ms() / MILLIS_PER_SECOND),
            WRITABLE_DIRECTORY_MODE,
        )
        .await;

        assert_eq!(rewrites, rewritten_once("saved"));
    }

    #[tokio::test]
    async fn observability_decision_9_a_stop_whose_rewrite_the_file_system_refuses_records_it_once_as_failed_spec_3_3()
     {
        let rewrites = rewrites_recorded_when_stopping(
            "rewrite-failed",
            Some(wall_clock_ms() / MILLIS_PER_SECOND),
            READ_ONLY_DIRECTORY_MODE,
        )
        .await;

        assert_eq!(rewrites, rewritten_once("failed"));
    }

    const REBINDING: &str = "transport.rebinding";

    /// A relay probe that notes each relay it is asked about and answers yes only once the release is notified.
    fn relay_probe_held_until(
        release: Arc<Notify>,
        asked: mpsc::UnboundedSender<()>,
    ) -> RelayCheck {
        answered_by(move |_relay| {
            match asked.send(()) {
                Ok(()) | Err(_) => {}
            }
            let release = Arc::clone(&release);
            async move {
                release.notified().await;
                true
            }
        })
    }

    /// A member of a witnessed network whose clock stands until the test moves it, joined and past its observer wait, whose relay probe is held until released.
    struct MemberOnAStandingClock {
        member: Member,
        witness: Witness,
        clock: StandingClock,
        release_probe: Arc<Notify>,
        probe_asked: mpsc::UnboundedReceiver<()>,
    }

    /// The member started on a standing clock and moved past its observer wait once it has joined and asked for presence.
    async fn member_on_a_standing_clock(
        scratch: &Scratch,
        record: &RunRecord,
        recorded: &mut mpsc::UnboundedReceiver<RecordedEvent>,
        wall_clock: Clock,
        placement: EndpointPlacement,
    ) -> MemberOnAStandingClock {
        let clock = StandingClock::standing_now();
        let release_probe = Arc::new(Notify::new());
        let (asked, probe_asked) = mpsc::unbounded_channel();
        let ((member, witness), ()) = tokio::join!(
            start_witnessed(
                scratch,
                MemberPlan::new(FIRST_SEED, SECOND_HANDLE, FIRST_MEMBER_PUBLIC)
                    .with_hosts(&[HOST_SEED])
                    .placed(placement)
                    .with_clock(wall_clock)
                    .with_monotonic(clock.monotonic())
                    .with_relay_probe(relay_probe_held_until(Arc::clone(&release_probe), asked))
                    .with_report(Arc::clone(record)),
                None,
            ),
            async {
                drop(joined_and_asked_for_presence(recorded).await);
                clock.move_forward(SPEC_OBSERVER_WAIT);
            }
        );
        MemberOnAStandingClock {
            member,
            witness,
            clock,
            release_probe,
            probe_asked,
        }
    }

    /// Moves the member's clock past the deaf timeout and waits until its node loop asks its relay probe: at its look at the relays, the old endpoint still open, for a member with a member neighbor, and in the rebind, that endpoint closed, for one without.
    async fn hold_the_node_loop_at_its_relay_probe(
        clock: &StandingClock,
        probe_asked: &mut mpsc::UnboundedReceiver<()>,
    ) {
        clock.move_forward(SPEC_DEAF_TIMEOUT);
        tokio::time::timeout(CONNECTION_WAIT, probe_asked.recv())
            .await
            .unwrap_or_else(|_elapsed| {
                panic!("the relay probe was not asked within {CONNECTION_WAIT:?} of the rebind")
            })
            .expect("the probe stand-in holds the sender of its asks");
    }

    /// A place for a member's endpoint on a chosen port, which its rebind waits for while the old endpoint's sockets still hold it.
    fn placed_on_a_chosen_port() -> EndpointPlacement {
        EndpointPlacement::OnEveryAddress(ChosenPlacement {
            udp_port: Some(port_for_one_test()),
            ..ChosenPlacement::default()
        })
    }

    /// Holds the member's node loop past its relay probe, which it lets answer, at the bind of the fresh endpoint on the chosen port the old one's sockets still hold.
    async fn hold_the_node_loop_at_its_bind(
        clock: &StandingClock,
        probe_asked: &mut mpsc::UnboundedReceiver<()>,
        release_probe: &Notify,
        recorded: &mut mpsc::UnboundedReceiver<RecordedEvent>,
    ) {
        hold_the_node_loop_at_its_relay_probe(clock, probe_asked).await;
        release_probe.notify_one();
        for in_the_rebind in [REBINDING, PORT_AWAITED] {
            next_recorded_meeting(recorded, in_the_rebind, |_fields| true, CONNECTION_WAIT)
                .await
                .or_fail_the_test();
        }
    }

    /// A run record that hands every event to the record given and, when the drop of held connections is recorded, reads the host of the network file into the cell.
    fn record_reading_the_file_at_the_drop(
        record: RunRecord,
        config_path: PathBuf,
        read_at_drop: Arc<Mutex<Option<Host>>>,
    ) -> RunRecord {
        Arc::new(move |event: Event| {
            if event.name() == HELD_CONNECTIONS_DROPPED {
                *read_at_drop.lock().unwrap() = saved_host(&config_path, HOST_SEED);
            }
            record(event);
        })
    }

    /// Whether the node loop of a stopped member runs free or is held in a rebind.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum NodeLoop {
        Free,
        HeldInARebind,
    }

    /// The lock, rewrite and drop events a stop records in order, and the host the network file held when the drop was recorded, for a node that heard a newer host record, its loop held in a rebind or not.
    async fn lock_rewrite_and_drop_events_with_the_file_at_the_drop(
        tag: &str,
        node_loop: NodeLoop,
    ) -> (Vec<&'static str>, Option<Host>) {
        let scratch = Scratch::new(tag).await;
        let (record, mut recorded) = recorded_events();
        let mut held = member_on_a_standing_clock(
            &scratch,
            &record,
            &mut recorded,
            Arc::new(wall_clock_ms),
            placed_on_a_chosen_port(),
        )
        .await;
        let read_at_drop = Arc::new(Mutex::new(None));
        let session_clock = StandingClock::standing_now();
        let session = Arc::new(Session::new(
            record_reading_the_file_at_the_drop(
                Arc::clone(&record),
                held.member.config_path.clone(),
                Arc::clone(&read_at_drop),
            ),
            session_clock.monotonic(),
        ));
        let (_, lock) = scratch.locked_card(FIRST_SEED).await;
        session
            .claim(card_named(FIRST_CARD), held.member.node, lock)
            .unwrap();
        let record_ts = wall_clock_ms() / MILLIS_PER_SECOND;
        held.witness
            .broadcast_as(
                HOST_SEED,
                infrastructure_of(HOST_SEED, MOVED_HOST_RELAY, record_ts),
            )
            .await;
        next_recorded_meeting(
            &mut recorded,
            PAYLOAD_ACCEPTED,
            |fields| fields.contains(&(TS_FIELD, serde_json::Value::from(record_ts))),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        if node_loop == NodeLoop::HeldInARebind {
            hold_the_node_loop_at_its_bind(
                &held.clock,
                &mut held.probe_asked,
                &held.release_probe,
                &mut recorded,
            )
            .await;
        }

        let stopping = run(&session, TEST_DEPARTURE_WAIT);
        stopping.input_ended.send(()).unwrap();
        let (before_drop, _fields) = recorded_until(
            &mut recorded,
            HELD_CONNECTIONS_DROPPED,
            |_fields| true,
            CONNECTION_WAIT,
        )
        .await
        .or_fail_the_test();
        pass_the_departure_wait(&session_clock, TEST_DEPARTURE_WAIT).await;
        stopping.exit.await.unwrap();
        drop(held.witness);
        drop(scratch);
        let names = before_drop
            .into_iter()
            .map(|(name, _fields)| name)
            .filter(|name| [LOCK_RELEASED, CONFIGURATION_REWRITE_DECIDED].contains(name))
            .chain([HELD_CONNECTIONS_DROPPED])
            .collect();
        let host_at_drop = read_at_drop.lock().unwrap().take();
        (names, host_at_drop)
    }

    /// Asserts the network file held the host with the relay of the newer record when the drop was recorded.
    fn assert_holds_the_moved_host_relay(host_at_drop: Option<Host>) {
        assert_eq!(
            host_at_drop.map(|host| host.relay),
            Some(MOVED_HOST_RELAY.to_owned())
        );
    }

    const LOCK_REWRITE_AND_DROP_IN_ORDER: [&str; 3] = [
        LOCK_RELEASED,
        CONFIGURATION_REWRITE_DECIDED,
        HELD_CONNECTIONS_DROPPED,
    ];

    #[tokio::test]
    async fn spec_3_8_a_stop_rewrites_the_configuration_before_it_drops_the_held_connections() {
        let (names, host_at_drop) = lock_rewrite_and_drop_events_with_the_file_at_the_drop(
            "rewrite-before-drop",
            NodeLoop::Free,
        )
        .await;

        assert_eq!(names, LOCK_REWRITE_AND_DROP_IN_ORDER);
        assert_holds_the_moved_host_relay(host_at_drop);
    }

    #[tokio::test]
    async fn spec_3_8_a_stop_rewrites_the_configuration_before_the_drop_while_the_node_loop_is_held_in_a_rebind()
     {
        let (names, host_at_drop) = lock_rewrite_and_drop_events_with_the_file_at_the_drop(
            "rewrite-loop-held",
            NodeLoop::HeldInARebind,
        )
        .await;

        assert_eq!(names, LOCK_REWRITE_AND_DROP_IN_ORDER);
        assert_holds_the_moved_host_relay(host_at_drop);
    }

    async fn stopping_closes_the_connection_held_to_a_witness(
        tag: &str,
        witness_handle: Option<&'static str>,
    ) {
        let scratch = Scratch::new(tag).await;
        let (member, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(SECOND_SEED, SECOND_HANDLE, FIRST_MEMBER_PUBLIC),
            witness_handle,
        )
        .await;
        let (_, lock) = scratch.locked_card(SECOND_SEED).await;
        let session = Arc::new(session_on_a_standing_clock(record_dropping_every_event()));
        session
            .claim(card_named(FIRST_CARD), member.node, lock)
            .unwrap();
        witness
            .first_introduce_from(SECOND_SEED, CONNECTION_WAIT)
            .await
            .expect("the member introduces itself to the witness over a connection it holds");
        let held: Vec<_> = witness.accepted.lock().unwrap().clone();
        assert!(
            held.iter()
                .all(|connection| connection.close_reason().is_none())
        );

        let stopping = run(&session, TEST_DEPARTURE_WAIT);
        stopping.input_ended.send(()).unwrap();

        tokio::time::timeout(CONNECTIONS_CLOSED_WITHIN, async {
            for connection in &held {
                connection.closed().await;
            }
        })
        .await
        .unwrap_or_else(|_elapsed| {
            panic!("the witness's connections not closed within {CONNECTIONS_CLOSED_WITHIN:?}")
        });
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_stopping_drops_the_held_connection_to_a_card_in_the_table() {
        stopping_closes_the_connection_held_to_a_witness("held-in-table", Some(WITNESS_HANDLE))
            .await;
    }

    #[tokio::test]
    async fn spec_3_8_stopping_drops_the_held_connection_to_a_card_outside_the_table() {
        stopping_closes_the_connection_held_to_a_witness("held-outside-table", None).await;
    }

    const A_SECOND_BEFORE_THE_WAIT_ENDS: Duration = Duration::from_secs(1);

    #[tokio::test]
    async fn spec_3_8_the_gossip_broadcast_stays_alive_through_the_departure_wait_to_a_second_before_its_end()
     {
        let scratch = Scratch::new("gossip-alive").await;
        let (record, mut recorded) = recorded_events();
        let (member, mut witness) = start_witnessed(
            &scratch,
            MemberPlan::new(SECOND_SEED, SECOND_HANDLE, FIRST_MEMBER_PUBLIC)
                .with_report(Arc::clone(&record)),
            None,
        )
        .await;
        let (_, lock) = scratch.locked_card(SECOND_SEED).await;
        let clock = StandingClock::standing_now();
        let session = Arc::new(Session::new(record, clock.monotonic()));
        session
            .claim(card_named(SECOND_CARD), member.node, lock)
            .unwrap();
        let stopping = run(&session, TEST_DEPARTURE_WAIT);

        stopping.input_ended.send(()).unwrap();
        witness
            .payload_where(PAYLOAD_WAIT, |payload| {
                matches!(payload, Payload::Departure(departure) if departure.card == card(SECOND_SEED))
            })
            .await
            .expect("a Departure from the stopping second on the witness's topic");
        witness.broadcast_marker(MARKER_SEED).await;
        next_recorded_meeting(
            &mut recorded,
            PAYLOAD_ACCEPTED,
            |fields| fields.contains(&(PEER_FIELD, short_peer_id(MARKER_SEED))),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        clock
            .asked_to_wake(
                "the departure wait",
                later_by(clock.now(), TEST_DEPARTURE_WAIT),
            )
            .await;
        clock.move_forward(TEST_DEPARTURE_WAIT.saturating_sub(A_SECOND_BEFORE_THE_WAIT_ENDS));

        witness.broadcast_marker(SECOND_MARKER_SEED).await;
        next_recorded_meeting(
            &mut recorded,
            PAYLOAD_ACCEPTED,
            |fields| fields.contains(&(PEER_FIELD, short_peer_id(SECOND_MARKER_SEED))),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();

        assert!(!stopping.exit.is_finished());
        drop(scratch);
    }

    const STATE_COUNTERS: &str = "state.counters";
    const MOMENT_FIELD: &str = "moment";
    const KIND_FIELD: &str = "kind";
    const STOP_MOMENT: &str = "stop";
    const DEPARTURE_KIND: &str = "departure";
    const STOP_AFTER_START_MS: u64 = 10_000;
    const LATE_NEIGHBOR_AFTER_STOP_MS: u64 = 20_000;

    /// A member stopped while its node loop was held at its relay probe or in its rebind: its witness, the clock its departure wait runs on, the exit of its process and its recorded events.
    struct StopTakenDuringARebind {
        witness: Witness,
        session_clock: StandingClock,
        exit: JoinHandle<Exit>,
        recorded: mpsc::UnboundedReceiver<RecordedEvent>,
        stop_ms: u64,
    }

    /// What holds the node loop of a deaf member when the stop comes: its relay probe, or, that probe answered and the old endpoint closed, the bind of the fresh one on a chosen port the old one's sockets still hold.
    #[derive(Clone, Copy)]
    enum HeldBy {
        RelayProbe,
        BindOnAHeldPort,
    }

    /// Lets go of the closed endpoint that holds the port, and moves the clock from each try for the port to the next until the member has rebound.
    async fn rebound_once_its_port_is_let_go(
        endpoint_holding_the_port: BoundEndpoint,
        clock: &StandingClock,
        recorded: &mut mpsc::UnboundedReceiver<RecordedEvent>,
    ) {
        drop(endpoint_holding_the_port);
        tokio::select! {
            rebound = recorded_until(
                recorded,
                STATE_COUNTERS,
                |fields| fields.contains(&(MOMENT_FIELD, serde_json::Value::from(REBOUND_MOMENT))),
                CONNECTION_WAIT,
            ) => drop(rebound.or_fail_the_test()),
            () = async {
                loop {
                    moved_to_the_next_try(clock).await;
                }
            } => {}
        }
    }

    /// The member stopped while its node loop is held, the bind let go once the stop has dropped the held connections and the relay probe never, the witness known to the member as Online with its address, and so its member neighbor, only when it announces itself.
    async fn stop_taken_during_a_rebind(
        scratch: &Scratch,
        held_by: HeldBy,
        witness_announces_itself: bool,
        stop_moment_from_start: fn(u64) -> u64,
    ) -> StopTakenDuringARebind {
        let (record, mut recorded) = recorded_events();
        let started_ms = wall_clock_ms();
        let (wall_clock, reading) = settable_clock(started_ms);
        let placement = match held_by {
            HeldBy::RelayProbe => EndpointPlacement::default(),
            HeldBy::BindOnAHeldPort => placed_on_a_chosen_port(),
        };
        let mut held =
            member_on_a_standing_clock(scratch, &record, &mut recorded, wall_clock, placement)
                .await;
        if witness_announces_itself {
            held.witness
                .announce_itself(WITNESS_SEED, WITNESS_HANDLE)
                .await;
            next_recorded_meeting(
                &mut recorded,
                ENTRY_CREATED,
                |fields| fields.contains(&(PEER_FIELD, short_peer_id(WITNESS_SEED))),
                CONNECTION_WAIT,
            )
            .await
            .or_fail_the_test();
        }
        let session_clock = StandingClock::standing_now();
        let session = Arc::new(Session::new(record, session_clock.monotonic()));
        let (_, lock) = scratch.locked_card(FIRST_SEED).await;
        session
            .claim(card_named(FIRST_CARD), held.member.node, lock)
            .unwrap();
        match held_by {
            HeldBy::RelayProbe => {
                hold_the_node_loop_at_its_relay_probe(&held.clock, &mut held.probe_asked).await;
            }
            HeldBy::BindOnAHeldPort => {
                hold_the_node_loop_at_its_bind(
                    &held.clock,
                    &mut held.probe_asked,
                    &held.release_probe,
                    &mut recorded,
                )
                .await;
            }
        }
        let stopping = run(&session, DEPARTURE_WAIT);

        let stop_ms = stop_moment_from_start(started_ms);
        reading.store(stop_ms, std::sync::atomic::Ordering::SeqCst);
        stopping.input_ended.send(()).unwrap();
        next_recorded_meeting(
            &mut recorded,
            HELD_CONNECTIONS_DROPPED,
            |_fields| true,
            CONNECTION_WAIT,
        )
        .await
        .or_fail_the_test();
        reading.store(
            stop_ms.saturating_add(LATE_NEIGHBOR_AFTER_STOP_MS),
            std::sync::atomic::Ordering::SeqCst,
        );
        match held_by {
            HeldBy::RelayProbe => {}
            HeldBy::BindOnAHeldPort => {
                rebound_once_its_port_is_let_go(held.member.endpoint, &held.clock, &mut recorded)
                    .await;
            }
        }
        StopTakenDuringARebind {
            stop_ms,
            witness: held.witness,
            session_clock,
            exit: stopping.exit,
            recorded,
        }
    }

    const SENT_IN_A_REBIND: &str = "a send that waits for its own session's rebind";
    /// How long what a stop ends may take once it begins, less than the connect timeout of 5000 ms after which a dial ends without a stop.
    const DONE_AT_THE_STOP_WITHIN: Duration = Duration::from_millis(1000);

    #[tokio::test]
    async fn spec_3_8_a_stop_answers_a_send_that_waits_for_a_rebind_and_is_held_up_by_none() {
        let scratch = Scratch::new("stop-send-waits").await;
        let (record, mut recorded) = recorded_events();
        let mut held = member_on_a_standing_clock(
            &scratch,
            &record,
            &mut recorded,
            Arc::new(wall_clock_ms),
            placed_on_a_chosen_port(),
        )
        .await;
        held.witness
            .announce_itself(WITNESS_SEED, WITNESS_HANDLE)
            .await;
        listed_within(&held.member, WITNESS_SEED, CONNECTION_WAIT)
            .await
            .or_fail_the_test();
        let session_clock = StandingClock::standing_now();
        let session = Arc::new(Session::new(record, session_clock.monotonic()));
        let (_, lock) = scratch.locked_card(FIRST_SEED).await;
        let node = session
            .claim(card_named(FIRST_CARD), held.member.node, lock)
            .unwrap();
        hold_the_node_loop_at_its_bind(
            &held.clock,
            &mut held.probe_asked,
            &held.release_probe,
            &mut recorded,
        )
        .await;
        let mut sending = Box::pin(node.send(WITNESS_HANDLE, SENT_IN_A_REBIND));
        assert!(answered_at_once(&mut sending).await.is_none());

        let stopping = run(&session, DEPARTURE_WAIT);
        stopping.input_ended.send(()).unwrap();
        let answered = answered_within(
            DONE_AT_THE_STOP_WITHIN,
            "answer of the send that waits at the stop",
            sending,
        )
        .await
        .or_fail_the_test();
        pass_the_departure_wait(&session_clock, DEPARTURE_WAIT).await;
        let exit = answered_within(EXITS_AT_ONCE_WITHIN, "exit of the session", stopping.exit)
            .await
            .or_fail_the_test()
            .unwrap();

        assert_eq!(
            answered.map_err(|undelivered| undelivered.code().clone()),
            Err(ErrorCode::Unreachable)
        );
        assert_eq!(exit, Exit::Stopped);
        drop(held.witness);
        drop(scratch);
    }

    const PROBE_KIND: &str = "probe";
    const SENT_TO_A_SILENT_PEER: &str = "a send to a member that answers nothing";

    #[tokio::test]
    async fn spec_3_8_a_stop_ends_the_dial_of_a_send_and_answers_it_and_the_send_waiting_behind_it()
    {
        let scratch = Scratch::new("stop-ends-dial").await;
        let (record, mut recorded) = recorded_events();
        let DialingASilentPeer {
            member,
            mut witness,
            clock: _direct_clock,
            ..
        } = DialingASilentPeer::started(&scratch, Arc::clone(&record))
            .await
            .past_its_introduce()
            .await;
        let session_clock = StandingClock::standing_now();
        let session = Arc::new(Session::new(record, session_clock.monotonic()));
        let (_, lock) = scratch.locked_card(FIRST_SEED).await;
        let node = session
            .claim(card_named(FIRST_CARD), member.node, lock)
            .unwrap();
        let mut dialing = Box::pin(node.send(MARKER_HANDLE, SENT_TO_A_SILENT_PEER));
        assert!(answered_at_once(&mut dialing).await.is_none());
        let mut behind_it = Box::pin(node.send(MARKER_HANDLE, SENT_TO_A_SILENT_PEER));
        assert!(answered_at_once(&mut behind_it).await.is_none());

        let stopping = run(&session, DEPARTURE_WAIT);
        stopping.input_ended.send(()).unwrap();
        let answers = answered_within(
            DONE_AT_THE_STOP_WITHIN,
            "answers of the sends to a silent member at the stop",
            join_all([dialing, behind_it]),
        )
        .await
        .or_fail_the_test();
        witness
            .payload_where(CONNECTION_WAIT, departure_of_the_first)
            .await
            .or_fail_the_test();
        pass_the_departure_wait(&session_clock, DEPARTURE_WAIT).await;
        let exit = answered_within(CONNECTION_WAIT, "exit of the session", stopping.exit)
            .await
            .or_fail_the_test()
            .unwrap();

        assert_eq!(
            answers
                .into_iter()
                .map(|answer| answer.map_err(ErrorCode::from))
                .collect::<Vec<_>>(),
            [Err(ErrorCode::Unreachable), Err(ErrorCode::Unreachable)]
        );
        assert_eq!(exit, Exit::Stopped);
        assert_eq!(
            kinds_broadcast_after_the_stop(recorded_so_far(&mut recorded)),
            [DEPARTURE_KIND]
        );
        drop(scratch);
    }

    const SENT_PAST_A_STRANGER: &str = "a send to a member whose address a stranger answers at";

    /// Stops the session by the end of its input, and returns once its departure wait has begun on the clock.
    async fn stop_by_the_end_of_input(session: &Arc<Session>, session_clock: &StandingClock) {
        run(session, DEPARTURE_WAIT).input_ended.send(()).unwrap();
        session_clock
            .asked_to_wake(
                "the departure wait",
                later_by(session_clock.now(), DEPARTURE_WAIT),
            )
            .await;
    }

    /// The first member's card claimed in a session that times its departure wait on a clock of its own, and a send of that member to the second's card, called and left to a task.
    struct SendingInASession {
        session: Arc<Session>,
        session_clock: StandingClock,
        sending: JoinHandle<Result<Delivery, Undelivered>>,
    }

    impl SendingInASession {
        /// Claims the member's card and calls the send.
        async fn begun_by(member: Member, scratch: &Scratch) -> Self {
            let session_clock = StandingClock::standing_now();
            let session = Arc::new(Session::new(
                record_dropping_every_event(),
                session_clock.monotonic(),
            ));
            let (_, lock) = scratch.locked_card(FIRST_SEED).await;
            let sender = session
                .claim(card_named(FIRST_CARD), member.node, lock)
                .unwrap();
            let sending =
                tokio::spawn(async move { sender.send(SECOND_HANDLE, SENT_PAST_A_STRANGER).await });
            Self {
                session,
                session_clock,
                sending,
            }
        }

        /// Stops the session, and returns once its departure wait has begun.
        async fn stop(&self) {
            stop_by_the_end_of_input(&self.session, &self.session_clock).await;
        }

        /// The error the send ends with, which has to come at the stop.
        async fn failure_at_the_stop(self) -> ErrorCode {
            answered_within(
                DONE_AT_THE_STOP_WITHIN,
                "answer of the send past a stranger at the stop",
                self.sending,
            )
            .await
            .or_fail_the_test()
            .unwrap()
            .unwrap_err()
            .into()
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_stop_ends_the_dial_of_a_send_that_pauses_after_a_stranger_answered_it() {
        let scratch = Scratch::new("stop-past-stranger").await;
        let (member, replaced) =
            ReplacedByAStranger::beside_a_member(&scratch, record_dropping_every_event()).await;
        replaced.end_the_silent_process().await;
        let under_way = SendingInASession::begun_by(member, &scratch).await;
        replaced
            .wait_until_the_dial_pauses_after_the_stranger()
            .await;

        under_way.stop().await;
        let failure = under_way.failure_at_the_stop().await;

        assert_eq!(failure, ErrorCode::Unreachable);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_stop_ends_the_second_try_of_a_send_that_pauses_after_a_stranger_answered_it_and_tells_what_the_first_ended_with()
     {
        let scratch = Scratch::new("stop-second-try").await;
        let (member, replaced) =
            ReplacedByAStranger::beside_a_member(&scratch, record_dropping_every_event()).await;
        let under_way = SendingInASession::begun_by(member, &scratch).await;
        replaced.message_taken().await;
        replaced.end_the_silent_process().await;
        replaced
            .wait_until_the_dial_pauses_after_the_stranger()
            .await;

        under_way.stop().await;
        let failure = under_way.failure_at_the_stop().await;

        assert_eq!(failure, ErrorCode::AnswerLost);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_send_whose_held_connection_ends_after_the_stop_is_tried_no_second_time() {
        let scratch = Scratch::new("stop-no-second-try").await;
        let (member, replaced) =
            ReplacedByAStranger::beside_a_member(&scratch, record_dropping_every_event()).await;
        let under_way = SendingInASession::begun_by(member, &scratch).await;
        replaced.message_taken().await;

        under_way.stop().await;
        replaced.end_the_silent_process().await;
        let failure = under_way.failure_at_the_stop().await;

        assert_eq!(failure, ErrorCode::AnswerLost);
        assert_eq!(replaced.dials_the_stranger_answered(), 0);
        drop(scratch);
    }

    /// How an Introduce that its peer has taken ends without an answer once its own session stops.
    #[derive(Debug, Clone, Copy)]
    enum UnansweredAfterTheStop {
        ItsPeerEnds,
        ItsTimeRunsOut,
    }

    #[tokio::test]
    async fn spec_3_8_a_stopping_member_still_tells_of_a_member_that_took_its_introduce_and_left_it_unanswered()
     {
        for ending in [
            UnansweredAfterTheStop::ItsPeerEnds,
            UnansweredAfterTheStop::ItsTimeRunsOut,
        ] {
            let scratch = Scratch::new("stop-true-failure").await;
            let (record, mut recorded) = recorded_events();
            let (member, replaced) =
                ReplacedByAStranger::beside_a_member(&scratch, Arc::clone(&record)).await;
            let session_clock = StandingClock::standing_now();
            let session = Arc::new(Session::new(record, session_clock.monotonic()));
            let (_, lock) = scratch.locked_card(FIRST_SEED).await;
            let node = session
                .claim(card_named(FIRST_CARD), member.node, lock)
                .unwrap();

            stop_by_the_end_of_input(&session, &session_clock).await;
            match ending {
                UnansweredAfterTheStop::ItsPeerEnds => replaced.end_the_silent_process().await,
                UnansweredAfterTheStop::ItsTimeRunsOut => {
                    replaced.clock.move_forward(ClientTimeouts::SPEC.ack);
                }
            }

            next_recorded_meeting(
                &mut recorded,
                PAYLOAD_BROADCAST,
                |fields| fields.contains(&(KIND_FIELD, UNREACHABLE_KIND.into())),
                CONNECTION_WAIT,
            )
            .await
            .unwrap_or_else(|missed| panic!("{ending:?}: {missed}"));
            let listed = node
                .peers()
                .into_iter()
                .find(|peer| peer.card == card(SECOND_SEED))
                .unwrap();
            assert!(
                matches!(listed.status, Status::Unreachable { .. }),
                "{ending:?}: {:?}",
                listed.status
            );
            drop(scratch);
        }
    }

    /// Stops the first member while it dials the silent card for a request of the kind, and requires the stop to end that dial, to take its departure wait at once, and to tell nothing of that card, neither to others nor in the member's own table.
    async fn a_stop_ends_the_dial_and_tells_nothing_of_its_member(
        scratch: &Scratch,
        (record, mut recorded): (RunRecord, mpsc::UnboundedReceiver<RecordedEvent>),
        (member, mut witness): (Member, Witness),
        request_kind: &str,
    ) {
        let session_clock = StandingClock::standing_now();
        let session = Arc::new(Session::new(record, session_clock.monotonic()));
        let (_, lock) = scratch.locked_card(FIRST_SEED).await;
        let node = session
            .claim(card_named(FIRST_CARD), member.node, lock)
            .unwrap();
        let stopping = run(&session, DEPARTURE_WAIT);
        stopping.input_ended.send(()).unwrap();

        let (mut told, _request) = recorded_until(
            &mut recorded,
            REQUEST_SENT,
            |fields| {
                fields.contains(&(KIND_FIELD, serde_json::Value::from(request_kind)))
                    && fields.contains(&(PEER_FIELD, short_peer_id(MARKER_SEED)))
            },
            DONE_AT_THE_STOP_WITHIN,
        )
        .await
        .or_fail_the_test();
        witness
            .payload_where(CONNECTION_WAIT, departure_of_the_first)
            .await
            .or_fail_the_test();
        answered_within(
            DONE_AT_THE_STOP_WITHIN,
            "departure wait of a session that dialed at its stop",
            pass_the_departure_wait(&session_clock, DEPARTURE_WAIT),
        )
        .await
        .or_fail_the_test();
        let exit = answered_within(CONNECTION_WAIT, "exit of the session", stopping.exit)
            .await
            .or_fail_the_test()
            .unwrap();

        assert_eq!(exit, Exit::Stopped);
        told.extend(recorded_so_far(&mut recorded));
        assert_eq!(kinds_broadcast_after_the_stop(told), [DEPARTURE_KIND]);
        let listed = node
            .peers()
            .into_iter()
            .find(|peer| peer.card == card(MARKER_SEED))
            .unwrap();
        assert_eq!(listed.status, Status::Online);
    }

    #[tokio::test]
    async fn spec_3_8_a_stop_ends_the_dial_of_an_introduce_and_tells_nothing_of_its_member() {
        let scratch = Scratch::new("stop-introducing").await;
        let (record, recorded) = recorded_events();
        let DialingASilentPeer {
            member,
            witness,
            clock: _direct_clock,
            ..
        } = DialingASilentPeer::started(&scratch, Arc::clone(&record)).await;

        a_stop_ends_the_dial_and_tells_nothing_of_its_member(
            &scratch,
            (record, recorded),
            (member, witness),
            INTRODUCE_KIND,
        )
        .await;
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_stop_ends_the_dial_of_a_probe_and_tells_nothing_of_its_member() {
        let scratch = Scratch::new("stop-probing").await;
        let (record, recorded) = recorded_events();
        let DialingASilentPeer {
            member,
            witness,
            clock: _direct_clock,
            ..
        } = DialingASilentPeer::started(&scratch, Arc::clone(&record))
            .await
            .probing_it()
            .await;

        a_stop_ends_the_dial_and_tells_nothing_of_its_member(
            &scratch,
            (record, recorded),
            (member, witness),
            PROBE_KIND,
        )
        .await;
        drop(scratch);
    }

    /// The kind of each payload the events say was broadcast once the stop had handed its Departure over, in order.
    fn kinds_broadcast_after_the_stop(events: Vec<RecordedEvent>) -> Vec<serde_json::Value> {
        events
            .into_iter()
            .skip_while(|(name, _fields)| *name != DEPARTURE_HANDED_OVER)
            .filter(|(name, _fields)| *name == PAYLOAD_BROADCAST)
            .filter_map(|(_name, fields)| {
                crate::net::direct::tests::field(&fields, KIND_FIELD).cloned()
            })
            .collect()
    }

    /// How many broadcasts of a Departure the events hold.
    fn departure_broadcasts(events: &[RecordedEvent]) -> usize {
        events
            .iter()
            .filter(|(name, fields)| {
                *name == PAYLOAD_BROADCAST
                    && fields.contains(&(KIND_FIELD, serde_json::Value::from(DEPARTURE_KIND)))
            })
            .count()
    }

    /// Whether the events hold a broadcast of a Departure.
    fn holds_a_departure_broadcast(events: &[RecordedEvent]) -> bool {
        departure_broadcasts(events) > 0
    }

    #[tokio::test]
    async fn spec_3_8_a_stop_begun_once_a_rebind_has_closed_the_old_endpoint_sends_its_departure_to_a_witness_once_the_rebound_topic_has_a_neighbor()
     {
        let scratch = Scratch::new("departure-loop-held").await;
        let StopTakenDuringARebind {
            mut witness,
            session_clock,
            exit,
            recorded: _recorded,
            stop_ms: _,
        } = stop_taken_during_a_rebind(&scratch, HeldBy::BindOnAHeldPort, true, ten_seconds_after)
            .await;

        witness
            .payload_where(CONNECTION_WAIT, departure_of_the_first)
            .await
            .expect("a Departure from the stopping first on the witness's topic");

        pass_the_departure_wait(&session_clock, DEPARTURE_WAIT).await;
        exit.await.unwrap();
        drop(witness);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_departure_of_a_stop_taken_at_the_look_before_a_rebind_carries_the_seq_of_the_moment_the_stop_was_taken()
     {
        let scratch = Scratch::new("departure-rebind-seq").await;
        let StopTakenDuringARebind {
            mut witness,
            session_clock,
            exit,
            recorded: _recorded,
            stop_ms,
        } = stop_taken_during_a_rebind(&scratch, HeldBy::RelayProbe, true, ten_seconds_after).await;

        let Ok(Payload::Departure(departure)) = witness
            .payload_where(CONNECTION_WAIT, departure_of_the_first)
            .await
        else {
            panic!(
                "no Departure from the stopping first on the witness's topic within {CONNECTION_WAIT:?}"
            );
        };

        assert!(
            departure.seq <= stop_ms,
            "the Departure carries seq {} above the stop's moment {}",
            departure.seq,
            stop_ms
        );
        pass_the_departure_wait(&session_clock, DEPARTURE_WAIT).await;
        exit.await.unwrap();
        drop(witness);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_departure_of_a_stop_taken_at_the_look_before_a_rebind_outranks_the_last_presence_when_the_clock_stood_below_it_at_the_stop()
     {
        let scratch = Scratch::new("rebind-last-seq").await;
        let StopTakenDuringARebind {
            mut witness,
            session_clock,
            exit,
            recorded: _recorded,
            stop_ms,
        } = stop_taken_during_a_rebind(&scratch, HeldBy::RelayProbe, true, ten_seconds_before)
            .await;

        let Ok(Payload::Departure(departure)) = witness
            .payload_where(CONNECTION_WAIT, departure_of_the_first)
            .await
        else {
            panic!(
                "no Departure from the stopping first on the witness's topic within {CONNECTION_WAIT:?}"
            );
        };

        assert!(
            departure.seq > stop_ms,
            "the Departure carries seq {} though the clock stood at {} at the stop, below the member's last Presence",
            departure.seq,
            stop_ms
        );
        pass_the_departure_wait(&session_clock, DEPARTURE_WAIT).await;
        exit.await.unwrap();
        drop(witness);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_stop_begun_while_the_node_loop_is_held_in_a_rebind_broadcasts_no_departure_when_the_rebound_topic_never_has_a_neighbor()
     {
        let scratch = Scratch::new("departure-never-held").await;
        let StopTakenDuringARebind {
            witness,
            session_clock,
            exit,
            mut recorded,
            stop_ms: _,
        } = stop_taken_during_a_rebind(&scratch, HeldBy::RelayProbe, false, ten_seconds_after)
            .await;

        let (until_the_stop_counters, _fields) = recorded_until(
            &mut recorded,
            STATE_COUNTERS,
            |fields| fields.contains(&(MOMENT_FIELD, serde_json::Value::from(STOP_MOMENT))),
            CONNECTION_WAIT,
        )
        .await
        .or_fail_the_test();
        pass_the_departure_wait(&session_clock, DEPARTURE_WAIT).await;
        let (until_the_wait_ended, _fields) = recorded_until(
            &mut recorded,
            DEPARTURE_WAIT_OVER,
            |_fields| true,
            CONNECTION_WAIT,
        )
        .await
        .or_fail_the_test();
        answered_within(
            CONNECTION_WAIT,
            "exit of the process once the departure wait is over",
            exit,
        )
        .await
        .or_fail_the_test()
        .unwrap();
        let after_the_exit = recorded_so_far(&mut recorded);

        assert!(
            !holds_a_departure_broadcast(&until_the_stop_counters)
                && !holds_a_departure_broadcast(&until_the_wait_ended)
                && !holds_a_departure_broadcast(&after_the_exit),
            "a Departure was broadcast though the rebound topic never had a neighbor"
        );
        drop(witness);
        drop(scratch);
    }

    fn ten_seconds_after(started_ms: u64) -> u64 {
        started_ms.saturating_add(STOP_AFTER_START_MS)
    }

    fn ten_seconds_before(started_ms: u64) -> u64 {
        started_ms.saturating_sub(STOP_AFTER_START_MS)
    }

    /// A member with no gossip neighbor whose process has been stopped and whose stop is recorded, its wall clock standing at the moment of the stop, its departure wait not yet passed.
    struct LoneMemberStopped {
        endpoint: BoundEndpoint,
        node: Arc<Node>,
        wall_clock: Arc<std::sync::atomic::AtomicU64>,
        stop_ms: u64,
        session_clock: StandingClock,
        exit: JoinHandle<Exit>,
        recorded: mpsc::UnboundedReceiver<RecordedEvent>,
        until_the_stop_counters: Vec<RecordedEvent>,
    }

    /// The member started alone, its wall clock moved to the stop's moment, stopped, and awaited until its counters of the stop are recorded.
    async fn lone_member_stopped(scratch: &Scratch) -> LoneMemberStopped {
        lone_member_stopped_after(scratch, |_node| {}).await
    }

    /// The member of `lone_member_stopped`, with `before_the_stop` run on its node after the claim and before the stop.
    async fn lone_member_stopped_after(
        scratch: &Scratch,
        before_the_stop: impl FnOnce(&Node),
    ) -> LoneMemberStopped {
        let (record, mut recorded) = recorded_events();
        let started_ms = wall_clock_ms();
        let (clock, wall_clock) = settable_clock(started_ms);
        let member = start_members(
            scratch,
            vec![
                MemberPlan::new(FIRST_SEED, SECOND_HANDLE, FIRST_MEMBER_PUBLIC)
                    .with_clock(clock)
                    .with_report(Arc::clone(&record)),
            ],
        )
        .await
        .pop()
        .unwrap();
        let stop_ms = ten_seconds_after(started_ms);
        wall_clock.store(stop_ms, std::sync::atomic::Ordering::SeqCst);
        let session_clock = StandingClock::standing_now();
        let session = Arc::new(Session::new(record, session_clock.monotonic()));
        let (_, lock) = scratch.locked_card(FIRST_SEED).await;
        let node = session
            .claim(card_named(FIRST_CARD), member.node, lock)
            .unwrap();
        before_the_stop(&node);
        let stopping = run(&session, DEPARTURE_WAIT);
        stopping.input_ended.send(()).unwrap();
        let (until_the_stop_counters, _fields) = recorded_until(
            &mut recorded,
            STATE_COUNTERS,
            |fields| fields.contains(&(MOMENT_FIELD, serde_json::Value::from(STOP_MOMENT))),
            CONNECTION_WAIT,
        )
        .await
        .or_fail_the_test();
        LoneMemberStopped {
            endpoint: member.endpoint,
            node,
            wall_clock,
            stop_ms,
            session_clock,
            exit: stopping.exit,
            recorded,
            until_the_stop_counters,
        }
    }

    fn departure_of_the_first(payload: &Payload) -> bool {
        matches!(payload, Payload::Departure(departure) if departure.card == card(FIRST_SEED))
    }

    #[tokio::test]
    async fn spec_3_8_a_departure_held_for_the_first_neighbor_carries_the_seq_of_the_moment_of_the_stop()
     {
        let scratch = Scratch::new("held-departure-seq").await;
        let stopped = lone_member_stopped(&scratch).await;
        stopped.wall_clock.store(
            stopped.stop_ms.saturating_add(LATE_NEIGHBOR_AFTER_STOP_MS),
            std::sync::atomic::Ordering::SeqCst,
        );

        let mut witness = Witness::joined_through(WITNESS_SEED, None, &stopped.endpoint).await;
        let Ok(Payload::Departure(departure)) = witness
            .payload_where(CONNECTION_WAIT, departure_of_the_first)
            .await
        else {
            panic!(
                "no Departure from the stopped first on the witness's topic within {CONNECTION_WAIT:?}"
            );
        };

        assert!(
            departure.seq <= stopped.stop_ms,
            "the held Departure carries seq {} above the stop's moment {}",
            departure.seq,
            stopped.stop_ms
        );
        pass_the_departure_wait(&stopped.session_clock, DEPARTURE_WAIT).await;
        stopped.exit.await.unwrap();
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_departure_held_for_the_first_neighbor_is_broadcast_once_though_a_second_neighbor_comes_up_within_the_wait()
     {
        let scratch = Scratch::new("held-departure-once").await;
        let mut stopped = lone_member_stopped(&scratch).await;

        let mut first_witness =
            Witness::joined_through(WITNESS_SEED, None, &stopped.endpoint).await;
        first_witness
            .payload_where(CONNECTION_WAIT, departure_of_the_first)
            .await
            .expect("a Departure from the stopped first on the first witness's topic");
        let second_witness =
            Witness::joined_through(SECOND_MARKER_SEED, None, &stopped.endpoint).await;
        second_witness.broadcast_marker(MARKER_SEED).await;
        let (until_the_marker, _fields) = recorded_until(
            &mut stopped.recorded,
            PAYLOAD_ACCEPTED,
            |fields| fields.contains(&(PEER_FIELD, short_peer_id(MARKER_SEED))),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();

        assert_eq!(
            departure_broadcasts(&stopped.until_the_stop_counters)
                + departure_broadcasts(&until_the_marker),
            1,
            "the Departure was broadcast other than once"
        );
        pass_the_departure_wait(&stopped.session_clock, DEPARTURE_WAIT).await;
        stopped.exit.await.unwrap();
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_departure_wait_runs_whole_when_the_lock_could_not_be_let_go_to_look_at() {
        let clock = StandingClock::standing_now();
        let session = Session::new(record_dropping_every_event(), clock.monotonic());

        let (waited, ()) = tokio::join!(
            session.wait_to_depart(
                std::future::pending(),
                TEST_DEPARTURE_WAIT,
                Err(io::Error::other("the lock was not let go")),
            ),
            pass_the_departure_wait(&clock, TEST_DEPARTURE_WAIT),
        );

        assert_eq!(waited, (TEST_DEPARTURE_WAIT, DepartureWaitEnd::RanWhole));
    }

    #[tokio::test]
    async fn spec_3_8_a_departure_wait_runs_whole_when_a_look_at_the_lock_fails() {
        let _apart_from_child_spawns =
            crate::test_waits::kept_apart_from_child_spawns_across_awaits().await;
        let scratch = Scratch::new("look-fails").await;
        let (_, lock) = scratch.locked_card(FIRST_SEED).await;
        let clock = StandingClock::standing_now();
        let session = Session::new(record_dropping_every_event(), clock.monotonic());
        let mut waiting = Box::pin(
            session.wait_to_depart(
                std::future::pending(),
                TEST_DEPARTURE_WAIT,
                Ok(Some(
                    lock.release()
                        .unwrap()
                        .unwrap()
                        .whose_looks_keep_the_lock_and_fail(),
                )),
            ),
        );

        let (ended_at_the_failed_look, ()) = tokio::join!(
            tokio::time::timeout(NOTHING_MORE_WITHIN, &mut waiting),
            clock.moved_by_the_span_a_waiter_waits(CLAIM_LOOK_WAITER, BUILT_CLAIM_LOOK_INTERVAL),
        );
        assert!(
            ended_at_the_failed_look.is_err(),
            "the failed look ended the departure wait after {ended_at_the_failed_look:?}"
        );
        clock.move_forward(TEST_DEPARTURE_WAIT.saturating_sub(BUILT_CLAIM_LOOK_INTERVAL));
        let waited = answered_within(CONNECTION_WAIT, "end of the departure wait", waiting)
            .await
            .or_fail_the_test();

        assert_eq!(waited, (TEST_DEPARTURE_WAIT, DepartureWaitEnd::RanWhole));
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_stop_that_closes_its_connections_reports_no_topic_closed_under_the_node() {
        let scratch = Scratch::new("no-topic-closed").await;
        let mut stopped = lone_member_stopped(&scratch).await;

        pass_the_departure_wait(&stopped.session_clock, DEPARTURE_WAIT).await;
        stopped.exit.await.unwrap();
        let reported = unexpectedly_found_within(NOTHING_MORE_WITHIN, async || {
            recorded_so_far(&mut stopped.recorded)
                .into_iter()
                .find(|(name, _)| *name == TOPIC_CLOSED)
        })
        .await;

        assert_eq!(reported, None);
        drop(stopped.node);
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_departure_wait_ended_before_any_stop_leaves_the_departure_of_the_later_stop_held_for_its_first_neighbor()
     {
        let scratch = Scratch::new("end-before-stop").await;
        let stopped = lone_member_stopped_after(&scratch, Node::end_departure_wait).await;

        let mut witness = Witness::joined_through(WITNESS_SEED, None, &stopped.endpoint).await;
        witness
            .payload_where(CONNECTION_WAIT, departure_of_the_first)
            .await
            .expect("a Departure from the stopped first, whose departure wait an earlier end did not mark over");

        pass_the_departure_wait(&stopped.session_clock, DEPARTURE_WAIT).await;
        stopped.exit.await.unwrap();
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_departure_held_for_a_neighbor_is_broadcast_to_none_that_comes_up_after_the_departure_wait()
     {
        let scratch = Scratch::new("held-after-wait").await;
        let mut stopped = lone_member_stopped(&scratch).await;
        stopped.node.end_departure_wait();

        let witness = Witness::joined_through(WITNESS_SEED, None, &stopped.endpoint).await;
        witness.broadcast_marker(MARKER_SEED).await;
        let (until_the_marker, _fields) = recorded_until(
            &mut stopped.recorded,
            PAYLOAD_ACCEPTED,
            |fields| fields.contains(&(PEER_FIELD, short_peer_id(MARKER_SEED))),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();

        assert_eq!(
            departure_broadcasts(&stopped.until_the_stop_counters)
                + departure_broadcasts(&until_the_marker),
            0,
            "a Departure was broadcast after the departure wait was over"
        );
        pass_the_departure_wait(&stopped.session_clock, DEPARTURE_WAIT).await;
        stopped.exit.await.unwrap();
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_stop_taken_at_no_neighbor_drops_the_held_connections_at_the_stop() {
        let scratch = Scratch::new("held-drop").await;
        let (record, mut recorded) = recorded_events();
        let (member, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(SECOND_SEED, SECOND_HANDLE, FIRST_MEMBER_PUBLIC)
                .with_report(Arc::clone(&record)),
            None,
        )
        .await;
        let (_, lock) = scratch.locked_card(SECOND_SEED).await;
        let session = Arc::new(session_on_a_standing_clock(record));
        session
            .claim(card_named(FIRST_CARD), member.node, lock)
            .unwrap();
        witness
            .first_introduce_from(SECOND_SEED, CONNECTION_WAIT)
            .await
            .expect("the member introduces itself to the witness over a connection it holds");
        let held: Vec<_> = witness.accepted.lock().unwrap().clone();
        let _witness_answering_directly = witness.leave_topic();
        next_recorded_meeting(
            &mut recorded,
            NEIGHBOR_DOWN,
            |_fields| true,
            CONNECTION_WAIT,
        )
        .await
        .or_fail_the_test();

        let stopping = run(&session, TEST_DEPARTURE_WAIT);
        stopping.input_ended.send(()).unwrap();

        tokio::time::timeout(CONNECTIONS_CLOSED_WITHIN, async {
            for connection in &held {
                connection.closed().await;
            }
        })
        .await
        .unwrap_or_else(|_elapsed| {
            panic!("the witness's connections not closed within {CONNECTIONS_CLOSED_WITHIN:?}")
        });
        let (until_the_stop_counters, _fields) = recorded_until(
            &mut recorded,
            STATE_COUNTERS,
            |fields| fields.contains(&(MOMENT_FIELD, serde_json::Value::from(STOP_MOMENT))),
            CONNECTION_WAIT,
        )
        .await
        .or_fail_the_test();
        assert!(
            !holds_a_departure_broadcast(&until_the_stop_counters),
            "the stop was taken with a neighbor, not at none"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_stopping_member_that_noted_no_neighbor_starts_no_rebind_when_the_deaf_timeout_passes()
     {
        let scratch = Scratch::new("held-no-rebind").await;
        let (record, mut recorded) = recorded_events();
        let held = member_on_a_standing_clock(
            &scratch,
            &record,
            &mut recorded,
            Arc::new(wall_clock_ms),
            EndpointPlacement::default(),
        )
        .await;
        let _witness_answering_directly = held.witness.leave_topic();
        next_recorded_meeting(
            &mut recorded,
            NEIGHBOR_DOWN,
            |_fields| true,
            CONNECTION_WAIT,
        )
        .await
        .or_fail_the_test();
        let session = Arc::new(session_on_a_standing_clock(record));
        let (_, lock) = scratch.locked_card(FIRST_SEED).await;
        session
            .claim(card_named(FIRST_CARD), held.member.node, lock)
            .unwrap();
        let stopping = run(&session, LONG_DEPARTURE_WAIT);
        stopping.input_ended.send(()).unwrap();
        next_recorded_meeting(
            &mut recorded,
            STATE_COUNTERS,
            |fields| fields.contains(&(MOMENT_FIELD, serde_json::Value::from(STOP_MOMENT))),
            CONNECTION_WAIT,
        )
        .await
        .or_fail_the_test();

        held.clock.move_forward(SPEC_DEAF_TIMEOUT);
        let rebinding = unexpectedly_found_within(NOTHING_MORE_WITHIN, async || {
            recorded_so_far(&mut recorded)
                .into_iter()
                .find(|(name, _fields)| *name == REBINDING)
        })
        .await;

        assert!(
            rebinding.is_none(),
            "a stopping member started a rebind once the deaf timeout passed"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_stopping_node_introduces_itself_to_no_one() {
        let scratch = Scratch::new("no-introduce").await;
        let (record, mut recorded) = recorded_events();
        let second =
            claimed_second_timing_its_wait_on(&scratch, record, Arc::new(RuntimeClock)).await;
        let stopping = run(&second.session, WITNESSED_DEPARTURE_WAIT);
        stopping.input_ended.send(()).unwrap();
        next_recorded_meeting(
            &mut recorded,
            DEPARTURE_HANDED_OVER,
            |_fields| true,
            STOPPING_STEP_RECORDED_WITHIN,
        )
        .await
        .or_fail_the_test();

        let witness =
            Witness::joined_through(WITNESS_SEED, Some(WITNESS_HANDLE), &second.endpoint).await;
        let witness_joined = Instant::now();
        next_recorded_meeting(
            &mut recorded,
            DEPARTURE_WAIT_OVER,
            |_fields| true,
            WITNESSED_DEPARTURE_WAIT.saturating_add(EXITS_AT_ONCE_WITHIN),
        )
        .await
        .or_fail_the_test();

        assert!(
            witness_joined.elapsed() >= NOTHING_MORE_WITHIN,
            "the departure wait left the witness less than {NOTHING_MORE_WITHIN:?} to be introduced to"
        );
        assert_eq!(
            witness.introduces_taken_from(SECOND_SEED),
            0,
            "the stopping member introduced itself to the witness"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_3_the_inbox_socket_file_is_gone_once_the_process_has_exited() {
        let scratch = Scratch::new("socket-removed").await;
        let (second, clock) = claimed_second(&scratch).await;
        assert!(second.inbox_path.exists());
        let stopping = run(&second.session, SHORT_DEPARTURE_WAIT);

        stopping.input_ended.send(()).unwrap();
        pass_the_departure_wait(&clock, SHORT_DEPARTURE_WAIT).await;
        stopping.exit.await.unwrap();

        let awaited = format!(
            "inbox socket file {} removed after the exit",
            second.inbox_path.display()
        );
        found_within(SOCKET_REMOVED_WITHIN, &awaited, async || {
            (!second.inbox_path.exists()).then_some(())
        })
        .await
        .or_fail_the_test();
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_8_a_stopping_node_announces_no_presence_after_its_departure() {
        let scratch = Scratch::new("no-presence-after").await;
        let (record, mut recorded) = recorded_events();
        let second =
            claimed_second_timing_its_wait_on(&scratch, record, Arc::new(RuntimeClock)).await;
        let stopping = run(&second.session, WITNESSED_DEPARTURE_WAIT);
        stopping.input_ended.send(()).unwrap();
        second_gone_at_first_within(&second.first, SPEC_GONE_WITHIN)
            .await
            .unwrap_or_else(|missed| {
                panic!("the first did not list the stopping second gone: {missed}")
            });

        let _attaching_client = client_asking_for_every_frame(&second.inbox_path).await;
        let attached = Instant::now();
        next_recorded_meeting(
            &mut recorded,
            DEPARTURE_WAIT_OVER,
            |_fields| true,
            WITNESSED_DEPARTURE_WAIT.saturating_add(EXITS_AT_ONCE_WITHIN),
        )
        .await
        .or_fail_the_test();

        assert!(
            attached.elapsed() >= NOTHING_MORE_WITHIN,
            "the departure wait left less than {NOTHING_MORE_WITHIN:?} for a presence after the attach"
        );
        assert!(
            entry_held_now(&second.first, SECOND_SEED).is_some_and(|peer| is_gone(peer.status)),
            "the first lists the departed second as other than gone after the departure wait"
        );
        drop(scratch);
    }
}
