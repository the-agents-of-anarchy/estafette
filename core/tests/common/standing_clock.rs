//! A clock that stands until the test moves it, for a wait whose every pause the test makes.

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crate::clock::{MonotonicTime, WorldInstant, later_by};

/// The pause the card claim takes between two tries of the card's lock as built, which spec:450 leaves to the implementer.
pub const BUILT_LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(10);

/// How many pauses the card claim takes in its lock retry window as built.
pub const BUILT_PAUSES_IN_THE_LOCK_RETRY_WINDOW: u32 = 20;

/// The longest a test waits for a waiter to ask a clock to wake it at a deadline.
pub const WAKE_ASKED_WAIT: Duration = Duration::from_secs(10);
/// The waiter a test expects to ask a clock to wake it between a claim's lock tries.
pub const CLAIM_PAUSE_WAITER: &str = "the claim's pause between lock tries";

/// A monotonic clock standing at the instant the test last moved it to, on a machine that has slept for as long as the test had it sleep, keeping every deadline a waiter asked it to wake at and waking each waiter once it reads that waiter's deadline.
#[derive(Clone)]
pub struct StandingClock {
    pub reading: Arc<tokio::sync::watch::Sender<tokio::time::Instant>>,
    pub slept: Arc<tokio::sync::watch::Sender<Duration>>,
    pub asked_deadlines: Arc<tokio::sync::watch::Sender<BTreeSet<tokio::time::Instant>>>,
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

    /// Moves the clock forward by the span, waking each waiter whose deadline it then reads.
    pub fn move_forward(&self, by: Duration) {
        self.reading
            .send_modify(|now| *now = now.checked_add(by).unwrap());
    }

    /// Waits until any waiter has asked the clock to wake it at the deadline, failing with the name of the waiter the test expects when none has within the wait.
    pub async fn asked_to_wake(&self, waiter: &str, deadline: tokio::time::Instant) {
        let mut asked_deadlines = self.asked_deadlines.subscribe();
        let asked = tokio::time::timeout(
            WAKE_ASKED_WAIT,
            asked_deadlines.wait_for(|asked| asked.contains(&deadline)),
        )
        .await;
        asked
            .unwrap_or_else(|_elapsed| {
                panic!("no wake asked of the clock for {waiter} within {WAKE_ASKED_WAIT:?}")
            })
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
