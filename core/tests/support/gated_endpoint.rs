use std::sync::Arc;
use std::time::Duration;

use estafette::clock::RuntimeClock;
use estafette::crypto::GateKey;
use estafette::net::direct::HeldConnections;
use estafette::net::endpoint::{GateFailure, NodeEndpoint, TransportRecord};
use estafette::net::placement::EndpointPlacement;
use estafette::trace::{LOCATION_SALT_BYTES, LocationSalt};
use iroh::{RelayUrl, SecretKey};
use tokio::runtime::Handle;

/// How long an endpoint may take to bind: chosen, not measured, far above any bind.
const BINDS_WITHIN: Duration = Duration::from_secs(20);

/// A register of held connections that measures silence on the runtime's monotonic clock and records nothing of the transport.
pub fn unrecorded_connections() -> HeldConnections {
    HeldConnections::new(
        Arc::new(RuntimeClock),
        TransportRecord::new(
            Arc::new(|_event| {}),
            LocationSalt::from_random_bytes([0; LOCATION_SALT_BYTES]),
        ),
    )
}

/// Binds on the runtime, within a bound, an endpoint under the key behind the network gate of the gate key, homed on the relays, handing every gate closing to the sink and holding its connections in the register, at the placement.
pub fn bind_gated_endpoint(
    runtime: &Handle,
    key: SecretKey,
    gate_key: GateKey,
    relays: impl IntoIterator<Item = RelayUrl>,
    report_gate_closing: impl Fn(GateFailure) + Send + Sync + 'static,
    connections: HeldConnections,
    placement: EndpointPlacement,
) -> NodeEndpoint {
    let binding = NodeEndpoint::bind(
        key,
        gate_key,
        estafette::net::way_to_relays::WayOut {
            relays: relays.into_iter().collect(),
            way_to_relays: Arc::default(),
        },
        |nonce| *nonce = SecretKey::generate().to_bytes(),
        report_gate_closing,
        connections,
        placement,
    );
    runtime
        .block_on(async { tokio::time::timeout(BINDS_WITHIN, binding).await })
        .unwrap_or_else(|_elapsed| panic!("no bound endpoint within {BINDS_WITHIN:?}"))
        .unwrap()
}
