use std::net::SocketAddr;

use estafette::net::loopback::loopback_address_of;

use crate::local_network::{AMY_CARD, AMY_HANDLE, LocalNetwork, NETWORK};
use crate::mcp_server::{INIT_TOOL, call_succeeded, init_arguments};
use crate::member::Member;
use crate::scratch_machine::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use crate::scratch_machine::{Card, KeptFilesPolicy};

/// The exit code of a usage error.
const USAGE_ERROR_CODE: i32 = 2;

/// Starts a member that has claimed the card.
#[track_caller]
fn started_on(network: &LocalNetwork, card: &Card) -> Member {
    let mut member = network.start_member();
    let claimed = member
        .server_mut()
        .call(INIT_TOOL, &init_arguments(&card.name));
    assert!(call_succeeded(&claimed), "{claimed}");
    member
}

/// Each socket a session of the card may listen at, by its port and not in the order the session tries them.
fn sockets_of(card: &Card) -> Vec<SocketAddr> {
    loopback_address_of(card.id).ip_addrs().copied().collect()
}

#[test]
fn network_on_one_machine_decision_1_a_session_holds_one_udp_socket_on_127_0_0_1_at_a_port_of_its_card_and_no_other_socket()
 {
    let network = LocalNetwork::create("n1", &KeptFilesPolicy::from_environment());
    let card = network.create_card(AMY_CARD, AMY_HANDLE);

    let amy = started_on(&network, &card);

    let sockets = amy.internet_sockets();
    let sockets_of_the_card: Vec<String> = sockets_of(&card)
        .iter()
        .map(|socket| format!("UDP {socket}"))
        .collect();
    let [socket] = sockets.as_slice() else {
        panic!("not one socket: {sockets:?}");
    };
    assert!(
        sockets_of_the_card.contains(socket),
        "{socket}, not one of {sockets_of_the_card:?}"
    );
}

#[test]
fn network_on_one_machine_decision_7_a_session_of_a_network_with_a_host_listens_on_every_address_as_before()
 {
    let network = LocalNetwork::create("n7", &KeptFilesPolicy::from_environment());
    network.add_host_that_never_answers();
    let card = network.create_card(AMY_CARD, AMY_HANDLE);

    let amy = started_on(&network, &card);

    let sockets = amy.internet_sockets();
    assert!(
        sockets.iter().any(|socket| socket.starts_with("UDP *:")),
        "{sockets:?}"
    );
    assert!(
        !sockets.iter().any(|socket| sockets_of(&card)
            .iter()
            .any(|own| *socket == format!("UDP {own}"))),
        "{sockets:?}"
    );
}

#[test]
fn network_on_one_machine_decision_6_a_port_or_an_announced_address_is_a_usage_error_that_names_the_command_adding_a_host()
 {
    const REFUSAL: &str = "--udp-port and --announce serve members of other machines, and the network acme names no host, so its members meet on this machine alone: leave them out, or add a host with estafette network add-host acme '<host address line>'";
    let network = LocalNetwork::create("n6", &KeptFilesPolicy::from_environment());
    for flags in [
        &["--udp-port", "4242"][..],
        &["--announce", "203.0.113.7:4242"][..],
        &["--udp-port", "4242", "--announce", "203.0.113.7:4242"][..],
    ] {
        let refused = network
            .machine()
            .member_command(0)
            .args(["mcp", NETWORK, "--no-debug"])
            .args(flags)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();

        assert_eq!(
            (
                refused.status.code(),
                String::from_utf8(refused.stderr).unwrap(),
                String::from_utf8(refused.stdout).unwrap(),
            ),
            (
                Some(USAGE_ERROR_CODE),
                format!("{REFUSAL}\n"),
                String::new()
            ),
            "{flags:?}"
        );
    }
}
