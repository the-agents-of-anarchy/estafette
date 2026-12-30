use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

/// How long a session may take to write a line to a client of its inbox socket, or to close it: chosen, not measured, far above what either takes.
const LINE_WITHIN: Duration = Duration::from_secs(40);

/// A client of a session's inbox socket that has written its first line.
pub struct AskingClient {
    lines: BufReader<UnixStream>,
}

impl AskingClient {
    /// Connects to the socket and writes the request as the first line.
    pub fn asking(inbox_socket: &Path, request: &Value) -> Self {
        let mut socket = UnixStream::connect(inbox_socket).unwrap();
        writeln!(socket, "{request}").unwrap();
        socket.set_read_timeout(Some(LINE_WITHIN)).unwrap();
        Self {
            lines: BufReader::new(socket),
        }
    }

    /// The next line as the session wrote it, its end included, none once the session has closed the socket, failing where neither comes in time.
    #[track_caller]
    pub fn next_text(&mut self) -> Option<String> {
        let mut line = String::new();
        let read = self.lines.read_line(&mut line);
        assert!(read.is_ok(), "no line within {LINE_WITHIN:?}: {read:?}");
        (!line.is_empty()).then_some(line)
    }

    /// The JSON of the next line, none once the session has closed the socket.
    #[track_caller]
    pub fn next_line(&mut self) -> Option<Value> {
        self.next_text()
            .map(|line| serde_json::from_str(&line).unwrap())
    }
}
