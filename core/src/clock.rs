use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use nix::sys::time::TimeSpec;
use nix::time::ClockId;
use tokio::task::unconstrained;
use tokio::time::{Instant, sleep_until};

/// The system's clock that runs on while the machine sleeps and that nobody can set, counting the ticks that the clock the runtime reads counts, which `CLOCK_MONOTONIC` of macOS does not.
#[cfg(target_os = "macos")]
const RUNS_ON_ASLEEP: ClockId = ClockId::from_raw(nix::libc::CLOCK_MONOTONIC_RAW);
/// The system's clock that the runtime reads, which stands while the machine sleeps.
#[cfg(target_os = "macos")]
const STANDS_ASLEEP: ClockId = ClockId::from_raw(nix::libc::CLOCK_UPTIME_RAW);
/// The system's clock that runs on while the machine sleeps and that nobody can set.
#[cfg(target_os = "linux")]
const RUNS_ON_ASLEEP: ClockId = ClockId::CLOCK_BOOTTIME;
/// The system's clock that the runtime reads, which stands while the machine sleeps.
#[cfg(target_os = "linux")]
const STANDS_ASLEEP: ClockId = ClockId::CLOCK_MONOTONIC;

/// The time between two looks at whether the machine has slept, while a deadline of the world's time is awaited.
const SLEEP_LOOK_INTERVAL: Duration = Duration::from_secs(1);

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

/// A clock for a wait that holds its thread, read for the instant now and paused on.
pub trait BlockingClock {
    /// The instant the clock reads now.
    fn now(&self) -> std::time::Instant;

    /// Holds the thread for the span.
    fn pause(&self, span: Duration);
}

/// A monotonic clock, read for the instant now and waited on until it reads a deadline.
pub trait MonotonicTime: Send + Sync {
    /// The instant the clock reads now.
    fn now(&self) -> Instant;

    /// Waits until the clock reads the deadline or a later instant.
    fn reached(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>>;

    /// How long the machine has slept, which the clock's readings miss.
    fn slept(&self) -> Duration;

    /// Waits until the world's time is at the deadline or later, a deadline passed in a sleep of the machine being told within a second of the wake.
    fn world_reached(&self, deadline: WorldInstant) -> Pin<Box<dyn Future<Output = ()> + Send>>;

    /// The world's instant now.
    fn world_now(&self) -> WorldInstant {
        WorldInstant::at(self.now(), self.slept())
    }
}

/// The runtime's own clock, read with the runtime's `Instant::now` and waited on with the runtime's timer, both of which miss the machine's sleeps; the world's time adds them. A wait on it ends in time beside work in the same task that always has more to do and leaves nothing of the task's budget.
pub struct RuntimeClock;

/// The system's monotonic clock, for a wait that holds its thread.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ThreadClock;

impl BlockingClock for ThreadClock {
    fn now(&self) -> std::time::Instant {
        std::time::Instant::now()
    }

    fn pause(&self, span: Duration) {
        std::thread::sleep(span);
    }
}

impl MonotonicTime for RuntimeClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn reached(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(unconstrained(sleep_until(deadline)))
    }

    fn slept(&self) -> Duration {
        slept_since_boot()
    }

    fn world_reached(&self, deadline: WorldInstant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(unconstrained(reached_over_sleeps(
            deadline,
            slept_since_boot,
        )))
    }
}

/// How long the machine has slept since it booted, none on a system that does not tell.
fn slept_since_boot() -> Duration {
    slept_by(RUNS_ON_ASLEEP.now(), STANDS_ASLEEP.now())
}

/// How long the machine has slept by a reading of the clock that runs on asleep and one of the clock that stands then, none where either is not told.
fn slept_by(runs_on: nix::Result<TimeSpec>, stands: nix::Result<TimeSpec>) -> Duration {
    match (runs_on, stands) {
        (Ok(runs_on), Ok(stands)) => Duration::from(runs_on).saturating_sub(Duration::from(stands)),
        (Err(_), _) | (_, Err(_)) => Duration::ZERO,
    }
}

/// Waits on the runtime's timer, for a deadline already past as well, until the world's time is at the deadline, reading every look interval how long the machine has slept, since a sleep stops the timer.
async fn reached_over_sleeps(deadline: WorldInstant, slept: impl Fn() -> Duration) {
    loop {
        let due = deadline.reading_after(slept());
        let next_look = later_by(Instant::now(), SLEEP_LOOK_INTERVAL);
        sleep_until(due.min(next_look)).await;
        if due <= next_look {
            return;
        }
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

/// Waits until the world's time is at the deadline, or forever when there is none.
pub(crate) async fn world_deadline_reached(
    clock: &dyn MonotonicTime,
    deadline: Option<WorldInstant>,
) {
    match deadline {
        Some(deadline) => clock.world_reached(deadline).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;
    use std::sync::Mutex;

    use nix::errno::Errno;

    use super::*;
    use crate::seeded_draws::Draws;
    use crate::test_waits::{OrFailTheTest, answered_within};

    const PAUSE_CASES: u64 = 64;
    const PAUSE_SPAN_STEP_MS: u64 = 7;
    const SLEEP_CASES: u64 = 500;
    const AWAITED_SPAN: Duration = Duration::from_secs(15);
    const AWAITED_SPAN_MS: NonZeroU64 = NonZeroU64::new(15_000).unwrap();
    const LONGEST_SLEEP_MS: NonZeroU64 = NonZeroU64::new(30_000).unwrap();
    /// How soon after a wake a silence is judged.
    const JUDGED_AFTER_A_WAKE_WITHIN: Duration = Duration::from_secs(1);
    /// The step of the runtime's timer, by which it may wake a waiter late.
    const TIMER_STEP: Duration = Duration::from_millis(1);

    #[tokio::test(start_paused = true)]
    async fn d46_an_instant_of_the_worlds_time_is_reached_within_a_second_of_the_wake_it_passed_before_and_not_before_it_came()
     {
        for case in 0..SLEEP_CASES {
            let mut draws = Draws::seeded(case);
            let began = Instant::now();
            let lid_closed = began + Duration::from_millis(draws.below(AWAITED_SPAN_MS));
            let slept_for = Duration::from_millis(draws.below(LONGEST_SLEEP_MS));
            let slept_at = |reading: Instant| {
                if reading >= lid_closed {
                    slept_for
                } else {
                    Duration::ZERO
                }
            };
            let deadline = WorldInstant::at(began + AWAITED_SPAN, Duration::ZERO);

            reached_over_sleeps(deadline, || slept_at(Instant::now())).await;

            let reached = Instant::now();
            let due = deadline.reading_after(slept_for).max(lid_closed);
            assert!(
                WorldInstant::at(reached, slept_at(reached)) >= deadline,
                "case {case}: reached too early"
            );
            assert!(
                reached <= due + JUDGED_AFTER_A_WAKE_WITHIN + TIMER_STEP,
                "case {case}: reached {:?} after it was due",
                reached - due
            );
        }
    }

    /// What the clock that stands asleep reads in a pair of readings.
    const AWAKE: Duration = Duration::from_secs(100);
    /// By how much a sleep has parted a pair of readings.
    const SLEPT: Duration = Duration::from_secs(30);
    /// The most by which two readings of the world's time taken one after the other may differ.
    const READ_TOGETHER_WITHIN: Duration = Duration::from_secs(10);

    #[test]
    fn d46_a_sleep_is_what_the_clock_that_runs_on_is_ahead_and_none_when_it_is_behind_or_unread() {
        let stands = Ok(TimeSpec::from(AWAKE));
        let runs_on = Ok(TimeSpec::from(AWAKE + SLEPT));

        assert_eq!(slept_by(runs_on, stands), SLEPT);
        assert_eq!(slept_by(stands, runs_on), Duration::ZERO);
        assert_eq!(slept_by(Err(Errno::EINVAL), stands), Duration::ZERO);
        assert_eq!(slept_by(runs_on, Err(Errno::EINVAL)), Duration::ZERO);
    }

    #[tokio::test]
    async fn d46_the_programs_own_clock_counts_every_sleep_this_machine_has_had_since_it_booted() {
        let stands = STANDS_ASLEEP.now();
        let runs_on = RUNS_ON_ASLEEP.now();
        assert!(runs_on.unwrap() >= stands.unwrap());
        let expected = WorldInstant::at(Instant::now(), slept_by(runs_on, stands));

        let told = RuntimeClock.world_now();
        assert!(
            told <= expected.later_by(READ_TOGETHER_WITHIN)
                && expected <= told.later_by(READ_TOGETHER_WITHIN),
            "the clock told {told:?} where the system's clocks give {expected:?}"
        );
        answered_within(
            READ_TOGETHER_WITHIN,
            "end of the wait for an instant the world's time has reached",
            RuntimeClock.world_reached(expected),
        )
        .await
        .or_fail_the_test();
    }

    /// How often work that is let go by nobody takes a turn before it gives up: far more turns than a task has at once.
    const TURNS_PAST_THE_DEADLINE: u32 = 100_000;

    /// Work that takes the clock past the instant and then always has more to do, as the reading of a stream that somebody floods, until it gives up.
    async fn always_ready_past(instant: Instant) {
        tokio::time::advance(instant.duration_since(Instant::now())).await;
        for _turn in 0..TURNS_PAST_THE_DEADLINE {
            tokio::task::consume_budget().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_deadline_of_either_time_ends_work_that_is_always_ready() {
        let clock = RuntimeClock;
        let deadline = later_by(clock.now(), AWAITED_SPAN);

        let ended = before_deadline(&clock, Some(deadline), always_ready_past(deadline)).await;
        let of_the_world = clock.world_now().later_by(AWAITED_SPAN);
        let past_it = later_by(clock.now(), AWAITED_SPAN + AWAITED_SPAN);
        let ended_by_the_worlds_time = tokio::select! {
            biased;
            () = always_ready_past(past_it) => Some(()),
            () = clock.world_reached(of_the_world) => None,
        };

        assert_eq!(ended, None);
        assert_eq!(ended_by_the_worlds_time, None);
    }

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

        fn slept(&self) -> Duration {
            Duration::ZERO
        }

        fn world_reached(
            &self,
            deadline: WorldInstant,
        ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            self.reached(deadline.reading_after(self.slept()))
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
