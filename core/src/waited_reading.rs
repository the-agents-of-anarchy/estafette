//! How long a call waits for a file that a disk holds up, and what it then says.

use std::time::Duration;

use crate::clock::{MonotonicTime, before_deadline, later_by};

/// The longest a join, a start or the call of a tool waits for a file to be read.
const READING_ENDS_WITHIN: Duration = Duration::from_secs(5);

/// What the reading ends with, or none where the clock reads the end of the wait first.
pub async fn read_in_time<Read>(
    clock: &dyn MonotonicTime,
    reading: impl Future<Output = Read>,
) -> Option<Read> {
    let deadline = later_by(clock.now(), READING_ENDS_WITHIN);
    before_deadline(clock, Some(deadline), reading).await
}

/// The cause told of a file that was not read in time.
pub fn not_read_in_time() -> String {
    format!(
        "it was not read within {} seconds",
        READING_ENDS_WITHIN.as_secs()
    )
}
