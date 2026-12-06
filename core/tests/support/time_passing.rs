use std::time::Duration;

use estafette_trace_reader::{TraceLine, WallMs};

use crate::member_events::{COUNTERS_EVENT, MemberEvents};

/// The longest a running node goes without a counters snapshot: one every 60 s, and one at each rebind, which starts the 60 s afresh (spec/observability.md decisions 9 and 13).
const SPEC_COUNTERS_INTERVAL: Duration = Duration::from_secs(60);
/// What a snapshot may lag its interval by on a loaded machine.
const SNAPSHOT_SLACK: Duration = Duration::from_secs(15);
/// The longest a running node takes, once a span of its time has passed, to record the counters snapshot that proves it.
pub const SNAPSHOT_PROVING_A_SPAN_WITHIN: Duration =
    SPEC_COUNTERS_INTERVAL.saturating_add(SNAPSHOT_SLACK);

/// The wall-clock reading a span after the one given.
pub fn wall_after(since: WallMs, span: Duration) -> WallMs {
    WallMs(
        since
            .0
            .saturating_add(u64::try_from(span.as_millis()).unwrap()),
    )
}

/// Waits until the member records a counters snapshot at least `span` after the wall-clock instant, the event its own time produces, proof that much of it passed.
#[track_caller]
pub fn wait_for_time_to_pass(events: &MemberEvents, since: WallMs, span: Duration) {
    let due = wall_after(since, span);
    let within = span.saturating_add(SNAPSHOT_PROVING_A_SPAN_WITHIN);
    events.wait_until(
        &format!("{COUNTERS_EVENT} at or after {due} ms"),
        within,
        |lines| {
            lines
                .iter()
                .any(|line| is_counters_snapshot_at_or_after(line, due))
                .then_some(())
        },
    );
}

/// Whether the events line is a counters snapshot written at or after the wall-clock instant.
pub fn is_counters_snapshot_at_or_after(line: &TraceLine, instant: WallMs) -> bool {
    line.event == COUNTERS_EVENT && line.wall_ms >= instant
}
