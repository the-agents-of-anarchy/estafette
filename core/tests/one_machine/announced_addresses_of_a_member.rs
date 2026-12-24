use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use estafette::wire::{self, Payload, WirePublicKey};
use iroh::SecretKey;
use iroh_gossip::TopicId;
use iroh_gossip::api::Event;

use crate::local_network::{AMY_CARD, AMY_HANDLE, LocalNetwork, NETWORK};
use crate::scratch_machine::KeptFilesPolicy;
use crate::scratch_machine::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use crate::scripted_node::ScriptedNode;

/// The flag of `estafette mcp` that names an address the member announces.
const ANNOUNCE_FLAG: &str = "--announce";
/// The bytes of a topic id.
const TOPIC_ID_BYTES: usize = 32;
/// The most direct addresses an Addr carries (spec 3.6).
const SPEC_DIRECT_ADDRESSES: usize = 8;
/// As many addresses as an Addr carries, of the documentation ranges, in an order no sort gives.
const EIGHT_ADDRESSES: [&str; SPEC_DIRECT_ADDRESSES] = [
    "203.0.113.9:4001",
    "[2001:db8::7]:4002",
    "192.0.2.1:4003",
    "203.0.113.2:4004",
    "[2001:db8::3]:4005",
    "198.51.100.6:4006",
    "192.0.2.1:4001",
    "203.0.113.9:4000",
];
/// How long a member may take to announce itself once its claim answered.
const PRESENCE_WITHIN: Duration = Duration::from_secs(20);
/// The exit code of a usage error.
const USAGE_ERROR_CODE: i32 = 2;

/// The flags that announce the addresses, in their order.
fn announcing<'address>(addresses: &[&'address str]) -> Vec<&'address str> {
    addresses
        .iter()
        .flat_map(|address| [ANNOUNCE_FLAG, address])
        .collect()
}

/// The direct addresses the topic's event carries in a Presence of the card, none for any other event.
fn direct_addresses_announced(event: &Event, card: WirePublicKey) -> Option<Vec<SocketAddr>> {
    let Event::Received(message) = event else {
        return None;
    };
    match wire::decode::<Payload>(&message.content) {
        Ok(Payload::Presence(presence)) if presence.card == card => {
            Some(presence.addr.direct().to_vec())
        }
        _ => None,
    }
}

/// The direct addresses in the first Presence a member started with the flags broadcasts.
#[track_caller]
fn direct_addresses_of_a_member_started_with(test_tag: &str, flags: &[&str]) -> Vec<SocketAddr> {
    let network = LocalNetwork::create(test_tag, &KeptFilesPolicy::from_environment());
    network.add_host_that_never_answers();
    let card = network.create_card(AMY_CARD, AMY_HANDLE);
    let host = network.stand_in_host();
    let mut amy = network.start_member_with(flags);
    amy.init_through(&card, &host);
    let mut announced = None;
    host.wait_for_events("Presence of the member", PRESENCE_WITHIN, |events| {
        announced = events
            .iter()
            .find_map(|event| direct_addresses_announced(event, WirePublicKey::from(card.id)));
        announced.is_some()
    });
    announced.unwrap()
}

/// The addresses as sockets.
fn sockets(addresses: &[&str]) -> Vec<SocketAddr> {
    addresses
        .iter()
        .map(|address| address.parse().unwrap())
        .collect()
}

#[test]
fn member_wishes_decision_9_eight_announced_addresses_are_the_whole_direct_address_of_the_presence_in_the_order_given()
 {
    let direct = direct_addresses_of_a_member_started_with("a8", &announcing(&EIGHT_ADDRESSES));

    assert_eq!(direct, sockets(&EIGHT_ADDRESSES));
}

#[test]
fn member_wishes_decision_9_an_announced_address_comes_before_every_address_the_endpoint_found_by_itself()
 {
    let [announced, ..] = EIGHT_ADDRESSES;

    let direct = direct_addresses_of_a_member_started_with("a1", &announcing(&[announced]));

    let (first, found) = direct.split_first().unwrap();
    assert_eq!(sockets(&[announced]), [*first]);
    assert!(!found.is_empty(), "the endpoint found no address by itself");
    assert!(!found.contains(first), "{direct:?}");
}

/// The addresses among these that only this machine reaches, without their ports.
fn loopback_ips(addresses: impl IntoIterator<Item = SocketAddr>) -> BTreeSet<IpAddr> {
    addresses
        .into_iter()
        .map(|address| address.ip())
        .filter(IpAddr::is_loopback)
        .collect()
}

#[test]
fn network_on_one_machine_decision_7_a_member_of_a_network_with_a_host_announces_no_loopback_address_iroh_does_not_find_by_itself()
 {
    let plain_node = ScriptedNode::start_without_gate(
        SecretKey::generate(),
        TopicId::from_bytes([0; TOPIC_ID_BYTES]),
    );

    let direct = direct_addresses_of_a_member_started_with("a7", &[]);

    assert!(!direct.is_empty(), "the member announced no address");
    assert_eq!(
        loopback_ips(direct),
        loopback_ips(plain_node.addr().ip_addrs().copied())
    );
}

/// What `estafette mcp` prints on standard error when it refuses the flags as a usage error.
#[track_caller]
fn usage_error_of(network: &LocalNetwork, flags: &[&str]) -> String {
    let refused = network
        .machine()
        .member_command(0)
        .args(["mcp", NETWORK])
        .args(flags)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();
    let printed = String::from_utf8(refused.stderr).unwrap();
    assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{printed}");
    printed
}

#[test]
fn member_wishes_decision_9_an_address_no_peer_can_dial_is_a_usage_error_saying_why() {
    const NOT_AN_ADDRESS: &str = "an announced address is an IP address and a port, such as 203.0.113.7:4242 or [2001:db8::7]:4242, never a host name";
    const UNSPECIFIED: &str = "no peer can dial an unspecified address";
    const LINK_LOCAL: &str = "no peer can dial a link-local IPv6 address, whose interface an announcement does not carry";
    const PORT_ZERO: &str = "no peer can dial port 0";
    let network = LocalNetwork::create("a0", &KeptFilesPolicy::from_environment());
    let refusals = [
        ("host.example:4242", NOT_AN_ADDRESS),
        ("localhost:4242", NOT_AN_ADDRESS),
        ("203.0.113.7", NOT_AN_ADDRESS),
        ("0.0.0.0:4242", UNSPECIFIED),
        ("[::]:4242", UNSPECIFIED),
        ("[::ffff:0.0.0.0]:4242", UNSPECIFIED),
        ("[fe80::1]:4242", LINK_LOCAL),
        ("203.0.113.7:0", PORT_ZERO),
        ("[2001:db8::7]:0", PORT_ZERO),
    ];
    for (address, reason) in refusals {
        let printed = usage_error_of(&network, &announcing(&[address]));

        assert_eq!(
            printed.lines().next(),
            Some(
                format!("error: invalid value '{address}' for '--announce <IP:PORT>': {reason}")
                    .as_str()
            )
        );
    }
}

#[test]
fn member_wishes_decision_9_a_ninth_address_is_a_usage_error_naming_the_most_and_the_number_given()
{
    let network = LocalNetwork::create("a9", &KeptFilesPolicy::from_environment());
    let mut nine = EIGHT_ADDRESSES.to_vec();
    nine.push("198.51.100.9:4009");

    let printed = usage_error_of(&network, &announcing(&nine));

    assert_eq!(
        printed.lines().next(),
        Some("error: a member announces at most 8 addresses, and 9 were given")
    );
}
