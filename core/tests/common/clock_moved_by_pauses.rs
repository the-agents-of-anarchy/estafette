//! A clock for a wait that holds its thread, moved by the pauses of that wait.

use std::cell::Cell;
use std::time::{Duration, Instant};

use super::BlockingClock;

/// How long a command waits in all for a network's file that another program holds.
pub const SPEC_COMMAND_WAIT: Duration = Duration::from_millis(1000);
/// How many times a command's wait a test's clock may pause before the wait counts as endless.
const WAITS_A_TEST_ALLOWS: u32 = 2;

/// A clock that stands until a wait pauses on it, moving by each pause and then doing what the test ordered, and failing a wait that pauses past twice a command's.
pub struct ClockMovedByPauses<'a> {
    began: Instant,
    pub paused: Cell<Duration>,
    at_each_pause: &'a dyn Fn(),
}

impl<'a> ClockMovedByPauses<'a> {
    /// The clock that does the given act after each pause.
    pub fn doing(at_each_pause: &'a dyn Fn()) -> Self {
        Self {
            began: Instant::now(),
            paused: Cell::new(Duration::ZERO),
            at_each_pause,
        }
    }
}

impl BlockingClock for ClockMovedByPauses<'_> {
    fn now(&self) -> Instant {
        self.began.checked_add(self.paused.get()).unwrap()
    }

    fn pause(&self, span: Duration) {
        self.paused.set(self.paused.get().saturating_add(span));
        assert!(
            self.paused.get() <= SPEC_COMMAND_WAIT.saturating_mul(WAITS_A_TEST_ALLOWS),
            "a wait for a network's file did not end"
        );
        (self.at_each_pause)();
    }
}
