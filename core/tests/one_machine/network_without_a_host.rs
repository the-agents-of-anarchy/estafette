use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

use estafette::net::loopback::loopback_address_of;

use crate::local_network::{
    AMY_CARD, AMY_HANDLE, BOB_CARD, BOB_HANDLE, CAROL_HANDLE, LocalNetwork, NETWORK,
};
use crate::mcp_server::{
    INIT_TOOL, PRESENCE_WAIT, PendingCall, call_succeeded, init_arguments, online,
};
use crate::member::Member;
use crate::scratch_machine::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use crate::scratch_machine::{Card, KeptFilesPolicy};

/// The exit code of a usage error.
const USAGE_ERROR_CODE: i32 = 2;

/// The card name of the member carol.
const CAROL_CARD: &str = "carol-card";
/// The card name and the handle of the member dave.
const DAVE_CARD: &str = "dave-card";
const DAVE_HANDLE: &str = "dave";
/// How long a delivered message may take to stand in its receiver's inbox.
const INBOX_WAIT: Duration = Duration::from_secs(20);

/// Starts a member and has it claim the card, without waiting for the claim's answer.
#[track_caller]
fn start_claiming(network: &LocalNetwork, card: &Card) -> (Member, PendingCall) {
    let mut member = network.start_member();
    let claim = member
        .server_mut()
        .start_call(INIT_TOOL, &init_arguments(&card.name));
    (member, claim)
}

/// Requires the claim to have succeeded.
#[track_caller]
fn require_claimed(member: &Member, claim: &PendingCall) {
    let claimed = member.server().answer(claim);
    assert!(call_succeeded(&claimed), "{claimed}");
}

/// Starts a member that has claimed the card.
#[track_caller]
fn started_on(network: &LocalNetwork, card: &Card) -> Member {
    let (member, claim) = start_claiming(network, card);
    require_claimed(&member, &claim);
    member
}

/// Sends the body from one member to the other, requiring the send to succeed and the body to stand in the receiver's inbox.
#[track_caller]
fn require_delivered(from: &mut Member, to: &mut Member, to_handle: &str, body: &str) {
    let sent = from.server_mut().send(to_handle, body);
    assert!(call_succeeded(&sent), "{body}: {sent}");
    to.wait_for_inbox_body(body, INBOX_WAIT);
}

/// Requires each of the two members to list the other online within the presence wait and to deliver it a message.
#[track_caller]
fn require_met(first: (&mut Member, &str), second: (&mut Member, &str)) {
    let ((first, first_handle), (second, second_handle)) = (first, second);
    first
        .server_mut()
        .peer_within(second_handle, PRESENCE_WAIT, online);
    second
        .server_mut()
        .peer_within(first_handle, PRESENCE_WAIT, online);
    require_delivered(first, second, second_handle, "from the first to the second");
    require_delivered(second, first, first_handle, "from the second to the first");
}

/// Each socket a session of the card may listen at, by its port and not in the order the session tries them.
fn sockets_of(card: &Card) -> Vec<SocketAddr> {
    loopback_address_of(card.id).ip_addrs().copied().collect()
}

/// How many cards a test makes before it gives up finding one whose ports no other test's session holds.
const CARDS_TRIED: usize = 10;

/// A card named after the tag, with what holds its ports as the test wants them, made again while a session of another test holds one of them.
#[track_caller]
fn card_with_held_ports<Holder>(
    network: &LocalNetwork,
    tag: &str,
    handle: &str,
    hold_ports: impl Fn(&[SocketAddr]) -> Option<Holder>,
) -> (Card, Holder) {
    (0..CARDS_TRIED)
        .find_map(|tried| {
            let card = network.create_card(&format!("{tag}-{tried}"), handle);
            hold_ports(&sockets_of(&card)).map(|holder| (card, holder))
        })
        .unwrap_or_else(|| panic!("another test held a port of each of {CARDS_TRIED} cards"))
}

/// Holds each socket and answers nothing at it, or none when another process holds one of them.
fn silently_held(sockets: &[SocketAddr]) -> Option<Vec<UdpSocket>> {
    sockets
        .iter()
        .map(|socket| UdpSocket::bind(socket).ok())
        .collect()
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
fn network_on_one_machine_decision_7_a_session_of_a_network_with_a_host_dials_no_card_of_its_registry()
 {
    let network = LocalNetwork::create("n7r", &KeptFilesPolicy::from_environment());
    network.add_host_that_never_answers();
    let (_bob_card, in_place_of_bob) =
        card_with_held_ports(&network, BOB_CARD, BOB_HANDLE, silently_held);
    let amy_card = network.create_card(AMY_CARD, AMY_HANDLE);

    let _amy = started_on(&network, &amy_card);

    for held in in_place_of_bob {
        held.set_nonblocking(true).unwrap();
        let reached = held.recv_from(&mut [0]).map_err(|refusal| refusal.kind());
        assert_eq!(reached, Err(ErrorKind::WouldBlock), "{held:?}");
    }
}

#[test]
fn network_on_one_machine_decision_6_a_port_or_an_announced_address_is_a_usage_error_that_names_the_command_adding_a_host()
 {
    const REFUSAL: &str = "--udp-port and --announce serve members of other machines, and the network acme names no host, so its sessions meet only here: leave them out, or give the network a host first with `estafette network add-host acme '<host address line>'`";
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

#[test]
fn network_on_one_machine_decision_3_two_sessions_started_one_after_the_other_meet() {
    let network = LocalNetwork::create("n3s", &KeptFilesPolicy::from_environment());
    let amy_card = network.create_card(AMY_CARD, AMY_HANDLE);
    let bob_card = network.create_card(BOB_CARD, BOB_HANDLE);

    let mut amy = started_on(&network, &amy_card);
    let mut bob = started_on(&network, &bob_card);

    require_met((&mut amy, AMY_HANDLE), (&mut bob, BOB_HANDLE));
}

#[test]
fn network_on_one_machine_decision_3_two_sessions_started_together_meet() {
    let network = LocalNetwork::create("n3t", &KeptFilesPolicy::from_environment());
    let amy_card = network.create_card(AMY_CARD, AMY_HANDLE);
    let bob_card = network.create_card(BOB_CARD, BOB_HANDLE);

    let (mut amy, claimed_by_amy) = start_claiming(&network, &amy_card);
    let (mut bob, claimed_by_bob) = start_claiming(&network, &bob_card);
    require_claimed(&amy, &claimed_by_amy);
    require_claimed(&bob, &claimed_by_bob);

    require_met((&mut amy, AMY_HANDLE), (&mut bob, BOB_HANDLE));
}

#[test]
fn network_on_one_machine_decision_3_a_session_nobody_can_find_finds_one_on_a_card_made_after_it_began()
 {
    let network = LocalNetwork::create("n3c", &KeptFilesPolicy::from_environment());
    let (amy_card, _strangers_that_hide_amy) =
        card_with_held_ports(&network, AMY_CARD, AMY_HANDLE, silently_held);
    let mut amy = started_on(&network, &amy_card);

    let bob_card = network.create_card(BOB_CARD, BOB_HANDLE);
    let mut bob = started_on(&network, &bob_card);

    require_met((&mut amy, AMY_HANDLE), (&mut bob, BOB_HANDLE));
}

#[test]
fn network_on_one_machine_decision_3_when_the_first_of_three_sessions_is_killed_the_others_still_deliver_and_a_newcomer_joins()
 {
    let network = LocalNetwork::create("n3k", &KeptFilesPolicy::from_environment());
    let amy_card = network.create_card(AMY_CARD, AMY_HANDLE);
    let bob_card = network.create_card(BOB_CARD, BOB_HANDLE);
    let carol_card = network.create_card(CAROL_CARD, CAROL_HANDLE);
    let mut amy = started_on(&network, &amy_card);
    let mut bob = started_on(&network, &bob_card);
    let mut carol = started_on(&network, &carol_card);
    require_met((&mut bob, BOB_HANDLE), (&mut carol, CAROL_HANDLE));

    amy.server_mut().kill();

    require_delivered(&mut bob, &mut carol, CAROL_HANDLE, "after the first went");
    require_delivered(&mut carol, &mut bob, BOB_HANDLE, "after the first went");
    let dave_card = network.create_card(DAVE_CARD, DAVE_HANDLE);
    let mut dave = started_on(&network, &dave_card);
    require_met((&mut dave, DAVE_HANDLE), (&mut bob, BOB_HANDLE));
    require_met((&mut dave, DAVE_HANDLE), (&mut carol, CAROL_HANDLE));
}

#[test]
fn network_on_one_machine_decision_2_sessions_meet_however_many_ports_of_one_silent_strangers_hold()
{
    let network = LocalNetwork::create("n2h", &KeptFilesPolicy::from_environment());
    let bob_card = network.create_card(BOB_CARD, BOB_HANDLE);
    for held in 1..=3 {
        let (amy_card, _silent_strangers) = card_with_held_ports(
            &network,
            &format!("{AMY_CARD}-{held}"),
            AMY_HANDLE,
            |sockets| silently_held(&sockets[..held]),
        );

        let mut amy = started_on(&network, &amy_card);
        let mut bob = started_on(&network, &bob_card);

        require_met((&mut amy, AMY_HANDLE), (&mut bob, BOB_HANDLE));
    }
}

/// How many pairs of sessions the test of another estafette on their ports starts side by side.
const PAIRS_BESIDE_A_STRANGER: usize = 6;
/// How long after the first session of a pair the second starts, longer than gossip keeps a dial of its own.
const SECOND_SESSION_STARTS_AFTER: Duration = Duration::from_secs(12);
/// The longest a session alone goes without a dial of a card: four rounds.
const NEXT_DIAL_WITHIN: Duration = Duration::from_secs(12);
const LARGEST_DATAGRAM_BYTES: usize = 2048;

/// A member of another network, one that names a host, listening on every address at the first port of these sockets, or none when another process holds it.
fn stranger_at(sockets: &[SocketAddr], test_tag: &str) -> Option<(LocalNetwork, Member)> {
    let port = sockets.first()?.port();
    let network = LocalNetwork::create(
        &format!("{test_tag}-{port}"),
        &KeptFilesPolicy::from_environment(),
    );
    network.add_host_that_never_answers();
    let card = network.create_card(AMY_CARD, AMY_HANDLE);
    let mut stranger = network.start_member_with(&["--udp-port", &port.to_string()]);
    let claimed = stranger
        .server_mut()
        .call(INIT_TOOL, &init_arguments(&card.name));
    call_succeeded(&claimed).then_some((network, stranger))
}

/// Waits until the dial that a session alone sends the silent socket comes at least the span after the start.
#[track_caller]
fn wait_for_a_dial_past(silent: &UdpSocket, start: Instant, span: Duration) {
    silent.set_read_timeout(Some(NEXT_DIAL_WITHIN)).unwrap();
    while start.elapsed() < span {
        silent
            .recv_from(&mut [0; LARGEST_DATAGRAM_BYTES])
            .unwrap_or_else(|missed| {
                panic!("no dial of the card within {NEXT_DIAL_WITHIN:?}: {missed}")
            });
    }
}

#[test]
fn network_on_one_machine_decision_4_two_sessions_meet_though_another_estafette_holds_a_port_of_each()
 {
    thread::scope(|pairs| {
        for pair in 0..PAIRS_BESIDE_A_STRANGER {
            pairs.spawn(move || {
                let network = LocalNetwork::create(
                    &format!("n4-{pair}"),
                    &KeptFilesPolicy::from_environment(),
                );
                let (amy_card, _at_amys) =
                    card_with_held_ports(&network, AMY_CARD, AMY_HANDLE, |sockets| {
                        stranger_at(sockets, &format!("n4a-{pair}"))
                    });
                let (bob_card, _at_bobs) =
                    card_with_held_ports(&network, BOB_CARD, BOB_HANDLE, |sockets| {
                        stranger_at(sockets, &format!("n4b-{pair}"))
                    });
                let (_absent, silent) =
                    card_with_held_ports(&network, CAROL_CARD, CAROL_HANDLE, silently_held);

                let mut amy = started_on(&network, &amy_card);
                wait_for_a_dial_past(&silent[0], Instant::now(), SECOND_SESSION_STARTS_AFTER);
                let mut bob = started_on(&network, &bob_card);

                require_met((&mut amy, AMY_HANDLE), (&mut bob, BOB_HANDLE));
            });
        }
    });
}
