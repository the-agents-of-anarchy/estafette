use std::fmt;
use std::time::Duration;

use estafette_trace_reader::{TraceLine, WallMs};
use serde_json::Value;

use crate::connection_lives::{CONNECTION_FIELD, connection_lives};
use crate::events_lines::{
    ACKNOWLEDGED_OUTCOME, KIND_FIELD, MESSAGE_FIELD, MESSAGE_KIND, REQUEST_SENT_EVENT,
    is_acknowledged_request_of_kind,
};
use crate::member_events::MemberEvents;

/// How long a member may take to record the addition of the added host's relay to its relay map after the host's first record: chosen, not measured, so only a line never written fails the wait and a late one fails by its stamp.
const RELAY_MAP_EDIT_WAIT: Duration = Duration::from_secs(30);
/// How long a member may take to write the line of a Message it served or sent, which its test already holds the answer of: chosen, not measured.
const SERVED_MESSAGE_LINE_WAIT: Duration = Duration::from_secs(10);
/// How long reading a member's events files once may take, the first look finding them: chosen, not measured.
const EVENTS_READ_WAIT: Duration = Duration::from_secs(10);

/// The event a member records when the relay map it dials through gains or loses a relay (spec/observability.md decision 9).
const RELAY_MAP_EDITED_EVENT: &str = "transport.relay_map_edited";
/// The event a member records when a path of a connection is selected (spec/observability.md decision 9).
const PATH_SELECTED_EVENT: &str = "transport.path_selected";
/// The event a member records when the path events of a connection arrived faster than they were read.
const PATH_EVENTS_MISSED_EVENT: &str = "transport.path_events_missed";
/// The event a member records when it rebinds its endpoint.
const REBINDING_EVENT: &str = "transport.rebinding";
/// The event a member records for each direct request it serves.
const REQUEST_SERVED_EVENT: &str = "direct.request_served";

/// The field of a relay map edit naming the edit.
const EDIT_FIELD: &str = "edit";
/// The field of a relay map edit naming the known host the relay belongs to.
const HOST_FIELD: &str = "host";
/// How the events file words an edit that adds a relay.
const ADDED_EDIT: &str = "added";
/// How the events file words a location that is a relay.
const RELAY_KIND: &str = "relay";
/// What a sentence says in place of the connection a line holds none of.
const NO_CONNECTION_NAMED: &str = "no connection";
/// What a sentence says in place of the kind a path line holds none of.
const NO_KIND_NAMED: &str = "no kind";

/// Why a member's line adding a host's relay is not the line spec 3.15 test 22 asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum RelayAddedRefusal {
    /// The trace lost lines before the line adding the relay, so it may not be the first.
    TraceLostLinesBeforeIt { host: String },
    /// The line is stamped before the instant the test started the host, so it is not of the host's record.
    AddedBeforeTheHostStarted {
        host: String,
        added: WallMs,
        host_started: WallMs,
    },
    /// The line is stamped later than the bound after the host's first record.
    AddedAfterTheBound {
        host: String,
        added: WallMs,
        first_record: WallMs,
        within: Duration,
    },
}

/// The line of a member's events that records one Message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageLine {
    /// The member served the Message.
    Served { message: String },
    /// The member sent the Message and its recipient acknowledged it.
    Acknowledged { message: String },
}

impl MessageLine {
    /// The position of the first line of the member's events that records this Message.
    fn position_in(&self, lines: &[TraceLine]) -> Option<usize> {
        lines.iter().position(|line| self.is_recorded_by(line))
    }

    /// Whether the events line records this Message.
    fn is_recorded_by(&self, line: &TraceLine) -> bool {
        match self {
            Self::Served { message } => {
                line.event == REQUEST_SERVED_EVENT
                    && line.value(KIND_FIELD) == Some(&Value::from(MESSAGE_KIND))
                    && line.value(MESSAGE_FIELD) == Some(&Value::from(message.as_str()))
            }
            Self::Acknowledged { message } => {
                is_acknowledged_request_of_kind(line, MESSAGE_KIND)
                    && line.value(MESSAGE_FIELD) == Some(&Value::from(message.as_str()))
            }
        }
    }
}

impl fmt::Display for MessageLine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Served { message } => {
                write!(
                    formatter,
                    "{REQUEST_SERVED_EVENT} of the {MESSAGE_KIND} {message}"
                )
            }
            Self::Acknowledged { message } => write!(
                formatter,
                "{REQUEST_SENT_EVENT} of the {MESSAGE_KIND} {message} {ACKNOWLEDGED_OUTCOME}"
            ),
        }
    }
}

/// Why the paths selected for the connection of a Message's line are not all relay paths as spec 3.15 test 3 asks.
#[derive(Debug, PartialEq, Eq)]
pub enum RelayPathRefusal {
    /// The trace lost lines before the Message's line, so its selected paths are not all known.
    TraceLostLinesBeforeIt {
        line: MessageLine,
        connection: Option<Value>,
    },
    /// Path events of the connection were lost before the Message's line, so its selected paths are not all known.
    PathEventsLost {
        line: MessageLine,
        connection: Option<Value>,
    },
    /// No path was selected for the connection before the Message's line.
    NoPathSelected {
        line: MessageLine,
        connection: Option<Value>,
    },
    /// A path selected for the connection before the Message's line is not a relay path.
    NotEveryPathIsRelay {
        line: MessageLine,
        connection: Option<Value>,
        selected_kinds: Vec<Option<String>>,
    },
}

/// What a member's events files tell of its rebinds, for a member that rebound or whose trace lost lines that could have told.
#[derive(Debug, PartialEq, Eq)]
pub enum MemberRebindFinding {
    /// The member recorded rebinding lines.
    Rebound { member: String, rebinds: usize },
    /// The trace lost lines, so its rebinding lines are not all known; `rebinds_known` of them were read.
    TraceLostLines {
        member: String,
        rebinds_known: usize,
    },
}

impl fmt::Display for RelayAddedRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TraceLostLinesBeforeIt { host } => write!(
                formatter,
                "lines of the trace holding the relay of host {host} were lost before the line adding it, so it may not be the first"
            ),
            Self::AddedBeforeTheHostStarted {
                host,
                added,
                host_started,
            } => write!(
                formatter,
                "the relay of host {host} was added to the relay map at {added} ms, {} ms before the test started the host at {host_started} ms, so that line is not of the host's record",
                host_started.milliseconds_after(*added)
            ),
            Self::AddedAfterTheBound {
                host,
                added,
                first_record,
                within,
            } => write!(
                formatter,
                "the relay of host {host} was added to the relay map at {added} ms, {} ms after the host's first record at {first_record} ms, beyond {within:?}",
                added.milliseconds_after(*first_record)
            ),
        }
    }
}

impl fmt::Display for RelayPathRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TraceLostLinesBeforeIt { line, connection } => write!(
                formatter,
                "lines of the trace holding {} were lost before the {line}, so its selected paths are not all known",
                connection_named(connection.as_ref())
            ),
            Self::PathEventsLost { line, connection } => write!(
                formatter,
                "path events of {} were lost before the {line}, so its selected paths are not all known",
                connection_named(connection.as_ref())
            ),
            Self::NoPathSelected { line, connection } => write!(
                formatter,
                "no {PATH_SELECTED_EVENT} for {} before the {line}",
                connection_named(connection.as_ref())
            ),
            Self::NotEveryPathIsRelay {
                line,
                connection,
                selected_kinds,
            } => write!(
                formatter,
                "paths selected for {} before the {line} were of kinds {}; each must be a relay path",
                connection_named(connection.as_ref()),
                kinds_named(selected_kinds)
            ),
        }
    }
}

/// How a sentence names the connection a line holds: its value as the events file writes it, or that the line names none.
fn connection_named(connection: Option<&Value>) -> String {
    connection.map_or_else(
        || NO_CONNECTION_NAMED.to_owned(),
        |connection| format!("connection {connection}"),
    )
}

/// How a sentence names the kinds of the paths selected, each as the events file writes it or as naming none.
fn kinds_named(kinds: &[Option<String>]) -> String {
    kinds
        .iter()
        .map(|kind| kind.as_deref().unwrap_or(NO_KIND_NAMED))
        .collect::<Vec<_>>()
        .join(", ")
}

impl fmt::Display for MemberRebindFinding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rebound { member, rebinds } => {
                write!(
                    formatter,
                    "{member} recorded {rebinds} {REBINDING_EVENT} lines"
                )
            }
            Self::TraceLostLines {
                member,
                rebinds_known,
            } => write!(
                formatter,
                "{member}'s trace lost lines, so its {REBINDING_EVENT} lines are not all known ({rebinds_known} read)"
            ),
        }
    }
}

/// Every member that rebound or lost lines in a run where no host was killed and none may rebind.
#[derive(Debug, PartialEq, Eq)]
pub struct MembersRebound(Vec<MemberRebindFinding>);

impl fmt::Display for MembersRebound {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let findings: Vec<String> = self.0.iter().map(ToString::to_string).collect();
        write!(
            formatter,
            "spec 3.15 test 24 runs three members with no host killed and none may rebind: {}",
            findings.join("; ")
        )
    }
}

/// Waits for the member's own line adding the relay of the host to its relay map, and requires its stamp to lie neither before the instant the test started the host nor more than `within` after the host's first record, all read on one machine's clock (spec 3.15 test 22).
///
/// # Errors
///
/// Returns the [`RelayAddedRefusal`] naming why the line adding the relay does not stand.
#[track_caller]
pub fn relay_added_within(
    events: &MemberEvents,
    host: &str,
    host_started: WallMs,
    first_record: WallMs,
    within: Duration,
) -> Result<(), RelayAddedRefusal> {
    events.wait_until(
        &format!("{RELAY_MAP_EDITED_EVENT} {ADDED_EDIT} of the relay of host {host}"),
        RELAY_MAP_EDIT_WAIT,
        |lines| relay_added_verdict(&lines, host, host_started, first_record, within),
    )
}

/// Waits for the member's own line recording that it served the Message, and requires every path selected for that Message's connection before the line to be a relay path, at least one having been selected (spec 3.15 test 3).
///
/// # Errors
///
/// Returns the [`RelayPathRefusal`] naming why the selected paths are not all relay paths.
#[track_caller]
pub fn message_rode_a_relay_path(
    events: &MemberEvents,
    message: &str,
) -> Result<(), RelayPathRefusal> {
    relay_path_of_the_line_awaited(
        events,
        &MessageLine::Served {
            message: message.to_owned(),
        },
    )
}

/// Waits for the sender's own line recording that the Message was acknowledged, and requires every path selected for the connection that carried it before the line to be a relay path, at least one having been selected (spec 3.15 test 3).
///
/// # Errors
///
/// Returns the [`RelayPathRefusal`] naming why the selected paths are not all relay paths.
#[track_caller]
pub fn acknowledged_message_rode_a_relay_path(
    events: &MemberEvents,
    message: &str,
) -> Result<(), RelayPathRefusal> {
    relay_path_of_the_line_awaited(
        events,
        &MessageLine::Acknowledged {
            message: message.to_owned(),
        },
    )
}

/// Reads each member's events files once and requires none to hold a rebinding line, naming each member that does or whose files hold a report of lines lost (spec 3.15 test 24).
///
/// # Errors
///
/// Returns [`MembersRebound`] holding each member's [`MemberRebindFinding`] when any member rebound or lost lines.
#[track_caller]
pub fn no_member_rebound<'member>(
    members: impl IntoIterator<Item = (&'member str, &'member MemberEvents)>,
) -> Result<(), MembersRebound> {
    let findings: Vec<MemberRebindFinding> = members
        .into_iter()
        .filter_map(|(member, events)| {
            let lines = events.wait_until("its events files, read once", EVENTS_READ_WAIT, Some);
            rebind_finding_of(member, &lines)
        })
        .collect();
    if findings.is_empty() {
        Ok(())
    } else {
        Err(MembersRebound(findings))
    }
}

/// The position and the line of the first line adding the relay of the host to the member's relay map.
fn first_relay_added_position_for<'line>(
    lines: &'line [TraceLine],
    host: &str,
) -> Option<(usize, &'line TraceLine)> {
    lines.iter().enumerate().find(|(_position, line)| {
        line.event == RELAY_MAP_EDITED_EVENT
            && line.value(EDIT_FIELD) == Some(&Value::from(ADDED_EDIT))
            && line.value(HOST_FIELD) == Some(&Value::from(host))
    })
}

/// The verdict on the first line adding the host's relay, stamped no earlier than the host's start and no later than `within` after the first record, refusing with what was found when it is not or when the trace lost lines before it; none while no line adds the relay.
fn relay_added_verdict(
    lines: &[TraceLine],
    host: &str,
    host_started: WallMs,
    first_record: WallMs,
    within: Duration,
) -> Option<Result<(), RelayAddedRefusal>> {
    let (position, added) = first_relay_added_position_for(lines, host)?;
    let host = host.to_owned();
    let added = added.wall_ms;
    let verdict = if lines
        .iter()
        .take(position)
        .any(TraceLine::is_dropped_report)
    {
        Err(RelayAddedRefusal::TraceLostLinesBeforeIt { host })
    } else if added < host_started {
        Err(RelayAddedRefusal::AddedBeforeTheHostStarted {
            host,
            added,
            host_started,
        })
    } else if Duration::from_millis(added.milliseconds_after(first_record)) > within {
        Err(RelayAddedRefusal::AddedAfterTheBound {
            host,
            added,
            first_record,
            within,
        })
    } else {
        Ok(())
    };
    Some(verdict)
}

/// Waits for the member's own line, and judges the paths selected for the connection it names.
#[track_caller]
fn relay_path_of_the_line_awaited(
    events: &MemberEvents,
    line: &MessageLine,
) -> Result<(), RelayPathRefusal> {
    events.wait_until(&line.to_string(), SERVED_MESSAGE_LINE_WAIT, |lines| {
        line.position_in(&lines)
            .map(|position| relay_paths_before(&lines, position, line))
    })
}

/// Whether every path selected for the connection the line at the position names, before that line and apart from an earlier connection of its id, is a relay path, refusing when none was selected, one was not a relay path, or lines or path events of the connection were lost.
fn relay_paths_before(
    lines: &[TraceLine],
    position: usize,
    line: &MessageLine,
) -> Result<(), RelayPathRefusal> {
    let (before, from) = lines.split_at(position);
    let connection = from
        .first()
        .and_then(|anchor| anchor.value(CONNECTION_FIELD));
    let life_of_each_line = connection_lives(lines, TraceLine::value);
    let anchor_life = life_of_each_line.get(position).copied().flatten();
    let of_the_connection = |event: &'static str| {
        before
            .iter()
            .zip(&life_of_each_line)
            .filter(move |(candidate, its_life)| {
                candidate.event == event && **its_life == anchor_life
            })
            .map(|(candidate, _)| candidate)
    };
    if before.iter().any(TraceLine::is_dropped_report) {
        return Err(RelayPathRefusal::TraceLostLinesBeforeIt {
            line: line.clone(),
            connection: connection.cloned(),
        });
    }
    if of_the_connection(PATH_EVENTS_MISSED_EVENT).next().is_some() {
        return Err(RelayPathRefusal::PathEventsLost {
            line: line.clone(),
            connection: connection.cloned(),
        });
    }
    let selected_kinds: Vec<Option<String>> = of_the_connection(PATH_SELECTED_EVENT)
        .map(|selected| {
            selected
                .value(KIND_FIELD)
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    if selected_kinds.is_empty() {
        return Err(RelayPathRefusal::NoPathSelected {
            line: line.clone(),
            connection: connection.cloned(),
        });
    }
    if selected_kinds
        .iter()
        .any(|kind| kind.as_deref() != Some(RELAY_KIND))
    {
        return Err(RelayPathRefusal::NotEveryPathIsRelay {
            line: line.clone(),
            connection: connection.cloned(),
            selected_kinds,
        });
    }
    Ok(())
}

/// What the member's lines tell of its rebinds, none when it did not rebind and lost no lines.
fn rebind_finding_of(member: &str, lines: &[TraceLine]) -> Option<MemberRebindFinding> {
    let member = member.to_owned();
    let rebinds = rebinding_lines_in(lines);
    if lines.iter().any(TraceLine::is_dropped_report) {
        Some(MemberRebindFinding::TraceLostLines {
            member,
            rebinds_known: rebinds,
        })
    } else if rebinds == 0 {
        None
    } else {
        Some(MemberRebindFinding::Rebound { member, rebinds })
    }
}

/// How many lines record a rebind of the member's endpoint.
fn rebinding_lines_in(lines: &[TraceLine]) -> usize {
    lines
        .iter()
        .filter(|line| line.event == REBINDING_EVENT)
        .count()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use estafette_trace::DROPPED_LINE_NAME;
    use serde_json::Value;

    use super::{
        MemberRebindFinding, MembersRebound, MessageLine, RelayAddedRefusal, RelayPathRefusal,
        acknowledged_message_rode_a_relay_path, message_rode_a_relay_path, no_member_rebound,
        relay_added_verdict, relay_added_within,
    };
    use crate::connection_lives::{CONNECTION_CLOSED_EVENT, CONNECTION_OPENED_EVENT};
    use crate::member_events::MemberEvents;
    use crate::this_process_directory::fresh_directory_of_this_process_in;
    use estafette_trace_reader::{TraceLine, WallMs, WritingProcess, parse_trace_lines};

    const ADDED_HOST: &str = "a1b2c3d4e5";
    const OTHER_HOST: &str = "f6e5d4c3b2";
    const MESSAGE: &str = "0000018c7f3a1e5b";
    const SERVING_CONNECTION: u64 = 7;
    const OTHER_CONNECTION: u64 = 9;
    const WITHIN: Duration = Duration::from_millis(1000);
    const FIRST_RECORD_WALL_MS: u64 = 1_794_524_400_000;
    const HOST_STARTED_WALL_MS: u64 = FIRST_RECORD_WALL_MS - 3000;
    const WALL_MS_OF_LINE_ZERO: u64 = 1_794_524_353_720;
    const EVENTS_FILE_NAME: &str = "20261112T225914Z-6c935f82c118f7b3-estafette.events.jsonl";
    const AMY: &str = "amyhzqv";
    const BOB: &str = "bobxkwt";
    const CID: &str = "cidpmrf";

    /// An events line of the member at the wall-clock stamp, with the fields given after the event's name.
    fn line_at(wall_ms: u64, event: &str, fields: &str) -> String {
        format!(
            r#"{{"v":2,"run":"6c935f82c118f7b3","n":0,"mono_ms":0,"wall_ms":{wall_ms},"node":"8f43abc249","event":"{event}"{fields}}}"#
        )
    }

    /// An events line stamped by its place in the file, which orders it before the lines after it.
    fn line(n: u64, event: &str, fields: &str) -> String {
        line_at(WALL_MS_OF_LINE_ZERO.saturating_add(n), event, fields)
    }

    /// The line a member writes when its relay map gains or loses the relay of a known host, at the stamp.
    fn relay_map_edit_at(wall_ms: u64, edit: &str, host: &str) -> String {
        line_at(
            wall_ms,
            "transport.relay_map_edited",
            &format!(
                r#","edit":"{edit}","host":"{host}","kind":"relay","port":443,"location":"3f9a""#
            ),
        )
    }

    /// The line a member writes when a path of the connection is selected, leading to a location of the kind.
    fn path_selected(n: u64, connection: u64, kind: &str) -> String {
        line(
            n,
            "transport.path_selected",
            &format!(
                r#","connection":{connection},"path":"0","kind":"{kind}","location":"3f9a","rtt_ms":12"#
            ),
        )
    }

    /// The line a member writes when it lets the connection through.
    fn connection_opened(n: u64, connection: u64) -> String {
        line(
            n,
            CONNECTION_OPENED_EVENT,
            &format!(r#","connection":{connection}"#),
        )
    }

    /// The line a member writes when the connection has closed.
    fn connection_closed(n: u64, connection: u64) -> String {
        line(
            n,
            CONNECTION_CLOSED_EVENT,
            &format!(r#","connection":{connection}"#),
        )
    }

    /// The line a member writes when it served the Message on the connection.
    fn message_served(n: u64, message: &str, connection: u64) -> String {
        line(
            n,
            "direct.request_served",
            &format!(
                r#","kind":"message","message":"{message}","peer":"8f43abc249","connection":{connection},"outcome":"answered","elapsed_ms":3"#
            ),
        )
    }

    /// The trace lines of the text lines given.
    fn parsed(lines: &[String]) -> Vec<TraceLine> {
        let text = format!("{}\n", lines.join("\n"));
        parse_trace_lines(text.as_bytes(), WritingProcess::Ended).unwrap()
    }

    /// A member's events reader over a fresh directory named for the test, holding one events file of the lines given.
    fn events_holding(test: &str, lines: &[String]) -> (MemberEvents, PathBuf) {
        let traces = fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            &format!("member-transport-events-{test}"),
        )
        .unwrap();
        fs::write(
            traces.join(EVENTS_FILE_NAME),
            format!("{}\n", lines.join("\n")),
        )
        .unwrap();
        (MemberEvents::new(test, &traces), traces)
    }

    fn remove_traces(traces: &Path) {
        fs::remove_dir_all(traces).unwrap();
    }

    fn relay_added_for_the_added_host(lines: &[String]) -> Option<Result<(), RelayAddedRefusal>> {
        relay_added_verdict(
            &parsed(lines),
            ADDED_HOST,
            WallMs(HOST_STARTED_WALL_MS),
            WallMs(FIRST_RECORD_WALL_MS),
            WITHIN,
        )
    }

    /// The refusal for a line adding the added host's relay stamped at the wall-clock stamp, after the bound.
    fn added_after_the_bound(wall_ms: u64) -> RelayAddedRefusal {
        RelayAddedRefusal::AddedAfterTheBound {
            host: ADDED_HOST.to_owned(),
            added: WallMs(wall_ms),
            first_record: WallMs(FIRST_RECORD_WALL_MS),
            within: WITHIN,
        }
    }

    /// The refusal for a line adding the added host's relay stamped at the wall-clock stamp, before the host started.
    fn added_before_the_host_started(wall_ms: u64) -> RelayAddedRefusal {
        RelayAddedRefusal::AddedBeforeTheHostStarted {
            host: ADDED_HOST.to_owned(),
            added: WallMs(wall_ms),
            host_started: WallMs(HOST_STARTED_WALL_MS),
        }
    }

    fn served_line() -> MessageLine {
        MessageLine::Served {
            message: MESSAGE.to_owned(),
        }
    }

    fn acknowledged_line() -> MessageLine {
        MessageLine::Acknowledged {
            message: MESSAGE.to_owned(),
        }
    }

    /// The connection the Message was served or sent on, as a path line names it.
    fn serving_connection() -> Value {
        Value::from(SERVING_CONNECTION)
    }

    /// The refusal for a connection whose selected paths, in order, are of the kinds, one of them no relay.
    fn not_every_path_is_relay(line: MessageLine, kinds: &[&str]) -> RelayPathRefusal {
        RelayPathRefusal::NotEveryPathIsRelay {
            line,
            connection: Some(serving_connection()),
            selected_kinds: kinds.iter().map(|kind| Some((*kind).to_owned())).collect(),
        }
    }

    fn path_verdict_of(test: &str, lines: &[String]) -> Result<(), RelayPathRefusal> {
        let (events, traces) = events_holding(test, lines);
        let verdict = message_rode_a_relay_path(&events, MESSAGE);
        remove_traces(&traces);
        verdict
    }

    fn rebind_verdict_of(
        test: &str,
        members: &[(&str, Vec<String>)],
    ) -> Result<(), MembersRebound> {
        let held: Vec<(&str, MemberEvents, PathBuf)> = members
            .iter()
            .map(|(member, lines)| {
                let (events, traces) = events_holding(&format!("{test}-{member}"), lines);
                (*member, events, traces)
            })
            .collect();
        let verdict = no_member_rebound(held.iter().map(|(member, events, _)| (*member, events)));
        for (_member, _events, traces) in &held {
            remove_traces(traces);
        }
        verdict
    }

    /// Proves the judge of spec 3.15 test 22.
    #[test]
    fn lab_support_a_line_adding_the_added_hosts_relay_inside_the_bound_passes() {
        let inside = relay_map_edit_at(FIRST_RECORD_WALL_MS + 400, "added", ADDED_HOST);

        assert_eq!(
            relay_added_within_of("inside-the-bound", &[inside],),
            Ok(())
        );
    }

    /// Proves the judge of spec 3.15 test 22.
    #[test]
    fn lab_support_a_line_adding_the_relay_exactly_1000_ms_after_the_first_record_passes() {
        let at_the_bound = relay_map_edit_at(FIRST_RECORD_WALL_MS + 1000, "added", ADDED_HOST);

        assert_eq!(
            relay_added_within_of("exactly-at-the-bound", &[at_the_bound],),
            Ok(())
        );
    }

    /// Proves the judge of spec 3.15 test 22.
    #[test]
    fn lab_support_a_line_adding_the_relay_1001_ms_after_the_first_record_is_refused_as_late() {
        let outside = relay_map_edit_at(FIRST_RECORD_WALL_MS + 1001, "added", ADDED_HOST);

        assert_eq!(
            relay_added_within_of("one-past-the-bound", &[outside],),
            Err(added_after_the_bound(FIRST_RECORD_WALL_MS + 1001))
        );
    }

    /// Proves the judge of spec 3.15 test 22.
    #[test]
    fn lab_support_a_line_adding_the_relay_of_another_host_is_no_line_adding_the_added_hosts() {
        let another_host = relay_map_edit_at(FIRST_RECORD_WALL_MS + 100, "added", OTHER_HOST);

        assert_eq!(relay_added_for_the_added_host(&[another_host]), None);
    }

    /// Proves the judge of spec 3.15 test 22.
    #[test]
    fn lab_support_a_line_removing_the_added_hosts_relay_is_no_line_adding_it() {
        let removal = relay_map_edit_at(FIRST_RECORD_WALL_MS + 100, "removed", ADDED_HOST);

        assert_eq!(relay_added_for_the_added_host(&[removal]), None);
    }

    /// Proves the judge of spec 3.15 test 22.
    #[test]
    fn lab_support_the_first_line_adding_the_relay_decides_so_a_later_line_does_not_pass_a_late_first()
     {
        let late = relay_map_edit_at(FIRST_RECORD_WALL_MS + 5000, "added", ADDED_HOST);
        let stamped_inside = relay_map_edit_at(FIRST_RECORD_WALL_MS + 100, "added", ADDED_HOST);

        assert_eq!(
            relay_added_within_of("late-first", &[late, stamped_inside],),
            Err(added_after_the_bound(FIRST_RECORD_WALL_MS + 5000))
        );
    }

    /// Proves the judge of spec 3.15 test 22.
    #[test]
    fn lab_support_a_line_adding_the_relay_before_the_test_started_the_host_is_refused_as_early() {
        let before_the_start = relay_map_edit_at(HOST_STARTED_WALL_MS - 1, "added", ADDED_HOST);

        assert_eq!(
            relay_added_within_of("before-the-start", &[before_the_start],),
            Err(added_before_the_host_started(HOST_STARTED_WALL_MS - 1))
        );
    }

    /// Proves the judge of spec 3.15 test 22.
    #[test]
    fn lab_support_a_line_adding_the_relay_at_the_instant_the_test_started_the_host_passes() {
        let at_the_start = relay_map_edit_at(HOST_STARTED_WALL_MS, "added", ADDED_HOST);

        assert_eq!(
            relay_added_within_of("at-the-start", &[at_the_start],),
            Ok(())
        );
    }

    /// Proves the judge of spec 3.15 test 22.
    #[test]
    fn lab_support_the_first_line_adding_the_relay_decides_so_a_later_one_after_the_start_does_not_pass_an_early_first()
     {
        let before_the_start = relay_map_edit_at(HOST_STARTED_WALL_MS - 500, "added", ADDED_HOST);
        let after_the_start = relay_map_edit_at(FIRST_RECORD_WALL_MS + 100, "added", ADDED_HOST);

        assert_eq!(
            relay_added_within_of("early-first", &[before_the_start, after_the_start],),
            Err(added_before_the_host_started(HOST_STARTED_WALL_MS - 500))
        );
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_connection_whose_selected_path_is_a_relay_path_alone_passes() {
        let verdict = path_verdict_of(
            "relay-alone",
            &[
                path_selected(1, SERVING_CONNECTION, "relay"),
                message_served(2, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(verdict, Ok(()));
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_direct_path_selected_for_the_connection_before_the_send_was_served_is_refused()
    {
        let verdict = path_verdict_of(
            "direct-selected",
            &[
                path_selected(1, SERVING_CONNECTION, "relay"),
                path_selected(2, SERVING_CONNECTION, "direct"),
                message_served(3, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(
            verdict,
            Err(not_every_path_is_relay(served_line(), &["relay", "direct"]))
        );
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_direct_path_selected_after_the_send_was_served_does_not_refuse_it() {
        let verdict = path_verdict_of(
            "direct-after",
            &[
                path_selected(1, SERVING_CONNECTION, "relay"),
                message_served(2, MESSAGE, SERVING_CONNECTION),
                path_selected(3, SERVING_CONNECTION, "direct"),
            ],
        );

        assert_eq!(verdict, Ok(()));
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_direct_path_of_another_connection_does_not_refuse_the_send() {
        let verdict = path_verdict_of(
            "other-connection",
            &[
                path_selected(1, OTHER_CONNECTION, "direct"),
                path_selected(2, SERVING_CONNECTION, "relay"),
                message_served(3, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(verdict, Ok(()));
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_direct_path_of_an_earlier_connection_under_the_same_id_does_not_refuse_the_send()
     {
        let verdict = path_verdict_of(
            "earlier-direct",
            &[
                connection_opened(1, SERVING_CONNECTION),
                path_selected(2, SERVING_CONNECTION, "direct"),
                connection_closed(3, SERVING_CONNECTION),
                connection_opened(4, SERVING_CONNECTION),
                path_selected(5, SERVING_CONNECTION, "relay"),
                message_served(6, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(verdict, Ok(()));
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_relay_path_of_an_earlier_connection_under_the_same_id_does_not_pass_one_with_none()
     {
        let verdict = path_verdict_of(
            "earlier-relay",
            &[
                connection_opened(1, SERVING_CONNECTION),
                path_selected(2, SERVING_CONNECTION, "relay"),
                connection_closed(3, SERVING_CONNECTION),
                connection_opened(4, SERVING_CONNECTION),
                message_served(5, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(
            verdict,
            Err(RelayPathRefusal::NoPathSelected {
                line: served_line(),
                connection: Some(serving_connection()),
            })
        );
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_direct_path_of_a_second_connection_under_the_same_id_refuses_the_send() {
        let verdict = path_verdict_of(
            "second-direct",
            &[
                connection_opened(1, SERVING_CONNECTION),
                connection_closed(2, SERVING_CONNECTION),
                connection_opened(3, SERVING_CONNECTION),
                path_selected(4, SERVING_CONNECTION, "direct"),
                path_selected(5, SERVING_CONNECTION, "relay"),
                message_served(6, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(
            verdict,
            Err(not_every_path_is_relay(served_line(), &["direct", "relay"]))
        );
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_send_recorded_as_served_after_its_connection_closed_is_judged_by_its_paths() {
        let verdict = path_verdict_of(
            "served-after-close",
            &[
                connection_opened(1, SERVING_CONNECTION),
                path_selected(2, SERVING_CONNECTION, "relay"),
                connection_closed(3, SERVING_CONNECTION),
                message_served(4, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(verdict, Ok(()));
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_connection_with_no_selected_path_recorded_is_refused_rather_than_passed() {
        let verdict = path_verdict_of(
            "none-selected",
            &[
                path_selected(1, OTHER_CONNECTION, "relay"),
                message_served(2, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(
            verdict,
            Err(RelayPathRefusal::NoPathSelected {
                line: served_line(),
                connection: Some(serving_connection()),
            })
        );
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_lost_path_events_of_the_connection_refuse_the_send_as_unknown() {
        let verdict = path_verdict_of(
            "events-lost",
            &[
                path_selected(1, SERVING_CONNECTION, "relay"),
                line(
                    2,
                    "transport.path_events_missed",
                    &format!(r#","connection":{SERVING_CONNECTION},"missed":4"#),
                ),
                message_served(3, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(
            verdict,
            Err(RelayPathRefusal::PathEventsLost {
                line: served_line(),
                connection: Some(serving_connection()),
            })
        );
    }

    /// The line a member's trace writes before the next line it writes after it lost lines.
    fn dropped_report(n: u64) -> String {
        line(n, DROPPED_LINE_NAME, r#","count":3"#)
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_dropped_report_before_the_serving_line_refuses_the_receiver_as_lines_lost() {
        let verdict = path_verdict_of(
            "dropped-before-served",
            &[
                path_selected(1, SERVING_CONNECTION, "relay"),
                dropped_report(2),
                message_served(3, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(
            verdict,
            Err(RelayPathRefusal::TraceLostLinesBeforeIt {
                line: served_line(),
                connection: Some(serving_connection()),
            })
        );
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_dropped_report_after_the_serving_line_does_not_refuse_the_receiver() {
        let verdict = path_verdict_of(
            "dropped-after-served",
            &[
                path_selected(1, SERVING_CONNECTION, "relay"),
                message_served(2, MESSAGE, SERVING_CONNECTION),
                dropped_report(3),
            ],
        );

        assert_eq!(verdict, Ok(()));
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_path_of_neither_relay_nor_direct_kind_refuses_the_send() {
        let verdict = path_verdict_of(
            "other-kind",
            &[
                path_selected(1, SERVING_CONNECTION, "other"),
                message_served(2, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(
            verdict,
            Err(not_every_path_is_relay(served_line(), &["other"]))
        );
    }

    /// The line a sender writes when the Message it sent on the connection was acknowledged.
    fn message_acknowledged(n: u64, message: &str, connection: u64) -> String {
        line(
            n,
            "direct.request_sent",
            &format!(
                r#","kind":"message","message":"{message}","peer":"8f43abc249","connection":{connection},"connection_source":"dialed","outcome":"acknowledged","elapsed_ms":3"#
            ),
        )
    }

    fn sender_path_verdict_of(test: &str, lines: &[String]) -> Result<(), RelayPathRefusal> {
        let (events, traces) = events_holding(test, lines);
        let verdict = acknowledged_message_rode_a_relay_path(&events, MESSAGE);
        remove_traces(&traces);
        verdict
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_sender_whose_connection_selected_a_relay_path_alone_up_to_the_acknowledged_line_passes()
     {
        let verdict = sender_path_verdict_of(
            "sender-relay-alone",
            &[
                path_selected(1, SERVING_CONNECTION, "relay"),
                message_acknowledged(2, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(verdict, Ok(()));
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_direct_path_selected_at_the_sender_before_its_acknowledged_line_is_refused() {
        let verdict = sender_path_verdict_of(
            "sender-direct-selected",
            &[
                path_selected(1, SERVING_CONNECTION, "relay"),
                path_selected(2, SERVING_CONNECTION, "direct"),
                message_acknowledged(3, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(
            verdict,
            Err(not_every_path_is_relay(
                acknowledged_line(),
                &["relay", "direct"]
            ))
        );
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_direct_path_selected_at_the_sender_after_its_acknowledged_line_does_not_refuse_it()
     {
        let verdict = sender_path_verdict_of(
            "sender-direct-after",
            &[
                path_selected(1, SERVING_CONNECTION, "relay"),
                message_acknowledged(2, MESSAGE, SERVING_CONNECTION),
                path_selected(3, SERVING_CONNECTION, "direct"),
            ],
        );

        assert_eq!(verdict, Ok(()));
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_direct_path_of_another_connection_at_the_sender_does_not_refuse_it() {
        let verdict = sender_path_verdict_of(
            "sender-other-connection",
            &[
                path_selected(1, OTHER_CONNECTION, "direct"),
                path_selected(2, SERVING_CONNECTION, "relay"),
                message_acknowledged(3, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(verdict, Ok(()));
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_no_selected_path_recorded_at_the_sender_for_the_connection_is_refused() {
        let verdict = sender_path_verdict_of(
            "sender-none-selected",
            &[
                path_selected(1, OTHER_CONNECTION, "relay"),
                message_acknowledged(2, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(
            verdict,
            Err(RelayPathRefusal::NoPathSelected {
                line: acknowledged_line(),
                connection: Some(serving_connection()),
            })
        );
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_lost_path_events_of_the_senders_connection_refuse_it_as_unknown() {
        let verdict = sender_path_verdict_of(
            "sender-events-lost",
            &[
                path_selected(1, SERVING_CONNECTION, "relay"),
                line(
                    2,
                    "transport.path_events_missed",
                    &format!(r#","connection":{SERVING_CONNECTION},"missed":4"#),
                ),
                message_acknowledged(3, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(
            verdict,
            Err(RelayPathRefusal::PathEventsLost {
                line: acknowledged_line(),
                connection: Some(serving_connection()),
            })
        );
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_failed_attempt_of_the_message_is_not_the_acknowledged_line_the_paths_are_counted_up_to()
     {
        let sent_but_failed = line(
            2,
            "direct.request_sent",
            &format!(
                r#","kind":"message","message":"{MESSAGE}","peer":"8f43abc249","connection":{SERVING_CONNECTION},"outcome":"failed","error":"timeout","elapsed_ms":3"#
            ),
        );
        let lines = [
            path_selected(1, SERVING_CONNECTION, "relay"),
            sent_but_failed,
            path_selected(3, SERVING_CONNECTION, "direct"),
            message_acknowledged(4, MESSAGE, SERVING_CONNECTION),
        ];

        let verdict = sender_path_verdict_of("sender-failed-then-acknowledged", &lines);

        assert_eq!(
            verdict,
            Err(not_every_path_is_relay(
                acknowledged_line(),
                &["relay", "direct"]
            ))
        );
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_dropped_report_before_the_senders_acknowledged_line_refuses_the_sender_as_lines_lost()
     {
        let verdict = sender_path_verdict_of(
            "sender-dropped-before-acknowledged",
            &[
                path_selected(1, SERVING_CONNECTION, "relay"),
                dropped_report(2),
                message_acknowledged(3, MESSAGE, SERVING_CONNECTION),
            ],
        );

        assert_eq!(
            verdict,
            Err(RelayPathRefusal::TraceLostLinesBeforeIt {
                line: acknowledged_line(),
                connection: Some(serving_connection()),
            })
        );
    }

    /// Proves the judge of spec 3.15 test 3.
    #[test]
    fn lab_support_a_dropped_report_after_the_senders_acknowledged_line_does_not_refuse_the_sender()
    {
        let verdict = sender_path_verdict_of(
            "sender-dropped-after-acknowledged",
            &[
                path_selected(1, SERVING_CONNECTION, "relay"),
                message_acknowledged(2, MESSAGE, SERVING_CONNECTION),
                dropped_report(3),
            ],
        );

        assert_eq!(verdict, Ok(()));
    }

    fn relay_added_within_of(test: &str, lines: &[String]) -> Result<(), RelayAddedRefusal> {
        let (events, traces) = events_holding(test, lines);
        let verdict = relay_added_within(
            &events,
            ADDED_HOST,
            WallMs(HOST_STARTED_WALL_MS),
            WallMs(FIRST_RECORD_WALL_MS),
            WITHIN,
        );
        remove_traces(&traces);
        verdict
    }

    /// Proves the judge of spec 3.15 test 22.
    #[test]
    fn lab_support_a_dropped_report_before_the_line_adding_the_relay_refuses_naming_the_host() {
        let added = relay_map_edit_at(FIRST_RECORD_WALL_MS + 400, "added", ADDED_HOST);

        let verdict =
            relay_added_within_of("relay-dropped-before-added", &[dropped_report(1), added]);

        assert_eq!(
            verdict,
            Err(RelayAddedRefusal::TraceLostLinesBeforeIt {
                host: ADDED_HOST.to_owned()
            })
        );
    }

    /// Proves the judge of spec 3.15 test 22.
    #[test]
    fn lab_support_a_dropped_report_after_the_line_adding_the_relay_does_not_refuse() {
        let added = relay_map_edit_at(FIRST_RECORD_WALL_MS + 400, "added", ADDED_HOST);

        let verdict =
            relay_added_within_of("relay-dropped-after-added", &[added, dropped_report(1)]);

        assert_eq!(verdict, Ok(()));
    }

    /// The events a member records while it runs with no rebind: a path and a counters snapshot.
    fn quiet_member_lines() -> Vec<String> {
        vec![
            path_selected(1, SERVING_CONNECTION, "relay"),
            line(2, "state.counters", r#","moment":"interval""#),
        ]
    }

    /// The events of a member that rebound once.
    fn rebound_member_lines() -> Vec<String> {
        let mut lines = quiet_member_lines();
        lines.push(line(3, "transport.rebinding", r#","cause":"deaf""#));
        lines
    }

    /// Proves the judge of spec 3.15 test 24.
    #[test]
    fn lab_support_three_members_none_of_whom_records_a_rebinding_pass() {
        let verdict = rebind_verdict_of(
            "none-rebound",
            &[
                (AMY, quiet_member_lines()),
                (BOB, quiet_member_lines()),
                (CID, quiet_member_lines()),
            ],
        );

        assert_eq!(verdict, Ok(()));
    }

    /// Proves the judge of spec 3.15 test 24.
    #[test]
    fn lab_support_one_of_three_members_recording_a_rebinding_is_refused_by_name_though_it_is_not_the_first()
     {
        let verdict = rebind_verdict_of(
            "third-rebound",
            &[
                (AMY, quiet_member_lines()),
                (BOB, quiet_member_lines()),
                (CID, rebound_member_lines()),
            ],
        );

        assert_eq!(
            verdict,
            Err(MembersRebound(vec![MemberRebindFinding::Rebound {
                member: CID.to_owned(),
                rebinds: 1
            }]))
        );
    }

    /// Proves the judge of spec 3.15 test 24.
    #[test]
    fn lab_support_each_rebinding_line_of_a_member_is_counted() {
        let mut lines = rebound_member_lines();
        lines.push(line(
            4,
            "transport.rebinding",
            r#","cause":"join_gained_no_neighbor""#,
        ));

        assert_eq!(
            rebind_verdict_of("two-rebindings", &[(AMY, lines)]),
            Err(MembersRebound(vec![MemberRebindFinding::Rebound {
                member: AMY.to_owned(),
                rebinds: 2
            }]))
        );
    }

    /// Proves the judge of spec 3.15 test 24.
    #[test]
    fn lab_support_a_dropped_report_anywhere_in_a_members_files_refuses_it_as_lines_lost() {
        let mut lost_lines = quiet_member_lines();
        lost_lines.push(dropped_report(3));
        lost_lines.push(line(4, "state.counters", r#","moment":"interval""#));

        let verdict = rebind_verdict_of(
            "dropped-in-one-member",
            &[
                (AMY, quiet_member_lines()),
                (BOB, lost_lines),
                (CID, quiet_member_lines()),
            ],
        );

        assert_eq!(
            verdict,
            Err(MembersRebound(vec![MemberRebindFinding::TraceLostLines {
                member: BOB.to_owned(),
                rebinds_known: 0
            }]))
        );
    }
}

#[cfg(test)]
mod sentences {
    use std::time::Duration;

    use super::{
        MemberRebindFinding, MembersRebound, MessageLine, RelayAddedRefusal, RelayPathRefusal,
    };
    use estafette_trace_reader::WallMs;

    const HOST: &str = "a1b2c3d4e5";
    const MESSAGE: &str = "0000018c7f3a1e5b";
    const FIRST_RECORD_WALL_MS: u64 = 1_794_524_400_000;
    const HOST_STARTED_WALL_MS: u64 = FIRST_RECORD_WALL_MS - 3000;

    /// Proves the sentence a failing test of spec 3.15 test 22 prints for a line after the bound.
    #[test]
    fn lab_support_a_line_after_the_bound_is_worded_with_its_lateness_and_the_bound() {
        let refusal = RelayAddedRefusal::AddedAfterTheBound {
            host: HOST.to_owned(),
            added: WallMs(FIRST_RECORD_WALL_MS + 1001),
            first_record: WallMs(FIRST_RECORD_WALL_MS),
            within: Duration::from_millis(1000),
        };

        assert_eq!(
            refusal.to_string(),
            format!(
                "the relay of host {HOST} was added to the relay map at {} ms, 1001 ms after the host's first record at {FIRST_RECORD_WALL_MS} ms, beyond 1s",
                FIRST_RECORD_WALL_MS + 1001
            )
        );
    }

    /// Proves the sentence a failing test of spec 3.15 test 22 prints for a line before the host started.
    #[test]
    fn lab_support_a_line_before_the_host_started_is_worded_with_its_earliness() {
        let refusal = RelayAddedRefusal::AddedBeforeTheHostStarted {
            host: HOST.to_owned(),
            added: WallMs(HOST_STARTED_WALL_MS - 1),
            host_started: WallMs(HOST_STARTED_WALL_MS),
        };

        assert_eq!(
            refusal.to_string(),
            format!(
                "the relay of host {HOST} was added to the relay map at {} ms, 1 ms before the test started the host at {HOST_STARTED_WALL_MS} ms, so that line is not of the host's record",
                HOST_STARTED_WALL_MS - 1
            )
        );
    }

    /// Proves the sentence a failing test of spec 3.15 test 3 prints for a path that is no relay path.
    #[test]
    fn lab_support_a_path_that_is_no_relay_path_is_worded_with_the_kinds_selected() {
        let refusal = RelayPathRefusal::NotEveryPathIsRelay {
            line: MessageLine::Served {
                message: MESSAGE.to_owned(),
            },
            connection: Some(serde_json::Value::from(7)),
            selected_kinds: vec![Some("relay".to_owned()), Some("direct".to_owned())],
        };

        assert_eq!(
            refusal.to_string(),
            format!(
                "paths selected for connection 7 before the direct.request_served of the message {MESSAGE} were of kinds relay, direct; each must be a relay path"
            )
        );
    }

    /// Proves the sentence a failing test of spec 3.15 test 22 prints when the trace lost lines before the line adding the relay.
    #[test]
    fn lab_support_lines_lost_before_the_line_adding_the_relay_are_worded_with_the_host() {
        let refusal = RelayAddedRefusal::TraceLostLinesBeforeIt {
            host: HOST.to_owned(),
        };

        assert_eq!(
            refusal.to_string(),
            format!(
                "lines of the trace holding the relay of host {HOST} were lost before the line adding it, so it may not be the first"
            )
        );
    }

    /// Proves the sentences a failing test of spec 3.15 test 3 prints when lines were lost before the Message's line, naming the connection or none.
    #[test]
    fn lab_support_lines_lost_before_the_messages_line_are_worded_with_the_connection() {
        let line = || MessageLine::Served {
            message: MESSAGE.to_owned(),
        };
        let with_connection = RelayPathRefusal::TraceLostLinesBeforeIt {
            line: line(),
            connection: Some(serde_json::Value::from(7)),
        };
        let without_connection = RelayPathRefusal::TraceLostLinesBeforeIt {
            line: line(),
            connection: None,
        };

        assert_eq!(
            with_connection.to_string(),
            format!(
                "lines of the trace holding connection 7 were lost before the direct.request_served of the message {MESSAGE}, so its selected paths are not all known"
            )
        );
        assert_eq!(
            without_connection.to_string(),
            format!(
                "lines of the trace holding no connection were lost before the direct.request_served of the message {MESSAGE}, so its selected paths are not all known"
            )
        );
    }

    /// Proves the sentence a failing test of spec 3.15 test 3 prints when path events of the connection were lost.
    #[test]
    fn lab_support_path_events_lost_are_worded_with_the_connection() {
        let refusal = RelayPathRefusal::PathEventsLost {
            line: MessageLine::Acknowledged {
                message: MESSAGE.to_owned(),
            },
            connection: Some(serde_json::Value::from(7)),
        };

        assert_eq!(
            refusal.to_string(),
            format!(
                "path events of connection 7 were lost before the direct.request_sent of the message {MESSAGE} acknowledged, so its selected paths are not all known"
            )
        );
    }

    /// Proves the sentence a failing test of spec 3.15 test 3 prints when no path was selected for the connection.
    #[test]
    fn lab_support_no_path_selected_is_worded_with_the_connection() {
        let refusal = RelayPathRefusal::NoPathSelected {
            line: MessageLine::Served {
                message: MESSAGE.to_owned(),
            },
            connection: Some(serde_json::Value::from(7)),
        };

        assert_eq!(
            refusal.to_string(),
            format!(
                "no transport.path_selected for connection 7 before the direct.request_served of the message {MESSAGE}"
            )
        );
    }

    /// Proves the sentence a failing test of spec 3.15 test 24 prints, its lead sentence and each member's finding.
    #[test]
    fn lab_support_members_that_rebound_or_lost_lines_are_worded_after_the_lead_sentence() {
        let refusal = MembersRebound(vec![
            MemberRebindFinding::Rebound {
                member: "amy".to_owned(),
                rebinds: 2,
            },
            MemberRebindFinding::TraceLostLines {
                member: "bob".to_owned(),
                rebinds_known: 1,
            },
        ]);

        assert_eq!(
            refusal.to_string(),
            "spec 3.15 test 24 runs three members with no host killed and none may rebind: amy recorded 2 transport.rebinding lines; bob's trace lost lines, so its transport.rebinding lines are not all known (1 read)"
        );
    }
}
