use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use crate::mcp_session::Session;
use crate::runtime_directory::runtime_directory_beneath;

/// The inbox socket of the session's process, beneath the base of the session's runtime directory.
pub fn inbox_socket_of(runtime_base: &Path, session: &Session) -> PathBuf {
    runtime_directory_beneath(runtime_base).join(format!("{}.sock", session.child.id()))
}

/// Requires the inbox socket of the session's process to take a client, beneath the base of the session's runtime directory.
pub fn assert_takes_a_client(runtime_base: &Path, session: &Session) {
    let socket = inbox_socket_of(runtime_base, session);
    let taken = UnixStream::connect(&socket);
    assert!(taken.is_ok(), "{}: {taken:?}", socket.display());
}
