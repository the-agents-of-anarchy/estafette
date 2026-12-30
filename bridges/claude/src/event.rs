use std::io;
use std::num::NonZeroU64;
use std::path::PathBuf;
use std::time::Duration;

use estafette_bridge_claude::discover::{BinarySocket, Pid};
use estafette_bridge_claude::inbox_client::{InboxClientError, InboxFrame};
use estafette_bridge_claude::inject::{InjectError, NoticeOutcome, RefusedSenderName};
use estafette_bridge_claude::peer_process::ForeignListener;
use estafette_trace::{FRAME_FIELD, MESSAGE_FIELD, TraceRefused, VERSION_FIELD};
use serde_json::Value;

use crate::{CommandError, usage};

const BRIDGE_VERSION: &str = env!("CARGO_PKG_VERSION");
const BRIDGE_PID_FIELD: &str = "bridge_pid";
const HARNESS_PID_FIELD: &str = "harness_pid";
const BINARY_PID_FIELD: &str = "binary_pid";
const REASON_FIELD: &str = "reason";

/// The facts an event carries into the events file after its name, each a key and a JSON value.
pub type EventFields = Vec<(&'static str, Value)>;

/// Declares the fixed names of the bridge's events: a fieldless enum, every value of it in `ALL`, and each value's name text.
macro_rules! bridge_event_names {
    ($($variant:ident => $text:literal),* $(,)?) => {
        /// The fixed name of each event of the bridge, as the events file writes it.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum BridgeEventName {
            $($variant),*
        }

        impl BridgeEventName {
            /// Every name an event of the bridge can carry.
            #[cfg(test)]
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];

            /// The name as the events file writes it.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),*
                }
            }
        }
    };
}

bridge_event_names! {
    Started => "process.started",
    Alive => "process.alive",
    UsageRefused => "process.usage_refused",
    AlreadyServed => "process.already_served",
    CommandFailed => "process.command_failed",
    ConfigDirectoryNotMade => "process.config_directory_not_made",
    TraceNotStarted => "process.trace_not_started",
    TraceNotDrained => "process.trace_not_drained",
    TraceNotCut => "process.trace_not_cut",
    TraceLossUnreported => "process.trace_loss_unreported",
    InboxConnected => "inbox.connected",
    InboxClosed => "inbox.closed",
    InboxForeign => "inbox.foreign",
    InboxLost => "inbox.lost",
    FrameReceived => "frame.received",
    FrameDroppedByRateLimit => "frame.dropped_by_rate_limit",
    FrameDroppedSenderNameRefused => "frame.dropped_sender_name_refused",
    NoticeWritten => "notice.written",
    NoticeConnectFailed => "notice.connect_failed",
    NoticeWriteFailed => "notice.write_failed",
    DroppedFramesNotWritten => "dropped_frames.not_written",
    LossOfNameTold => "membership.loss_told",
    LossOfNameNotTold => "membership.loss_not_told",
}

/// What names one inbox frame in the events file: its message id and its number on its socket, never its sender or body.
#[derive(Debug)]
pub struct FrameIds {
    message: String,
    seq: u64,
}

impl FrameIds {
    /// The ids of the frame.
    pub fn of(frame: &InboxFrame) -> Self {
        Self {
            message: frame.id.clone(),
            seq: frame.seq,
        }
    }

    /// The frame's message id and number as fields of the events file.
    fn fields(&self) -> EventFields {
        vec![
            (MESSAGE_FIELD, Value::from(self.message.as_str())),
            (FRAME_FIELD, Value::from(self.seq)),
        ]
    }
}

/// One event of the bridge: those of `spec/observability.md` decision 10 and every line it writes to standard error.
#[derive(Debug)]
pub enum BridgeEvent {
    /// The bridge started serving the harness process.
    Started { harness_pid: Pid },
    /// The bridge still serves the harness process, written every `ALIVE_LINE_PERIOD` so the events file of a live bridge is never taken for an old run's.
    Alive,
    /// The command line was neither `run` nor `doctor` in a form either takes.
    UsageRefused,
    /// Another bridge of the harness process still stood after one or two polls, so this one ends and leaves it the session.
    AlreadyServed { bridge_pid: Pid, harness_pid: Pid },
    /// The command ended in failure, stated for whoever ran it.
    CommandFailed(CommandError),
    /// The configuration directory could not be made, which the bridge goes on without.
    ConfigDirectoryNotMade { path: PathBuf, source: io::Error },
    /// The debug trace could not start, which the bridge goes on without.
    TraceNotStarted(TraceRefused),
    /// The writer of the events file did not report within the drain bound at the stop that it took every queued line.
    TraceNotDrained { drain: Duration },
    /// The events file could not be cut back to its last line at the stop.
    TraceNotCut(io::Error),
    /// The events file could not take at the stop the `dropped` line carrying the count of lines it lost or could not write.
    TraceLossUnreported { unreported: NonZeroU64 },
    /// The inbox socket took the bridge's connection.
    InboxConnected { binary_pid: Pid },
    /// The inbox socket closed the bridge's connection, which the bridge opens again.
    InboxClosed { binary_pid: Pid },
    /// The following of one inbox socket ended, on an error or because another process listens on it; the next poll that finds its process tries it again.
    InboxLost {
        socket: BinarySocket,
        error: InboxClientError,
    },
    /// A frame arrived from the inbox socket of the binary process named.
    FrameReceived { binary_pid: Pid, frame: FrameIds },
    /// The rate limit dropped the frame, so no notice was written.
    FrameDroppedByRateLimit { frame: FrameIds },
    /// The frame's sender name would not survive the harness's envelope rebuild, so the frame was dropped and no notice was written.
    FrameDroppedSenderNameRefused {
        frame: FrameIds,
        sender: RefusedSenderName,
    },
    /// The frame's notice was written into the session.
    NoticeWritten { frame: FrameIds },
    /// The frame's notice was not written into the session.
    NoticeNotWritten { frame: FrameIds, error: InjectError },
    /// The count of dropped frames could not be written where the doctor reads it.
    DroppedFramesNotWritten(io::Error),
    /// The session was told that it is in no network any more, in the words of the server of the binary process named.
    LossOfNameTold { binary_pid: Pid },
    /// That word could not be written into the session.
    LossOfNameNotTold { binary_pid: Pid, error: InjectError },
}

impl BridgeEvent {
    /// The event of what became of the frame's notice.
    pub fn of_notice(frame: FrameIds, outcome: Result<NoticeOutcome, InjectError>) -> Self {
        match outcome {
            Ok(NoticeOutcome::Written) => Self::NoticeWritten { frame },
            Ok(NoticeOutcome::DroppedByRateLimit) => Self::FrameDroppedByRateLimit { frame },
            Ok(NoticeOutcome::DroppedSenderNameRefused(sender)) => {
                Self::FrameDroppedSenderNameRefused { frame, sender }
            }
            Err(error) => Self::NoticeNotWritten { frame, error },
        }
    }

    /// The fixed name the events file writes for this event.
    pub const fn name(&self) -> BridgeEventName {
        match self {
            Self::Started { .. } => BridgeEventName::Started,
            Self::Alive => BridgeEventName::Alive,
            Self::UsageRefused => BridgeEventName::UsageRefused,
            Self::AlreadyServed { .. } => BridgeEventName::AlreadyServed,
            Self::CommandFailed(_) => BridgeEventName::CommandFailed,
            Self::ConfigDirectoryNotMade { .. } => BridgeEventName::ConfigDirectoryNotMade,
            Self::TraceNotStarted(_) => BridgeEventName::TraceNotStarted,
            Self::TraceNotDrained { .. } => BridgeEventName::TraceNotDrained,
            Self::TraceNotCut(_) => BridgeEventName::TraceNotCut,
            Self::TraceLossUnreported { .. } => BridgeEventName::TraceLossUnreported,
            Self::InboxConnected { .. } => BridgeEventName::InboxConnected,
            Self::InboxClosed { .. } => BridgeEventName::InboxClosed,
            Self::InboxLost {
                error: InboxClientError::ForeignListener(_),
                ..
            } => BridgeEventName::InboxForeign,
            Self::InboxLost { .. } => BridgeEventName::InboxLost,
            Self::FrameReceived { .. } => BridgeEventName::FrameReceived,
            Self::FrameDroppedByRateLimit { .. } => BridgeEventName::FrameDroppedByRateLimit,
            Self::FrameDroppedSenderNameRefused { .. } => {
                BridgeEventName::FrameDroppedSenderNameRefused
            }
            Self::NoticeWritten { .. } => BridgeEventName::NoticeWritten,
            Self::NoticeNotWritten {
                error: InjectError::ConnectFailed(_),
                ..
            } => BridgeEventName::NoticeConnectFailed,
            Self::NoticeNotWritten {
                error: InjectError::WriteFailed(_),
                ..
            } => BridgeEventName::NoticeWriteFailed,
            Self::DroppedFramesNotWritten(_) => BridgeEventName::DroppedFramesNotWritten,
            Self::LossOfNameTold { .. } => BridgeEventName::LossOfNameTold,
            Self::LossOfNameNotTold { .. } => BridgeEventName::LossOfNameNotTold,
        }
    }

    /// The facts this event carries into the events file, never a message body, sender, token, path or error text.
    pub fn fields(&self) -> EventFields {
        match self {
            Self::Started { harness_pid } => vec![
                (VERSION_FIELD, Value::from(BRIDGE_VERSION)),
                (HARNESS_PID_FIELD, Value::from(harness_pid.0)),
            ],
            Self::AlreadyServed {
                bridge_pid,
                harness_pid,
            } => vec![
                (BRIDGE_PID_FIELD, Value::from(bridge_pid.0)),
                (HARNESS_PID_FIELD, Value::from(harness_pid.0)),
            ],
            Self::InboxConnected { binary_pid }
            | Self::InboxClosed { binary_pid }
            | Self::LossOfNameTold { binary_pid }
            | Self::LossOfNameNotTold { binary_pid, .. } => {
                vec![binary_pid_field(*binary_pid)]
            }
            Self::InboxLost { socket, error } => vec![
                binary_pid_field(socket.pid()),
                (REASON_FIELD, Value::from(inbox_loss_reason(error))),
            ],
            Self::FrameReceived { binary_pid, frame } => {
                let mut fields = vec![binary_pid_field(*binary_pid)];
                fields.extend(frame.fields());
                fields
            }
            Self::FrameDroppedByRateLimit { frame }
            | Self::FrameDroppedSenderNameRefused { frame, .. }
            | Self::NoticeWritten { frame }
            | Self::NoticeNotWritten { frame, .. } => frame.fields(),
            Self::UsageRefused
            | Self::Alive
            | Self::CommandFailed(_)
            | Self::ConfigDirectoryNotMade { .. }
            | Self::TraceNotStarted(_)
            | Self::TraceNotDrained { .. }
            | Self::TraceNotCut(_)
            | Self::TraceLossUnreported { .. }
            | Self::DroppedFramesNotWritten(_) => Vec::new(),
        }
    }

    /// The line this event writes to standard error, none for an event of the events file alone.
    pub fn run_record_line(&self) -> Option<String> {
        match self {
            Self::Started { .. }
            | Self::Alive
            | Self::InboxConnected { .. }
            | Self::InboxClosed { .. }
            | Self::FrameReceived { .. }
            | Self::FrameDroppedByRateLimit { .. }
            | Self::NoticeWritten { .. }
            | Self::LossOfNameTold { .. } => None,
            Self::UsageRefused => Some(usage()),
            Self::AlreadyServed {
                bridge_pid,
                harness_pid,
            } => Some(format!(
                "bridge {bridge_pid} already serves process {harness_pid}"
            )),
            Self::CommandFailed(error) => Some(error.to_string()),
            Self::ConfigDirectoryNotMade { path, source } => Some(format!(
                "no configuration directory is made: cannot create {}: {source}; the bridge serves without it",
                path.display()
            )),
            Self::TraceNotStarted(refused) => Some(format!(
                "no debug trace is written: {}; once that is put right, the next start writes one",
                refused.cause()
            )),
            Self::TraceNotDrained { drain } => Some(format!(
                "the debug trace did not finish writing its events file within {} ms of the stop: the file's last lines may be missing",
                drain.as_millis()
            )),
            Self::TraceNotCut(error) => Some(format!(
                "the debug trace could not cut its events file back to its last line at the stop, so the file ends in zero bytes: {error}"
            )),
            Self::TraceLossUnreported { unreported } => Some(format!(
                "the debug trace could not write at the stop the count of {unreported} lines it lost or could not write in its events file: the file does not say they are missing"
            )),
            Self::InboxLost { socket, error } => {
                Some(format!("{}: {error}", socket.path().display()))
            }
            Self::FrameDroppedSenderNameRefused { sender, .. } => Some(sender.to_string()),
            Self::NoticeNotWritten { error, .. } | Self::LossOfNameNotTold { error, .. } => {
                Some(error.to_string())
            }
            Self::DroppedFramesNotWritten(error) => {
                Some(format!("cannot write the dropped-frame count: {error}"))
            }
        }
    }
}

/// The pid of the binary process an inbox socket belongs to, as a field of the events file.
fn binary_pid_field(binary_pid: Pid) -> (&'static str, Value) {
    (BINARY_PID_FIELD, Value::from(binary_pid.0))
}

/// The word the events file names an inbox socket's loss by.
const fn inbox_loss_reason(error: &InboxClientError) -> &'static str {
    match error {
        InboxClientError::ConnectFailed(_) => "connect_failed",
        InboxClientError::ForeignListener(ForeignListener::Process(_)) => "another_process_listens",
        InboxClientError::ForeignListener(ForeignListener::OutOfSight) => {
            "process_out_of_sight_listens"
        }
        InboxClientError::ForeignListener(ForeignListener::Untold(_)) => "listener_untold",
        InboxClientError::FirstLineFailed(_) => "resume_request_failed",
        InboxClientError::ReadFailed(_) => "read_failed",
        InboxClientError::MalformedFrame(_) => "malformed_frame",
        InboxClientError::FrameLineTooLong => "frame_line_too_long",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const SPEC_FORMAT_VERSION: u64 = 3;
    const SPEC_DROPPED_LINE_NAME: &str = "dropped";
    const PINNED_EVENT_NAMES: [&str; 23] = [
        "process.started",
        "process.alive",
        "process.usage_refused",
        "process.already_served",
        "process.command_failed",
        "process.config_directory_not_made",
        "process.trace_not_started",
        "process.trace_not_drained",
        "process.trace_not_cut",
        "process.trace_loss_unreported",
        "inbox.connected",
        "inbox.closed",
        "inbox.foreign",
        "inbox.lost",
        "frame.received",
        "frame.dropped_by_rate_limit",
        "frame.dropped_sender_name_refused",
        "notice.written",
        "notice.connect_failed",
        "notice.write_failed",
        "dropped_frames.not_written",
        "membership.loss_told",
        "membership.loss_not_told",
    ];

    #[test]
    fn observability_decision_11_every_bridge_event_name_and_the_format_version_are_pinned_apart_from_the_writers_own_line()
     {
        let named: Vec<&str> = BridgeEventName::ALL
            .iter()
            .map(|name| name.as_str())
            .collect();
        let distinct: BTreeSet<&str> = named.iter().copied().collect();

        assert_eq!(distinct.len(), named.len(), "{named:?}");
        assert_eq!(distinct, BTreeSet::from(PINNED_EVENT_NAMES));
        assert_eq!(estafette_trace::DROPPED_LINE_NAME, SPEC_DROPPED_LINE_NAME);
        assert!(!distinct.contains(estafette_trace::DROPPED_LINE_NAME));
        assert_eq!(estafette_trace::FORMAT_VERSION, SPEC_FORMAT_VERSION);
    }
}
