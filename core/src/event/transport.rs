use std::num::NonZeroUsize;
use std::time::Duration;

use iroh::RelayUrl;
use iroh::endpoint::PathId;
use serde_json::Value;

use super::short_id::ShortId;
use super::{AreaEvent, CAUSE_FIELD, CODE_FIELD, EventFields, KIND_FIELD};
use crate::errors::DoctorCommand;
use crate::net::endpoint::{
    Close, CloseReason, ConnectionId, Direction, GateFailure, GateFailureReason, Location,
    PathChange, Protocol, RebindCause, RelayMapEdit, RouterShutdownFailure,
};
use crate::net::placement::{EndpointNotBound, HeldPort};
use crate::net::relay_check::{RelayAnswer, RelayFailure, relay_failure};
use crate::node::{HostUnparsed, SkippedHost};

const EDIT_FIELD: &str = "edit";
const INDEX_FIELD: &str = "index";
const HOST_FIELD: &str = "host";
const CONNECTION_FIELD: &str = "connection";
const DIRECTION_FIELD: &str = "direction";
const PROTOCOL_FIELD: &str = "protocol";
const SIDE_FIELD: &str = "side";
const REASON_FIELD: &str = "reason";
const REASON_BYTES_FIELD: &str = "reason_bytes";
const PATH_FIELD: &str = "path";
const ROUND_TRIP_FIELD: &str = "rtt_ms";
const MISSED_FIELD: &str = "missed";
const CONNECTED_FIELD: &str = "connected";
const ANSWERED_FIELD: &str = "answered";
const PORT_FIELD: &str = "port";
const LOCATION_FIELD: &str = "location";
const BOUND_FIELD: &str = "bound_ms";
const MEMBER_NEIGHBORS_FIELD: &str = "member_neighbors";

super::event_names! {
    /// The names of the transport events.
    TransportEventName {
        Rebinding => "transport.rebinding",
        RebindHeld => "transport.rebind_held",
        ConnectionOpened => "transport.connection_opened",
        ConnectionClosing => "transport.connection_closing",
        ConnectionClosed => "transport.connection_closed",
        PathOpened => "transport.path_opened",
        PathClosed => "transport.path_closed",
        PathSelected => "transport.path_selected",
        PathEventsMissed => "transport.path_events_missed",
        HomeRelay => "transport.home_relay",
        OwnRelayUnreached => "transport.own_relay_unreached",
        OwnRelayReached => "transport.own_relay_reached",
        RelayProbed => "transport.relay_probed",
        RelayMapEdited => "transport.relay_map_edited",
        KnownHostSkipped => "transport.known_host_skipped",
        RouterShutdownFailed => "transport.router_shutdown_failed",
        RouterShutdownLeftAtItsBound => "transport.router_shutdown_left_at_its_bound",
        RebindFailed => "transport.rebind_failed",
        PortAwaited => "transport.port_awaited",
        GateClosed => "transport.gate_closed",
    }
}

/// What a process records of its endpoint, its rebinds and the connections its gate closes.
pub enum TransportEvent {
    /// The node rebinds its endpoint: no gossip payload but reports of unreachable cards was heard for the deaf timeout, or the join gained no neighbor; the command checks its network.
    Rebinding {
        cause: RebindCause,
        doctor: DoctorCommand,
    },
    /// The node began to hold a due rebind back: no known host's relay answers, and this many other members are gossip neighbors.
    RebindHeld { member_neighbors: NonZeroUsize },
    /// The gate let a connection through: this side dialed it or accepted it, for one protocol.
    ConnectionOpened {
        connection: ConnectionId,
        peer: ShortId,
        direction: Direction,
        protocol: Protocol,
    },
    /// This process closes a connection it holds, with the code and reason it writes.
    ConnectionClosing {
        connection: ConnectionId,
        peer: ShortId,
        code: u32,
        reason: CloseReason,
    },
    /// A connection closed, as iroh reports the close.
    ConnectionClosed {
        connection: ConnectionId,
        close: Close,
    },
    /// A path of a connection opened, closed or was selected, named by its iroh path id, with where it leads and its round-trip time.
    PathChanged {
        connection: ConnectionId,
        change: PathChange,
        path: PathId,
        location: Location,
        round_trip_ms: Option<u64>,
    },
    /// The path events of a connection arrived faster than they were read, and this many were lost.
    PathEventsMissed {
        connection: ConnectionId,
        missed: u64,
    },
    /// The home relay's connection status changed.
    HomeRelay { location: Location, connected: bool },
    /// This host has gone without its own relay for too long, with what answered there when it then asked, none when nothing answered in time.
    OwnRelayUnreached {
        relay: RelayUrl,
        location: Location,
        answer: Option<RelayAnswer>,
    },
    /// This host reached its own relay after it had told that it did not.
    OwnRelayReached { relay: RelayUrl, location: Location },
    /// A known host's relay was asked and answered as a relay within the bound of the look, or did not, with the cause: each relay a rebind asked, and at every other look one that newly went down, failed for another cause than before, or came back.
    RelayProbed {
        location: Location,
        failure: Option<RelayFailure>,
    },
    /// The relay map this node dials through gained or lost a relay, naming the known host it belongs to when one has it, and where it is.
    RelayMapEdited {
        edit: RelayMapEdit,
        host: Option<ShortId>,
        location: Location,
    },
    /// A rebind left out a configured host because its id does not parse or its relay is refused, naming its place in the configuration and the part.
    KnownHostSkipped(SkippedHost),
    /// The old endpoint's listeners did not shut down cleanly before the rebind: the router's task failed, or its shutdown ran past the bound.
    RouterShutdownFailed(RouterShutdownFailure),
    /// A command stopped waiting for its router's shutdown at the bound, and left the shutdown unfinished.
    RouterShutdownLeftAtItsBound { bound: Duration },
    /// The endpoint was not bound again, so the node announces nothing more.
    RebindFailed(EndpointNotBound),
    /// The port chosen for the member is still held at a rebind, by its own closing endpoint or by another process, so the member tries again at each interval until it is free.
    PortAwaited {
        held: HeldPort,
        retried_every: Duration,
    },
    /// A gossip connection was closed at the network secret gate: which connection, its peer, the side that opened it, and why.
    GateClosed(GateFailure),
}

impl AreaEvent for TransportEvent {
    type Name = TransportEventName;

    fn name(&self) -> TransportEventName {
        match self {
            Self::Rebinding { .. } => TransportEventName::Rebinding,
            Self::RebindHeld { .. } => TransportEventName::RebindHeld,
            Self::ConnectionOpened { .. } => TransportEventName::ConnectionOpened,
            Self::ConnectionClosing { .. } => TransportEventName::ConnectionClosing,
            Self::ConnectionClosed { .. } => TransportEventName::ConnectionClosed,
            Self::PathChanged { change, .. } => match change {
                PathChange::Opened => TransportEventName::PathOpened,
                PathChange::Closed => TransportEventName::PathClosed,
                PathChange::Selected => TransportEventName::PathSelected,
            },
            Self::PathEventsMissed { .. } => TransportEventName::PathEventsMissed,
            Self::HomeRelay { .. } => TransportEventName::HomeRelay,
            Self::OwnRelayUnreached { .. } => TransportEventName::OwnRelayUnreached,
            Self::OwnRelayReached { .. } => TransportEventName::OwnRelayReached,
            Self::RelayProbed { .. } => TransportEventName::RelayProbed,
            Self::RelayMapEdited { .. } => TransportEventName::RelayMapEdited,
            Self::KnownHostSkipped(_) => TransportEventName::KnownHostSkipped,
            Self::RouterShutdownFailed(_) => TransportEventName::RouterShutdownFailed,
            Self::RouterShutdownLeftAtItsBound { .. } => {
                TransportEventName::RouterShutdownLeftAtItsBound
            }
            Self::RebindFailed(_) => TransportEventName::RebindFailed,
            Self::PortAwaited { .. } => TransportEventName::PortAwaited,
            Self::GateClosed(_) => TransportEventName::GateClosed,
        }
    }

    fn run_record_line(&self) -> Option<String> {
        Some(match self {
            Self::RebindHeld { .. }
            | Self::ConnectionOpened { .. }
            | Self::ConnectionClosing { .. }
            | Self::ConnectionClosed { .. }
            | Self::PathChanged { .. }
            | Self::PathEventsMissed { .. }
            | Self::HomeRelay { .. }
            | Self::RelayProbed { .. }
            | Self::RelayMapEdited { .. }
            | Self::KnownHostSkipped(_) => return None,
            Self::Rebinding { doctor, .. } => format!(
                "connecting anew: no host has been heard for a while. If this repeats, {doctor} tells whether the host answers"
            ),
            Self::OwnRelayUnreached { relay, answer, .. } => {
                own_relay_unreached_line(relay, answer.as_ref())
            }
            Self::OwnRelayReached { relay, .. } => format!(
                "this host now reaches itself at {}, and sessions meet through it",
                domain_of(relay)
            ),
            Self::RouterShutdownFailed(source) => format!(
                "the old endpoint's listeners did not shut down cleanly before the rebind: {source}"
            ),
            Self::RebindFailed(source) => format!(
                "the endpoint was not bound again, so this node announces nothing more: {source}"
            ),
            Self::PortAwaited {
                held: HeldPort(port),
                retried_every,
            } => format!(
                "UDP port {port} is still held, so this member tries to bind it again every {} ms",
                retried_every.as_millis()
            ),
            Self::RouterShutdownLeftAtItsBound { bound } => format!(
                "the router did not finish shutting down within {} ms",
                bound.as_millis()
            ),
            Self::GateClosed(GateFailure {
                reason: reason @ GateFailureReason::WrongProof,
                ..
            }) => format!(
                "a connection was refused, since {reason}. This is unusual: it is no member of this network, or has the file of another network of the same name. It gets no messages"
            ),
            Self::GateClosed(failure) => format!(
                "a connection ended before the other side showed that it holds this network's secret. This is usual for about half a minute after a host or another member starts again. It is unusual when it goes on while none does: then the other side is no member, or has another secret ({})",
                failure.reason
            ),
        })
    }

    fn fields(&self) -> EventFields {
        match self {
            Self::Rebinding { cause, .. } => vec![(CAUSE_FIELD, Value::from(cause_text(*cause)))],
            Self::RebindHeld { member_neighbors } => member_neighbors_fields(*member_neighbors),
            Self::RouterShutdownFailed(_) | Self::RebindFailed(_) => Vec::new(),
            Self::RouterShutdownLeftAtItsBound { bound } => bound_fields(*bound),
            Self::PortAwaited { held, .. } => vec![(PORT_FIELD, Value::from(held.0.get()))],
            Self::GateClosed(failure) => vec![
                connection_field(failure.connection),
                failure.peer.field(),
                (
                    DIRECTION_FIELD,
                    Value::from(direction_text(failure.direction)),
                ),
                (
                    REASON_FIELD,
                    Value::from(gate_failure_reason_text(&failure.reason)),
                ),
            ],
            Self::ConnectionOpened {
                connection,
                peer,
                direction,
                protocol,
            } => vec![
                connection_field(*connection),
                peer.field(),
                (DIRECTION_FIELD, Value::from(direction_text(*direction))),
                (PROTOCOL_FIELD, Value::from(protocol_text(*protocol))),
            ],
            Self::ConnectionClosing {
                connection,
                peer,
                code,
                reason,
            } => [
                vec![
                    connection_field(*connection),
                    peer.field(),
                    (CODE_FIELD, Value::from(*code)),
                ],
                reason_fields(*reason),
            ]
            .concat(),
            Self::ConnectionClosed { connection, close } => {
                [vec![connection_field(*connection)], close_fields(*close)].concat()
            }
            Self::PathChanged {
                connection,
                path,
                location,
                round_trip_ms,
                ..
            } => [
                vec![
                    connection_field(*connection),
                    (PATH_FIELD, Value::from(path.to_string())),
                ],
                location_fields(*location),
                round_trip_ms
                    .map(|round_trip| (ROUND_TRIP_FIELD, Value::from(round_trip)))
                    .into_iter()
                    .collect(),
            ]
            .concat(),
            Self::PathEventsMissed { connection, missed } => vec![
                connection_field(*connection),
                (MISSED_FIELD, Value::from(*missed)),
            ],
            Self::HomeRelay {
                location,
                connected,
            } => [
                location_fields(*location),
                vec![(CONNECTED_FIELD, Value::from(*connected))],
            ]
            .concat(),
            Self::RelayProbed { location, failure } => relay_probed_fields(*location, *failure),
            Self::OwnRelayUnreached {
                location, answer, ..
            } => own_relay_unreached_fields(*location, answer.as_ref()),
            Self::OwnRelayReached { location, .. } => location_fields(*location),
            Self::KnownHostSkipped(skipped) => skipped_host_fields(*skipped),
            Self::RelayMapEdited {
                edit,
                host,
                location,
            } => [
                vec![(EDIT_FIELD, Value::from(relay_map_edit_text(*edit)))],
                host.map(|host| (HOST_FIELD, Value::from(host.text())))
                    .into_iter()
                    .collect(),
                location_fields(*location),
            ]
            .concat(),
        }
    }
}

/// The domain of a host's own relay, whose URL is made from it.
fn domain_of(relay: &RelayUrl) -> &str {
    relay.domain().unwrap_or_else(|| relay.as_str())
}

/// What a host says that has gone without its own relay for too long, with the reason when what answered gives one.
fn own_relay_unreached_line(relay: &RelayUrl, answer: Option<&RelayAnswer>) -> String {
    let reason =
        relay_failure(relay, answer).map_or_else(String::new, |failure| format!(": {failure}"));
    format!(
        "this host does not reach itself at {}, so no session meets another through it until it does{reason}",
        domain_of(relay)
    )
}

/// A host's own relay gone without for too long as fields: its location, and the reason when what answered gives one.
fn own_relay_unreached_fields(location: Location, answer: Option<&RelayAnswer>) -> EventFields {
    let mut fields = location_fields(location);
    fields.extend(RelayFailure::of(answer).map(relay_failure_field));
    fields
}

/// A relay that was asked as fields: its location, whether it answered as a relay, and why when it did not.
fn relay_probed_fields(location: Location, failure: Option<RelayFailure>) -> EventFields {
    let mut fields = location_fields(location);
    fields.push((ANSWERED_FIELD, Value::from(failure.is_none())));
    fields.extend(failure.map(relay_failure_field));
    fields
}

/// Why a relay did not answer as one, as a field.
fn relay_failure_field(failure: RelayFailure) -> (&'static str, Value) {
    (REASON_FIELD, Value::from(relay_failure_text(failure)))
}

/// Why a relay did not answer as one, as the events file writes it.
const fn relay_failure_text(failure: RelayFailure) -> &'static str {
    match failure {
        RelayFailure::TimedOut => "timeout",
        RelayFailure::Silent => "silent",
        RelayFailure::CertificateRefused => "certificate_refused",
        RelayFailure::HandshakeRefused => "handshake_refused",
        RelayFailure::NotARelay => "not_a_relay",
    }
}

/// The part of a configured host that did not parse, or whose relay the host relay rule refused, as the events file writes it.
const fn host_unparsed_text(reason: HostUnparsed) -> &'static str {
    match reason {
        HostUnparsed::Id => "id",
        HostUnparsed::Relay => "relay",
    }
}

/// The relay map edit as the events file writes it.
const fn relay_map_edit_text(edit: RelayMapEdit) -> &'static str {
    match edit {
        RelayMapEdit::Added => "added",
        RelayMapEdit::Removed => "removed",
    }
}

/// The cause of a rebind as the events file writes it.
const fn cause_text(cause: RebindCause) -> &'static str {
    match cause {
        RebindCause::Deaf => "deaf",
        RebindCause::JoinGainedNoNeighbor => "join_gained_no_neighbor",
    }
}

/// The connection's identifier as a field.
pub(super) fn connection_field(connection: ConnectionId) -> (&'static str, Value) {
    (CONNECTION_FIELD, Value::from(connection.value()))
}

/// The direction of a connection as the events file writes it.
const fn direction_text(direction: Direction) -> &'static str {
    match direction {
        Direction::Dialed => "dialed",
        Direction::Accepted => "accepted",
    }
}

/// The reason the gate closed a connection as the events file writes it.
const fn gate_failure_reason_text(reason: &GateFailureReason) -> &'static str {
    match reason {
        GateFailureReason::Transport(_) => "transport",
        GateFailureReason::StreamWrite(_) => "stream_write",
        GateFailureReason::StreamFinish(_) => "stream_finish",
        GateFailureReason::StreamRead(_) => "stream_read",
        GateFailureReason::WrongProof => "wrong_proof",
        GateFailureReason::Timeout => "timeout",
    }
}

/// The protocol of a connection as the events file writes it.
const fn protocol_text(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Direct => "direct",
        Protocol::Gossip => "gossip",
        Protocol::Other => "other",
    }
}

/// The side that closed a connection as the events file writes it.
const fn close_side_text(close: Close) -> &'static str {
    match close {
        Close::ThisSide => "this_side",
        Close::Peer { .. } => "peer",
        Close::PeerReset => "peer_reset",
        Close::IdleTimeout => "idle_timeout",
        Close::TransportFailure => "transport_failure",
    }
}

/// A configured host a rebind left out as fields: its place in the configuration and the part of it refused.
fn skipped_host_fields(skipped: SkippedHost) -> EventFields {
    vec![
        (INDEX_FIELD, Value::from(skipped.index)),
        (
            REASON_FIELD,
            Value::from(host_unparsed_text(skipped.reason)),
        ),
    ]
}

/// The one field of a rebind held back: how many other members are gossip neighbors.
fn member_neighbors_fields(member_neighbors: NonZeroUsize) -> EventFields {
    vec![(MEMBER_NEIGHBORS_FIELD, Value::from(member_neighbors.get()))]
}

/// The one field of a router shutdown left at its bound: the bound in whole milliseconds.
fn bound_fields(bound: Duration) -> EventFields {
    vec![(
        BOUND_FIELD,
        Value::from(u64::try_from(bound.as_millis()).unwrap_or(u64::MAX)),
    )]
}

/// A close reason as fields: its name when estafette writes it, else its length alone.
fn reason_fields(reason: CloseReason) -> EventFields {
    match reason {
        CloseReason::Superseded => vec![(REASON_FIELD, Value::from("superseded"))],
        CloseReason::Gate => vec![(REASON_FIELD, Value::from("gate"))],
        CloseReason::Unlisted { bytes } => vec![(REASON_BYTES_FIELD, Value::from(bytes))],
    }
}

/// How a connection closed as fields: the side, and the code and reason when the peer closed it.
fn close_fields(close: Close) -> EventFields {
    let mut fields = vec![(SIDE_FIELD, Value::from(close_side_text(close)))];
    if let Close::Peer { code, reason } = close {
        fields.push((CODE_FIELD, Value::from(code)));
        fields.extend(reason_fields(reason));
    }
    fields
}

/// A network location as fields: its kind, its port when it has one, and its salted hash.
fn location_fields(location: Location) -> EventFields {
    let mut fields = vec![(KIND_FIELD, Value::from(location.kind.word()))];
    fields.extend(location.port.map(|port| (PORT_FIELD, Value::from(port))));
    fields.push((LOCATION_FIELD, Value::from(location.hash.hex())));
    fields
}

#[cfg(test)]
mod tests {
    use iroh::endpoint::{ClosedStream, ReadExactError, VarInt, WriteError};

    use super::*;
    use crate::each_arm::assert_each_arm;
    use crate::event::test_fixtures::{
        bind_failure_on_a_taken_socket, cancelled_task_failure, rebinding, run_record_of,
    };
    use crate::net::direct::tests::test_salt;
    use crate::net::endpoint::{LocationHash, LocationKind};
    use crate::net::relay_check::CertificateFault;

    const SPEC_SUPERSEDED_CLOSE_CODE: u64 = 410;
    const UNLISTED_REASON_BYTES: usize = 37;
    const STOP_CODE: u32 = 59;
    const DIRECT_PORT: u16 = 7842;
    const RELAY_PORT: u16 = 443;
    const RELAY_HOST_BYTE: u8 = 9;
    const SKIPPED_HOST_INDEX: usize = 7;
    /// What the library may say of a connection that failed, with an address in it.
    const PLANTED_ADDRESS: &str = "no route to 192.0.2.7:443";

    const REBINDING_RUN_RECORD_LINE: &str = "connecting anew: no host has been heard for a while. If this repeats, `estafette doctor --keeper '/keeper'` tells whether the host answers\n";
    const ROUTER_SHUTDOWN_FAILED_PREFIX: &str =
        "the old endpoint's listeners did not shut down cleanly before the rebind: ";
    const REBIND_FAILED_PREFIX: &str =
        "the endpoint was not bound again, so this node announces nothing more: ";
    const ROUTER_SHUTDOWN_BOUND_MS: u64 = 4321;

    #[test]
    fn observability_decision_8_a_rebind_renders_one_line_whatever_its_cause_and_writes_its_cause()
    {
        for (cause, word) in [
            (RebindCause::Deaf, "deaf"),
            (RebindCause::JoinGainedNoNeighbor, "join_gained_no_neighbor"),
        ] {
            let event = rebinding(cause);

            assert_eq!(run_record_of(&event), REBINDING_RUN_RECORD_LINE, "{word}");
            assert_eq!(event.fields(), [(CAUSE_FIELD, Value::from(word))], "{word}");
        }
    }

    #[tokio::test]
    async fn observability_decision_8_a_failed_listener_shutdown_renders_its_line_and_writes_no_field()
     {
        let event: crate::event::Event = TransportEvent::RouterShutdownFailed(
            RouterShutdownFailure::TaskFailed(cancelled_task_failure().await),
        )
        .into();

        let line = run_record_of(&event);

        assert!(line.starts_with(ROUTER_SHUTDOWN_FAILED_PREFIX), "{line}");
        assert!(line.ends_with("cancelled\n"), "{line}");
        assert_eq!(event.fields(), Vec::new());
    }

    #[test]
    fn observability_decision_8_a_listener_shutdown_left_at_its_bound_renders_the_bound_as_its_cause_and_writes_no_field()
     {
        let event: crate::event::Event =
            TransportEvent::RouterShutdownFailed(RouterShutdownFailure::LeftAtItsBound {
                bound: Duration::from_millis(ROUTER_SHUTDOWN_BOUND_MS),
            })
            .into();

        let line = run_record_of(&event);

        assert_eq!(
            line,
            format!(
                "{ROUTER_SHUTDOWN_FAILED_PREFIX}the shutdown was still running at its bound of {ROUTER_SHUTDOWN_BOUND_MS} ms\n"
            )
        );
        assert_eq!(event.fields(), Vec::new());
    }

    #[test]
    fn observability_decision_9_a_router_shutdown_left_at_its_bound_writes_the_bound_alone_and_holds_no_address_id_or_key()
     {
        let event: crate::event::Event = TransportEvent::RouterShutdownLeftAtItsBound {
            bound: std::time::Duration::from_millis(ROUTER_SHUTDOWN_BOUND_MS),
        }
        .into();

        assert_eq!(
            run_record_of(&event),
            "the router did not finish shutting down within 4321 ms\n"
        );
        assert_eq!(
            event.fields(),
            [(BOUND_FIELD, Value::from(ROUTER_SHUTDOWN_BOUND_MS))]
        );
    }

    #[tokio::test]
    async fn observability_decision_8_a_failed_rebind_renders_its_line_and_writes_no_field() {
        let event: crate::event::Event =
            TransportEvent::RebindFailed(bind_failure_on_a_taken_socket().await).into();

        let line = run_record_of(&event);

        assert!(line.starts_with(REBIND_FAILED_PREFIX), "{line}");
        assert!(line.len() > REBIND_FAILED_PREFIX.len() + 1, "{line}");
        assert_eq!(event.fields(), Vec::new());
    }

    #[test]
    fn observability_decision_9_each_protocol_a_connection_carries_is_written_as_a_word_of_its_own()
    {
        let cases = [
            (Protocol::Direct, "direct"),
            (Protocol::Gossip, "gossip"),
            (Protocol::Other, "other"),
        ];

        assert_each_arm(&cases, |protocol| protocol_text(*protocol), cases.len());
    }

    #[test]
    fn observability_decision_9_a_close_reason_estafette_writes_is_named_and_any_other_is_written_by_its_length_alone()
     {
        let cases = [
            (
                CloseReason::Superseded,
                vec![("reason", Value::from("superseded"))],
            ),
            (CloseReason::Gate, vec![("reason", Value::from("gate"))]),
            (
                CloseReason::Unlisted {
                    bytes: UNLISTED_REASON_BYTES,
                },
                vec![("reason_bytes", Value::from(UNLISTED_REASON_BYTES))],
            ),
        ];

        assert_each_arm(&cases, |reason| reason_fields(*reason), cases.len());
    }

    #[test]
    fn observability_decision_9_each_way_a_connection_closes_is_written_with_its_side_and_a_peers_close_with_its_code_and_reason()
     {
        let cases = [
            (Close::ThisSide, vec![("side", Value::from("this_side"))]),
            (
                Close::Peer {
                    code: SPEC_SUPERSEDED_CLOSE_CODE,
                    reason: CloseReason::Gate,
                },
                vec![
                    ("side", Value::from("peer")),
                    ("code", Value::from(SPEC_SUPERSEDED_CLOSE_CODE)),
                    ("reason", Value::from("gate")),
                ],
            ),
            (Close::PeerReset, vec![("side", Value::from("peer_reset"))]),
            (
                Close::IdleTimeout,
                vec![("side", Value::from("idle_timeout"))],
            ),
            (
                Close::TransportFailure,
                vec![("side", Value::from("transport_failure"))],
            ),
        ];

        assert_each_arm(&cases, |close| close_fields(*close), cases.len());
    }

    #[test]
    fn observability_decision_9_each_way_the_gate_closes_is_written_as_a_word_of_its_own() {
        let cases = [
            (GateFailureReason::Transport(Close::PeerReset), "transport"),
            (
                GateFailureReason::StreamWrite(WriteError::Stopped(VarInt::from_u32(STOP_CODE))),
                "stream_write",
            ),
            (
                GateFailureReason::StreamFinish(ClosedStream::default()),
                "stream_finish",
            ),
            (
                GateFailureReason::StreamRead(ReadExactError::FinishedEarly(0)),
                "stream_read",
            ),
            (GateFailureReason::WrongProof, "wrong_proof"),
            (GateFailureReason::Timeout, "timeout"),
        ];

        assert_each_arm(
            &cases,
            |reason| gate_failure_reason_text(reason),
            cases.len(),
        );
    }

    #[test]
    fn observability_decision_9_each_part_of_a_configured_host_that_does_not_parse_is_written_as_a_word_of_its_own()
     {
        let cases = [
            (
                SkippedHost {
                    index: 0,
                    reason: HostUnparsed::Id,
                },
                vec![("index", Value::from(0)), ("reason", Value::from("id"))],
            ),
            (
                SkippedHost {
                    index: SKIPPED_HOST_INDEX,
                    reason: HostUnparsed::Relay,
                },
                vec![
                    ("index", Value::from(SKIPPED_HOST_INDEX)),
                    ("reason", Value::from("relay")),
                ],
            ),
        ];

        assert_each_arm(
            &cases,
            |skipped| TransportEvent::KnownHostSkipped(*skipped).fields(),
            cases.len(),
        );
    }

    /// The relay of a host as an event carries it.
    fn located_relay() -> Location {
        Location {
            kind: LocationKind::Relay,
            port: Some(RELAY_PORT),
            hash: LocationHash::of(&test_salt(), "https://relay.example/"),
        }
    }

    /// What the events file holds of the relay of a host.
    fn located_relay_fields() -> EventFields {
        vec![
            ("kind", Value::from("relay")),
            ("port", Value::from(RELAY_PORT)),
            ("location", Value::from(located_relay().hash.hex())),
        ]
    }

    #[test]
    fn told_after_an_update_decision_10_an_unreached_own_relay_names_its_domain_and_its_reason_in_words_on_standard_error_and_its_salted_location_and_a_word_on_disk()
     {
        let relay: RelayUrl = "https://relay.example/".parse().unwrap();
        let cause = || PLANTED_ADDRESS.to_owned();
        let cases = [
            (
                None,
                (
                    Some("timeout"),
                    ": https://relay.example/ does not answer within 5s".to_owned(),
                ),
            ),
            (Some(RelayAnswer::Relay), (None, String::new())),
            (
                Some(RelayAnswer::Silent(cause())),
                (
                    Some("silent"),
                    format!(": https://relay.example/ does not answer: {PLANTED_ADDRESS}"),
                ),
            ),
            (
                Some(RelayAnswer::CertificateRefused {
                    fault: CertificateFault::AnotherName,
                    cause: cause(),
                }),
                (
                    Some("certificate_refused"),
                    format!(
                        ": https://relay.example/ presents a certificate that is not valid for its name: {PLANTED_ADDRESS}"
                    ),
                ),
            ),
            (
                Some(RelayAnswer::HandshakeRefused(cause())),
                (
                    Some("handshake_refused"),
                    format!(
                        ": https://relay.example/ refuses the TLS handshake, so it likely holds no certificate for its name: {PLANTED_ADDRESS}"
                    ),
                ),
            ),
            (
                Some(RelayAnswer::NotARelay(cause())),
                (
                    Some("not_a_relay"),
                    format!(
                        ": https://relay.example/ answers, but not as a relay: {PLANTED_ADDRESS}"
                    ),
                ),
            ),
        ];

        for (answer, (reason, told)) in cases {
            let event: crate::event::Event = TransportEvent::OwnRelayUnreached {
                relay: relay.clone(),
                location: located_relay(),
                answer,
            }
            .into();

            let mut fields = located_relay_fields();
            fields.extend(reason.map(|reason| ("reason", Value::from(reason))));
            assert_eq!(event.fields(), fields);
            assert_eq!(
                run_record_of(&event),
                format!(
                    "this host does not reach itself at relay.example, so no session meets another through it until it does{told}\n"
                )
            );
        }
    }

    #[test]
    fn told_after_an_update_decision_11_an_own_relay_reached_at_last_writes_its_domain_on_standard_error_and_its_salted_location_alone_on_disk()
     {
        let event: crate::event::Event = TransportEvent::OwnRelayReached {
            relay: "https://relay.example/".parse().unwrap(),
            location: located_relay(),
        }
        .into();

        assert_eq!(event.name(), "transport.own_relay_reached");
        assert_eq!(event.fields(), located_relay_fields());
        assert_eq!(
            run_record_of(&event),
            "this host now reaches itself at relay.example, and sessions meet through it\n"
        );
    }

    #[test]
    fn observability_decision_9_each_cause_of_a_rebind_is_written_as_a_word_of_its_own() {
        let cases = [
            (RebindCause::Deaf, "deaf"),
            (RebindCause::JoinGainedNoNeighbor, "join_gained_no_neighbor"),
        ];

        assert_each_arm(&cases, |cause| cause_text(*cause), cases.len());
    }

    #[test]
    fn observability_decision_9_each_relay_map_edit_is_written_as_a_word_with_its_host_when_it_has_one()
     {
        let relay_hash = LocationHash::of(&test_salt(), "https://relay.example/");
        let relay = Location {
            kind: LocationKind::Relay,
            port: Some(RELAY_PORT),
            hash: relay_hash,
        };
        let host = ShortId::from(&crate::wire::WirePublicKey::from_bytes(
            [RELAY_HOST_BYTE; 32],
        ));
        let relay_fields = vec![
            ("kind", Value::from("relay")),
            ("port", Value::from(RELAY_PORT)),
            ("location", Value::from(relay_hash.hex())),
        ];
        let cases = [
            (
                (RelayMapEdit::Added, Some(host)),
                [
                    vec![
                        ("edit", Value::from("added")),
                        ("host", Value::from(host.text())),
                    ],
                    relay_fields.clone(),
                ]
                .concat(),
            ),
            (
                (RelayMapEdit::Removed, Some(host)),
                [
                    vec![
                        ("edit", Value::from("removed")),
                        ("host", Value::from(host.text())),
                    ],
                    relay_fields.clone(),
                ]
                .concat(),
            ),
            (
                (RelayMapEdit::Removed, None),
                [vec![("edit", Value::from("removed"))], relay_fields].concat(),
            ),
        ];

        assert_each_arm(
            &cases,
            |(edit, host)| {
                TransportEvent::RelayMapEdited {
                    edit: *edit,
                    host: *host,
                    location: relay,
                }
                .fields()
            },
            cases.len(),
        );
    }

    #[test]
    fn observability_decision_6_each_location_is_written_as_its_kind_its_port_when_it_has_one_and_its_salted_hash()
     {
        let direct = LocationHash::of(&test_salt(), "192.0.2.7:7842");
        let relay = LocationHash::of(&test_salt(), "https://relay.example/");
        let other = LocationHash::of(&test_salt(), "a custom transport address");
        let cases = [
            (
                Location {
                    kind: LocationKind::Direct,
                    port: Some(DIRECT_PORT),
                    hash: direct,
                },
                vec![
                    ("kind", Value::from("direct")),
                    ("port", Value::from(DIRECT_PORT)),
                    ("location", Value::from(direct.hex())),
                ],
            ),
            (
                Location {
                    kind: LocationKind::Relay,
                    port: Some(RELAY_PORT),
                    hash: relay,
                },
                vec![
                    ("kind", Value::from("relay")),
                    ("port", Value::from(RELAY_PORT)),
                    ("location", Value::from(relay.hex())),
                ],
            ),
            (
                Location {
                    kind: LocationKind::Other,
                    port: None,
                    hash: other,
                },
                vec![
                    ("kind", Value::from("other")),
                    ("location", Value::from(other.hex())),
                ],
            ),
        ];

        assert_each_arm(&cases, |location| location_fields(*location), cases.len());
    }
}
