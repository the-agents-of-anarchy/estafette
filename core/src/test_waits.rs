//! The bounded waits a test of an in-process node uses in place of a sleep, on the events its run record was handed and on a condition it can look at, the field those events name a card by, and what a failing test is told of the events of its ends.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use iroh::endpoint::{Incoming, IncomingAddr};
use iroh::{Endpoint, PublicKey, SecretKey};
use tokio::net::UdpSocket;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::task::{JoinHandle, spawn_blocking};

use crate::clock::MonotonicClock;
use crate::crypto::KEY_LEN;
use crate::datagram_sender::came_from_one_of;
use crate::event::{Event, EventFields, RunRecord};
use crate::wire::Nonce;

/// The longest a test waits for an event when it names no bound of its own.
pub const RECORDED_EVENT_WITHIN: Duration = Duration::from_secs(10);

/// The bytes of a card's key that the events name it by, as spec observability decision 6 states.
const SPEC_SHORT_ID_BYTES: usize = 5;

/// The prefix of the name of every gossip event.
const GOSSIP_EVENT_PREFIX: &str = "gossip.";

/// What a wait on the gossip events awaits, named in its miss.
const COMPLETE_GOSSIP_EVENTS: &str = "gossip events meeting the completeness condition";

/// The probe nonce every in-process node of a test fills its probes with.
pub const PROBE_NONCE: Nonce = *b"0123456789abcdef";

/// The name of the event a topic's failure is recorded under.
pub const TOPIC_FAILED: &str = "gossip.topic_failed";

/// The name of the event a topic's join is recorded under.
pub const TOPIC_JOINED: &str = "gossip.topic_joined";

/// The secret key a test derives from a seed, every byte of it the seed.
pub fn secret_key(seed: u8) -> SecretKey {
    SecretKey::from_bytes(&[seed; KEY_LEN])
}

pub use crate::wall_clock::wall_clock_ms;

/// The loopback address that asks the operating system for any free port.
pub const LOOPBACK_ANY_PORT: &str = "127.0.0.1:0";

/// Waits until a datagram from one of the senders is the next to be read at the socket, dropping those of any other process before it, and gives its sender.
pub async fn first_waiting_from(socket: &UdpSocket, senders: &[SocketAddr]) -> SocketAddr {
    loop {
        let (_bytes, from) = socket.peek_from(&mut [0]).await.unwrap();
        if came_from_one_of(senders, from) {
            return from;
        }
        socket.recv_from(&mut [0]).await.unwrap();
    }
}

/// Reads the first datagram from one of the senders to reach the socket, whatever any other process sends there, and gives its sender.
pub async fn first_heard_from(socket: &UdpSocket, senders: &[SocketAddr]) -> SocketAddr {
    let from = first_waiting_from(socket, senders).await;
    socket.recv_from(&mut [0]).await.unwrap();
    from
}

/// The longest a test waits for a dial from the sockets it names, far past what a loaded machine takes to bring one.
pub const DIAL_ARRIVES_WITHIN: Duration = Duration::from_secs(60);

/// The next dial the endpoint is given through a relay or from the port of one of the senders, ignoring those of any other process before it, and none once the endpoint is closed, failing the test where neither comes within the bound.
pub async fn next_dial_from(endpoint: &Endpoint, senders: &[SocketAddr]) -> Option<Incoming> {
    let awaited_dial = async {
        loop {
            let dial = endpoint.accept().await?;
            match dial.remote_addr() {
                IncomingAddr::Ip(sender) if !came_from_one_of(senders, sender) => dial.ignore(),
                _relayed_or_from_a_sender => return Some(dial),
            }
        }
    };
    answered_within(
        DIAL_ARRIVES_WITHIN,
        "dial from the sockets it is awaited from",
        awaited_dial,
    )
    .await
    .or_fail_the_test()
}

/// A run record that drops every event.
pub fn record_dropping_every_event() -> RunRecord {
    Arc::new(|_event: Event| {})
}

/// The name and fields of one event a run record was handed.
pub type RecordedEvent = (&'static str, EventFields);

/// A run record that hands the name and fields of each event to the receiver.
pub fn recorded_events() -> (RunRecord, UnboundedReceiver<RecordedEvent>) {
    let (sender, receiver) = unbounded_channel();
    let record: RunRecord = Arc::new(move |event: Event| {
        drop(sender.send((event.name(), event.fields())));
    });
    (record, receiver)
}

/// The name, fields and standard error line of one event a run record was handed.
pub type KeptEvent = (&'static str, EventFields, Option<String>);

/// A run record that keeps the name, fields and standard error line of each event it is handed.
pub fn events_kept() -> (RunRecord, Arc<Mutex<Vec<KeptEvent>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&events);
    let record: RunRecord = Arc::new(move |event: Event| {
        kept.lock().unwrap_or_else(PoisonError::into_inner).push((
            event.name(),
            event.fields(),
            event.run_record_line(),
        ));
    });
    (record, events)
}

/// Waits for the next recorded event of the name, within the bound, missing with the name and the events seen.
pub async fn next_recorded(
    receiver: &mut UnboundedReceiver<RecordedEvent>,
    name: &str,
) -> Result<EventFields, WaitMissed> {
    next_recorded_within(receiver, name, RECORDED_EVENT_WITHIN).await
}

/// Waits for the next recorded event of the name, within the given bound, missing with the name and the events seen.
pub async fn next_recorded_within(
    receiver: &mut UnboundedReceiver<RecordedEvent>,
    name: &str,
    within: Duration,
) -> Result<EventFields, WaitMissed> {
    next_recorded_meeting(receiver, name, |_fields| true, within).await
}

/// Waits for the next recorded event of any of the names, within the bound, missing with the names and the events seen.
pub async fn next_recorded_among(
    receiver: &mut UnboundedReceiver<RecordedEvent>,
    names: &[&str],
) -> Result<RecordedEvent, WaitMissed> {
    recorded_until_among(receiver, names, |_fields| true, RECORDED_EVENT_WITHIN)
        .await
        .map(|(_before, event)| event)
}

/// The fields of the next recorded event of the name whose fields meet the condition, consuming every event before it, missing with the name and the events seen when none comes within the bound.
pub async fn next_recorded_meeting(
    receiver: &mut UnboundedReceiver<RecordedEvent>,
    name: &str,
    meets: impl Fn(&EventFields) -> bool + Send + Sync,
    within: Duration,
) -> Result<EventFields, WaitMissed> {
    recorded_until(receiver, name, meets, within)
        .await
        .map(|(_before, fields)| fields)
}

/// The fields of the next recorded event of the name whose fields meet the condition, consuming every event before it, missing with the name followed by the description of that event and the events seen when none comes within the bound.
pub async fn next_recorded_described(
    receiver: &mut UnboundedReceiver<RecordedEvent>,
    name: &str,
    description: &str,
    meets: impl Fn(&EventFields) -> bool + Send + Sync,
    within: Duration,
) -> Result<EventFields, WaitMissed> {
    recorded_until_awaiting(
        receiver,
        &format!("{name} {description}"),
        |recorded_name, fields| recorded_name == name && meets(fields),
        within,
    )
    .await
    .map(|(_before, (_name, fields))| fields)
}

/// Every event recorded before the next one of the name whose fields meet the condition, in order, and that one's fields, missing with the name and the events seen when none comes within the bound.
pub async fn recorded_until(
    receiver: &mut UnboundedReceiver<RecordedEvent>,
    name: &str,
    meets: impl Fn(&EventFields) -> bool + Send + Sync,
    within: Duration,
) -> Result<(Vec<RecordedEvent>, EventFields), WaitMissed> {
    recorded_until_among(receiver, &[name], meets, within)
        .await
        .map(|(before, (_name, fields))| (before, fields))
}

/// Every event recorded before the next one of any of the names whose fields meet the condition, in order, and that one, missing with the names and the events seen when none comes within the bound.
async fn recorded_until_among(
    receiver: &mut UnboundedReceiver<RecordedEvent>,
    names: &[&str],
    meets: impl Fn(&EventFields) -> bool + Send + Sync,
    within: Duration,
) -> Result<(Vec<RecordedEvent>, RecordedEvent), WaitMissed> {
    recorded_until_meeting_the_condition(
        receiver,
        &names.join(" or "),
        |recorded_name, fields| names.contains(&recorded_name) && meets(fields),
        within,
    )
    .await
}

/// The next event recorded under any name, missing with the events seen when none comes within the bound.
pub async fn next_recorded_of_any_name(
    receiver: &mut UnboundedReceiver<RecordedEvent>,
) -> Result<RecordedEvent, WaitMissed> {
    recorded_until_awaiting(
        receiver,
        "event of any name",
        |_recorded_name, _fields| true,
        RECORDED_EVENT_WITHIN,
    )
    .await
    .map(|(_before, event)| event)
}

/// Every event recorded before the next one that meets the condition, in order, and that one, missing with what was awaited and the events seen when none comes within the bound.
async fn recorded_until_meeting_the_condition(
    receiver: &mut UnboundedReceiver<RecordedEvent>,
    awaited: &str,
    meets: impl Fn(&str, &EventFields) -> bool + Send + Sync,
    within: Duration,
) -> Result<(Vec<RecordedEvent>, RecordedEvent), WaitMissed> {
    recorded_until_awaiting(
        receiver,
        &format!("{awaited} meeting the condition"),
        meets,
        within,
    )
    .await
}

/// Every event recorded before the next one that meets the condition, in order, and that one, missing with the whole description of what was awaited and the events seen when none comes within the bound.
async fn recorded_until_awaiting(
    receiver: &mut UnboundedReceiver<RecordedEvent>,
    awaited: &str,
    meets: impl Fn(&str, &EventFields) -> bool + Send + Sync,
    within: Duration,
) -> Result<(Vec<RecordedEvent>, RecordedEvent), WaitMissed> {
    let mut before = Vec::new();
    let found = tokio::time::timeout(within, async {
        loop {
            let (recorded_name, fields) = receiver.recv().await?;
            if meets(recorded_name, &fields) {
                return Some((recorded_name, fields));
            }
            before.push((recorded_name, fields));
        }
    })
    .await;
    match found {
        Ok(Some(event)) => Ok((before, event)),
        Ok(None) => Err(WaitMissed::run_record_closed(awaited, &names_of(&before))),
        Err(_elapsed) => Err(WaitMissed::bound_ran_out_after_seeing(
            awaited,
            within,
            &names_of(&before),
        )),
    }
}

fn names_of(events: &[RecordedEvent]) -> Vec<&'static str> {
    events.iter().map(|(name, _fields)| *name).collect()
}

/// Every gossip event recorded, in order, until the gathered events meet the condition, missing with what was gathered when they do not within the bound.
pub async fn gossip_events_recorded_until(
    receiver: &mut UnboundedReceiver<RecordedEvent>,
    complete: impl Fn(&[RecordedEvent]) -> bool + Send + Sync,
    within: Duration,
) -> Result<Vec<RecordedEvent>, WaitMissed> {
    let mut gossip = Vec::new();
    let arrived = tokio::time::timeout(within, async {
        while !complete(&gossip) {
            let (name, fields) = receiver.recv().await?;
            if name.starts_with(GOSSIP_EVENT_PREFIX) {
                gossip.push((name, fields));
            }
        }
        Some(())
    })
    .await;
    match arrived {
        Ok(Some(())) => Ok(gossip),
        Ok(None) => Err(WaitMissed::run_record_closed(
            COMPLETE_GOSSIP_EVENTS,
            &gossip,
        )),
        Err(_elapsed) => Err(WaitMissed::bound_ran_out_after_seeing(
            COMPLETE_GOSSIP_EVENTS,
            within,
            &gossip,
        )),
    }
}

/// The field the events name a card by: the first bytes of its key in lowercase hex.
pub fn short_id_field(card: &PublicKey) -> serde_json::Value {
    serde_json::Value::from(data_encoding::HEXLOWER.encode(&card.as_bytes()[..SPEC_SHORT_ID_BYTES]))
}

/// The answer of the request, or the name of what was awaited and the bound when it does not come within the bound.
pub async fn answered_within<Answer>(
    within: Duration,
    awaited: &str,
    request: impl Future<Output = Answer>,
) -> Result<Answer, WaitMissed> {
    tokio::time::timeout(within, request)
        .await
        .map_err(|_elapsed| WaitMissed::new(awaited, within))
}

/// Begins the request and gives its answer where it ends at once, none where it has to wait.
pub async fn answered_at_once<Answer>(
    request: &mut (impl Future<Output = Answer> + Unpin),
) -> Option<Answer> {
    tokio::select! {
        biased;
        answer = request => Some(answer),
        () = std::future::ready(()) => None,
    }
}

/// The one thread that a runtime of [`run_with_one_blocking_thread`] has for what blocks, held as a disk holds it that does not answer.
pub struct StandingDisk {
    goes_on: std::sync::mpsc::Sender<()>,
    held: JoinHandle<Result<(), std::sync::mpsc::RecvError>>,
}

impl StandingDisk {
    /// Holds the thread from the end of what was given to it before.
    pub fn from_here_on() -> Self {
        let (goes_on, stands) = std::sync::mpsc::channel();
        Self {
            goes_on,
            held: spawn_blocking(move || stands.recv()),
        }
    }

    /// Lets the thread go on with what waits for it.
    pub async fn goes_on(self) {
        self.goes_on.send(()).unwrap();
        self.held.await.unwrap().unwrap();
    }
}

/// Runs the test on a runtime that has one thread for what blocks.
pub fn run_with_one_blocking_thread(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap()
        .block_on(test);
}

/// What a wait that missed was waiting for, and how it ended without it.
#[derive(Debug, PartialEq, Eq)]
pub struct WaitMissed {
    awaited: String,
    ending: Ending,
}

/// How a wait ended without what it awaited: its bound ran out, or the run record it read closed.
#[derive(Debug, PartialEq, Eq)]
enum Ending {
    BoundRanOut {
        within: Duration,
        seen: Option<String>,
    },
    RunRecordClosed {
        seen: String,
    },
}

impl std::fmt::Display for WaitMissed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let awaited = &self.awaited;
        match &self.ending {
            Ending::BoundRanOut { within, seen } => {
                write!(formatter, "no {awaited} within {within:?}")?;
                seen.as_ref()
                    .map_or(Ok(()), |seen| write!(formatter, "; seen {seen}"))
            }
            Ending::RunRecordClosed { seen } => write!(
                formatter,
                "the run record closed before any {awaited}; seen {seen}"
            ),
        }
    }
}

impl WaitMissed {
    /// The miss of a wait for what was awaited that ran out of its bound.
    pub fn new(awaited: &str, within: Duration) -> Self {
        Self {
            awaited: awaited.to_owned(),
            ending: Ending::BoundRanOut { within, seen: None },
        }
    }

    /// The miss of a wait whose bound ran out after it saw the events given.
    fn bound_ran_out_after_seeing(
        awaited: &str,
        within: Duration,
        seen: &impl std::fmt::Debug,
    ) -> Self {
        Self {
            awaited: awaited.to_owned(),
            ending: Ending::BoundRanOut {
                within,
                seen: Some(format!("{seen:?}")),
            },
        }
    }

    /// The miss of a wait whose run record closed after it saw the events given.
    fn run_record_closed(awaited: &str, seen: &impl std::fmt::Debug) -> Self {
        Self {
            awaited: awaited.to_owned(),
            ending: Ending::RunRecordClosed {
                seen: format!("{seen:?}"),
            },
        }
    }
}

/// A result of a bounded wait that fails the test, at the line of the caller, when the wait missed.
pub trait OrFailTheTest<Found> {
    /// What the wait found, or the test failed with the miss's text: what was awaited and the bound or the closed run record, and the events seen where the wait saw any.
    #[track_caller]
    fn or_fail_the_test(self) -> Found;
}

impl<Found> OrFailTheTest<Found> for Result<Found, WaitMissed> {
    fn or_fail_the_test(self) -> Found {
        match self {
            Ok(found) => found,
            Err(missed) => panic!("{missed}"),
        }
    }
}

/// What the look finds, looked for again each time the runtime has run its other tasks, or none when the bound runs out first.
async fn looked_for_within<Found>(
    within: Duration,
    mut look: impl AsyncFnMut() -> Option<Found>,
) -> Option<Found> {
    tokio::time::timeout(within, async {
        loop {
            if let Some(found) = look().await {
                return found;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .ok()
}

/// What the look finds, looked for again each time the runtime has run its other tasks, or the awaited condition and the bound when the bound runs out first.
pub async fn found_within<Found>(
    within: Duration,
    awaited: &str,
    look: impl AsyncFnMut() -> Option<Found>,
) -> Result<Found, WaitMissed> {
    looked_for_within(within, look)
        .await
        .ok_or_else(|| WaitMissed::new(awaited, within))
}

/// What the look finds within the bound, for a test that asks for nothing to be found and fails on `Some`.
#[must_use]
pub async fn unexpectedly_found_within<Found>(
    within: Duration,
    look: impl AsyncFnMut() -> Option<Found>,
) -> Option<Found> {
    looked_for_within(within, look).await
}

/// One event an end of a test handed to its run record, with how long after the keeping began it did.
struct EndEvent {
    after: Duration,
    end: &'static str,
    name: &'static str,
    fields: EventFields,
}

impl std::fmt::Display for EndEvent {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{:>10} ms  {:<6} {}",
            self.after.as_millis(),
            self.end,
            self.name
        )?;
        self.fields
            .iter()
            .try_for_each(|(key, value)| write!(formatter, " {key}={value}"))
    }
}

/// The most events a failing test is told, the latest ones.
const MOST_EVENTS_TOLD: usize = 200;

/// The latest events handed over since the keeping began, in that order, and how many went before them.
struct KeptSpan {
    since: tokio::time::Instant,
    latest: VecDeque<EndEvent>,
    earlier: usize,
}

impl KeptSpan {
    /// Keeps the event as the latest, letting the oldest go and counting it once more stand than a failing test is told.
    fn keep(&mut self, event: EndEvent) {
        self.latest.push_back(event);
        if self.latest.len() > MOST_EVENTS_TOLD {
            self.latest.pop_front();
            self.earlier = self.earlier.saturating_add(1);
        }
    }
}

impl std::fmt::Display for KeptSpan {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count_line =
            (self.earlier > 0).then(|| format!("{} earlier events are not shown", self.earlier));
        let event_lines = self.latest.iter().map(ToString::to_string);
        let lines: Vec<String> = count_line.into_iter().chain(event_lines).collect();
        formatter.write_str(&lines.join("\n"))
    }
}

/// The events the ends of a test hand to their run records, told in the order of their times when the test fails while it holds them.
pub struct EventsOfEachEnd {
    kept: Arc<Mutex<Option<KeptSpan>>>,
    monotonic: MonotonicClock,
    tell: Box<dyn Fn(&str)>,
}

impl EventsOfEachEnd {
    /// Events timed by the clock and told through the sink if the test fails.
    pub fn told_on_failure(monotonic: MonotonicClock, tell: impl Fn(&str) + 'static) -> Self {
        Self {
            kept: Arc::default(),
            monotonic,
            tell: Box::new(tell),
        }
    }

    /// Keeps the events handed over from now on, forgetting any kept before, and times them from now.
    pub fn keep_from_now(&self) {
        *self.kept.lock().unwrap_or_else(PoisonError::into_inner) = Some(KeptSpan {
            since: self.monotonic.now(),
            latest: VecDeque::new(),
            earlier: 0,
        });
    }

    /// The run record that keeps each event it is handed as the named end's.
    pub fn record_of(&self, end: &'static str) -> RunRecord {
        let kept = Arc::clone(&self.kept);
        let monotonic = Arc::clone(&self.monotonic);
        Arc::new(move |event: Event| {
            if let Some(kept) = kept.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
                let after = monotonic.now().duration_since(kept.since);
                kept.keep(EndEvent {
                    after,
                    end,
                    name: event.name(),
                    fields: event.fields(),
                });
            }
        })
    }
}

impl Drop for EventsOfEachEnd {
    fn drop(&mut self) {
        if std::thread::panicking()
            && let Some(kept) = self
                .kept
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
        {
            (self.tell)(&kept.to_string());
        }
    }
}

/// The longest a test waits for work that a FIFO with no writer would stop.
pub const FIFO_WORK_ENDS_WITHIN: Duration = Duration::from_secs(30);

/// The pause the card claim takes between two tries of the card's lock as built, which spec:450 leaves to the implementer.
pub const BUILT_LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(10);

/// The pause a stopping process takes between two looks at its card's lock as built.
pub const BUILT_CLAIM_LOOK_INTERVAL: Duration = Duration::from_millis(100);

/// How many looks in a row that find the lock taken a stopping process takes for a claim as built.
pub const BUILT_LOOKS_THAT_TELL_A_CLAIM: u32 = 2;

/// How many pauses the card claim takes in its lock retry window as built.
pub const BUILT_PAUSES_IN_THE_LOCK_RETRY_WINDOW: u32 = 20;

/// Held by a test for the whole life of a child it spawns and by a test from its first claim to its last check that a released lock is free, since a child holds a copy of every open descriptor, and so of every lock, until it execs.
static CHILD_SPAWNS_APART_FROM_LOCK_RELEASES: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

/// Waits until no child spawn and no lock release of another test is under way, and keeps both away until the guard drops, for a test that runs no async code while it holds the guard and panics when called inside a runtime.
pub fn kept_apart_from_child_spawns() -> tokio::sync::MutexGuard<'static, ()> {
    CHILD_SPAWNS_APART_FROM_LOCK_RELEASES.blocking_lock()
}

/// As `kept_apart_from_child_spawns`, for an async test that awaits while it holds the guard.
pub async fn kept_apart_from_child_spawns_across_awaits() -> tokio::sync::MutexGuard<'static, ()> {
    CHILD_SPAWNS_APART_FROM_LOCK_RELEASES.lock().await
}

/// A FIFO nobody has opened for writing, in a scratch directory of its own that goes when the value drops.
pub struct FifoWithNoWriter {
    root: std::path::PathBuf,
}

impl FifoWithNoWriter {
    /// A fresh FIFO, made by the `mkfifo` command.
    pub fn made(tag: &str) -> Self {
        let root = crate::this_process_directory::fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            &format!("fifo-{tag}"),
        )
        .unwrap();
        let _apart_from_lock_releases = kept_apart_from_child_spawns();
        let made = std::process::Command::new(MAKE_FIFO_COMMAND)
            .arg(root.join(FIFO_NAME))
            .status()
            .unwrap();
        assert!(made.success(), "{MAKE_FIFO_COMMAND} exited with {made}");
        Self { root }
    }

    /// Where the FIFO stands.
    pub fn path(&self) -> std::path::PathBuf {
        self.root.join(FIFO_NAME)
    }

    /// Moves the FIFO to the path and leaves a link where it stood, so that the release on a run-out bound still reaches it.
    pub fn moved_to(&self, path: &std::path::Path) {
        std::fs::rename(self.path(), path).unwrap();
        std::os::unix::fs::symlink(path, self.path()).unwrap();
    }

    fn open_for_writing_to_free_a_reader_blocked_on_it(&self) {
        drop(
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(self.path()),
        );
    }
}

impl Drop for FifoWithNoWriter {
    fn drop(&mut self) {
        crate::scratch_removal::remove_when_the_test_ends(&self.root);
    }
}

const FIFO_NAME: &str = "blocked";
const MAKE_FIFO_COMMAND: &str = "mkfifo";

/// What the work ends with, run on a thread of its own under a runtime of its own, or the test failing by the name of what it awaited once the bound runs out, after the FIFO is opened for writing so that a thread blocked reading it ends too, or by the name of a worker that panicked.
pub fn ended_on_a_thread_within<Output: Send + 'static>(
    awaited: &str,
    within: Duration,
    fifo: &FifoWithNoWriter,
    work: impl AsyncFnOnce() -> Output + Send + 'static,
) -> Output {
    ended_on_a_thread_within_once_begun(awaited, within, fifo, async move |bound| {
        bound.begins();
        work().await
    })
}

/// The signal a worker gives when its bound is to start, once it holds what it first queued for.
pub struct BoundStart(std::sync::mpsc::Sender<()>);

impl BoundStart {
    /// Starts the bound of the worker's wait.
    pub fn begins(self) {
        self.0.send(()).unwrap_or_default();
    }
}

/// What the wait for the held thing ends with, the bound having started once it was held.
pub async fn begun_once_held<Held>(bound: BoundStart, held: impl Future<Output = Held>) -> Held {
    let held = held.await;
    bound.begins();
    held
}

/// As `ended_on_a_thread_within`, with the bound starting when the work calls `begins` on the signal it is given, not when the thread is spawned; a worker that panics or ends before it begins is judged at once.
pub fn ended_on_a_thread_within_once_begun<Output: Send + 'static>(
    awaited: &str,
    within: Duration,
    fifo: &FifoWithNoWriter,
    work: impl AsyncFnOnce(BoundStart) -> Output + Send + 'static,
) -> Output {
    let (begun, bound_started) = std::sync::mpsc::channel();
    let (ended, outcome) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        ended
            .send(runtime.block_on(work(BoundStart(begun))))
            .unwrap_or_default();
    });
    bound_started.recv().unwrap_or_default();
    match outcome.recv_timeout(within) {
        Ok(output) => output,
        Err(RecvTimeoutError::Timeout) => {
            fifo.open_for_writing_to_free_a_reader_blocked_on_it();
            panic!("no {awaited} within {within:?}")
        }
        Err(RecvTimeoutError::Disconnected) => {
            panic!("the worker of {awaited} panicked before it ended")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{GossipEvent, ProcessEvent, ShortId};
    use crate::seeded_draws::Draws;
    use crate::test_clocks::StandingClock;
    use crate::wire::WirePublicKey;

    const FIVE_BYTES_AS_HEX_CHARACTERS: usize = 10;
    const BOUND_RUN_OUT_WITHIN: Duration = Duration::from_millis(100);
    const BODY_WAS_TO_PANIC: &str = "the body was to panic and did not";
    const ANSWER_OF_A_DONE_REQUEST: u8 = 7;
    const GOSSIP_EVENT_CASES: u64 = 64;
    const MOST_GOSSIP_EVENTS_DRAWN: usize = 3;

    type GossipEventWay = fn(&mut Draws) -> GossipEvent;

    fn short_id_drawn(draws: &mut Draws) -> ShortId {
        ShortId::from(&WirePublicKey::from_bytes(std::array::from_fn(|_| {
            draws.byte()
        })))
    }

    /// The gossip events the case draws, the same events each time the case is drawn.
    fn gossip_events_drawn(case: u64) -> Vec<GossipEvent> {
        let ways: [GossipEventWay; 4] = [
            |_draws| GossipEvent::TopicJoined,
            |draws| GossipEvent::NeighborUp(short_id_drawn(draws)),
            |draws| GossipEvent::NeighborDown(short_id_drawn(draws)),
            |_draws| GossipEvent::TopicClosed,
        ];
        let mut draws = Draws::seeded(case);
        let count = draws.usize_through(MOST_GOSSIP_EVENTS_DRAWN);
        (0..count).map(|_| draws.pick(&ways)(&mut draws)).collect()
    }

    /// The text a miss prints for the events of the case, as the wait that recorded them saw them.
    fn seen_after_recording(case: u64) -> String {
        let seen: Vec<RecordedEvent> = gossip_events_drawn(case)
            .into_iter()
            .map(|event| {
                let event: Event = event.into();
                (event.name(), event.fields())
            })
            .collect();
        format!("{seen:?}")
    }

    /// The message the panic of the body carries, failing when the body does not panic with a formatted message.
    fn panic_message_of(body: impl FnOnce()) -> String {
        let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).unwrap_err();
        *payload.downcast::<String>().unwrap()
    }

    /// Held by a test for as long as it holds the process's panic hook, which tests running side by side would otherwise replace under each other.
    static PANIC_HOOK_HELD_BY_ONE_TEST: Mutex<()> = Mutex::new(());

    /// The file and line the panic of the body names, failing when the body does not panic.
    fn panic_location_of(body: impl FnOnce()) -> (String, u32) {
        let _hook_held = PANIC_HOOK_HELD_BY_ONE_TEST
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let seen = Arc::new(Mutex::new(None));
        let previous: Arc<dyn Fn(&std::panic::PanicHookInfo<'_>) + Send + Sync> =
            Arc::from(std::panic::take_hook());
        let capture = Arc::clone(&seen);
        let previous_for_other_threads = Arc::clone(&previous);
        let body_thread = std::thread::current().id();
        std::panic::set_hook(Box::new(move |info| {
            if std::thread::current().id() == body_thread {
                let location = info.location().unwrap();
                *capture.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some((location.file().to_owned(), location.line()));
            } else {
                previous_for_other_threads(info);
            }
        }));
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
        std::panic::set_hook(Box::new(move |info| previous(info)));
        assert!(outcome.is_err(), "{BODY_WAS_TO_PANIC}");
        let location = seen.lock().unwrap_or_else(PoisonError::into_inner).take();
        location.unwrap()
    }

    #[test]
    fn a_missed_wait_through_or_fail_the_test_panics_at_the_callers_line() {
        let calling_line = std::cell::Cell::new(0);
        let missed: Result<(), WaitMissed> =
            Err(WaitMissed::new("caller-line probe", MISSED_WAIT_BOUND));

        let (file, line) = panic_location_of(|| {
            calling_line.set(line!() + 1);
            missed.or_fail_the_test();
        });

        assert_eq!((file.as_str(), line), (file!(), calling_line.get()));
    }

    fn runtime_with_paused_time() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
    }

    #[test]
    fn a_missed_event_wait_fails_the_test_at_the_callers_line() {
        let (record, mut receiver) = recorded_events();
        drop(record);
        let runtime = runtime_with_paused_time();
        let calling_line = std::cell::Cell::new(0);

        let (file, line) = panic_location_of(|| {
            let missed = runtime.block_on(next_recorded(&mut receiver, "process.started"));
            calling_line.set(line!() + 1);
            missed.or_fail_the_test();
        });

        assert_eq!((file.as_str(), line), (file!(), calling_line.get()));
    }

    #[test]
    fn a_missed_answer_wait_fails_the_test_at_the_callers_line() {
        let runtime = runtime_with_paused_time();
        let calling_line = std::cell::Cell::new(0);

        let (file, line) = panic_location_of(|| {
            let missed = runtime.block_on(answered_within(
                MISSED_WAIT_BOUND,
                "answer",
                std::future::pending::<()>(),
            ));
            calling_line.set(line!() + 1);
            missed.or_fail_the_test();
        });

        assert_eq!((file.as_str(), line), (file!(), calling_line.get()));
    }

    #[test]
    fn a_missed_gossip_wait_fails_the_test_at_the_callers_line() {
        let (record, mut receiver) = recorded_events();
        drop(record);
        let runtime = runtime_with_paused_time();
        let calling_line = std::cell::Cell::new(0);

        let (file, line) = panic_location_of(|| {
            let missed = runtime.block_on(gossip_events_recorded_until(
                &mut receiver,
                |_gathered| false,
                MISSED_WAIT_BOUND,
            ));
            calling_line.set(line!() + 1);
            missed.or_fail_the_test();
        });

        assert_eq!((file.as_str(), line), (file!(), calling_line.get()));
    }

    #[test]
    fn a_worker_still_running_when_its_bound_runs_out_fails_naming_the_bound() {
        let fifo = FifoWithNoWriter::made("bound-ran-out");
        let fifo_path = fifo.path();

        let message = panic_message_of(|| {
            ended_on_a_thread_within(
                "end of the blocked work",
                BOUND_RUN_OUT_WITHIN,
                &fifo,
                async move || drop(std::fs::File::open(fifo_path)),
            );
        });

        assert_eq!(
            message,
            format!("no end of the blocked work within {BOUND_RUN_OUT_WITHIN:?}")
        );
    }

    #[test]
    #[should_panic(expected = "the worker of end of the failing work panicked before it ended")]
    fn a_worker_that_panicked_fails_naming_the_panic_and_not_a_bound() {
        let fifo = FifoWithNoWriter::made("worker-panicked");

        ended_on_a_thread_within(
            "end of the failing work",
            FIFO_WORK_ENDS_WITHIN,
            &fifo,
            async || panic!("the work is made to fail"),
        );
    }

    #[test]
    fn a_worker_that_begins_its_bound_and_runs_past_it_fails_naming_the_bound() {
        let fifo = FifoWithNoWriter::made("bound-starts-late");
        let fifo_path = fifo.path();

        let message = panic_message_of(|| {
            ended_on_a_thread_within_once_begun(
                "end of the slow work",
                BOUND_RUN_OUT_WITHIN,
                &fifo,
                async move |bound| {
                    std::future::ready(()).await;
                    bound.begins();
                    drop(std::fs::File::open(fifo_path));
                },
            );
        });

        assert_eq!(
            message,
            format!("no end of the slow work within {BOUND_RUN_OUT_WITHIN:?}")
        );
    }

    #[tokio::test]
    #[should_panic(
        expected = "the run record closed before any process.started meeting the condition; seen []"
    )]
    async fn a_closed_run_record_fails_naming_what_was_awaited() {
        let (record, mut receiver) = recorded_events();
        drop(record);

        next_recorded(&mut receiver, "process.started")
            .await
            .or_fail_the_test();
    }

    #[test]
    fn observability_decision_6_the_events_name_a_card_by_the_first_five_bytes_of_its_key_in_lowercase_hex()
     {
        let card = iroh::SecretKey::from_bytes(&[7; 32]).public();

        let field = short_id_field(&card);

        let key_hex = data_encoding::HEXLOWER.encode(card.as_bytes());
        let expected: String = key_hex.chars().take(FIVE_BYTES_AS_HEX_CHARACTERS).collect();
        assert_eq!(field, serde_json::Value::from(expected));
    }

    #[tokio::test]
    async fn gossip_events_are_gathered_in_order_without_the_events_of_other_kinds_until_complete()
    {
        let (record, mut receiver) = recorded_events();
        record(GossipEvent::TopicJoined.into());
        record(ProcessEvent::ClockBeforeUnixEpoch.into());
        record(
            GossipEvent::NeighborUp(ShortId::from(&crate::wire::WirePublicKey::from_bytes(
                [1; 32],
            )))
            .into(),
        );
        record(GossipEvent::TopicJoined.into());

        let gossip = gossip_events_recorded_until(
            &mut receiver,
            |gathered| gathered.len() == 2,
            RECORDED_EVENT_WITHIN,
        )
        .await
        .or_fail_the_test();

        assert_eq!(
            gossip
                .iter()
                .map(|(name, _fields)| *name)
                .collect::<Vec<_>>(),
            ["gossip.topic_joined", "gossip.neighbor_up"]
        );
    }

    #[tokio::test]
    async fn a_closed_run_record_fails_naming_the_gossip_events_gathered() {
        for case in 0..GOSSIP_EVENT_CASES {
            let (record, mut receiver) = recorded_events();
            for event in gossip_events_drawn(case) {
                record(event.into());
            }
            drop(record);

            let missed = gossip_events_recorded_until(
                &mut receiver,
                |_gathered| false,
                RECORDED_EVENT_WITHIN,
            )
            .await
            .unwrap_err();

            assert_eq!(
                missed.to_string(),
                format!(
                    "the run record closed before any gossip events meeting the completeness condition; seen {}",
                    seen_after_recording(case)
                ),
                "case {case}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_gossip_wait_that_runs_out_fails_naming_the_events_gathered() {
        for case in 0..GOSSIP_EVENT_CASES {
            let (record, mut receiver) = recorded_events();
            for event in gossip_events_drawn(case) {
                record(event.into());
            }

            let missed =
                gossip_events_recorded_until(&mut receiver, |_gathered| false, MISSED_WAIT_BOUND)
                    .await
                    .unwrap_err();

            assert_eq!(
                missed.to_string(),
                format!(
                    "no gossip events meeting the completeness condition within {MISSED_WAIT_BOUND:?}; seen {}",
                    seen_after_recording(case)
                ),
                "case {case}"
            );
        }
    }

    #[tokio::test]
    async fn the_next_event_of_any_of_the_names_is_returned_with_its_own_name() {
        let (record, mut receiver) = recorded_events();
        record(GossipEvent::TopicJoined.into());
        record(ProcessEvent::ClockBeforeUnixEpoch.into());
        drop(record);

        let (name, _fields) = next_recorded_among(
            &mut receiver,
            &["gossip.neighbor_down", "process.clock_before_unix_epoch"],
        )
        .await
        .or_fail_the_test();

        assert_eq!(name, "process.clock_before_unix_epoch");
    }

    #[tokio::test]
    async fn the_next_event_of_any_name_is_returned_whatever_its_name() {
        let (record, mut receiver) = recorded_events();
        record(GossipEvent::TopicJoined.into());
        record(ProcessEvent::ClockBeforeUnixEpoch.into());
        drop(record);

        let (first, _first_fields) = next_recorded_of_any_name(&mut receiver)
            .await
            .or_fail_the_test();
        let (second, _second_fields) = next_recorded_of_any_name(&mut receiver)
            .await
            .or_fail_the_test();

        assert_eq!(
            [first, second],
            ["gossip.topic_joined", "process.clock_before_unix_epoch"]
        );
    }

    #[tokio::test]
    #[should_panic(expected = "the run record closed before any event of any name; seen []")]
    async fn a_closed_run_record_fails_naming_the_event_of_any_name_awaited() {
        let (record, mut receiver) = recorded_events();
        drop(record);

        next_recorded_of_any_name(&mut receiver)
            .await
            .or_fail_the_test();
    }

    #[tokio::test]
    #[should_panic(
        expected = "the run record closed before any gossip.neighbor_down or gossip.neighbor_up meeting the condition; seen [\"gossip.topic_joined\"]"
    )]
    async fn a_closed_run_record_fails_naming_every_name_awaited() {
        let (record, mut receiver) = recorded_events();
        record(GossipEvent::TopicJoined.into());
        drop(record);

        next_recorded_among(
            &mut receiver,
            &["gossip.neighbor_down", "gossip.neighbor_up"],
        )
        .await
        .or_fail_the_test();
    }

    const MISSED_WAIT_BOUND: Duration = Duration::from_millis(50);
    const MOST_LOOKS_BEFORE_FINDING: u8 = 5;

    #[tokio::test(start_paused = true)]
    async fn a_described_wait_that_misses_fails_with_its_description_and_the_events_seen() {
        let (record, mut receiver) = recorded_events();
        record(GossipEvent::TopicJoined.into());

        let missed = next_recorded_described(
            &mut receiver,
            "gossip.payload_dropped",
            "of kind presence with seq 7",
            |_fields| true,
            MISSED_WAIT_BOUND,
        )
        .await
        .unwrap_err();

        assert_eq!(
            missed.to_string(),
            format!(
                "no gossip.payload_dropped of kind presence with seq 7 within {MISSED_WAIT_BOUND:?}; seen [\"gossip.topic_joined\"]"
            )
        );
    }

    #[tokio::test]
    async fn a_described_wait_on_a_closed_run_record_fails_with_its_description() {
        let (record, mut receiver) = recorded_events();
        drop(record);

        let missed = next_recorded_described(
            &mut receiver,
            "gossip.payload_dropped",
            "of kind presence with seq 7",
            |_fields| true,
            RECORDED_EVENT_WITHIN,
        )
        .await
        .unwrap_err();

        assert_eq!(
            missed.to_string(),
            "the run record closed before any gossip.payload_dropped of kind presence with seq 7; seen []"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_condition_that_never_holds_fails_naming_it_and_its_bound() {
        const AWAITED: &str = "card listed";

        let (missed, ()) = tokio::join!(
            found_within(MISSED_WAIT_BOUND, AWAITED, async || None::<()>),
            tokio::time::advance(MISSED_WAIT_BOUND),
        );

        assert_eq!(
            missed.unwrap_err().to_string(),
            format!("no card listed within {MISSED_WAIT_BOUND:?}")
        );
    }

    #[tokio::test]
    async fn a_condition_that_holds_after_other_tasks_ran_returns_what_was_found() {
        for finding_look in 1..=MOST_LOOKS_BEFORE_FINDING {
            let mut looks_made = 0_u8;

            let found = found_within(RECORDED_EVENT_WITHIN, "a later look", async || {
                looks_made += 1;
                (looks_made == finding_look).then_some(looks_made)
            })
            .await;

            assert_eq!(found, Ok(finding_look));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_missed_wait_fails_the_test_with_its_text() {
        let (missed, ()) = tokio::join!(
            found_within(MISSED_WAIT_BOUND, "card listed", async || None::<()>),
            tokio::time::advance(MISSED_WAIT_BOUND),
        );

        let message = panic_message_of(|| missed.or_fail_the_test());

        assert_eq!(
            message,
            format!("no card listed within {MISSED_WAIT_BOUND:?}")
        );
    }

    /// What was told of the events a test body held while it ran, none when nothing was told.
    fn told_by_a_test_holding_events(
        clock: &StandingClock,
        body: impl FnOnce(&EventsOfEachEnd),
    ) -> Option<String> {
        let told = Arc::new(Mutex::new(None));
        let telling = Arc::clone(&told);
        let events = EventsOfEachEnd::told_on_failure(clock.monotonic(), move |lines| {
            *telling.lock().unwrap() = Some(lines.to_owned());
        });
        drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            move || body(&events),
        )));
        told.lock().unwrap().take()
    }

    #[test]
    fn observability_decision_14_a_failing_test_tells_the_events_of_each_end_in_the_order_of_their_times()
     {
        let clock = StandingClock::standing_now();

        let told = told_by_a_test_holding_events(&clock, |events| {
            let host = events.record_of("host");
            let member = events.record_of("member");
            events.keep_from_now();
            clock.move_forward(Duration::from_millis(3));
            member(GossipEvent::TopicJoined.into());
            clock.move_forward(Duration::from_millis(4));
            host(
                GossipEvent::NeighborDown(ShortId::from(&WirePublicKey::from_bytes([1; 32])))
                    .into(),
            );
            panic!("the wait ran out");
        });

        assert_eq!(
            told.as_deref(),
            Some(
                "         3 ms  member gossip.topic_joined\n         7 ms  host   gossip.neighbor_down peer=\"0101010101\""
            )
        );
    }

    #[test]
    fn a_test_that_does_not_fail_is_told_nothing() {
        let clock = StandingClock::standing_now();

        let told = told_by_a_test_holding_events(&clock, |events| {
            events.keep_from_now();
            events.record_of("host")(GossipEvent::TopicJoined.into());
        });

        assert_eq!(told, None);
    }

    #[test]
    fn a_test_failing_before_the_events_are_kept_is_told_nothing() {
        let clock = StandingClock::standing_now();

        let told = told_by_a_test_holding_events(&clock, |events| {
            events.record_of("host")(GossipEvent::TopicJoined.into());
            panic!("the wait ran out");
        });

        assert_eq!(told, None);
    }

    #[test]
    fn a_failing_test_is_told_only_the_events_handed_over_since_the_keeping_began_and_timed_from_it()
     {
        let clock = StandingClock::standing_now();

        let told = told_by_a_test_holding_events(&clock, |events| {
            let host = events.record_of("host");
            host(ProcessEvent::ClockBeforeUnixEpoch.into());
            clock.move_forward(Duration::from_millis(3));
            events.keep_from_now();
            clock.move_forward(Duration::from_millis(5));
            host(GossipEvent::TopicJoined.into());
            panic!("the wait ran out");
        });

        assert_eq!(
            told.as_deref(),
            Some("         5 ms  host   gossip.topic_joined")
        );
    }

    #[test]
    fn a_failing_test_is_told_the_latest_200_events_and_how_many_went_before_them() {
        for (handed_over, earlier) in [(199, 0), (200, 0), (201, 1), (457, 257)] {
            let clock = StandingClock::standing_now();

            let told = told_by_a_test_holding_events(&clock, |events| {
                let host = events.record_of("host");
                events.keep_from_now();
                for _event in 0..handed_over {
                    clock.move_forward(Duration::from_millis(1));
                    host(GossipEvent::TopicJoined.into());
                }
                panic!("the wait ran out");
            })
            .unwrap();

            let count_line =
                (earlier > 0).then(|| format!("{earlier} earlier events are not shown"));
            let event_lines = (earlier + 1..=handed_over)
                .map(|ms| format!("{ms:>10} ms  host   gossip.topic_joined"));
            let expected: Vec<String> = count_line.into_iter().chain(event_lines).collect();
            assert_eq!(told, expected.join("\n"), "{handed_over} events");
        }
    }

    #[test]
    fn a_body_that_does_not_panic_fails_the_location_capture_naming_it() {
        let message = panic_message_of(|| {
            panic_location_of(|| {});
        });

        assert_eq!(message, "the body was to panic and did not");
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_found_unexpectedly_when_the_condition_never_holds() {
        let (found, ()) = tokio::join!(
            unexpectedly_found_within(MISSED_WAIT_BOUND, async || None::<()>),
            tokio::time::advance(MISSED_WAIT_BOUND),
        );

        assert_eq!(found, None);
    }

    #[tokio::test]
    async fn what_is_found_unexpectedly_after_other_tasks_ran_is_returned() {
        for finding_look in 1..=MOST_LOOKS_BEFORE_FINDING {
            let mut looks_made = 0_u8;

            let found = unexpectedly_found_within(RECORDED_EVENT_WITHIN, async || {
                looks_made += 1;
                (looks_made == finding_look).then_some(looks_made)
            })
            .await;

            assert_eq!(found, Some(finding_look));
        }
    }

    /// Proves that a request ready at its first look gives what it answered.
    #[tokio::test]
    async fn a_request_that_ends_at_once_gives_its_answer() {
        let mut request = std::future::ready(ANSWER_OF_A_DONE_REQUEST);

        let answer = answered_at_once(&mut request).await;

        assert_eq!(answer, Some(ANSWER_OF_A_DONE_REQUEST));
    }

    /// Proves that a request still waiting after its first look gives no answer.
    #[tokio::test]
    async fn a_request_that_has_to_wait_gives_no_answer() {
        let mut request = std::future::pending::<u8>();

        let answer = answered_at_once(&mut request).await;

        assert_eq!(answer, None);
    }
}
