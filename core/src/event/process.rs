use std::fmt;
use std::io;
use std::num::NonZeroU64;
use std::panic::Location;
use std::time::Duration;

use estafette_trace::{TraceRefused, VERSION_FIELD, Variable};
use serde_json::Value;

use super::{AreaEvent, Event, EventFields, HANDLE_FIELD, OUTCOME_FIELD, STATUS_FIELD, answered};
use crate::config::InvitedHostsNotMoved;
use crate::dirs::TraceFileKind;
use crate::errors::{DoctorCommand, ErrorCode, PortNotLetGo};
use crate::handle::Handle;
use crate::keeper::{KeeperEnd, KeeperRefusal, KeeperVerb};
use crate::net::placement::EndpointNotBound;
use crate::node::{ClaimedCard, NodeError, ShutdownSignal};
use crate::refused_join::{Lack, PortNotHad, RefusedJoin};

/// What the run record says when the machine's clock reads a time before the Unix epoch.
pub const CLOCK_BEFORE_UNIX_EPOCH: &str =
    "the system clock reads a time before 1970-01-01: set the clock and run the command again";

const COMMAND_FIELD: &str = "command";
const FILE_FIELD: &str = "file";
const LINE_FIELD: &str = "line";
const CARD_FIELD: &str = "card";
const SIGNAL_FIELD: &str = "signal";
const WAIT_FIELD: &str = "wait_ms";
const JOINED_FIELD: &str = "joined";
const SUCCESSOR_JOINED_FIELD: &str = "successor_joined";
const HEARD_FIELD: &str = "heard_ms";
const VARIABLE_FIELD: &str = "variable";
const VERB_FIELD: &str = "verb";
const FAILURE_FIELD: &str = "failure";

/// How the process ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitStatus {
    Success,
    Failure,
    UsageError,
    DoctorFoundFailedCheck,
}

impl From<ExitStatus> for u8 {
    fn from(status: ExitStatus) -> Self {
        match status {
            ExitStatus::Success => 0,
            ExitStatus::Failure => 1,
            ExitStatus::UsageError => 2,
            ExitStatus::DoctorFoundFailedCheck => 3,
        }
    }
}

super::event_names! {
    /// The names of the process's events: its command, its clock and its claim.
    ProcessEventName {
        CommandFailed => "process.command_failed",
        HostLineNotWritten => "process.host_line_not_written",
        InvitedHostsNotMoved => "process.invited_hosts_not_moved",
        ClockBeforeUnixEpoch => "process.clock_before_unix_epoch",
        ClaimNetworkRefused => "process.claim_network_refused",
        ClaimEndpointUnbound => "process.claim_endpoint_unbound",
        ClaimNodeNotStarted => "process.claim_node_not_started",
        TraceNotStarted => "process.trace_not_started",
        TraceNotDrained => "process.trace_not_drained",
        TraceNotCut => "process.trace_not_cut",
        TraceLossUnreported => "process.trace_loss_unreported",
        Started => "process.started",
        ProxyPassedOver => "process.proxy_passed_over",
        Exited => "process.exited",
        Panicked => "process.panicked",
        Claimed => "process.claimed",
        Superseded => "process.superseded",
        ClaimRefused => "process.claim_refused",
        JoinAtStartRefused => "process.join_at_start_refused",
        InputEnded => "process.input_ended",
        SignalReceived => "process.signal_received",
        DepartureHandedOver => "process.departure_handed_over",
        LockReleased => "process.lock_released",
        KeeperEnded => "process.keeper_ended",
        KeeperFailed => "process.keeper_failed",
        ConfigurationRewriteDecided => "process.configuration_rewrite_decided",
        HeldConnectionsDropped => "process.held_connections_dropped",
        DepartureWaitOver => "process.departure_wait_over",
    }
}

/// What the process records of its command, its clock and the claim a join makes.
pub enum ProcessEvent {
    /// The command ended in failure, stated for whoever ran it.
    CommandFailed(Box<dyn std::error::Error + Send + Sync>),
    /// Standard output did not take the address line of the host being run.
    HostLineNotWritten(io::Error),
    /// The invitation names hosts of the network at other relays than those they stay at.
    InvitedHostsNotMoved(InvitedHostsNotMoved),
    /// The machine's clock read a time before the Unix epoch.
    ClockBeforeUnixEpoch,
    /// A join answered with the failure's own code.
    ClaimFailed(ClaimFailure),
    /// The debug trace could not start, and the session, the doctor or the host goes on without it.
    TraceNotStarted(TraceRefused),
    /// The writer of the debug trace's file named did not report within the drain bound at the stop that it took every queued line.
    TraceNotDrained {
        file: TraceFileKind,
        drain: Duration,
    },
    /// The debug trace could not cut the file named back to its last line at the stop.
    TraceNotCut {
        file: TraceFileKind,
        source: io::Error,
    },
    /// The debug trace's file named could not write at the stop the `dropped` line carrying the count of lines it lost or could not write.
    TraceLossUnreported {
        file: TraceFileKind,
        unreported: NonZeroU64,
    },
    /// The process started the command of that name, which starts an endpoint.
    Started { command: &'static str },
    /// The environment variable names a proxy that is no web proxy, so the way to the relays is chosen without it.
    ProxyPassedOver { variable: Variable },
    /// The process ends with the exit status.
    Exited { status: ExitStatus },
    /// A thread panicked at the source location, its message left out.
    Panicked(PanicLocation),
    /// The session claimed the card, and the node assigned itself the handle.
    Claimed(ClaimedCard),
    /// The session left the network to one that holds its key too: when each joined, by its own clock, and over what span this one heard the other.
    Superseded {
        joined_ms: u64,
        successor_joined_ms: u64,
        heard_over: Duration,
    },
    /// A join was refused with the code, whether its checks or the session refused it.
    ClaimRefused { code: ErrorCode },
    /// The join under the name the server was started with was refused with the code, which no call awaits.
    JoinAtStartRefused { name: Handle, code: ErrorCode },
    /// Standard input ended, which starts Stopping.
    InputEnded,
    /// A signal arrived: the first starts the Stopping of a session, which a second ends at once, and ends a command that a person typed beside a keeper.
    SignalReceived { signal: ShutdownSignal },
    /// The stopping session, which refuses every Message from here on, handed its stop to the presence loop, which sends the Departure unless a later session of the key was heard.
    DepartureHandedOver,
    /// The stopping session released the locks on its member's key, that of this machine and, by the end of its run, that of a keeper.
    LockReleased,
    /// The run of the keeper that holds the key of this session's member ended, and the session goes on as that member.
    KeeperEnded { verb: KeeperVerb, end: KeeperEnd },
    /// The keeper did not do what the verb asks, and the process goes on by the invitation alone.
    KeeperFailed {
        verb: KeeperVerb,
        refusal: KeeperRefusal,
    },
    /// The stopping session's step that rewrites the network configuration when a held record is newer than the file's ended as the rewrite says.
    ConfigurationRewriteDecided(ConfigurationRewrite),
    /// The stopping session dropped every direct connection it held.
    HeldConnectionsDropped,
    /// The stopping session waited out the departure wait, so the process may exit.
    DepartureWaitOver { waited: Duration },
}

/// What the stopping step that rewrites the network configuration did (spec:784).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigurationRewrite {
    /// A held record was newer than the kept one, and the file was rewritten or the keeper took it.
    Saved,
    /// No held record was newer than the kept one, or nothing keeps the configuration, so nothing was written.
    NotNeeded,
    /// A held record was newer than the kept one, and it could not be kept.
    Failed,
}

impl ConfigurationRewrite {
    /// The word the events file writes the rewrite as.
    const fn word(self) -> &'static str {
        match self {
            Self::Saved => "saved",
            Self::NotNeeded => "not_needed",
            Self::Failed => "failed",
        }
    }
}

/// The source file and line a thread panicked at, taken from the panic's own location and from no other text.
pub struct PanicLocation {
    file: String,
    line: u32,
}

impl PanicLocation {
    /// The file and line of the location.
    #[must_use]
    pub fn of(location: &Location<'_>) -> Self {
        Self {
            file: location.file().to_owned(),
            line: location.line(),
        }
    }
}

/// Why a join failed once it had its member's key, each cause answering its own code.
pub enum ClaimFailure {
    /// The network configuration was refused.
    NetworkRefused(DoctorCommand, NodeError),
    /// The endpoint was not bound.
    EndpointUnbound(DoctorCommand, EndpointNotBound),
    /// The endpoint was not bound, its chosen port still held by an endpoint of this server's own earlier join.
    OwnPortNotLetGo(PortNotLetGo),
    /// The node did not start.
    NodeNotStarted(DoctorCommand, NodeError),
}

impl ClaimFailure {
    /// What the join that failed so lacked.
    pub(crate) fn lack(&self) -> Lack {
        match self {
            Self::EndpointUnbound(_, EndpointNotBound::PortHeld(held)) => {
                Lack::Port(PortNotHad::HeldByAnother(*held))
            }
            Self::OwnPortNotLetGo(port) => Lack::Port(PortNotHad::NotLetGo(*port)),
            Self::NetworkRefused(doctor, _)
            | Self::EndpointUnbound(
                doctor,
                EndpointNotBound::Ipv6Unknown(_)
                | EndpointNotBound::AddressRefused(_)
                | EndpointNotBound::Refused(_),
            )
            | Self::NodeNotStarted(doctor, _) => Lack::OpenNetwork {
                doctor: doctor.clone(),
            },
        }
    }

    /// The error code the join that failed so answers with.
    pub(crate) fn answered_code(&self) -> ErrorCode {
        RefusedJoin::from(self.lack()).into()
    }
}

impl From<ClaimFailure> for Event {
    fn from(failure: ClaimFailure) -> Self {
        ProcessEvent::ClaimFailed(failure).into()
    }
}

impl ShutdownSignal {
    /// The name of the signal, as the events file and a failure to listen for it tell it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Terminate => "SIGTERM",
            Self::Interrupt => "SIGINT",
            Self::Hangup => "SIGHUP",
        }
    }
}

/// The word standard error names a trace file by.
const fn trace_file_word(file: TraceFileKind) -> &'static str {
    match file {
        TraceFileKind::Events => "events",
        TraceFileKind::Raw => "raw",
    }
}

/// What is said of a session whose keeper ended while it held the key.
fn key_held_no_more_line(verb: KeeperVerb, end: KeeperEnd) -> String {
    format!(
        "the program that holds this session's key by `{}` is gone: {end}. The session goes on, and nothing keeps another one from its name",
        verb.word()
    )
}

impl AreaEvent for ProcessEvent {
    type Name = ProcessEventName;

    fn name(&self) -> ProcessEventName {
        match self {
            Self::CommandFailed(_) => ProcessEventName::CommandFailed,
            Self::HostLineNotWritten(_) => ProcessEventName::HostLineNotWritten,
            Self::InvitedHostsNotMoved(_) => ProcessEventName::InvitedHostsNotMoved,
            Self::ClockBeforeUnixEpoch => ProcessEventName::ClockBeforeUnixEpoch,
            Self::ClaimFailed(ClaimFailure::NetworkRefused(..)) => {
                ProcessEventName::ClaimNetworkRefused
            }
            Self::ClaimFailed(
                ClaimFailure::EndpointUnbound(..) | ClaimFailure::OwnPortNotLetGo(..),
            ) => ProcessEventName::ClaimEndpointUnbound,
            Self::ClaimFailed(ClaimFailure::NodeNotStarted(..)) => {
                ProcessEventName::ClaimNodeNotStarted
            }
            Self::TraceNotStarted(_) => ProcessEventName::TraceNotStarted,
            Self::TraceNotDrained { .. } => ProcessEventName::TraceNotDrained,
            Self::TraceNotCut { .. } => ProcessEventName::TraceNotCut,
            Self::TraceLossUnreported { .. } => ProcessEventName::TraceLossUnreported,
            Self::Started { .. } => ProcessEventName::Started,
            Self::ProxyPassedOver { .. } => ProcessEventName::ProxyPassedOver,
            Self::Exited { .. } => ProcessEventName::Exited,
            Self::Panicked(_) => ProcessEventName::Panicked,
            Self::Claimed(_) => ProcessEventName::Claimed,
            Self::Superseded { .. } => ProcessEventName::Superseded,
            Self::ClaimRefused { .. } => ProcessEventName::ClaimRefused,
            Self::JoinAtStartRefused { .. } => ProcessEventName::JoinAtStartRefused,
            Self::InputEnded => ProcessEventName::InputEnded,
            Self::SignalReceived { .. } => ProcessEventName::SignalReceived,
            Self::DepartureHandedOver => ProcessEventName::DepartureHandedOver,
            Self::LockReleased => ProcessEventName::LockReleased,
            Self::KeeperEnded { .. } => ProcessEventName::KeeperEnded,
            Self::KeeperFailed { .. } => ProcessEventName::KeeperFailed,
            Self::ConfigurationRewriteDecided(_) => ProcessEventName::ConfigurationRewriteDecided,
            Self::HeldConnectionsDropped => ProcessEventName::HeldConnectionsDropped,
            Self::DepartureWaitOver { .. } => ProcessEventName::DepartureWaitOver,
        }
    }

    fn run_record_line(&self) -> Option<String> {
        match self {
            Self::Started { .. }
            | Self::Exited { .. }
            | Self::Panicked(_)
            | Self::Claimed(_)
            | Self::Superseded { .. }
            | Self::ClaimRefused { .. }
            | Self::InputEnded
            | Self::SignalReceived { .. }
            | Self::DepartureHandedOver
            | Self::LockReleased
            | Self::KeeperFailed { .. }
            | Self::ConfigurationRewriteDecided(_)
            | Self::HeldConnectionsDropped
            | Self::DepartureWaitOver { .. } => None,
            Self::CommandFailed(failure) => Some(failure.to_string()),
            Self::KeeperEnded { verb, end } => Some(key_held_no_more_line(*verb, *end)),
            Self::JoinAtStartRefused { name, code } => Some(format!(
                "did not join as {} at the start: {code}",
                name.as_str()
            )),
            Self::HostLineNotWritten(source) => Some(format!(
                "cannot write the host address line: {source}; the host goes on"
            )),
            Self::ProxyPassedOver { variable } => Some(format!(
                "estafette cannot use the proxy in {variable}, whose address names another kind of proxy than http://, and goes on without it: through the next proxy variable, or directly"
            )),
            Self::InvitedHostsNotMoved(not_moved) => Some(not_moved.to_string()),
            Self::ClockBeforeUnixEpoch => Some(CLOCK_BEFORE_UNIX_EPOCH.to_owned()),
            Self::ClaimFailed(failure) => {
                let code = failure.answered_code();
                let unbound = |cause: &dyn fmt::Display| {
                    format!(
                        "join answered {}: the endpoint was not bound: {cause}",
                        code.code()
                    )
                };
                Some(match failure {
                    ClaimFailure::NetworkRefused(_, source)
                    | ClaimFailure::NodeNotStarted(_, source) => {
                        format!("join answered {}: {source}", code.code())
                    }
                    ClaimFailure::EndpointUnbound(_, source) => unbound(source),
                    ClaimFailure::OwnPortNotLetGo(port) => unbound(port),
                })
            }
            Self::TraceNotStarted(refused) => Some(format!(
                "no debug trace is written: {}; once that is put right, the next start writes one",
                refused.cause()
            )),
            Self::TraceNotDrained { file, drain } => Some(format!(
                "the debug trace did not finish writing its {} file within {} ms of the stop: the file's last lines may be missing",
                trace_file_word(*file),
                drain.as_millis()
            )),
            Self::TraceNotCut { file, source } => Some(format!(
                "the debug trace could not cut its {} file back to its last line at the stop, so the file ends in zero bytes: {source}",
                trace_file_word(*file)
            )),
            Self::TraceLossUnreported { file, unreported } => Some(format!(
                "the debug trace could not write at the stop the count of {unreported} lines it lost or could not write in its {} file: the file does not say they are missing",
                trace_file_word(*file)
            )),
        }
    }

    fn fields(&self) -> EventFields {
        match self {
            Self::CommandFailed(_)
            | Self::HostLineNotWritten(_)
            | Self::InvitedHostsNotMoved(_)
            | Self::ClockBeforeUnixEpoch
            | Self::TraceNotStarted(_)
            | Self::TraceNotDrained { .. }
            | Self::TraceNotCut { .. }
            | Self::TraceLossUnreported { .. }
            | Self::InputEnded
            | Self::DepartureHandedOver
            | Self::LockReleased
            | Self::HeldConnectionsDropped => Vec::new(),
            Self::ClaimFailed(failure) => answered(&failure.answered_code()),
            Self::Started { command } => vec![
                (VERSION_FIELD, Value::from(env!("CARGO_PKG_VERSION"))),
                (COMMAND_FIELD, Value::from(*command)),
            ],
            Self::ProxyPassedOver { variable } => {
                vec![(VARIABLE_FIELD, Value::from(variable.name()))]
            }
            Self::Exited { status } => vec![(STATUS_FIELD, Value::from(u8::from(*status)))],
            Self::Panicked(location) => vec![
                (FILE_FIELD, Value::from(location.file.as_str())),
                (LINE_FIELD, Value::from(location.line)),
            ],
            Self::Claimed(claimed) => vec![
                (CARD_FIELD, Value::from(claimed.card.as_str())),
                (HANDLE_FIELD, Value::from(claimed.handle.as_str())),
            ],
            Self::ClaimRefused { code } | Self::JoinAtStartRefused { code, .. } => answered(code),
            Self::KeeperEnded { verb, end } => vec![
                (VERB_FIELD, Value::from(verb.word())),
                match end {
                    KeeperEnd::Status(status) => (STATUS_FIELD, Value::from(*status)),
                    KeeperEnd::Signal(signal) => (SIGNAL_FIELD, Value::from(*signal)),
                },
            ],
            Self::KeeperFailed { verb, refusal } => vec![
                (VERB_FIELD, Value::from(verb.word())),
                (FAILURE_FIELD, Value::from(refusal.without_its_sentence())),
            ],
            Self::ConfigurationRewriteDecided(rewrite) => {
                vec![(OUTCOME_FIELD, Value::from(rewrite.word()))]
            }
            Self::SignalReceived { signal } => {
                vec![(SIGNAL_FIELD, Value::from(signal.name()))]
            }
            Self::DepartureWaitOver { waited } => vec![(WAIT_FIELD, whole_milliseconds(*waited))],
            Self::Superseded {
                joined_ms,
                successor_joined_ms,
                heard_over,
            } => vec![
                (JOINED_FIELD, Value::from(*joined_ms)),
                (SUCCESSOR_JOINED_FIELD, Value::from(*successor_joined_ms)),
                (HEARD_FIELD, whole_milliseconds(*heard_over)),
            ],
        }
    }
}

/// The span in whole milliseconds, as the events file writes it.
fn whole_milliseconds(span: Duration) -> Value {
    Value::from(u64::try_from(span.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::tests::doctor_beside_a_keeper;
    use crate::event::test_fixtures::{bind_failure_on_a_taken_socket, run_record_of};

    #[test]
    fn exit_codes_are_those_of_spec_3_13() {
        let expected = [
            (ExitStatus::Success, 0_u8),
            (ExitStatus::Failure, 1),
            (ExitStatus::UsageError, 2),
            (ExitStatus::DoctorFoundFailedCheck, 3),
        ];
        for (status, code) in expected {
            assert_eq!(u8::from(status), code);
        }
    }

    #[tokio::test]
    async fn observability_decision_8_an_unbound_endpoint_renders_the_join_line_with_its_code() {
        let event: Event = ProcessEvent::ClaimFailed(ClaimFailure::EndpointUnbound(
            doctor_beside_a_keeper(),
            bind_failure_on_a_taken_socket().await,
        ))
        .into();

        let line = run_record_of(&event);

        assert!(
            line.starts_with("join answered unreachable: the endpoint was not bound: "),
            "{line}"
        );
    }
}
