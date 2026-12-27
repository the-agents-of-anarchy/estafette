use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::time::{Instant, sleep_until};

/// Milliseconds in a second, the one conversion between the clocks' seconds and milliseconds.
pub(crate) const MILLIS_PER_SECOND: u64 = 1000;

/// An instant of the world's time, which runs on while the machine sleeps and which nobody can set, kept apart from the readings of a clock that a sleep stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct WorldInstant(Instant);

impl WorldInstant {
    /// The world's instant at the reading of a clock that has missed the sleeps given.
    pub(crate) fn at(reading: Instant, slept: Duration) -> Self {
        Self(later_by(reading, slept))
    }

    /// The instant a span after this one, or this one past the clock's range.
    pub(crate) fn later_by(self, span: Duration) -> Self {
        Self(later_by(self.0, span))
    }

    /// What a clock that has missed the sleeps given reads at this instant, when the machine sleeps no more until then.
    pub(crate) fn reading_after(self, slept: Duration) -> Instant {
        self.0.checked_sub(slept).unwrap_or(self.0)
    }
}

/// A monotonic clock, read for the instant now and waited on until it reads a deadline.
pub trait MonotonicTime: Send + Sync {
    /// The instant the clock reads now.
    fn now(&self) -> Instant;

    /// Waits until the clock reads the deadline or a later instant.
    fn reached(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>>;

    /// The world's instant now, which is the reading itself on a clock that has missed no sleep.
    fn world_now(&self) -> WorldInstant {
        WorldInstant::at(self.now(), Duration::ZERO)
    }

    /// Waits until the world's time is at the deadline or later, which a clock that misses the machine's sleeps tells within a second of the wake.
    fn world_reached(&self, deadline: WorldInstant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        self.reached(deadline.reading_after(Duration::ZERO))
    }
}

/// The runtime's own clock, read with the runtime's `Instant::now` and waited on with the runtime's timer.
pub struct RuntimeClock;

impl MonotonicTime for RuntimeClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn reached(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(sleep_until(deadline))
    }
}

/// The monotonic clock the composition root hands down.
pub type MonotonicClock = Arc<dyn MonotonicTime>;

/// The instant a span after `at`, or `at` itself past the clock's range.
pub(crate) fn later_by(at: Instant, span: Duration) -> Instant {
    at.checked_add(span).unwrap_or(at)
}

/// Waits until the clock reads the span past its reading now.
pub(crate) async fn paused_for(clock: &dyn MonotonicTime, span: Duration) {
    clock.reached(later_by(clock.now(), span)).await;
}

/// What the work ends with, or none once the clock reads the deadline first; work with no deadline is waited for whole.
pub(crate) async fn before_deadline<Ended>(
    clock: &dyn MonotonicTime,
    deadline: Option<Instant>,
    work: impl Future<Output = Ended>,
) -> Option<Ended> {
    let Some(deadline) = deadline else {
        return Some(work.await);
    };
    tokio::select! {
        biased;
        ended = work => Some(ended),
        () = clock.reached(deadline) => None,
    }
}

/// Waits until the clock reads the deadline, or forever when there is none.
pub(crate) async fn deadline_reached(clock: &dyn MonotonicTime, deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => clock.reached(deadline).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    const PAUSE_CASES: u64 = 64;
    const PAUSE_SPAN_STEP_MS: u64 = 7;

    /// A clock frozen at one instant that records the deadline it was asked to wake at and wakes at once.
    struct ClockRecordingTheDeadlineAsked {
        frozen_at: Instant,
        deadline_asked: Mutex<Option<Instant>>,
    }

    impl MonotonicTime for ClockRecordingTheDeadlineAsked {
        fn now(&self) -> Instant {
            self.frozen_at
        }

        fn reached(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            *self.deadline_asked.lock().unwrap() = Some(deadline);
            Box::pin(std::future::ready(()))
        }
    }

    #[tokio::test]
    async fn spec_3_14_a_pause_asks_the_handed_clock_to_wake_exactly_its_span_after_the_reading() {
        for case in 0..PAUSE_CASES {
            let clock = ClockRecordingTheDeadlineAsked {
                frozen_at: Instant::now(),
                deadline_asked: Mutex::new(None),
            };
            let span = Duration::from_millis(1 + case * PAUSE_SPAN_STEP_MS);

            paused_for(&clock, span).await;

            assert_eq!(
                *clock.deadline_asked.lock().unwrap(),
                Some(later_by(clock.frozen_at, span)),
                "case {case}"
            );
        }
    }
}
