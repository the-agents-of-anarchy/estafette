use std::net::SocketAddr;

/// Whether the datagram left one of the sockets, told by family and port alone, as a socket bound on every address sends from whichever of them reaches.
pub fn came_from_one_of(sockets: &[SocketAddr], sender: SocketAddr) -> bool {
    sockets
        .iter()
        .any(|socket| socket.port() == sender.port() && socket.is_ipv4() == sender.is_ipv4())
}
