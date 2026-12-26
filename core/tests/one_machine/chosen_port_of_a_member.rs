use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
use std::num::NonZeroU16;
use std::time::Duration;

use serde_json::json;

use crate::local_network::{AMY_CARD, AMY_HANDLE, BOB_CARD, BOB_HANDLE, LocalNetwork, NETWORK};
use crate::mcp_server::{
    INIT_TOOL, PRESENCE_WAIT, UNREACHABLE_CODE, call_succeeded, init_arguments, online,
};
use crate::member::Member;
use crate::scratch_machine::KeptFilesPolicy;
use crate::scratch_machine::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use crate::udp_port_for_one_test::udp_port_for_one_test;

/// The flag of `estafette mcp` that names the UDP port the member's endpoint binds.
const UDP_PORT_FLAG: &str = "--udp-port";
/// The moment of the counters a member records once its rebind's fresh endpoint is bound (spec/observability.md decision 9).
pub const REBOUND_MOMENT: &str = "rebound";
/// The close of the old endpoint (at most 5000 ms), the look at the relays (3000 ms) and the tries a second apart of spec/member-wishes.md decision 8, with slack.
const REBOUND_WITHIN: Duration = Duration::from_secs(30);
/// The deaf timeout of spec 3.14 (15 s), then the close of the old endpoint (at most 5000 ms) and the look at the relays (3000 ms), with slack.
const REBOUND_ONCE_DEAF_WITHIN: Duration = Duration::from_secs(30);
/// The exit code of a usage error.
const USAGE_ERROR_CODE: i32 = 2;

/// Whether this machine has IPv6.
fn machine_has_ipv6() -> bool {
    UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).is_ok()
}

/// Requires the member to hold a UDP socket on the port on IPv4 and, where the machine has it, on IPv6, whatever other sockets its name lookups hold meanwhile.
#[track_caller]
fn assert_holds_the_port(member: &Member, port: NonZeroU16) {
    let on_ipv4 = member.ipv4_udp_ports();
    assert!(
        on_ipv4.contains(&port.get()),
        "IPv4 {on_ipv4:?}, not {port}"
    );
    let on_ipv6 = member.ipv6_udp_ports();
    assert_eq!(
        on_ipv6.contains(&port.get()),
        machine_has_ipv6(),
        "IPv6 {on_ipv6:?}, wanted {port} where the machine has IPv6"
    );
}

#[test]
fn member_wishes_decision_6_a_member_given_a_port_binds_it_on_ipv4_and_on_ipv6_where_the_machine_has_it()
 {
    let network = LocalNetwork::create("p6", &KeptFilesPolicy::from_environment());
    network.add_host_that_never_answers();
    let card = network.create_card(AMY_CARD, AMY_HANDLE);
    let host = network.stand_in_host();
    let port = udp_port_for_one_test();
    let mut amy = network.start_member_with(&[UDP_PORT_FLAG, &port.to_string()]);

    amy.init_through(&card, &host);

    assert_holds_the_port(&amy, port);
}

#[test]
fn member_wishes_decision_7_init_on_a_port_another_process_holds_on_either_family_fails_naming_the_port_and_its_holder()
 {
    let network = LocalNetwork::create("p7", &KeptFilesPolicy::from_environment());
    network.add_host_that_never_answers();
    let card = network.create_card(AMY_CARD, AMY_HANDLE);
    let families = [
        Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        machine_has_ipv6().then_some(IpAddr::V6(Ipv6Addr::LOCALHOST)),
    ];
    for address in families.into_iter().flatten() {
        let port = udp_port_for_one_test();
        let _held_by_this_process = UdpSocket::bind((address, port.get())).unwrap();
        let mut amy = network.start_member_with(&[UDP_PORT_FLAG, &port.to_string()]);

        let refused = amy
            .server_mut()
            .call(INIT_TOOL, &init_arguments(&card.name));

        assert_eq!(refused["ok"], json!(false), "{address}: {refused}");
        assert_eq!(refused["error"]["code"], json!(UNREACHABLE_CODE));
        assert_eq!(
            refused["error"]["message"],
            json!(format!(
                "This session did not join the network {NETWORK}: another process holds UDP port {port}. If your own session on it just ended, call `init` again in 10 seconds. Else do not end that process yourself: tell your user, who can end it or start this server with another `--udp-port`."
            )),
            "{address}"
        );
    }
}

#[test]
fn member_wishes_decision_6_port_0_is_a_usage_error_naming_the_flag_and_how_to_get_any_free_port() {
    let network = LocalNetwork::create("p0", &KeptFilesPolicy::from_environment());

    let refused = network
        .machine()
        .member_command(0)
        .args(["mcp", NETWORK, UDP_PORT_FLAG, "0"])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    let printed = String::from_utf8(refused.stderr).unwrap();
    assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{printed}");
    assert_eq!(
        printed.lines().next(),
        Some(
            "error: invalid value '0' for '--udp-port <PORT>': a port is a number from 1 to 65535; leave the option out for any free port"
        )
    );
}

#[test]
fn member_wishes_decision_8_a_member_whose_join_gains_no_neighbor_rebinds_on_the_port_it_was_given()
{
    let network = LocalNetwork::create("p8", &KeptFilesPolicy::from_environment());
    let card = network.create_card(AMY_CARD, AMY_HANDLE);
    network.add_host_that_never_answers();
    let port = udp_port_for_one_test();
    let mut amy = network.start_member_with(&[UDP_PORT_FLAG, &port.to_string()]);
    let claim = amy
        .server_mut()
        .call(INIT_TOOL, &init_arguments(&card.name));
    assert!(call_succeeded(&claim), "{claim}");

    amy.counters_snapshot_of_moment(REBOUND_MOMENT, REBOUND_WITHIN);

    assert_holds_the_port(&amy, port);
}

#[test]
fn member_wishes_decision_8_a_member_that_talked_to_a_peer_rebinds_on_the_port_it_was_given() {
    let network = LocalNetwork::create("p8t", &KeptFilesPolicy::from_environment());
    network.add_host_that_never_answers();
    let amy_card = network.create_card(AMY_CARD, AMY_HANDLE);
    let bob_card = network.create_card(BOB_CARD, BOB_HANDLE);
    let host = network.stand_in_host();
    let mut amy = network.start_member();
    amy.init_through(&amy_card, &host);
    let port = udp_port_for_one_test();
    let mut bob = network.start_member_with(&[UDP_PORT_FLAG, &port.to_string()]);
    bob.init_through(&bob_card, &host);
    amy.server_mut()
        .peer_within(BOB_HANDLE, PRESENCE_WAIT, online);
    bob.server_mut()
        .peer_within(AMY_HANDLE, PRESENCE_WAIT, online);
    let sent_by_amy = amy.server_mut().send(BOB_HANDLE, "from amy");
    assert!(call_succeeded(&sent_by_amy), "{sent_by_amy}");
    let sent_by_bob = bob.server_mut().send(AMY_HANDLE, "from bob");
    assert!(call_succeeded(&sent_by_bob), "{sent_by_bob}");

    host.vanish();

    bob.counters_snapshot_of_moment(REBOUND_MOMENT, REBOUND_ONCE_DEAF_WITHIN);
    assert_holds_the_port(&bob, port);
}

/// Whether a port of those before is among those after, as one an endpoint keeps is and one a name lookup held is not.
pub fn shares_a_port(before: &[u16], after: &[u16]) -> bool {
    before.iter().any(|port| after.contains(port))
}

#[test]
fn a_rebind_keeps_its_ports_5_a_member_given_no_port_rebinds_on_the_ports_the_system_gave_it() {
    let network = LocalNetwork::create("p5", &KeptFilesPolicy::from_environment());
    let card = network.create_card(AMY_CARD, AMY_HANDLE);
    network.add_host_that_never_answers();
    let mut amy = network.start_member();
    let claim = amy
        .server_mut()
        .call(INIT_TOOL, &init_arguments(&card.name));
    assert!(call_succeeded(&claim), "{claim}");
    let on_ipv4 = amy.bound_udp_ports();
    let on_ipv6 = amy.ipv6_udp_ports();

    amy.counters_snapshot_of_moment(REBOUND_MOMENT, REBOUND_WITHIN);

    assert!(shares_a_port(&on_ipv4, &amy.ipv4_udp_ports()));
    assert_eq!(
        shares_a_port(&on_ipv6, &amy.ipv6_udp_ports()),
        machine_has_ipv6()
    );
}
