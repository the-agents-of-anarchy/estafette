use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::process::Command;
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::{Duration, Instant};

use estafette::net::loopback::loopback_address_of;

use crate::datagram_sender::came_from_one_of;
use crate::local_network::{AMY, BOB, CAROL, LocalNetwork, NETWORK};
use crate::mcp_server::{
    JOIN_TOOL, PRESENCE_WAIT, PendingCall, call_succeeded, here, join_arguments,
};
use crate::member::{Member, internet_sockets_of, ipv4_udp_ports_of};
use crate::scratch_machine::bounded_command::{
    COMMAND_ENDS_WITHIN, OutputWithinBound, SIGNAL_COMMAND,
};
use crate::scratch_machine::owned_process::OwnedProcess;
use crate::scratch_machine::{Card, KeptFilesPolicy};

/// The exit code of a usage error.
const USAGE_ERROR_CODE: i32 = 2;

/// The name of the member dave.
const DAVE: &str = "dave";
/// How long a delivered message may take to stand in its receiver's inbox.
const INBOX_WAIT: Duration = Duration::from_secs(20);

/// Starts a member and has it claim the card, without waiting for the claim's answer.
#[track_caller]
fn start_claiming(network: &LocalNetwork, card: &Card) -> (Member, PendingCall) {
    let mut member = network.start_member();
    let claim = member
        .server_mut()
        .start_call(JOIN_TOOL, &join_arguments(&card.name));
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
        .peer_within(second_handle, PRESENCE_WAIT, here);
    second
        .server_mut()
        .peer_within(first_handle, PRESENCE_WAIT, here);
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
    hold_ports: impl Fn(&[SocketAddr]) -> Option<Holder>,
) -> (Card, Holder) {
    (0..CARDS_TRIED)
        .find_map(|tried| {
            let card = network.create_card(&format!("{tag}-{tried}"));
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
fn network_on_one_machine_decision_1_a_session_listens_at_one_port_of_its_card_and_looks_for_others_from_three_udp_sockets_all_on_127_0_0_1()
 {
    let network = LocalNetwork::create("n1", &KeptFilesPolicy::from_environment());
    let card = network.create_card(AMY);

    let amy = started_on(&network, &card);

    let sockets = amy.internet_sockets();
    let sockets_of_the_card: Vec<String> = sockets_of(&card)
        .iter()
        .map(|socket| format!("UDP {socket}"))
        .collect();
    let (listening, looking): (Vec<&String>, Vec<&String>) = sockets
        .iter()
        .partition(|socket| sockets_of_the_card.contains(socket));
    assert_eq!(
        (listening.len(), looking.len()),
        (1, SOCKETS_A_NODE_LOOKS_FROM),
        "{sockets:?} beside {sockets_of_the_card:?}"
    );
    require_on_this_machine_alone(&sockets);
}

/// How many sockets a node of a network without a host looks for sessions from, one for each port of a card.
const SOCKETS_A_NODE_LOOKS_FROM: usize = 3;

/// Requires each socket to be a UDP socket on 127.0.0.1.
#[track_caller]
fn require_on_this_machine_alone(sockets: &[String]) {
    assert!(
        sockets
            .iter()
            .all(|socket| socket.starts_with("UDP 127.0.0.1:")),
        "{sockets:?}"
    );
}

#[test]
fn network_on_one_machine_decision_7_a_session_of_a_network_with_a_host_listens_on_every_address_as_before()
 {
    let network = LocalNetwork::create("n7", &KeptFilesPolicy::from_environment());
    network.add_host_that_never_answers();
    let card = network.create_card(AMY);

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
    let (_bob_card, in_place_of_bob) = card_with_held_ports(&network, BOB, silently_held);
    let amy_card = network.create_card(AMY);

    let amy = started_on(&network, &amy_card);

    let amys_sockets = loopback_sockets_at(amy.ipv4_udp_ports_held(NO_SOCKET_TO_DIAL_FROM));
    for held in in_place_of_bob {
        let from_amy: Vec<SocketAddr> = senders_waiting_at(&held)
            .into_iter()
            .filter(|sender| came_from_one_of(&amys_sockets, *sender))
            .collect();
        assert_eq!(from_amy, Vec::<SocketAddr>::new(), "{held:?}");
    }
}

/// The sockets of this machine at the IPv4 ports, those a datagram of their holder to 127.0.0.1 comes from.
fn loopback_sockets_at(ports: Vec<u16>) -> Vec<SocketAddr> {
    ports
        .into_iter()
        .map(|port| SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
        .collect()
}

/// The failure of a session that holds no socket a dial could leave from.
const NO_SOCKET_TO_DIAL_FROM: &str = "the session holds no IPv4 UDP socket";

/// Who sent each datagram waiting at the socket, every one read until none is left.
#[track_caller]
fn senders_waiting_at(silent: &UdpSocket) -> Vec<SocketAddr> {
    silent.set_nonblocking(true).unwrap();
    let mut senders = Vec::new();
    let none_left = loop {
        match silent.recv_from(&mut [0; LARGEST_DATAGRAM_BYTES]) {
            Ok((_length, sender)) => senders.push(sender),
            Err(refusal) => break refusal.kind(),
        }
    };
    assert_eq!(none_left, ErrorKind::WouldBlock, "{silent:?}");
    senders
}

#[test]
fn network_on_one_machine_decision_6_a_port_or_an_announced_address_is_a_usage_error_that_names_the_command_adding_a_host()
 {
    const REFUSAL: &str = "--udp-port and --announce serve members of other machines, and the network acme names no host, so nobody elsewhere can meet its sessions: leave them out, or give the network a host first: set one up as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host shows, and add it with `estafette network add-host acme '<host address line>'`";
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
    let amy_card = network.create_card(AMY);
    let bob_card = network.create_card(BOB);

    let mut amy = started_on(&network, &amy_card);
    let mut bob = started_on(&network, &bob_card);

    require_met((&mut amy, AMY), (&mut bob, BOB));
}

#[test]
fn network_on_one_machine_decision_3_two_sessions_started_together_meet() {
    let network = LocalNetwork::create("n3t", &KeptFilesPolicy::from_environment());
    let amy_card = network.create_card(AMY);
    let bob_card = network.create_card(BOB);

    let (mut amy, claimed_by_amy) = start_claiming(&network, &amy_card);
    let (mut bob, claimed_by_bob) = start_claiming(&network, &bob_card);
    require_claimed(&amy, &claimed_by_amy);
    require_claimed(&bob, &claimed_by_bob);

    require_met((&mut amy, AMY), (&mut bob, BOB));
}

#[test]
fn network_on_one_machine_decision_3_a_session_nobody_can_find_finds_one_on_a_card_made_after_it_began()
 {
    let network = LocalNetwork::create("n3c", &KeptFilesPolicy::from_environment());
    let (amy_card, _strangers_that_hide_amy) = card_with_held_ports(&network, AMY, silently_held);
    let mut amy = started_on(&network, &amy_card);

    let bob_card = network.create_card(BOB);
    let mut bob = started_on(&network, &bob_card);

    require_met((&mut amy, &amy_card.name), (&mut bob, &bob_card.name));
}

#[test]
fn network_on_one_machine_decision_3_when_the_first_of_three_sessions_is_killed_the_others_still_deliver_and_a_newcomer_joins()
 {
    let network = LocalNetwork::create("n3k", &KeptFilesPolicy::from_environment());
    let amy_card = network.create_card(AMY);
    let bob_card = network.create_card(BOB);
    let carol_card = network.create_card(CAROL);
    let mut amy = started_on(&network, &amy_card);
    let mut bob = started_on(&network, &bob_card);
    let mut carol = started_on(&network, &carol_card);
    require_met((&mut bob, BOB), (&mut carol, CAROL));

    amy.server_mut().kill();

    require_delivered(&mut bob, &mut carol, CAROL, "after the first went");
    require_delivered(&mut carol, &mut bob, BOB, "after the first went");
    let dave_card = network.create_card(DAVE);
    let mut dave = started_on(&network, &dave_card);
    require_met((&mut dave, DAVE), (&mut bob, BOB));
    require_met((&mut dave, DAVE), (&mut carol, CAROL));
}

#[test]
fn network_on_one_machine_decision_2_sessions_meet_however_many_ports_of_one_silent_strangers_hold()
{
    let network = LocalNetwork::create("n2h", &KeptFilesPolicy::from_environment());
    let bob_card = network.create_card(BOB);
    for held in 1..=3 {
        let (amy_card, _silent_strangers) =
            card_with_held_ports(&network, &format!("{AMY}-{held}"), |sockets| {
                silently_held(&sockets[..held])
            });

        let mut amy = started_on(&network, &amy_card);
        let mut bob = started_on(&network, &bob_card);

        require_met((&mut amy, &amy_card.name), (&mut bob, &bob_card.name));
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
    let card = network.create_card(AMY);
    let mut stranger = network.start_member_with(&["--udp-port", &port.to_string()]);
    let claimed = stranger
        .server_mut()
        .call(JOIN_TOOL, &join_arguments(&card.name));
    call_succeeded(&claimed).then_some((network, stranger))
}

/// Waits until a dial the session sends the silent socket comes at least the span after the start, whatever any other process sends there.
#[track_caller]
fn wait_for_a_dial_past(silent: &UdpSocket, session: &Member, start: Instant, span: Duration) {
    let sockets_of_the_session =
        loopback_sockets_at(session.ipv4_udp_ports_held(NO_SOCKET_TO_DIAL_FROM));
    silent.set_read_timeout(Some(NEXT_DIAL_WITHIN)).unwrap();
    loop {
        let (_length, sender) = silent
            .recv_from(&mut [0; LARGEST_DATAGRAM_BYTES])
            .unwrap_or_else(|missed| {
                panic!("no dial of the card within {NEXT_DIAL_WITHIN:?}: {missed}")
            });
        if start.elapsed() >= span && came_from_one_of(&sockets_of_the_session, sender) {
            break;
        }
        assert!(
            start.elapsed().saturating_sub(span) < NEXT_DIAL_WITHIN,
            "no dial of the card by the session within {NEXT_DIAL_WITHIN:?} past {span:?}, last by {sender}"
        );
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
                let (amy_card, _at_amys) = card_with_held_ports(&network, AMY, |sockets| {
                    stranger_at(sockets, &format!("n4a-{pair}"))
                });
                let (bob_card, _at_bobs) = card_with_held_ports(&network, BOB, |sockets| {
                    stranger_at(sockets, &format!("n4b-{pair}"))
                });
                let (_absent, silent) = card_with_held_ports(&network, CAROL, silently_held);

                let mut amy = started_on(&network, &amy_card);
                wait_for_a_dial_past(
                    &silent[0],
                    &amy,
                    Instant::now(),
                    SECOND_SESSION_STARTS_AFTER,
                );
                let mut bob = started_on(&network, &bob_card);

                require_met((&mut amy, &amy_card.name), (&mut bob, &bob_card.name));
            });
        }
    });
}

/// What the operator's test message says.
const OPERATOR_BODY: &str = "from the operator";

/// Two sessions of real processes that hold a card each on a network without a host and have met.
fn amy_and_bob_met_on(network: &LocalNetwork) -> (Member, Member) {
    let amy_card = network.create_card(AMY);
    let bob_card = network.create_card(BOB);
    let mut amy = started_on(network, &amy_card);
    let bob = started_on(network, &bob_card);
    amy.server_mut().peer_within(BOB, PRESENCE_WAIT, here);
    (amy, bob)
}

/// The handle and the status each line of `show-peers` names, in handle order.
fn members_listed(printed: &str) -> Vec<(&str, &str)> {
    let mut members: Vec<(&str, &str)> = printed
        .lines()
        .map(|line| {
            let mut fields = line.split('\t');
            (fields.next().unwrap(), fields.next().unwrap())
        })
        .collect();
    members.sort_unstable();
    members
}

#[test]
fn network_on_one_machine_decision_12_show_peers_lists_every_session_of_a_network_without_a_host() {
    let network = LocalNetwork::create("n12s", &KeptFilesPolicy::from_environment());
    let (_amy, _bob) = amy_and_bob_met_on(&network);

    let printed = network
        .machine()
        .run(&["show-peers", NETWORK, "--no-debug"]);

    assert_eq!(members_listed(&printed), [(AMY, "online"), (BOB, "online")]);
}

#[test]
fn network_on_one_machine_decision_12_test_send_delivers_to_a_session_of_a_network_without_a_host()
{
    let network = LocalNetwork::create("n12t", &KeptFilesPolicy::from_environment());
    let (_amy, mut bob) = amy_and_bob_met_on(&network);

    let printed = network
        .machine()
        .run(&["test-send", NETWORK, BOB, OPERATOR_BODY, "--no-debug"]);

    assert!(printed.starts_with("delivered\t"), "{printed}");
    bob.wait_for_inbox_body(OPERATOR_BODY, INBOX_WAIT);
}

#[test]
fn network_on_one_machine_decisions_12_and_13_the_doctor_passes_every_check_of_a_network_without_a_host_whose_sessions_met()
 {
    let network = LocalNetwork::create("n12d", &KeptFilesPolicy::from_environment());
    let (_amy, _bob) = amy_and_bob_met_on(&network);

    let printed = network.machine().run(&["doctor", NETWORK, "--no-debug"]);

    let config = network
        .machine()
        .directories()
        .network_config_file(&NETWORK.parse().unwrap());
    assert_eq!(
        printed,
        format!(
            "config\tpass\t{} has permissions 0600\ncards\tpass\tcards valid: 2\nsidecars\tpass\tkey files matching: 2\nrelays\tpass\tthe network names no host, so its sessions meet only here. To meet sessions elsewhere, join their network by its invitation (`ESTAFETTE_INVITATION`, or `estafette network join '<invitation>'`), or give this one a host\npeers\tpass\tpeers seen by the observer: 2\n",
            config.display()
        )
    );
}

/// Suspends the member's process, which goes on holding its card and answers nobody.
#[track_caller]
fn suspend(member: &Member) {
    let sent = Command::new(SIGNAL_COMMAND)
        .args(["-STOP", &member.process_id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success(), "the member was not suspended: {sent}");
}

#[test]
fn told_at_a_refusal_decision_9_the_doctor_of_a_network_without_a_host_keeps_its_words_beside_a_held_card()
 {
    let network = LocalNetwork::create("n9h", &KeptFilesPolicy::from_environment());
    let amy = started_on(&network, &network.create_card(AMY));
    suspend(&amy);

    let diagnosed = network
        .machine()
        .command()
        .args(["doctor", NETWORK, "--no-debug"])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    let printed = String::from_utf8(diagnosed.stdout).unwrap();
    let relays_and_peers: Vec<&str> = printed.lines().skip(3).collect();
    assert_eq!(
        relays_and_peers,
        [
            "relays\tpass\tthe network names no host, so its sessions meet only here. To meet sessions elsewhere, join their network by its invitation (`ESTAFETTE_INVITATION`, or `estafette network join '<invitation>'`), or give this one a host",
            "peers\tfail\tnobody else was seen in the network: this passes once an agent has joined and can be reached",
        ]
    );
}

#[test]
fn network_on_one_machine_decision_12_show_peers_finds_sessions_whose_cards_another_directory_holds()
 {
    let network = LocalNetwork::create("n12c", &KeptFilesPolicy::from_environment());
    let (_amy, _bob) = amy_and_bob_met_on(&network);
    let cards = network
        .machine()
        .directories()
        .cards_directory(&NETWORK.parse().unwrap());
    let elsewhere = network.machine().root.join("elsewhere");
    let show_peers = |place: &dyn Fn(&mut Command)| {
        let mut command = network.machine().command();
        command
            .args(["show-peers", NETWORK, "--no-debug"])
            .env("XDG_DATA_HOME", &elsewhere);
        place(&mut command);
        let shown = command.output_within(COMMAND_ENDS_WITHIN).unwrap();
        String::from_utf8(shown.stdout).unwrap()
    };

    let by_the_variable = show_peers(&|command| {
        command.env("ESTAFETTE_CARDS_DIR", cards.parent().unwrap());
    });
    let by_the_flag = show_peers(&|command| {
        command.arg("--cards-dir").arg(cards.parent().unwrap());
    });

    let both = [(AMY, "online"), (BOB, "online")];
    assert_eq!(
        (
            members_listed(&by_the_variable),
            members_listed(&by_the_flag)
        ),
        (both.to_vec(), both.to_vec())
    );
}

/// How long a running `tail` may take to print a session's presence, from the end of the only session it had met.
const PRESENCE_PRINTED_WITHIN: Duration = Duration::from_secs(60);

/// Requires the running `tail` to print a presence that announces the handle.
#[track_caller]
fn require_presence_printed(printed: &Receiver<(Instant, String)>, handle: &str) {
    let asked = Instant::now();
    let announced = std::iter::from_fn(|| {
        printed
            .recv_timeout(PRESENCE_PRINTED_WITHIN.saturating_sub(asked.elapsed()))
            .ok()
    })
    .any(|(_at, line)| line.starts_with("presence\t") && line.contains(&format!("\t{handle}\t")));
    assert!(
        announced,
        "no presence of {handle} within {PRESENCE_PRINTED_WITHIN:?}"
    );
}

/// A running `tail` of the network that has printed the presence of amy, whose session runs, with what it prints next.
#[track_caller]
fn tail_that_met_amy_on(network: &LocalNetwork) -> (OwnedProcess, Receiver<(Instant, String)>) {
    let (tail, printed) = network.machine().start_printing_lines(
        network
            .machine()
            .command()
            .args(["tail", NETWORK, "--no-debug"]),
        "tail",
        PRESENCE_PRINTED_WITHIN,
    );
    require_presence_printed(&printed, AMY);
    (tail, printed)
}

#[test]
fn network_on_one_machine_decision_12_a_command_that_looks_at_a_network_without_a_host_listens_on_127_0_0_1_alone()
 {
    let network = LocalNetwork::create("n12o", &KeptFilesPolicy::from_environment());
    let _amy = started_on(&network, &network.create_card(AMY));

    let (tail, _printed) = tail_that_met_amy_on(&network);

    let sockets = internet_sockets_of(tail.child().id());
    assert_eq!(sockets.len(), 1 + SOCKETS_A_NODE_LOOKS_FROM, "{sockets:?}");
    require_on_this_machine_alone(&sockets);
}

/// How long an absent card's port hears nothing once nobody dials it, longer than two rounds of dials last.
const QUIET_ONCE_NOBODY_DIALS: Duration = Duration::from_secs(7);
/// How long the dials begun before a node met a session may go on at an absent card's port.
const QUIET_REACHED_WITHIN: Duration = Duration::from_secs(60);

/// Requires the other process to have dialed the silent socket, and it and the session to leave it quiet within the bound, whatever any other process sends there.
#[track_caller]
fn require_dialed_then_left_quiet(silent: &UdpSocket, other: &OwnedProcess, session: &Member) {
    let sockets_of_the_other = loopback_sockets_at(ipv4_udp_ports_of(other.child().id()));
    let sockets_of_the_session =
        loopback_sockets_at(session.ipv4_udp_ports_held(NO_SOCKET_TO_DIAL_FROM));
    silent
        .set_read_timeout(Some(QUIET_ONCE_NOBODY_DIALS))
        .unwrap();
    let asked = Instant::now();
    let mut last_dialed = asked;
    let mut dialed_by_the_other = false;
    while last_dialed.elapsed() < QUIET_ONCE_NOBODY_DIALS {
        let Ok((_length, sender)) = silent.recv_from(&mut [0; LARGEST_DATAGRAM_BYTES]) else {
            break;
        };
        let by_the_other = came_from_one_of(&sockets_of_the_other, sender);
        if by_the_other || came_from_one_of(&sockets_of_the_session, sender) {
            dialed_by_the_other |= by_the_other;
            last_dialed = Instant::now();
            assert!(
                asked.elapsed() < QUIET_REACHED_WITHIN,
                "the absent card is still dialed after {QUIET_REACHED_WITHIN:?}, last by {sender}"
            );
        }
    }
    assert!(dialed_by_the_other, "the other process dialed no card");
}

#[test]
fn network_on_one_machine_decision_12_tail_dials_no_card_once_it_has_met_a_session() {
    let network = LocalNetwork::create("n12q", &KeptFilesPolicy::from_environment());
    let (_absent, silent) = card_with_held_ports(&network, CAROL, silently_held);
    let amy_card = network.create_card(AMY);
    let amy = started_on(&network, &amy_card);

    let (tail, _printed) = tail_that_met_amy_on(&network);

    require_dialed_then_left_quiet(&silent[0], &tail, &amy);
}

#[test]
fn network_on_one_machine_decision_12_tail_finds_a_session_on_a_card_made_after_the_only_one_it_had_met_was_gone()
 {
    let network = LocalNetwork::create("n12l", &KeptFilesPolicy::from_environment());
    let amy_card = network.create_card(AMY);
    let mut amy = started_on(&network, &amy_card);
    let (_tail, printed) = tail_that_met_amy_on(&network);

    amy.server_mut().kill();
    let bob_card = network.create_card(BOB);
    let _bob = started_on(&network, &bob_card);

    require_presence_printed(&printed, BOB);
}
