use tokio::task::JoinError;

use super::{Event, write_run_record};

/// The loopback address with a port the system picks.
pub const LOOPBACK_ANY_PORT: &str = "127.0.0.1:0";

/// The name of the event a relay map edit records.
pub const RELAY_MAP_EDITED: &str = "transport.relay_map_edited";

/// The run record line standard error gets for the event.
pub fn run_record_of(event: &Event) -> String {
    let mut standard_error = Vec::new();
    write_run_record(&mut standard_error, event).unwrap();
    String::from_utf8(standard_error).unwrap()
}

/// The failure of a task that was cancelled before it finished.
pub async fn cancelled_task_failure() -> JoinError {
    let cancelled = tokio::spawn(std::future::pending::<()>());
    cancelled.abort();
    cancelled.await.unwrap_err()
}

/// The failure of an endpoint bound to an address another socket holds.
pub async fn bind_failure_on_a_taken_socket() -> iroh::endpoint::BindError {
    let taken_socket = std::net::UdpSocket::bind(LOOPBACK_ANY_PORT).unwrap();
    iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .bind_addr(taken_socket.local_addr().unwrap())
        .unwrap()
        .bind()
        .await
        .unwrap_err()
}
