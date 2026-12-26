use std::fmt;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;

use crate::discover::Pid;

/// The pid the system gives for a process that the asking one cannot see, such as one of another container.
const PROCESS_OUT_OF_SIGHT: Pid = Pid(0);

/// A connected socket whose other end belongs to a process the system can name.
pub trait PeerProcess {
    /// Asks the system for the process at the other end, which for a connection made to a listening socket is the one that listens.
    /// # Errors
    /// Returns the `io::Error` of a system that does not tell.
    fn peer_pid(&self) -> io::Result<Pid>;
}

impl PeerProcess for UnixStream {
    fn peer_pid(&self) -> io::Result<Pid> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()?;
        let _entered = runtime.enter();
        let same_socket = self.try_clone()?;
        same_socket.set_nonblocking(true)?;
        let credentials =
            tokio::net::UnixStream::from_std(same_socket).and_then(|socket| socket.peer_cred());
        self.set_nonblocking(false)?;
        let pid = credentials?.pid().ok_or(io::ErrorKind::Unsupported)?;
        u32::try_from(pid).map(Pid).map_err(io::Error::other)
    }
}

/// Why a socket is not known to be listened on by the process it is named for.
#[derive(Debug)]
pub enum ForeignListener {
    /// Another process listens.
    Process(Pid),
    /// A process this one cannot see listens, such as one of another container.
    OutOfSight,
    /// The system does not tell which process listens.
    Untold(io::Error),
}

impl fmt::Display for ForeignListener {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Process(pid) => write!(
                formatter,
                "process {pid} listens on the inbox socket, not the process it is named for"
            ),
            Self::OutOfSight => formatter.write_str(
                "a process out of sight, such as one of another container, listens on the inbox socket, not the process it is named for",
            ),
            Self::Untold(source) => write!(
                formatter,
                "cannot tell which process listens on the inbox socket: {source}"
            ),
        }
    }
}

/// A connection to an inbox socket on which the found process is known to listen, made by the check alone.
pub struct InboxStream<S>(S);

impl<S: PeerProcess> InboxStream<S> {
    /// Keeps a connection only when the system names the found process as the one that listens.
    /// # Errors
    /// Returns the `ForeignListener` of a socket not known to be that process's.
    pub fn of_found_process(connection: S, found_process: Pid) -> Result<Self, ForeignListener> {
        match connection.peer_pid() {
            Ok(PROCESS_OUT_OF_SIGHT) => Err(ForeignListener::OutOfSight),
            Ok(listening) if listening == found_process => Ok(Self(connection)),
            Ok(listening) => Err(ForeignListener::Process(listening)),
            Err(untold) => Err(ForeignListener::Untold(untold)),
        }
    }
}

impl<S: Read> Read for InboxStream<S> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

impl<S: Write> Write for InboxStream<S> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
