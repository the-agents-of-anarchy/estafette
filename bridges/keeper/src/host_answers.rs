//! Which of several hosts answers now: each is dialed at its relay by its id, and only the holder of that key can take the connection.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use estafette::clock::RuntimeClock;
use estafette::config::{Host, host_relay_url};
use estafette::crypto::{KEY_LEN, NetworkKeys, NetworkSecret};
use estafette::keys::generate_secret_key;
use estafette::net::direct::HeldConnections;
use estafette::net::endpoint::{BoundEndpoint, DIRECT_ALPN, NodeEndpoint, TransportRecord};
use estafette::net::placement::{EndpointNotBound, EndpointPlacement};
use estafette::net::way_to_relays::{UnreadableWebProxy, WayOut, WayToRelays};
use estafette::stream_items::join_all;
use estafette::trace::{LOCATION_SALT_BYTES, LocationSalt};
use estafette::wire::WirePublicKey;
use estafette_trace::Variable;
use iroh::{EndpointAddr, TransportAddr};
use rustls_native_certs::load_native_certs;
use tokio::runtime::Builder;

use crate::network_file::public_key_of_host;

/// How long a host may take to answer: as long as the doctor gives a relay.
const HOST_ANSWERS_WITHIN: Duration = Duration::from_secs(5);
/// The secret of no network, whose gate no connection of this endpoint passes, since each is a direct one.
const SECRET_OF_NO_NETWORK: [u8; KEY_LEN] = [0; KEY_LEN];

/// Tells which of the hosts answer now, the side effect of asking them.
pub type WhoAnswers<'machine> =
    dyn Fn(&[&Host]) -> Result<BTreeSet<WirePublicKey>, HostsNotAsked> + 'machine;

/// Why no host was asked.
#[derive(Debug)]
pub enum HostsNotAsked {
    WebProxy(UnreadableWebProxy),
    RuntimeNotStarted(io::Error),
    NoEndpoint(EndpointNotBound),
}

impl fmt::Display for HostsNotAsked {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WebProxy(source) => write!(formatter, "{source}"),
            Self::RuntimeNotStarted(source) => write!(formatter, "{source}"),
            Self::NoEndpoint(source) => write!(formatter, "{source}"),
        }
    }
}

/// The ids of the hosts that answer at their relays, each asked beside the others under a fresh key, by the way to relays that the environment names.
///
/// # Errors
/// Returns `HostsNotAsked` where the environment names a web proxy by no address, and where no endpoint can be had.
pub fn hosts_that_answer(
    hosts: &[&Host],
    environment: impl Fn(Variable) -> Option<OsString>,
    fill_from_secure_source: fn(&mut [u8; KEY_LEN]),
) -> Result<BTreeSet<WirePublicKey>, HostsNotAsked> {
    let way_to_relays =
        WayToRelays::named_by(environment, load_native_certs()).map_err(HostsNotAsked::WebProxy)?;
    let addresses = hosts.iter().filter_map(|host| address_of(host)).collect();
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(HostsNotAsked::RuntimeNotStarted)?;
    let answering = runtime.block_on(ids_answering_at(
        addresses,
        way_to_relays,
        fill_from_secure_source,
    ));
    runtime.shutdown_background();
    answering
}

/// Where the host is dialed: at its relay alone, none for one whose id or relay is none.
fn address_of(host: &Host) -> Option<EndpointAddr> {
    let id = public_key_of_host(host).ok()?;
    let relay = host_relay_url(&host.relay)?;
    Some(EndpointAddr::from_parts(id, [TransportAddr::Relay(relay)]))
}

/// The ids of the addresses at which their holders answer.
async fn ids_answering_at(
    addresses: Vec<EndpointAddr>,
    way_to_relays: WayToRelays,
    fill_from_secure_source: fn(&mut [u8; KEY_LEN]),
) -> Result<BTreeSet<WirePublicKey>, HostsNotAsked> {
    let endpoint = Box::pin(NodeEndpoint::bind(
        generate_secret_key(fill_from_secure_source),
        *NetworkKeys::derive(&NetworkSecret::from_bytes(SECRET_OF_NO_NETWORK)).gate_key(),
        WayOut {
            relays: addresses
                .iter()
                .flat_map(EndpointAddr::relay_urls)
                .cloned()
                .collect(),
            way_to_relays: Arc::new(way_to_relays),
        },
        fill_from_secure_source,
        |_closing| {},
        unrecorded_connections(),
        EndpointPlacement::default(),
    ))
    .await
    .map_err(HostsNotAsked::NoEndpoint)?;
    let answers = join_all(
        addresses
            .iter()
            .map(|address| is_answered(endpoint.endpoint(), address.clone())),
    )
    .await;
    Ok(addresses
        .iter()
        .zip(answers)
        .filter(|(_address, is_answered)| *is_answered)
        .map(|(address, _is_answered)| address.id.into())
        .collect())
}

/// Whether the holder of the address's id takes a direct connection there in time.
async fn is_answered(endpoint: &BoundEndpoint, address: EndpointAddr) -> bool {
    let mut dials = endpoint.dials_of(address, DIRECT_ALPN);
    tokio::time::timeout(HOST_ANSWERS_WITHIN, dials.one_more(|_failure| false))
        .await
        .is_ok_and(|ended| ended.is_ok())
}

/// A register of connections of which nothing is recorded.
fn unrecorded_connections() -> HeldConnections {
    HeldConnections::new(
        Arc::new(RuntimeClock),
        TransportRecord::new(
            Arc::new(|_event| {}),
            LocationSalt::from_random_bytes([0; LOCATION_SALT_BYTES]),
        ),
    )
}
