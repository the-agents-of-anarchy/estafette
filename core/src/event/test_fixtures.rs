use tokio::task::JoinError;

use super::{Event, TransportEvent, write_run_record};
use crate::errors::tests::doctor_of_the_default_cards;
use crate::net::endpoint::RebindCause;
use crate::net::placement::EndpointNotBound;
use crate::test_waits::LOOPBACK_ANY_PORT;
use crate::wire::{EncodeError, WIRE_LIMIT_BYTES};

/// The name of the event a relay map edit records.
pub const RELAY_MAP_EDITED: &str = "transport.relay_map_edited";

/// The name of the event the peer table records for an entry it creates.
pub const ENTRY_CREATED: &str = "peers.entry_created";

/// The failure of a structure that encodes to one byte more than the wire limit.
pub const ENCODE_FAILURE_ONE_BYTE_PAST_THE_WIRE_LIMIT: EncodeError = EncodeError::PastWireLimit {
    bytes: WIRE_LIMIT_BYTES.saturating_add(1),
};

/// The run record line standard error gets for the event.
pub fn run_record_of(event: &Event) -> String {
    let mut standard_error = Vec::new();
    write_run_record(&mut standard_error, event).unwrap();
    String::from_utf8(standard_error).unwrap()
}

/// A rebind for the cause by a member of the network `garden`.
pub fn rebinding(cause: RebindCause) -> Event {
    TransportEvent::Rebinding {
        cause,
        doctor: doctor_of_the_default_cards("garden"),
    }
    .into()
}

/// The failure of a task that was cancelled before it finished.
pub async fn cancelled_task_failure() -> JoinError {
    let cancelled = tokio::spawn(std::future::pending::<()>());
    cancelled.abort();
    cancelled.await.unwrap_err()
}

/// The failure of an endpoint bound to an address another socket holds.
pub async fn bind_failure_on_a_taken_socket() -> EndpointNotBound {
    let taken_socket = std::net::UdpSocket::bind(LOOPBACK_ANY_PORT).unwrap();
    EndpointNotBound::Refused(
        iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .bind_addr(taken_socket.local_addr().unwrap())
            .unwrap()
            .bind()
            .await
            .unwrap_err(),
    )
}
