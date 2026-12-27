use std::collections::BTreeMap;

use estafette_trace::DROPPED_LINE_NAME;
use serde_json::Value;

/// The event a member records when it lets a connection through (spec/observability.md decision 9).
pub const CONNECTION_OPENED_EVENT: &str = "transport.connection_opened";
/// The event a member records when a connection it let through has ended (spec/observability.md decision 9).
pub const CONNECTION_CLOSED_EVENT: &str = "transport.connection_closed";
/// How the events begin that tell of a connection's paths, which a member writes only while it follows the connection.
const PATH_EVENT_PREFIX: &str = "transport.path_";
/// The fewest lost lines that can hide an id passing to another connection: the close of the one and the open of the next.
const FEWEST_LOST_LINES_THAT_HIDE_A_REUSE: u64 = 2;
/// The field of a dropped report saying how many lines the trace lost (spec/observability.md decision 12).
const LOST_COUNT_FIELD: &str = "count";
/// The field of an events line naming its event.
const EVENT_FIELD: &str = "event";
/// The field of an events line naming a connection.
pub const CONNECTION_FIELD: &str = "connection";

/// One connection of the lines given, in their order: the id its lines name, and how many connections had that id before it.
pub type ConnectionLife = (u64, usize);

/// What the lines read so far tell of the connections that had one id.
#[derive(Default)]
struct IdHistory {
    earlier_connections: usize,
    closed: bool,
    lines_lost_at_its_last_line: u64,
}

impl IdHistory {
    /// Whether a line of the event is of a later connection than the last line of this id.
    fn begins_another_connection(&self, event: &str, lines_lost: u64) -> bool {
        let lost_since_its_last_line = lines_lost.saturating_sub(self.lines_lost_at_its_last_line);
        let may_have_passed_on =
            self.closed || lost_since_its_last_line >= FEWEST_LOST_LINES_THAT_HIDE_A_REUSE;
        event == CONNECTION_OPENED_EVENT
            || (may_have_passed_on && event.starts_with(PATH_EVENT_PREFIX))
    }
}

/// The connection each of the lines given names, in their order, none for a line that names no connection.
pub fn connection_lives<Line>(
    lines: &[Line],
    value_of: for<'line> fn(&'line Line, &str) -> Option<&'line Value>,
) -> Vec<Option<ConnectionLife>> {
    let mut history_of_each_id: BTreeMap<u64, IdHistory> = BTreeMap::new();
    let mut lines_lost: u64 = 0;
    lines
        .iter()
        .map(|line| {
            let event = value_of(line, EVENT_FIELD)
                .and_then(Value::as_str)
                .unwrap_or_default();
            if event == DROPPED_LINE_NAME {
                let lost_here = value_of(line, LOST_COUNT_FIELD)
                    .and_then(Value::as_u64)
                    .expect("a dropped report says how many lines it lost");
                lines_lost = lines_lost.saturating_add(lost_here);
            }
            let connection = value_of(line, CONNECTION_FIELD)?.as_u64()?;
            let history = history_of_each_id
                .entry(connection)
                .and_modify(|history| {
                    if history.begins_another_connection(event, lines_lost) {
                        history.earlier_connections = history.earlier_connections.saturating_add(1);
                        history.closed = false;
                    }
                })
                .or_default();
            history.closed |= event == CONNECTION_CLOSED_EVENT;
            history.lines_lost_at_its_last_line = lines_lost;
            Some((connection, history.earlier_connections))
        })
        .collect()
}
