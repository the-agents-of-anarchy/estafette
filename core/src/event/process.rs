use std::fmt;
use std::io;
use std::num::NonZeroU64;
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::time::Duration;

use estafette_trace::{TraceRefused, VERSION_FIELD, Variable};
use iroh::RelayUrl;
use serde_json::Value;
use tokio::task::JoinError;

use super::{AreaEvent, Event, EventFields, HANDLE_FIELD, OUTCOME_FIELD, STATUS_FIELD, answered};
use crate::config::InvitedHostsNotMoved;
use crate::dirs::TraceFileKind;
use crate::errors::{DoctorCommand, ErrorCode, PortNotLetGo};
use crate::handle::Handle;
use crate::keeper::{KeeperEnd, KeeperRefusal, KeeperVerb};
use crate::net::placement::EndpointNotBound;
use crate::node::{ClaimedCard, NodeError, ShutdownSignal};
use crate::refused_join::{Lack, NoMember, PortNotHad, RefusedJoin};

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

/// What running prepare-host again does where no file names the host it prepared.
pub const LOSS_OF_AN_UNRECORDED_LINE: &str = "the same command prints another line, and a second line for one domain makes a second host that takes the first one's members";

super::event_names! {
    /// The names of the process's events: its command, its clock and its claim.
    ProcessEventName {
        CommandFailed => "process.command_failed",
        NetworkCreated => "process.network_created",
        HostPrepared => "process.host_prepared",
        HostLineNotWritten => "process.host_line_not_written",
        HostNotNamedInNetworkFile => "process.host_not_named_in_network_file",
        NetworkServedFromMemory => "process.network_served_from_memory",
        InvitedHostsNotMoved => "process.invited_hosts_not_moved",
        FirstHostInvited => "process.first_host_invited",
        ClockBeforeUnixEpoch => "process.clock_before_unix_epoch",
        ClaimLockTaskFailed => "process.claim_lock_task_failed",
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

/// What a process alone holds of a network whose file the disk could not take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldInMemory {
    /// The network, where no file of it stands.
    Network,
    /// The hosts that its invitation adds to the file that stands.
    AddedHosts,
    /// The hosts that its invitation adds to a file that another program holds.
    AddedHostsOfAHeldFile,
}

/// What the running sessions of a network must do to reach its first host, after the words that name the network.
pub fn told_of_the_first_host(network_named: &str) -> String {
    format!(
        "{network_named} this is its first host, so every running session of the network must be started again to reach it"
    )
}

/// What is left to do once a prepared host serves, by where the network's file names it.
pub enum LeftToDo {
    /// The file here names it alone, and the guide has the steps to a second machine.
    StepsToASecondMachine { guide: &'static str },
    /// The file here names it beside others, through which running members learn of it.
    Nothing,
    /// No file here names it, so the machine that made the network must add it.
    AddItWhereTheNetworkWasMade { adding_command: String },
}

impl LeftToDo {
    /// What ends the line on a prepared host, from the period after its last sentence, empty where nothing is left.
    fn as_line_end(&self, network: &Handle) -> String {
        match self {
            Self::Nothing => String::new(),
            Self::StepsToASecondMachine { guide } => {
                format!(
                    ". {}. What is left to do once it serves: {guide}#add-a-second-machine",
                    told_of_the_first_host(&format!("For network {},", network.as_str()))
                )
            }
            Self::AddItWhereTheNetworkWasMade { adding_command } => format!(
                ". Nothing here records this host, so {LOSS_OF_AN_UNRECORDED_LINE}. Once it serves, run `{adding_command}` where the network was made, with the line that this host prints at its start, and then print the invitation there, since the one from before does not name this host"
            ),
        }
    }
}

/// What the process records of its command, its clock and the claim a join makes.
pub enum ProcessEvent {
    /// The command ended in failure, stated for whoever ran it.
    CommandFailed(Box<dyn std::error::Error + Send + Sync>),
    /// `network create`, or a session on a machine with no network, made the network, which names no host yet.
    NetworkCreated { network: Handle },
    /// `network prepare-host` added a host of that relay, whose setup line goes into the variable at the place.
    HostPrepared {
        network: Handle,
        relay: RelayUrl,
        variable: Variable,
        place: String,
        left_to_do: LeftToDo,
    },
    /// Standard output did not take the address line of the host being run.
    HostLineNotWritten(io::Error),
    /// The standing file of the network did not take the name of the host being run.
    HostNotNamedInNetworkFile { path: PathBuf, source: io::Error },
    /// The disk could not take the file of the network an invitation names, so the process alone holds what the file lacks.
    NetworkServedFromMemory {
        network: Handle,
        held: HeldInMemory,
        path: PathBuf,
        source: io::Error,
    },
    /// The invitation names hosts of the network at other relays than those they stay at.
    InvitedHostsNotMoved(InvitedHostsNotMoved),
    /// The invitation gave the network's file, which named no host, its first.
    FirstHostInvited { network: Handle },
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
    /// A signal arrived: the first starts Stopping, a second exits at once.
    SignalReceived { signal: ShutdownSignal },
    /// The stopping session, which refuses every Message from here on, handed its stop to the presence loop, which sends the Departure unless a later session of the key was heard.
    DepartureHandedOver,
    /// The stopping session released the lock on its member's key, by its card's sidecar or by the run of the keeper that holds it.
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

/// Why a join failed once it held or tried the card's sidecar lock, each cause answering its own code.
pub enum ClaimFailure {
    /// The sidecar lock task ended without a result.
    LockTaskFailed(DoctorCommand, JoinError),
    /// The network configuration was refused.
    NetworkRefused(DoctorCommand, NodeError),
    /// The endpoint was not bound.
    EndpointUnbound(DoctorCommand, EndpointNotBound),
    /// The endpoint was not bound, its chosen port still held by an endpoint of this server's own earlier join.
    OwnPortNotLetGo(DoctorCommand, PortNotLetGo),
    /// The node did not start.
    NodeNotStarted(DoctorCommand, NodeError),
}

impl ClaimFailure {
    /// What the join that failed so lacked.
    pub(crate) fn lack(&self) -> Lack {
        match self {
            Self::LockTaskFailed(doctor, _) => Lack::Member(NoMember::SidecarInvalid {
                doctor: doctor.clone(),
            }),
            Self::EndpointUnbound(doctor, EndpointNotBound::PortHeld(held)) => {
                Lack::Port(PortNotHad::HeldByAnother {
                    network: doctor.network().clone(),
                    held: *held,
                })
            }
            Self::OwnPortNotLetGo(doctor, port) => Lack::Port(PortNotHad::NotLetGo {
                network: doctor.network().clone(),
                port: *port,
            }),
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

/// The name of a signal as the events file writes it.
const fn signal_name(signal: ShutdownSignal) -> &'static str {
    match signal {
        ShutdownSignal::Terminate => "SIGTERM",
        ShutdownSignal::Interrupt => "SIGINT",
        ShutdownSignal::Hangup => "SIGHUP",
    }
}

/// The word standard error names a trace file by.
const fn trace_file_word(file: TraceFileKind) -> &'static str {
    match file {
        TraceFileKind::Events => "events",
        TraceFileKind::Raw => "raw",
    }
}

/// The line of a host that goes on past what it could not write.
fn goes_on_line(unwritten: &str, source: &io::Error) -> String {
    format!("cannot write {unwritten}: {source}; the host goes on")
}

/// The line of a host that the standing file of its network did not take.
fn not_named_line(path: &Path, source: &io::Error) -> String {
    goes_on_line(&format!("this host into {}", path.display()), source)
}

/// What is said of the part of a network that one process alone holds, with what would keep it.
fn served_from_memory_line(
    network: &Handle,
    held: HeldInMemory,
    path: &Path,
    source: &io::Error,
) -> String {
    let network = network.as_str();
    let added_hosts = || format!("the hosts that the invitation adds to network {network} are");
    let kept_by_a_written_disk = |kept: &str| {
        format!(
            "each start reads the invitation again, and a disk that can be written there keeps {kept}"
        )
    };
    let (held_alone, what_follows) = match held {
        HeldInMemory::Network => (
            format!("network {network} is"),
            kept_by_a_written_disk("the network"),
        ),
        HeldInMemory::AddedHosts => (added_hosts(), kept_by_a_written_disk("them")),
        HeldInMemory::AddedHostsOfAHeldFile => (
            added_hosts(),
            "the next start that finds the file free writes them".to_owned(),
        ),
    };
    format!(
        "{held_alone} held in memory alone, since its file cannot be written: {}: {source}; {what_follows}. Every host learned from now on is held in memory too.",
        path.display()
    )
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
            Self::NetworkCreated { .. } => ProcessEventName::NetworkCreated,
            Self::HostPrepared { .. } => ProcessEventName::HostPrepared,
            Self::HostLineNotWritten(_) => ProcessEventName::HostLineNotWritten,
            Self::HostNotNamedInNetworkFile { .. } => ProcessEventName::HostNotNamedInNetworkFile,
            Self::NetworkServedFromMemory { .. } => ProcessEventName::NetworkServedFromMemory,
            Self::InvitedHostsNotMoved(_) => ProcessEventName::InvitedHostsNotMoved,
            Self::FirstHostInvited { .. } => ProcessEventName::FirstHostInvited,
            Self::ClockBeforeUnixEpoch => ProcessEventName::ClockBeforeUnixEpoch,
            Self::ClaimFailed(ClaimFailure::LockTaskFailed(..)) => {
                ProcessEventName::ClaimLockTaskFailed
            }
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
            Self::NetworkCreated { network } => Some(format!(
                "created network {network}: sessions here can join it now. For sessions elsewhere, set up a host first; then it has an invitation",
                network = network.as_str()
            )),
            Self::HostPrepared {
                network,
                relay,
                variable,
                place,
                left_to_do,
            } => Some(format!(
                "prepared a host of network {network} at {relay}. The line on standard output is shown once: put it in {variable} {place}, and keep a copy where you keep passwords, since whoever reads it is that host and holds the network's secret{}",
                left_to_do.as_line_end(network),
                network = network.as_str()
            )),
            Self::HostLineNotWritten(source) => Some(goes_on_line("the host address line", source)),
            Self::HostNotNamedInNetworkFile { path, source } => Some(not_named_line(path, source)),
            Self::ProxyPassedOver { variable } => Some(format!(
                "estafette cannot use the proxy in {variable}, whose address names another kind of proxy than http://, and goes on without it: through the next proxy variable, or directly"
            )),
            Self::NetworkServedFromMemory {
                network,
                held,
                path,
                source,
            } => Some(served_from_memory_line(network, *held, path, source)),
            Self::InvitedHostsNotMoved(not_moved) => Some(not_moved.to_string()),
            Self::FirstHostInvited { network } => Some(told_of_the_first_host(&format!(
                "network {}:",
                network.as_str()
            ))),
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
                    ClaimFailure::LockTaskFailed(_, source) => format!(
                        "join answered {}: the task that locks the card's key file did not finish: {source}",
                        code.code()
                    ),
                    ClaimFailure::NetworkRefused(_, source)
                    | ClaimFailure::NodeNotStarted(_, source) => {
                        format!("join answered {}: {source}", code.code())
                    }
                    ClaimFailure::EndpointUnbound(_, source) => unbound(source),
                    ClaimFailure::OwnPortNotLetGo(_, port) => unbound(port),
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
            | Self::NetworkCreated { .. }
            | Self::HostPrepared { .. }
            | Self::HostLineNotWritten(_)
            | Self::HostNotNamedInNetworkFile { .. }
            | Self::NetworkServedFromMemory { .. }
            | Self::InvitedHostsNotMoved(_)
            | Self::FirstHostInvited { .. }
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
                vec![(SIGNAL_FIELD, Value::from(signal_name(*signal)))]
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
    use crate::errors::tests::doctor_of_the_default_cards;
    use crate::event::test_fixtures::{
        bind_failure_on_a_taken_socket, cancelled_task_failure, run_record_of,
    };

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
    async fn observability_decision_8_a_failed_lock_task_renders_the_join_line_with_its_code() {
        let event: Event = ProcessEvent::ClaimFailed(ClaimFailure::LockTaskFailed(
            doctor_of_the_default_cards("acme"),
            cancelled_task_failure().await,
        ))
        .into();

        let line = run_record_of(&event);

        assert!(
            line.starts_with(
                "join answered sidecar_invalid: the task that locks the card's key file did not finish: "
            ),
            "{line}"
        );
    }

    #[tokio::test]
    async fn observability_decision_8_an_unbound_endpoint_renders_the_join_line_with_its_code() {
        let event: Event = ProcessEvent::ClaimFailed(ClaimFailure::EndpointUnbound(
            doctor_of_the_default_cards("acme"),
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
