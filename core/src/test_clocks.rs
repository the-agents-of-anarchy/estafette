//! The monotonic clocks a test hands to the code under test in place of the runtime's own, each moved by the test and waking its waiters when it reads their deadlines.

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use crate::clock::{MonotonicClock, MonotonicTime, RuntimeClock, WorldInstant, later_by};
use crate::test_waits::{
    BUILT_CLAIM_LOOK_INTERVAL, BUILT_LOCK_RETRY_INTERVAL, BUILT_LOOKS_THAT_TELL_A_CLAIM,
    BUILT_PAUSES_IN_THE_LOCK_RETRY_WINDOW, OrFailTheTest, answered_within,
};

/// How far ahead of the runtime's now a clock stands so that no deadline read from it falls due on the runtime's timer while a test runs.
const AHEAD_OF_THE_RUNTIME: Duration = Duration::from_secs(3600);
/// The longest a test waits for a waiter to ask a clock to wake it at a deadline.
pub const WAKE_ASKED_WAIT: Duration = Duration::from_secs(10);
/// How far past a deadline a test moves a clock to wake its waiter late, so the reading at the wake and the deadline disagree.
const WOKEN_LATE_BY: Duration = Duration::from_millis(7);
/// The waiter a test expects to ask a clock to wake it between a claim's lock tries.
pub const CLAIM_PAUSE_WAITER: &str = "the claim's pause between lock tries";

/// The waiter a test expects to ask a clock to wake it for a stopping process's next look at its card's lock.
pub const CLAIM_LOOK_WAITER: &str = "a stopping process's next look at its card's lock";

/// The runtime's own clock, for a test that leaves time as it is.
pub fn runtime_clock() -> &'static MonotonicClock {
    static CLOCK: LazyLock<MonotonicClock> = LazyLock::new(|| Arc::new(RuntimeClock));
    &CLOCK
}

/// A monotonic clock standing at the instant the test last moved it to, on a machine that has slept for as long as the test had it sleep, keeping every deadline a waiter asked it to wake at and waking each waiter once it reads that waiter's deadline.
#[derive(Clone)]
pub struct StandingClock {
    reading: Arc<tokio::sync::watch::Sender<tokio::time::Instant>>,
    slept: Arc<tokio::sync::watch::Sender<Duration>>,
    asked_deadlines: Arc<tokio::sync::watch::Sender<BTreeSet<tokio::time::Instant>>>,
}

impl StandingClock {
    /// A clock standing at the runtime's now.
    pub fn standing_now() -> Self {
        Self {
            reading: Arc::new(tokio::sync::watch::Sender::new(tokio::time::Instant::now())),
            slept: Arc::default(),
            asked_deadlines: Arc::new(tokio::sync::watch::Sender::new(BTreeSet::new())),
        }
    }

    /// A clock standing an hour ahead of the runtime's now, so no deadline read from it falls due on the runtime's timer while a test runs.
    pub fn standing_an_hour_ahead() -> Self {
        let clock = Self::standing_now();
        clock.move_forward(AHEAD_OF_THE_RUNTIME);
        clock
    }

    /// Moves the clock forward by the span, waking each waiter whose deadline it then reads.
    pub fn move_forward(&self, by: Duration) {
        self.reading
            .send_modify(|now| *now = now.checked_add(by).unwrap());
    }

    /// Has the machine sleep for the span: the world's time runs on and the clock's reading stands.
    pub fn sleep_through(&self, span: Duration) {
        self.slept
            .send_modify(|slept| *slept = slept.checked_add(span).unwrap());
    }

    /// Moves the clock to a reading a few milliseconds past the deadline, so its waiter wakes at a reading later than the deadline it asked, and leaves a later reading where it stands.
    pub fn move_late_past(&self, deadline: tokio::time::Instant) {
        self.reading.send_modify(|now| {
            *now = (*now).max(deadline.checked_add(WOKEN_LATE_BY).unwrap());
        });
    }

    /// Waits until any waiter has asked the clock to wake it at the deadline, failing with the name of the waiter the test expects when none has within the wait.
    pub async fn asked_to_wake(&self, waiter: &str, deadline: tokio::time::Instant) {
        let mut asked_deadlines = self.asked_deadlines.subscribe();
        answered_within(
            WAKE_ASKED_WAIT,
            &format!("wake asked of the clock for {waiter}"),
            asked_deadlines.wait_for(|asked| asked.contains(&deadline)),
        )
        .await
        .or_fail_the_test()
        .expect("the clock holds the sender of its asked deadlines");
    }

    /// Waits until a waiter has asked the clock to wake it the span past the clock's reading, then moves the clock forward by that span.
    pub async fn moved_by_the_span_a_waiter_waits(&self, waiter: &str, span: Duration) {
        self.asked_to_wake(waiter, later_by(self.now(), span)).await;
        self.move_forward(span);
    }

    /// Moves the clock by one lock retry interval each time a claim has asked it to wake it that interval past its reading, through every pause of the lock retry window.
    pub async fn moved_through_the_claim_pauses(&self) {
        for _ in 0..BUILT_PAUSES_IN_THE_LOCK_RETRY_WINDOW {
            self.moved_by_the_span_a_waiter_waits(CLAIM_PAUSE_WAITER, BUILT_LOCK_RETRY_INTERVAL)
                .await;
        }
    }

    /// Moves the clock by one interval each time a stopping process has asked it to wake it for its next look at its card's lock, through as many looks as tell a claim.
    pub async fn moved_through_the_looks_that_tell_a_claim(&self) {
        for _ in 0..BUILT_LOOKS_THAT_TELL_A_CLAIM {
            self.moved_by_the_span_a_waiter_waits(CLAIM_LOOK_WAITER, BUILT_CLAIM_LOOK_INTERVAL)
                .await;
        }
    }

    /// Waits until the deadlines asked of the clock are exactly the expected ones, failing with the waiter's name and the deadlines the clock holds when they are not within the wait.
    pub async fn asked_exactly(&self, waiter: &str, expected: &BTreeSet<tokio::time::Instant>) {
        let mut asked_deadlines = self.asked_deadlines.subscribe();
        let reached = tokio::time::timeout(
            WAKE_ASKED_WAIT,
            asked_deadlines.wait_for(|asked| asked == expected),
        )
        .await
        .is_ok();
        assert!(
            reached,
            "the deadlines asked of the clock for {waiter} are not {expected:?} within {WAKE_ASKED_WAIT:?}; it holds {:?}",
            self.asked_deadlines()
        );
    }

    /// Every deadline any waiter has asked the clock to wake it at.
    pub fn asked_deadlines(&self) -> BTreeSet<tokio::time::Instant> {
        self.asked_deadlines.borrow().clone()
    }

    /// The clock as a node or a register takes it.
    pub fn monotonic(&self) -> MonotonicClock {
        Arc::new(self.clone())
    }
}

impl MonotonicTime for StandingClock {
    fn now(&self) -> tokio::time::Instant {
        *self.reading.borrow()
    }

    fn reached(&self, deadline: tokio::time::Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        self.asked_deadlines.send_modify(|asked| {
            asked.insert(deadline);
        });
        let mut moves = self.reading.subscribe();
        Box::pin(async move {
            if moves.wait_for(|now| *now >= deadline).await.is_err() {
                std::future::pending::<()>().await;
            }
        })
    }

    fn slept(&self) -> Duration {
        *self.slept.borrow()
    }

    fn world_reached(&self, deadline: WorldInstant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let clock = self.clone();
        let mut sleeps = self.slept.subscribe();
        let mut reached = self.reached(deadline.reading_after(self.slept()));
        Box::pin(async move {
            loop {
                tokio::select! {
                    () = &mut reached => return,
                    slept_again = sleeps.changed() => {
                        slept_again.expect("the clock holds the sender of its sleeps");
                        reached = clock.reached(deadline.reading_after(clock.slept()));
                    }
                }
            }
        })
    }
}

/// A monotonic clock first reading the runtime's now and leaping forward by its step at every reading, waking each waiter once it has read that waiter's deadline.
#[derive(Clone)]
pub struct LeapingClock {
    step: Duration,
    next_reading: Arc<tokio::sync::watch::Sender<tokio::time::Instant>>,
}

impl LeapingClock {
    /// A clock first reading the runtime's now and leaping forward by the step at every reading.
    pub fn leaping_by(step: Duration) -> Self {
        Self {
            step,
            next_reading: Arc::new(tokio::sync::watch::Sender::new(tokio::time::Instant::now())),
        }
    }

    /// The clock as a node or a register takes it.
    pub fn monotonic(&self) -> MonotonicClock {
        Arc::new(self.clone())
    }
}

impl MonotonicTime for LeapingClock {
    fn now(&self) -> tokio::time::Instant {
        let mut read = None;
        self.next_reading.send_modify(|next| {
            read = Some(*next);
            *next = next.checked_add(self.step).unwrap();
        });
        read.unwrap()
    }

    fn reached(&self, deadline: tokio::time::Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let next_once_read = deadline.checked_add(self.step).unwrap();
        let mut next_readings = self.next_reading.subscribe();
        Box::pin(async move {
            if next_readings
                .wait_for(|next| *next >= next_once_read)
                .await
                .is_err()
            {
                std::future::pending::<()>().await;
            }
        })
    }

    fn slept(&self) -> Duration {
        Duration::ZERO
    }

    fn world_reached(&self, deadline: WorldInstant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        self.reached(deadline.reading_after(self.slept()))
    }
}

/// A monotonic clock reading the runtime's now shifted by however far the test has moved it, waking each waiter once it reads that waiter's deadline.
#[derive(Clone)]
pub struct ShiftedClock {
    origin: tokio::time::Instant,
    reading_at_origin: Arc<tokio::sync::watch::Sender<tokio::time::Instant>>,
}

impl Default for ShiftedClock {
    fn default() -> Self {
        let origin = tokio::time::Instant::now();
        Self {
            origin,
            reading_at_origin: Arc::new(tokio::sync::watch::Sender::new(origin)),
        }
    }
}

impl ShiftedClock {
    /// Moves every later reading forward by the span, waking each waiter whose deadline it then reads.
    pub fn move_forward(&self, by: Duration) {
        self.reading_at_origin
            .send_modify(|reading| *reading = reading.checked_add(by).unwrap());
    }

    /// Moves every later reading back by the span, so each waiter waits that much longer.
    pub fn move_back(&self, by: Duration) {
        self.reading_at_origin
            .send_modify(|reading| *reading = reading.checked_sub(by).unwrap());
    }

    /// The clock as a node or a register takes it.
    pub fn monotonic(&self) -> MonotonicClock {
        Arc::new(self.clone())
    }
}

impl MonotonicTime for ShiftedClock {
    fn now(&self) -> tokio::time::Instant {
        self.reading_at_origin
            .borrow()
            .checked_add(tokio::time::Instant::now().saturating_duration_since(self.origin))
            .unwrap()
    }

    fn reached(&self, deadline: tokio::time::Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let origin = self.origin;
        let mut shifts = self.reading_at_origin.subscribe();
        Box::pin(async move {
            loop {
                let runtime_due = origin
                    .checked_add(deadline.saturating_duration_since(*shifts.borrow_and_update()))
                    .unwrap();
                tokio::select! {
                    () = RuntimeClock.reached(runtime_due) => return,
                    moved = shifts.changed() => {
                        if moved.is_err() {
                            RuntimeClock.reached(runtime_due).await;
                            return;
                        }
                    }
                }
            }
        })
    }

    fn slept(&self) -> Duration {
        Duration::ZERO
    }

    fn world_reached(&self, deadline: WorldInstant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        self.reached(deadline.reading_after(self.slept()))
    }
}
