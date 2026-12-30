use std::convert::Infallible;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::discover::Pid;
use crate::peer_process::{ForeignListener, InboxStream, PeerProcess};
use crate::whose::Whose;

const RECONNECT_PAUSE: Duration = Duration::from_millis(500);
const FRAME_LINE_TERMINATOR_BYTE: u8 = b'\n';
const WIRE_STRUCTURE_MAX_BYTES: u64 = 1_114_112;
const WORST_CASE_ESCAPED_BYTES_PER_TEXT_BYTE: u64 = 6;
const FRAME_FIELDS_ALLOWANCE_BYTES: u64 = 4096;
const MAX_FRAME_LINE_BYTES: u64 = WIRE_STRUCTURE_MAX_BYTES
    .saturating_mul(WORST_CASE_ESCAPED_BYTES_PER_TEXT_BYTE)
    .saturating_add(FRAME_FIELDS_ALLOWANCE_BYTES);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct InboxFrame {
    pub seq: u64,
    pub id: String,
    pub from: String,
    pub body: String,
}

/// A change of one connection to an inbox socket while it is followed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InboxConnection {
    /// The socket took the connection.
    Opened,
    /// The socket closed the connection; the following reconnects.
    Closed,
}

/// The first line of a client, which asks for the frames after `since`, or without it for one look, and whose the server is.
#[derive(Serialize)]
struct FirstLine {
    #[serde(skip_serializing_if = "Option::is_none")]
    since: Option<u64>,
    whose: bool,
}

impl FirstLine {
    /// Asks for the frames after the seq, and whose the server is before them and at each change.
    const fn following_from(since: u64) -> Self {
        Self {
            since: Some(since),
            whose: true,
        }
    }

    /// Asks whose the server is now and nothing more, which counts as taking up no message.
    const fn looking() -> Self {
        Self {
            since: None,
            whose: true,
        }
    }
}

/// One line that an inbox socket writes.
enum InboxLine {
    Whose(Whose),
    Frame(InboxFrame),
}

#[derive(Debug)]
pub enum InboxClientError {
    ConnectFailed(io::Error),
    ForeignListener(ForeignListener),
    FirstLineFailed(io::Error),
    ReadFailed(io::Error),
    MalformedFrame(MalformedFrameFault),
    FrameLineTooLong,
}

impl fmt::Display for InboxClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConnectFailed(source) => {
                write!(formatter, "cannot connect to the inbox socket: {source}")
            }
            Self::ForeignListener(listener) => listener.fmt(formatter),
            Self::FirstLineFailed(source) => write!(
                formatter,
                "cannot write the first line to the inbox socket: {source}"
            ),
            Self::ReadFailed(source) => write!(formatter, "cannot read the inbox socket: {source}"),
            Self::MalformedFrame(fault) => write!(
                formatter,
                "the inbox socket sent a frame it cannot read: {fault}"
            ),
            Self::FrameLineTooLong => write!(
                formatter,
                "the inbox socket sent a frame line over {MAX_FRAME_LINE_BYTES} bytes"
            ),
        }
    }
}

/// Where and of what kind a frame line is malformed, holding no text of the frame.
#[derive(Debug)]
pub struct MalformedFrameFault {
    kind: &'static str,
    line: usize,
    column: usize,
}

impl MalformedFrameFault {
    fn of(error: &serde_json::Error) -> Self {
        Self {
            kind: fault_kind(error.classify()),
            line: error.line(),
            column: error.column(),
        }
    }
}

impl fmt::Display for MalformedFrameFault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} at line {} column {}",
            self.kind, self.line, self.column
        )
    }
}

/// Names the kind of a JSON fault in words that carry no text of the frame.
const fn fault_kind(category: serde_json::error::Category) -> &'static str {
    match category {
        serde_json::error::Category::Io => "a read fault",
        serde_json::error::Category::Syntax => "a syntax error",
        serde_json::error::Category::Data => "a wrongly typed or missing field",
        serde_json::error::Category::Eof => "an unexpected end of the line",
    }
}

impl std::error::Error for InboxClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ConnectFailed(source)
            | Self::ForeignListener(ForeignListener::Untold(source))
            | Self::FirstLineFailed(source)
            | Self::ReadFailed(source) => Some(source),
            Self::ForeignListener(ForeignListener::Process(_) | ForeignListener::OutOfSight)
            | Self::MalformedFrame(_)
            | Self::FrameLineTooLong => None,
        }
    }
}

/// Opens connections to one unix socket, an inbox socket or the harness's messaging socket.
pub trait UnixStreamConnector {
    type Stream: Read + Write;

    /// Opens one connection to the socket.
    /// # Errors
    /// Returns the `io::Error` of the failed connection.
    fn connect(&mut self) -> io::Result<Self::Stream>;
}

pub struct PathSocketConnector {
    socket_path: PathBuf,
    answers_within: Option<Duration>,
}

impl PathSocketConnector {
    /// Names the socket every connection goes to.
    #[must_use]
    pub const fn new(socket_path: PathBuf) -> Self {
        Self {
            socket_path,
            answers_within: None,
        }
    }

    /// Names the socket every connection goes to, where a read that waits longer than the time given fails.
    #[must_use]
    pub const fn answering_within(socket_path: PathBuf, time: Duration) -> Self {
        Self {
            socket_path,
            answers_within: Some(time),
        }
    }
}

impl UnixStreamConnector for PathSocketConnector {
    type Stream = UnixStream;

    fn connect(&mut self) -> io::Result<UnixStream> {
        let stream = UnixStream::connect(&self.socket_path)?;
        stream.set_read_timeout(self.answers_within)?;
        Ok(stream)
    }
}

/// Opens one connection to an inbox socket and keeps it only when the system names the process the socket was found by as the one that listens.
/// # Errors
/// Returns the `InboxClientError` of a failed connection, or of a listener not known to be that process.
fn connect_to_inbox_of<C: UnixStreamConnector<Stream: PeerProcess>>(
    found_process: Pid,
    connector: &mut C,
) -> Result<InboxStream<C::Stream>, InboxClientError> {
    let connection = connector
        .connect()
        .map_err(InboxClientError::ConnectFailed)?;
    InboxStream::of_found_process(connection, found_process)
        .map_err(InboxClientError::ForeignListener)
}

/// Why a look at an inbox socket did not show whose the server is.
#[derive(Debug)]
pub enum LookFailed {
    Client(InboxClientError),
    ClosedWithoutAWord,
}

impl From<InboxClientError> for LookFailed {
    fn from(error: InboxClientError) -> Self {
        Self::Client(error)
    }
}

impl fmt::Display for LookFailed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Client(error) => error.fmt(formatter),
            Self::ClosedWithoutAWord => {
                formatter.write_str("the inbox socket closed without saying whose the server is")
            }
        }
    }
}

impl std::error::Error for LookFailed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Client(error) => Some(error),
            Self::ClosedWithoutAWord => None,
        }
    }
}

/// Asks the found process once whose server it is, without counting as a client that takes up its messages.
/// # Errors
/// Returns the `LookFailed` of a socket that cannot be asked, is another process's, or tells nothing.
pub fn look_whose<C: UnixStreamConnector<Stream: PeerProcess>>(
    found_process: Pid,
    connector: &mut C,
) -> Result<Whose, LookFailed> {
    let mut stream = connect_to_inbox_of(found_process, connector)?;
    write_first_line(&mut stream, &FirstLine::looking())
        .map_err(InboxClientError::FirstLineFailed)?;
    let told =
        read_complete_line(&mut BufReader::new(stream))?.ok_or(LookFailed::ClosedWithoutAWord)?;
    Ok(parse_unechoed(&told)?)
}

/// Delivers each inbox frame of the found process above `since` once, in order, and whose the server says it is, across reconnections, each of which it reports as opened and closed.
/// # Errors
/// Returns the `InboxClientError` that ended the following; a closed socket alone never ends it.
pub fn follow_inbox<C: UnixStreamConnector<Stream: PeerProcess>>(
    found_process: Pid,
    connector: &mut C,
    since: u64,
    wait_before_reconnect: &mut impl FnMut(Duration),
    report_connection: &mut impl FnMut(InboxConnection),
    hear_whose: &mut impl FnMut(&Whose),
    deliver_frame: &mut impl FnMut(&InboxFrame),
) -> Result<Infallible, InboxClientError> {
    let mut last_seq = since;
    loop {
        let stream = connect_to_inbox_of(found_process, connector)?;
        report_connection(InboxConnection::Opened);
        last_seq = deliver_until_close(stream, last_seq, hear_whose, deliver_frame)?;
        report_connection(InboxConnection::Closed);
        wait_before_reconnect(RECONNECT_PAUSE);
    }
}

/// Asks for the frames after `since` and hands on each newer one, and whose the server is, until the stream closes, giving the last seq seen.
fn deliver_until_close(
    mut stream: InboxStream<impl Read + Write>,
    since: u64,
    hear_whose: &mut impl FnMut(&Whose),
    deliver_frame: &mut impl FnMut(&InboxFrame),
) -> Result<u64, InboxClientError> {
    write_first_line(&mut stream, &FirstLine::following_from(since))
        .map_err(InboxClientError::FirstLineFailed)?;
    let mut reader = BufReader::new(stream);
    let mut last_seq = since;
    while let Some(line) = read_complete_line(&mut reader)? {
        match parse_line(&line)? {
            InboxLine::Whose(whose) => hear_whose(&whose),
            InboxLine::Frame(frame) if frame.seq > last_seq => {
                last_seq = frame.seq;
                deliver_frame(&frame);
            }
            InboxLine::Frame(_replayed) => {}
        }
    }
    Ok(last_seq)
}

/// Writes what the client asks for as one terminated line.
fn write_first_line(
    stream: &mut InboxStream<impl Write>,
    first_line: &FirstLine,
) -> io::Result<()> {
    let mut request = serde_json::to_string(first_line)?;
    request.push(char::from(FRAME_LINE_TERMINATOR_BYTE));
    stream.write_all(request.as_bytes())?;
    stream.flush()
}

/// Reads one terminated line within the frame line cap, giving none at the end of the stream.
fn read_complete_line(
    reader: &mut BufReader<InboxStream<impl Read>>,
) -> Result<Option<String>, InboxClientError> {
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take(MAX_FRAME_LINE_BYTES)
        .read_until(FRAME_LINE_TERMINATOR_BYTE, &mut bytes)
        .map_err(InboxClientError::ReadFailed)?;
    if bytes.last() != Some(&FRAME_LINE_TERMINATOR_BYTE) {
        return if u64::try_from(bytes.len()).is_ok_and(|length| length >= MAX_FRAME_LINE_BYTES) {
            Err(InboxClientError::FrameLineTooLong)
        } else {
            Ok(None)
        };
    }
    bytes.pop();
    String::from_utf8(bytes).map(Some).map_err(|error| {
        InboxClientError::ReadFailed(io::Error::new(io::ErrorKind::InvalidData, error))
    })
}

/// Parses one line of a followed socket, which is a frame unless it says whose the server is.
fn parse_line(line: &str) -> Result<InboxLine, InboxClientError> {
    serde_json::from_str(line).map_or_else(
        |_no_word_of_the_server| parse_unechoed(line).map(InboxLine::Frame),
        |whose| Ok(InboxLine::Whose(whose)),
    )
}

/// Parses one line, refusing it without echoing any of its text.
fn parse_unechoed<Told: DeserializeOwned>(line: &str) -> Result<Told, InboxClientError> {
    serde_json::from_str(line)
        .map_err(|error| InboxClientError::MalformedFrame(MalformedFrameFault::of(&error)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seeded::next_below;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::io::Cursor;
    use std::rc::Rc;

    const FOUND_PROCESS: Pid = Pid(101);

    /// Streams of scripted sockets, each of which the found process listens on.
    macro_rules! listened_on_by_the_found_process {
        ($($stream:ident),*) => {$(
            impl PeerProcess for $stream {
                fn peer_pid(&self) -> io::Result<Pid> {
                    Ok(FOUND_PROCESS)
                }
            }
        )*};
    }

    listened_on_by_the_found_process!(ScriptedStream, BrokenStream, EndlessLineStream);

    struct ScriptedStream {
        replies: Cursor<Vec<u8>>,
        requests: Rc<RefCell<Vec<String>>>,
        request_bytes: Vec<u8>,
    }

    impl Read for ScriptedStream {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.replies.read(buffer)
        }
    }

    impl Write for ScriptedStream {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.request_bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.requests.borrow_mut().push(
                String::from_utf8_lossy(&std::mem::take(&mut self.request_bytes)).into_owned(),
            );
            Ok(())
        }
    }

    struct ScriptedConnector {
        connections: VecDeque<String>,
        requests: Rc<RefCell<Vec<String>>>,
    }

    impl UnixStreamConnector for ScriptedConnector {
        type Stream = ScriptedStream;

        fn connect(&mut self) -> io::Result<ScriptedStream> {
            let replies = self
                .connections
                .pop_front()
                .ok_or_else(|| io::Error::from(io::ErrorKind::ConnectionRefused))?;
            Ok(ScriptedStream {
                replies: Cursor::new(replies.into_bytes()),
                requests: Rc::clone(&self.requests),
                request_bytes: Vec::new(),
            })
        }
    }

    const NO_FRAME_HANDLED_YET: u64 = 0;

    struct Followed {
        delivered: Vec<InboxFrame>,
        pauses: Vec<Duration>,
        ended_with: InboxClientError,
    }

    enum BrokenOperation {
        Write,
        ReadAfterReplies,
    }

    struct BrokenStream {
        replies: Cursor<Vec<u8>>,
        broken_operation: BrokenOperation,
    }

    impl Read for BrokenStream {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            match (self.replies.read(buffer)?, &self.broken_operation) {
                (0, BrokenOperation::ReadAfterReplies) => {
                    Err(io::Error::from(io::ErrorKind::ConnectionReset))
                }
                (read_bytes, BrokenOperation::ReadAfterReplies | BrokenOperation::Write) => {
                    Ok(read_bytes)
                }
            }
        }
    }

    impl Write for BrokenStream {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            match self.broken_operation {
                BrokenOperation::Write => Err(io::Error::from(io::ErrorKind::BrokenPipe)),
                BrokenOperation::ReadAfterReplies => Ok(bytes.len()),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Connects once with the stream it holds and refuses every later connection.
    struct OneShotConnector<Stream>(Option<Stream>);

    impl<Stream: Read + Write> UnixStreamConnector for OneShotConnector<Stream> {
        type Stream = Stream;

        fn connect(&mut self) -> io::Result<Stream> {
            self.0
                .take()
                .ok_or_else(|| io::Error::from(io::ErrorKind::ConnectionRefused))
        }
    }

    fn follow_until_it_ends(
        connector: &mut impl UnixStreamConnector<Stream: PeerProcess>,
    ) -> (Vec<InboxFrame>, Vec<Duration>, InboxClientError) {
        let mut delivered = Vec::new();
        let mut pauses = Vec::new();
        let ended_with = follow_inbox(
            FOUND_PROCESS,
            connector,
            NO_FRAME_HANDLED_YET,
            &mut |pause| pauses.push(pause),
            &mut |_| {},
            &mut |_| {},
            &mut |received| delivered.push(received.clone()),
        )
        .expect_err("a followed inbox never returns Ok");
        (delivered, pauses, ended_with)
    }

    fn follow_broken(replies: String, broken_operation: BrokenOperation) -> Followed {
        let mut connector = OneShotConnector(Some(BrokenStream {
            replies: Cursor::new(replies.into_bytes()),
            broken_operation,
        }));
        let (delivered, pauses, ended_with) = follow_until_it_ends(&mut connector);
        Followed {
            delivered,
            pauses,
            ended_with,
        }
    }

    fn frame_line(seq: u64) -> String {
        format!(
            "{{\"seq\":{seq},\"id\":\"id-{seq}\",\"from\":\"from-{seq}\",\"body\":\"body {seq}\"}}\n"
        )
    }

    fn frame(seq: u64) -> InboxFrame {
        InboxFrame {
            seq,
            id: format!("id-{seq}"),
            from: format!("from-{seq}"),
            body: format!("body {seq}"),
        }
    }

    fn follow_scripted(connections: &[String]) -> (Vec<String>, Followed) {
        let requests = Rc::new(RefCell::new(Vec::new()));
        let mut connector = ScriptedConnector {
            connections: connections.iter().cloned().collect(),
            requests: Rc::clone(&requests),
        };
        let (delivered, pauses, ended_with) = follow_until_it_ends(&mut connector);
        let requests = requests.borrow().clone();
        (
            requests,
            Followed {
                delivered,
                pauses,
                ended_with,
            },
        )
    }

    #[test]
    fn spec_3_11_first_connection_asks_since_zero_and_delivers_replayed_frames_in_order() {
        let (requests, followed) =
            follow_scripted(&[format!("{}{}", frame_line(7), frame_line(9))]);
        assert_eq!(requests[0], "{\"since\":0,\"whose\":true}\n");
        assert_eq!(followed.delivered, vec![frame(7), frame(9)]);
    }

    #[test]
    fn spec_3_12_step_5_reconnect_asks_since_the_last_seq_seen() {
        let (requests, followed) = follow_scripted(&[
            format!("{}{}", frame_line(3), frame_line(4)),
            frame_line(8),
            String::new(),
        ]);
        assert_eq!(
            requests,
            vec![
                "{\"since\":0,\"whose\":true}\n",
                "{\"since\":4,\"whose\":true}\n",
                "{\"since\":8,\"whose\":true}\n"
            ]
        );
        assert_eq!(followed.delivered, vec![frame(3), frame(4), frame(8)]);
    }

    #[test]
    fn spec_3_12_step_5_a_frame_replayed_after_reconnect_is_delivered_once() {
        let (_, followed) = follow_scripted(&[
            format!("{}{}", frame_line(3), frame_line(4)),
            format!("{}{}", frame_line(4), frame_line(5)),
        ]);
        assert_eq!(followed.delivered, vec![frame(3), frame(4), frame(5)]);
    }

    #[test]
    fn spec_3_11_a_line_cut_off_by_the_close_is_dropped_and_resent_after_reconnect() {
        let (requests, followed) = follow_scripted(&[
            format!("{}{{\"seq\":4,\"id\":\"id-4\",\"fr", frame_line(3)),
            frame_line(4),
        ]);
        assert_eq!(requests[1], "{\"since\":3,\"whose\":true}\n");
        assert_eq!(followed.delivered, vec![frame(3), frame(4)]);
    }

    #[test]
    fn spec_3_12_step_5_waits_the_reconnect_pause_before_each_reconnect() {
        let (_, followed) = follow_scripted(&[frame_line(1), frame_line(2)]);
        assert_eq!(followed.pauses, vec![RECONNECT_PAUSE, RECONNECT_PAUSE]);
    }

    #[test]
    fn spec_3_12_step_3_a_refused_connection_ends_the_following() {
        let (_, followed) = follow_scripted(&[]);
        assert!(matches!(
            followed.ended_with,
            InboxClientError::ConnectFailed(_)
        ));
        assert_eq!(followed.pauses, Vec::<Duration>::new());
    }

    #[test]
    fn spec_3_11_a_frame_that_is_not_json_ends_the_following() {
        let (_, followed) = follow_scripted(&[format!("{}not json\n", frame_line(1))]);
        assert!(matches!(
            &followed.ended_with,
            InboxClientError::MalformedFrame(_)
        ));
        assert_eq!(followed.delivered, vec![frame(1)]);
    }

    #[test]
    fn spec_3_11_the_error_of_a_frame_that_cannot_be_read_does_not_print_its_message_body() {
        const BODY_SECRET: &str = "top-secret-body";
        let (_, followed) = follow_scripted(&[format!(
            "{{\"seq\":1,\"id\":\"id-1\",\"from\":\"ana\",\"body\":\"{BODY_SECRET}\"\n"
        )]);
        assert!(matches!(
            &followed.ended_with,
            InboxClientError::MalformedFrame(_)
        ));
        assert!(!followed.ended_with.to_string().contains(BODY_SECRET));
    }

    #[test]
    fn spec_3_11_the_error_of_a_frame_with_a_wrongly_typed_field_does_not_print_that_field() {
        const SEQ_MARKER: &str = "marker-text-in-the-seq-field";
        let (_, followed) = follow_scripted(&[format!(
            "{{\"seq\":\"{SEQ_MARKER}\",\"id\":\"id-1\",\"from\":\"ana\",\"body\":\"hi\"}}\n"
        )]);
        assert!(matches!(
            &followed.ended_with,
            InboxClientError::MalformedFrame(_)
        ));
        assert!(!followed.ended_with.to_string().contains(SEQ_MARKER));
    }

    #[test]
    fn spec_3_11_a_frame_line_longer_than_any_frame_can_be_ends_the_following() {
        let overlong_line_without_terminator =
            "x".repeat(usize::try_from(MAX_FRAME_LINE_BYTES).unwrap_or(usize::MAX));
        let (_, followed) = follow_scripted(&[
            frame_line(1),
            overlong_line_without_terminator,
            frame_line(2),
        ]);
        assert!(matches!(
            followed.ended_with,
            InboxClientError::FrameLineTooLong
        ));
        assert_eq!(followed.delivered, vec![frame(1)]);
    }

    #[test]
    fn spec_3_11_an_overlong_line_cut_inside_a_multi_byte_character_ends_the_following() {
        let characters_past_the_cap = usize::try_from(MAX_FRAME_LINE_BYTES).unwrap_or(usize::MAX);
        let overlong_line_cut_inside_a_character =
            format!("x{}", "\u{e9}".repeat(characters_past_the_cap));
        let (_, followed) = follow_scripted(&[frame_line(1), overlong_line_cut_inside_a_character]);
        assert!(
            matches!(followed.ended_with, InboxClientError::FrameLineTooLong),
            "{:?}",
            followed.ended_with
        );
        assert_eq!(followed.delivered, vec![frame(1)]);
    }

    struct EndlessLineStream {
        unread_bytes: u64,
        consumed_bytes: Rc<Cell<u64>>,
    }

    impl Read for EndlessLineStream {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let served = usize::try_from(self.unread_bytes)
                .unwrap_or(usize::MAX)
                .min(buffer.len());
            buffer.iter_mut().take(served).for_each(|byte| *byte = b'x');
            let served_bytes = u64::try_from(served).unwrap_or_default();
            self.unread_bytes = self.unread_bytes.saturating_sub(served_bytes);
            self.consumed_bytes
                .set(self.consumed_bytes.get().saturating_add(served_bytes));
            Ok(served)
        }
    }

    impl Write for EndlessLineStream {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    const READ_AHEAD_SLACK_BYTES: u64 = 65_536;

    #[test]
    fn spec_3_11_a_line_without_a_newline_is_read_no_further_than_the_frame_line_cap() {
        let consumed_bytes = Rc::new(Cell::new(0));
        let mut connector = OneShotConnector(Some(EndlessLineStream {
            unread_bytes: MAX_FRAME_LINE_BYTES.saturating_mul(2),
            consumed_bytes: Rc::clone(&consumed_bytes),
        }));
        let (_, _, ended_with) = follow_until_it_ends(&mut connector);
        assert!(matches!(ended_with, InboxClientError::FrameLineTooLong));
        assert!(
            consumed_bytes.get() <= MAX_FRAME_LINE_BYTES.saturating_add(READ_AHEAD_SLACK_BYTES),
            "{} bytes read",
            consumed_bytes.get()
        );
    }

    const CORE_MESSAGE_BODY_LIMIT_BYTES: usize = 1_048_576;

    #[test]
    fn spec_3_11_a_frame_of_the_largest_message_body_with_every_byte_escaped_to_six_is_delivered() {
        let escaped_control_byte = '\u{1}';
        let largest_text_bytes = CORE_MESSAGE_BODY_LIMIT_BYTES;
        let body: String = std::iter::repeat_n(escaped_control_byte, largest_text_bytes).collect();
        let line = format!(
            "{{\"seq\":1,\"id\":\"\",\"from\":\"\",\"body\":{},\"sent_at\":1,\"received_at\":1}}\n",
            serde_json::to_string(&body).expect("a string serializes")
        );
        assert!(
            u64::try_from(line.len()).unwrap_or(u64::MAX) <= MAX_FRAME_LINE_BYTES,
            "the largest line of a body at core's body limit is {} bytes",
            line.len()
        );
        let (_, followed) = follow_scripted(&[line]);
        assert_eq!(followed.delivered.len(), 1);
        assert_eq!(
            followed.delivered.first().map(|frame| frame.body.len()),
            Some(largest_text_bytes)
        );
    }

    #[test]
    fn spec_3_11_the_six_key_envelope_of_a_frame_at_its_largest_numbers_fits_the_fields_allowance()
    {
        let envelope = format!(
            "{{\"seq\":{max},\"id\":\"\",\"from\":\"\",\"body\":\"\",\"sent_at\":{max},\"received_at\":{max}}}\n",
            max = u64::MAX
        );
        let envelope_bytes = u64::try_from(envelope.len()).unwrap_or(u64::MAX);
        assert!(
            envelope_bytes.saturating_mul(2) < FRAME_FIELDS_ALLOWANCE_BYTES,
            "the envelope is {envelope_bytes} bytes"
        );
        let (_, followed) = follow_scripted(&[envelope]);
        assert_eq!(followed.delivered.len(), 1);
    }

    fn core_wire_limit(constant_name: &str) -> Option<u64> {
        let core_wire = include_str!("../../../core/src/wire.rs");
        let declaration = format!("pub const {constant_name}: usize = ");
        core_wire
            .lines()
            .find_map(|line| line.strip_prefix(declaration.as_str()))
            .map(|rest| rest.trim_end_matches(';').replace('_', ""))
            .and_then(|digits| digits.parse::<u64>().ok())
    }

    #[test]
    fn spec_3_11_the_wire_limit_restated_here_is_the_one_core_enforces() {
        assert_eq!(
            core_wire_limit("WIRE_LIMIT_BYTES"),
            Some(WIRE_STRUCTURE_MAX_BYTES)
        );
    }

    #[test]
    fn spec_3_11_the_message_body_limit_restated_here_is_the_one_core_enforces() {
        assert_eq!(
            core_wire_limit("MESSAGE_BODY_LIMIT_BYTES"),
            u64::try_from(CORE_MESSAGE_BODY_LIMIT_BYTES).ok()
        );
    }

    #[test]
    fn spec_3_11_a_valid_frame_line_of_exactly_the_cap_is_delivered() {
        let frame_text = r#"{"seq":1,"id":"","from":"","body":""}"#;
        let padding = usize::try_from(MAX_FRAME_LINE_BYTES)
            .unwrap_or_default()
            .saturating_sub(frame_text.len())
            .saturating_sub(1);
        let line = format!("{frame_text}{}\n", " ".repeat(padding));
        assert_eq!(u64::try_from(line.len()).ok(), Some(MAX_FRAME_LINE_BYTES));
        let (_, followed) = follow_scripted(&[line]);
        assert_eq!(followed.delivered.len(), 1);
    }

    #[test]
    fn spec_3_11_every_error_that_wraps_a_cause_names_it_as_its_source() {
        use std::error::Error;
        let cause = || io::Error::from(io::ErrorKind::BrokenPipe);
        for error in [
            InboxClientError::ConnectFailed(cause()),
            InboxClientError::FirstLineFailed(cause()),
            InboxClientError::ReadFailed(cause()),
        ] {
            assert!(error.source().is_some(), "{error}");
        }
        let malformed = parse_unechoed::<InboxFrame>("x").expect_err("not a frame");
        assert!(malformed.source().is_none(), "{malformed}");
        assert!(InboxClientError::FrameLineTooLong.source().is_none());
    }

    const GENERATED_CASES: u64 = 200;
    const MOST_RECONNECTS: usize = 5;
    const MOST_FRAMES_PER_CONNECTION: usize = 6;
    const MOST_FRAMES_REPLAYED_AGAIN: usize = 3;

    #[test]
    fn spec_3_12_step_5_generated_reconnects_deliver_each_seq_once_in_order() {
        for seed in 0..GENERATED_CASES {
            let mut state = seed;
            let mut connections = Vec::new();
            let mut expected = Vec::new();
            let mut highest_delivered = NO_FRAME_HANDLED_YET;
            for _ in 0..=next_below(&mut state, MOST_RECONNECTS) {
                let replayed_again =
                    u64::try_from(next_below(&mut state, MOST_FRAMES_REPLAYED_AGAIN))
                        .unwrap_or_default();
                let first_seq = highest_delivered
                    .saturating_sub(replayed_again)
                    .saturating_add(1);
                let frame_count = u64::try_from(next_below(&mut state, MOST_FRAMES_PER_CONNECTION))
                    .unwrap_or_default();
                let seqs: Vec<u64> = (first_seq..first_seq.saturating_add(frame_count)).collect();
                connections.push(seqs.iter().map(|seq| frame_line(*seq)).collect::<String>());
                for seq in seqs {
                    if seq > highest_delivered {
                        highest_delivered = seq;
                        expected.push(frame(seq));
                    }
                }
            }
            let (_, followed) = follow_scripted(&connections);
            assert_eq!(followed.delivered, expected, "seed {seed}");
        }
    }

    fn serve_reply(
        listener: &std::os::unix::net::UnixListener,
        reply: &str,
    ) -> (String, std::os::unix::net::UnixStream) {
        let (mut connection, _) = listener.accept().expect("accept");
        let mut since_line = String::new();
        BufReader::new(&connection)
            .read_line(&mut since_line)
            .expect("since line");
        connection.write_all(reply.as_bytes()).expect("reply");
        (since_line, connection)
    }

    #[test]
    fn spec_3_12_step_3_a_since_line_that_cannot_be_written_ends_the_following() {
        let followed = follow_broken(frame_line(1), BrokenOperation::Write);
        assert!(matches!(
            followed.ended_with,
            InboxClientError::FirstLineFailed(_)
        ));
        assert_eq!(followed.delivered, Vec::<InboxFrame>::new());
        assert_eq!(followed.pauses, Vec::<Duration>::new());
    }

    #[test]
    fn spec_3_11_a_socket_that_fails_mid_stream_ends_the_following_after_the_frames_before_it() {
        let followed = follow_broken(
            format!("{}{}", frame_line(4), frame_line(6)),
            BrokenOperation::ReadAfterReplies,
        );
        assert!(matches!(
            followed.ended_with,
            InboxClientError::ReadFailed(_)
        ));
        assert_eq!(followed.delivered, vec![frame(4), frame(6)]);
        assert_eq!(followed.pauses, Vec::<Duration>::new());
    }

    #[test]
    fn spec_3_11_a_real_unix_socket_replays_then_resumes_after_the_server_closes() {
        use std::os::unix::net::UnixListener;
        const SOCKET_FILE: &str = "session.sock";
        let socket_directory = crate::fresh_root_for_a_socket::fresh_root_for_a_socket("estf-u31")
            .expect("scratch directory");
        let socket_path = socket_directory.join(SOCKET_FILE);
        let listener = UnixListener::bind(&socket_path).expect("bind");
        let socket_path_to_unlink = socket_path.clone();
        let server = std::thread::spawn(move || {
            let (first_since_line, first_connection) =
                serve_reply(&listener, &format!("{}{}", frame_line(5), frame_line(6)));
            drop(first_connection);
            let (second_since_line, second_connection) = serve_reply(&listener, &frame_line(11));
            std::fs::remove_file(&socket_path_to_unlink).expect("unlink socket");
            drop(listener);
            drop(second_connection);
            vec![first_since_line, second_since_line]
        });
        let mut connector = PathSocketConnector::new(socket_path);
        let mut delivered = Vec::new();
        let ended_with = follow_inbox(
            Pid(std::process::id()),
            &mut connector,
            NO_FRAME_HANDLED_YET,
            &mut |_| {},
            &mut |_| {},
            &mut |_| {},
            &mut |received| {
                delivered.push(received.clone());
            },
        )
        .expect_err("a followed inbox never returns Ok");
        let since_lines = server.join().expect("server thread");
        assert_eq!(
            since_lines,
            vec![
                "{\"since\":0,\"whose\":true}\n",
                "{\"since\":6,\"whose\":true}\n"
            ]
        );
        assert_eq!(delivered, vec![frame(5), frame(6), frame(11)]);
        assert!(matches!(ended_with, InboxClientError::ConnectFailed(_)));
        crate::remove_scratch::remove_scratch(&socket_directory)
            .expect("remove the socket directory");
    }
}
