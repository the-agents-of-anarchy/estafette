//! Two sessions that hold one key, point 8 of the specification "A key is handed in", through the shipped binary.

use std::fs;
use std::iter;
use std::time::Duration;

use estafette::session_keys::HandedKey;
use estafette_trace::Variable;
use serde_json::{Value, json};

use crate::local_network::{AMY, BOB};
use crate::mcp_server::{JOIN_TOOL, PRESENCE_WAIT, call_succeeded, here, join_arguments};
use crate::member::Member;
use crate::scratch_machine::Card;
use crate::tools_that_need_a_name::calls_that_need_a_name;
use crate::usual_line::told_beside_the_usual_line;
use crate::way_out_through_a_web_proxy::NetworkBehindAWebProxy;

/// The variable that hands a session its member's key.
const KEY_VARIABLE: &str = Variable::MemberKey.name();
/// The event a session records as it leaves the network to a later one of its key.
const SUPERSEDED_EVENT: &str = "process.superseded";
/// The longest the earlier session takes to leave where it has lost its gossip links: the 15 s of silence, a rebind and the 2 s over which it hears the later one, and as long again on a machine that runs other tests beside it.
const SUPERSEDED_WITHIN: Duration = Duration::from_secs(45);
/// What every tool but `inbox` answers in a session that has left to a later one of its key.
pub const SUPERSEDED: &str = "This key is in use by a session that joined after this one, so this one has left the network. If that session is not you, tell your user. Once it has ended, this session can join again when its estafette server is started anew.";

/// A later session that alone is handed the card's key, apart from the earlier one as on another machine, once the earlier one has left the network to it.
#[track_caller]
pub fn later_session_of(hosted: &NetworkBehindAWebProxy, card: &Card, earlier: &Member) -> Member {
    let key = HandedKey::of(hosted.network.card_key(card));
    let later = hosted.network.giving_only_during(|| {
        hosted.network.set_variable(KEY_VARIABLE, key.text().into());
        hosted.network.move_to_another_runtime_directory();
        hosted.member_claiming(card)
    });
    earlier.wait_for_event(SUPERSEDED_EVENT, SUPERSEDED_WITHIN);
    later
}

/// The texts of the messages in an answer of the inbox tool.
fn texts_in(read: &Value) -> Vec<&str> {
    read["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["message"].as_str().unwrap())
        .collect()
}

#[test]
fn doubled_key_decision_8_the_earlier_session_says_at_every_tool_that_it_left_and_keeps_its_inbox_and_the_later_one_goes_on()
 {
    let hosted = NetworkBehindAWebProxy::start_reached_directly("dk1");
    let network = &hosted.network;
    let amy_card = network.create_card(AMY);
    let mut earlier = hosted.member_claiming(&amy_card);
    let mut bob = hosted.member_claiming(&network.create_card(BOB));
    earlier.server_mut().peer_within(BOB, PRESENCE_WAIT, here);
    bob.server_mut().peer_within(AMY, PRESENCE_WAIT, here);
    let from_the_earlier = earlier.server_mut().send(BOB, "from the earlier");
    let to_the_earlier = bob.server_mut().send(AMY, "to the earlier");
    let listed_before = earlier.server_mut().call("peers", &json!({}));

    let mut later = later_session_of(&hosted, &amy_card, &earlier);

    assert!(call_succeeded(&from_the_earlier), "{from_the_earlier}");
    assert!(call_succeeded(&to_the_earlier), "{to_the_earlier}");
    assert_eq!(listed_before["you"], json!(AMY));
    assert_eq!(listed_before["here"], json!([{ "name": BOB }]));
    for (tool, arguments) in iter::once((JOIN_TOOL, join_arguments(AMY)))
        .chain(calls_that_need_a_name())
        .filter(|(tool, _arguments)| *tool != "inbox")
    {
        assert_eq!(
            earlier.server_mut().call(tool, &arguments),
            json!({ "code": "superseded", "message": SUPERSEDED }),
            "{tool}"
        );
    }
    let read = earlier.server_mut().call("inbox", &json!({}));
    assert_eq!(texts_in(&read), ["to the earlier"]);
    assert_eq!(read["note"], json!(SUPERSEDED));
    assert_eq!(
        earlier.server_mut().call("inbox", &json!({})),
        json!({ "messages": [], "note": SUPERSEDED })
    );

    later.server_mut().peer_within(BOB, PRESENCE_WAIT, here);
    let from_the_later = later.server_mut().send(BOB, "from the later");
    let to_the_later = bob.server_mut().send(AMY, "to the later");
    earlier.server_mut().close_standard_input();
    let earlier_ended = earlier.server_mut().wait_for_exit();
    let to_the_later_still = bob.server_mut().send(AMY, "to the later still");

    assert!(call_succeeded(&from_the_later), "{from_the_later}");
    for sent in [to_the_later, to_the_later_still] {
        assert!(call_succeeded(&sent), "{sent}");
    }
    assert_eq!(bob.inbox_bodies(), ["from the earlier", "from the later"]);
    assert_eq!(later.inbox_bodies(), ["to the later", "to the later still"]);
    assert!(earlier_ended.success(), "{earlier_ended}");
    let run_records = network.machine().run_records().unwrap();
    let said_by_the_earlier =
        told_beside_the_usual_line(&fs::read_to_string(&run_records[0]).unwrap());
    assert!(
        said_by_the_earlier
            .lines()
            .all(|line| line.starts_with("writing the debug trace: ")),
        "{said_by_the_earlier}"
    );
}

#[test]
fn doubled_key_decision_8_the_earlier_session_goes_on_telling_its_way_back_once_the_later_has_ended_and_its_server_started_anew_is_the_member()
 {
    let hosted = NetworkBehindAWebProxy::start_reached_directly("dk2");
    let amy_card = hosted.network.create_card(AMY);
    let mut earlier = hosted.member_claiming(&amy_card);
    let mut bob = hosted.member_claiming(&hosted.network.create_card(BOB));
    bob.server_mut().peer_within(AMY, PRESENCE_WAIT, here);
    let mut later = later_session_of(&hosted, &amy_card, &earlier);

    later.server_mut().close_standard_input();
    let later_ended = later.server_mut().wait_for_exit();
    bob.server_mut()
        .peer_within(AMY, PRESENCE_WAIT, |amy| !here(amy));
    let told = earlier.server_mut().call("peers", &json!({}));
    earlier.server_mut().end();
    let mut started_anew = hosted.member_claiming(&amy_card);
    bob.server_mut().peer_within(AMY, PRESENCE_WAIT, here);
    let to_the_one_started_anew = bob.server_mut().send(AMY, "welcome back");

    assert!(later_ended.success(), "{later_ended}");
    assert_eq!(told, json!({ "code": "superseded", "message": SUPERSEDED }));
    assert!(
        call_succeeded(&to_the_one_started_anew),
        "{to_the_one_started_anew}"
    );
    assert_eq!(started_anew.inbox_bodies(), ["welcome back"]);
}
