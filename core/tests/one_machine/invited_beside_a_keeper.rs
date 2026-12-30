//! A session that is handed an invitation and names a keeper too, whose invitation names a host that is gone: section 1 of spec/what-estafette-is-handed.md, through the shipped binaries.

use estafette::invite::render_invitation;
use estafette::keys::{parse_network_secret, parse_public_key};
use estafette::wire::{HostAddr, Invitation, Version, WirePublicKey, WireRelayUrl};
use estafette_trace::Variable;
use iroh::SecretKey;

use crate::local_network::{AMY, BOB, LocalNetwork, NETWORK};
use crate::mcp_server::{PRESENCE_WAIT, call_succeeded, here};
use crate::message_body::BODY;
use crate::real_keeper::real_keeper;
use crate::scratch_machine::network_in_file::network_in_file;
use crate::way_out_through_a_web_proxy::{DEAD_RELAY, NetworkBehindAWebProxy};

/// The invitation to the network from before its living host, which names one that is gone.
fn invitation_that_names_a_host_that_is_gone(network: &LocalNetwork) -> String {
    let file = network
        .machine()
        .kept_files()
        .network_config_file(&NETWORK.parse().unwrap());
    let kept = network_in_file(&file);
    render_invitation(&Invitation {
        v: Version::CURRENT,
        network: NETWORK.to_owned(),
        secret: parse_network_secret(&kept.secret).unwrap(),
        owner: WirePublicKey::from(parse_public_key(&kept.owner).unwrap()),
        hosts: vec![HostAddr {
            v: Version::CURRENT,
            id: WirePublicKey::from(SecretKey::generate().public()),
            relay: WireRelayUrl::try_from(DEAD_RELAY.to_owned()).unwrap(),
        }],
    })
    .unwrap()
}

#[test]
fn what_estafette_is_handed_section_1_a_session_whose_invited_host_is_gone_meets_a_member_through_the_host_that_its_keeper_knows()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("keptway");
    let mut bob = network.member_claiming(&network.network.create_card(BOB));
    let amy_card = network.network.create_card(AMY);
    let invitation = invitation_that_names_a_host_that_is_gone(&network.network);
    network
        .network
        .set_variable(Variable::Invitation.name(), invitation.into());

    let asking = network.network.start_member_of_the_keeper(&real_keeper());
    let (mut amy, _claim) = network.member_joined(asking, &amy_card);
    amy.server_mut().peer_within(BOB, PRESENCE_WAIT, here);
    let sent = amy.server_mut().send(BOB, BODY);

    assert!(call_succeeded(&sent), "{sent}");
    bob.wait_for_inbox_body(BODY, PRESENCE_WAIT);
}
