//! What a client of a member's inbox socket is told of whose the server is, points 2 and 8 of spec/the-server-says-as-whom-and-for-whom.md, through the shipped binary beside other members.

use std::time::Duration;

use serde_json::json;

use crate::asking_client::AskingClient;
use crate::end_of_a_replaced_session::{SUPERSEDED, later_session_of};
use crate::events_lines::{PRESENCE_PAYLOAD_KIND, is_accepted_payload_of, short_id_of_node};
use crate::local_network::{AMY, BOB, LocalNetwork, MetPair, NETWORK};
use crate::mcp_server::PRESENCE_WAIT;
use crate::member::Member;
use crate::message_body::BODY;
use crate::payload_placeholders::wall_clock_reading;
use crate::scratch_machine::{Card, KeptFilesPolicy};
use crate::send;
use crate::way_out_through_a_web_proxy::NetworkBehindAWebProxy;

/// The variable that hands a session its mark.
const SESSION_VARIABLE: &str = "ESTAFETTE_SESSION";
const MARK: &str = "window-7f3a";
/// The event a member records when a client that takes up messages connects to its inbox socket (spec/observability.md decision 9).
const CLIENT_CONNECTED_EVENT: &str = "inbox.client_connected";
const LOOKS: usize = 100;
/// How long two members that have met go on announcing themselves to each other: chosen, not measured, past every announcement that a meeting leaves owed.
const MEETING_IS_OVER_AFTER: Duration = Duration::from_secs(5);

/// How many Presences of the card the member has taken so far.
#[track_caller]
fn presences_heard_of(card: &Card, member: &Member) -> usize {
    let peer = short_id_of_node(card.id);
    member.wait_until("events so far", PRESENCE_WAIT, |lines| {
        Some(
            lines
                .iter()
                .filter(|line| is_accepted_payload_of(line, PRESENCE_PAYLOAD_KIND, &peer))
                .count(),
        )
    })
}

#[test]
fn the_server_says_point_2_a_session_that_left_to_a_later_one_of_its_key_tells_its_client_so_in_the_words_of_its_tools_and_nothing_at_its_end()
 {
    let hosted = NetworkBehindAWebProxy::start_reached_directly("ws1");
    let amy_card = hosted.network.create_card(AMY);
    let mut earlier = hosted.network.giving_only_during(|| {
        hosted.network.set_variable(SESSION_VARIABLE, MARK.into());
        hosted.member_claiming(&amy_card)
    });
    let _bob = hosted.member_claiming(&hosted.network.create_card(BOB));
    let mut client = AskingClient::asking(
        &hosted.network.inbox_socket_of(&mut earlier),
        &json!({ "since": 0, "whose": true }),
    );

    let before = client.next_line();
    let _later = later_session_of(&hosted, &amy_card, &earlier);
    let after = client.next_line();
    earlier.terminate();
    let past_the_end = client.next_line();

    assert_eq!(
        before,
        Some(json!({ "mark": MARK, "name": AMY, "network": NETWORK }))
    );
    assert_eq!(
        after,
        Some(json!({ "mark": MARK, "not_joined": SUPERSEDED, "network": NETWORK }))
    );
    assert_eq!(past_the_end, None);
}

#[test]
fn the_server_says_point_2_a_hundred_looks_at_a_member_bring_no_presence_of_it_to_another() {
    let network = LocalNetwork::create("ws2", &KeptFilesPolicy::from_environment());
    let host = network.stand_in_host();
    let MetPair {
        mut amy,
        mut bob,
        bob_card,
        bob_inbox_socket,
        ..
    } = network.amy_and_bob_met(&host);
    amy.wait_for_time_to_pass(wall_clock_reading(), MEETING_IS_OVER_AFTER);
    let heard_before = presences_heard_of(&bob_card, &amy);

    for look in 1..=LOOKS {
        let mut looking = AskingClient::asking(&bob_inbox_socket, &json!({ "whose": true }));
        assert_eq!(
            looking.next_line(),
            Some(json!({ "name": BOB, "network": NETWORK, "attached": false })),
            "look {look}"
        );
        assert_eq!(looking.next_line(), None, "look {look}");
    }
    let sent = send(&mut bob, AMY);
    amy.wait_for_inbox_body(BODY, PRESENCE_WAIT);

    assert_eq!(sent["delivered"], json!(true), "{sent}");
    assert_eq!(presences_heard_of(&bob_card, &amy), heard_before);
    let clients_counted = bob.wait_until("events so far", PRESENCE_WAIT, |lines| {
        Some(
            lines
                .iter()
                .filter(|line| line.event == CLIENT_CONNECTED_EVENT)
                .count(),
        )
    });
    assert_eq!(clients_counted, 0);
}
