use std::io;
use std::os::unix::net::UnixStream;

use crate::discover::Pid;

/// The pid the system gives for a process that the asking one cannot see, such as one of another container.
pub const PROCESS_OUT_OF_SIGHT: Pid = Pid(0);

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
