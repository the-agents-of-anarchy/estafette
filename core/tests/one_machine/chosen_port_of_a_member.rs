use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};

use serde_json::json;

use crate::free_udp_port::{free_udp_port, machine_has_ipv6};
use crate::local_network::{AMY_CARD, AMY_HANDLE, LocalNetwork, NETWORK};
use crate::mcp_server::{INIT_TOOL, UNREACHABLE_CODE, init_arguments};
use crate::scratch_machine::KeptFilesPolicy;
use crate::scratch_machine::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};

/// The flag of `estafette mcp` that names the UDP port the member's endpoint binds.
const UDP_PORT_FLAG: &str = "--udp-port";
/// The exit code of a usage error.
const USAGE_ERROR_CODE: i32 = 2;

#[test]
fn member_wishes_decision_6_a_member_given_a_port_binds_it_on_ipv4_and_on_ipv6_where_the_machine_has_it()
 {
    let network = LocalNetwork::create("p6", &KeptFilesPolicy::from_environment());
    let card = network.create_card(AMY_CARD, AMY_HANDLE);
    let host = network.stand_in_host();
    let port = free_udp_port();
    let mut amy = network.start_member_with(&[UDP_PORT_FLAG, &port.to_string()]);

    amy.init_through(&card, &host);

    assert_eq!(amy.ipv4_udp_ports(), vec![port.get()]);
    assert_eq!(
        amy.ipv6_udp_ports(),
        if machine_has_ipv6() {
            vec![port.get()]
        } else {
            Vec::new()
        }
    );
}

#[test]
fn member_wishes_decision_7_init_on_a_port_another_process_holds_on_either_family_fails_naming_the_port_and_its_holder()
 {
    let network = LocalNetwork::create("p7", &KeptFilesPolicy::from_environment());
    let card = network.create_card(AMY_CARD, AMY_HANDLE);
    let families = [
        Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        machine_has_ipv6().then_some(IpAddr::V6(Ipv6Addr::LOCALHOST)),
    ];
    for address in families.into_iter().flatten() {
        let port = free_udp_port();
        let _held_by_this_process = UdpSocket::bind((address, port.get())).unwrap();
        let mut amy = network.start_member_with(&[UDP_PORT_FLAG, &port.to_string()]);

        let refused = amy
            .server_mut()
            .call(INIT_TOOL, &init_arguments(&card.name));

        assert_eq!(refused["ok"], json!(false), "{address}: {refused}");
        assert_eq!(refused["error"]["code"], json!(UNREACHABLE_CODE));
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .ends_with(&format!(
                    " This member's endpoint was not bound: another process holds UDP port {port}."
                )),
            "{address}: {refused}"
        );
    }
}

#[test]
fn member_wishes_decision_6_port_0_is_a_usage_error_naming_the_flag() {
    let network = LocalNetwork::create("p0", &KeptFilesPolicy::from_environment());

    let refused = network
        .machine()
        .member_command(0)
        .args(["mcp", NETWORK, UDP_PORT_FLAG, "0"])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    let printed = String::from_utf8(refused.stderr).unwrap();
    assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{printed}");
    assert!(
        printed.starts_with("error: invalid value '0' for '--udp-port <PORT>'"),
        "{printed}"
    );
}
