//! Two sessions handed one key, each with a card of its own, among members of a network with a host: decisions 8 and 11 of "A key is handed in" beside decisions 2 and 6 of "A member shows a card", through the shipped binary.

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use estafette::keeper::HELD_STATUS;
use estafette::payload::seal_payload;
use estafette::session_keys::HandedKey;
use estafette::wire::{Addr, Payload, Presence, Version, WirePublicKey};
use estafette_trace::Variable;
use estafette_trace_reader::{TraceLine, WallMs};
use iroh::SecretKey;
use serde_json::{Value, json};

use crate::end_of_a_replaced_session::SUPERSEDED;
use crate::events_lines::{
    KIND_FIELD, PRESENCE_PAYLOAD_KIND, is_accepted_payload_of, is_dropped_payload_of_seq,
    short_id_text,
};
use crate::full_card::full_card;
use crate::local_network::CAROL;
use crate::mcp_server::{JOIN_TOOL, PRESENCE_WAIT, call_succeeded, here, join_arguments};
use crate::member::Member;
use crate::member_options::{CARD_OPTION, NAME_OPTION};
use crate::payload_placeholders::{UNSET_MAC, UNSIGNED, wall_clock_ms};
use crate::real_keeper::real_keeper;
use crate::scratch_machine::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use crate::scratch_machine::{Card, ScratchMachine};
use crate::way_out_through_a_web_proxy::NetworkBehindAWebProxy;

/// The variable that hands a session its member's key.
const KEY_VARIABLE: &str = Variable::MemberKey.name();
/// The mode of a program that its owner alone may start.
const EXECUTABLE_BY_ITS_OWNER: u32 = 0o700;
/// The name both sessions join under.
const ANNA: &str = "anna";
/// The first lines of the cards the two sessions show.
const FIRST_LINE_OF_THE_EARLIER: &str = "anna, on the laptop";
const FIRST_LINE_OF_THE_LATER: &str = "anna, on the server";
/// The event a session records when it leaves the network to a later one of its key, and its field telling when it joined itself.
const SUPERSEDED_EVENT: &str = "process.superseded";
const JOINED_FIELD: &str = "joined";
const PAYLOAD_BROADCAST_EVENT: &str = "gossip.payload_broadcast";
/// The event a session records when its join is refused.
const CLAIM_REFUSED_EVENT: &str = "process.claim_refused";
/// The observer wait (3000 ms) and the 2000 ms over which the later session is heard, or, where the one gossip link is lost, the 15 s of silence and a rebind twice over, with slack.
const LEFT_WITHIN: Duration = Duration::from_secs(60);
/// The observer wait (3000 ms), or the 10 s between two looks at a card's file and between two states of it going out, with slack.
const SHOWN_WITHIN: Duration = Duration::from_secs(40);
/// How long after a second session was refused the first is asked whether it is still the member: past the 3 seconds in which it left to one that was let in.
const STAYS_FOR: Duration = Duration::from_secs(5);

/// A network with a host whose member anna is handed one key in each session it starts.
struct AnnaInTwoSessions {
    network: NetworkBehindAWebProxy,
    key: SecretKey,
    anna: Card,
}

impl AnnaInTwoSessions {
    /// Starts the network and carol, a member with a card file of its own, and hands anna's key to every session started after.
    fn beside_carol(test_tag: &str) -> (Self, Member) {
        let network = NetworkBehindAWebProxy::start_reached_directly(test_tag);
        let carol = network.member_claiming(&network.network.create_card(CAROL));
        let key = SecretKey::generate();
        network
            .network
            .set_variable(KEY_VARIABLE, HandedKey::of(key.clone()).text().into());
        let anna = Card {
            name: ANNA.to_owned(),
            id: key.public(),
        };
        (Self { network, key, anna }, carol)
    }

    /// Writes the text to the card's file of that name on the machine and gives its path.
    fn card_file(&self, file_name: &str, text: &str) -> PathBuf {
        let path = self.network.network.machine().root.join(file_name);
        fs::write(&path, text).unwrap();
        path
    }

    /// A session of anna that shows the card in the file.
    #[track_caller]
    fn session_showing(&self, card_file: &Path) -> Member {
        self.network
            .member_started_with(&self.anna, &[CARD_OPTION, card_file.to_str().unwrap()])
            .0
    }

    /// Waits until the observer is told that anna is here with the text as its card, asked at once and again each time the observer takes a Presence of anna.
    #[track_caller]
    fn is_shown_to(&self, observer: &mut Member, text: &str) {
        let anna = short_id_text(&self.key);
        let mut taken_before = None;
        let events = observer.server().events().clone();
        events.wait_until(
            &format!(
                "card of {ANNA} that begins {:?}",
                text.lines().next().unwrap()
            ),
            SHOWN_WITHIN,
            |lines| {
                let taken = lines
                    .iter()
                    .filter(|line| is_accepted_payload_of(line, PRESENCE_PAYLOAD_KIND, &anna))
                    .count();
                if taken_before.replace(taken) == Some(taken) {
                    return None;
                }
                (told_of_anna(observer) == told_to_be_here_with(text)).then_some(())
            },
        );
    }

    /// Has the host pass on a last word of the session that joined then, sent now and showing the text of one line, and waits until the observer has dropped it.
    #[track_caller]
    fn a_late_word_is_dropped_by(&self, observer: &Member, joined: &Value, first_line: &str) {
        let seq = wall_clock_ms();
        let public = json!({ "description": first_line, "joined": joined });
        let word = Payload::Presence(Presence {
            v: Version::CURRENT,
            card: WirePublicKey::from(self.key.public()),
            handle: ANNA.to_owned(),
            public: public.to_string().into_bytes(),
            attached: false,
            addr: Addr::from_endpoint_report(Vec::<String>::new(), []),
            seq,
            mac: UNSET_MAC,
            sig: UNSIGNED,
        });
        self.network
            .host
            .broadcast(seal_payload(self.network.network.keys(), &self.key, word).unwrap());
        observer.wait_until("late word dropped", SHOWN_WITHIN, |lines| {
            lines
                .iter()
                .any(|line| {
                    is_dropped_payload_of_seq(
                        line,
                        PRESENCE_PAYLOAD_KIND,
                        &short_id_text(&self.key),
                        seq,
                    )
                })
                .then_some(())
        });
    }
}

/// The status and the card the observer is told of anna.
fn told_of_anna(observer: &mut Member) -> (Value, Value) {
    let told = observer.server_mut().listed_peer(ANNA).unwrap_or_default();
    (told["status"].clone(), told["card"].clone())
}

/// What is told of a member that is here with the text as its card.
fn told_to_be_here_with(text: &str) -> (Value, Value) {
    (json!("here"), json!(text))
}

/// The names of the events recorded since the session bound an endpoint, which every later line names and without which nothing is dialed or sent.
fn events_since_an_endpoint(lines: Vec<TraceLine>) -> Vec<String> {
    lines
        .into_iter()
        .filter(|line| line.node.is_some())
        .map(|line| line.event)
        .collect()
}

/// The kinds of the payloads the session broadcast after it had left to the later one.
fn broadcast_since_it_left(lines: Vec<TraceLine>) -> Vec<Value> {
    lines
        .into_iter()
        .skip_while(|line| line.event != SUPERSEDED_EVENT)
        .filter(|line| line.event == PAYLOAD_BROADCAST_EVENT)
        .filter_map(|line| line.value(KIND_FIELD).cloned())
        .collect()
}

#[test]
fn a_key_is_handed_in_points_8_and_11_of_two_sessions_with_a_full_card_each_the_later_ones_stands_after_the_earlier_has_left_and_no_later_word_or_change_of_the_earlier_one_moves_it()
 {
    let (anna, mut carol) = AnnaInTwoSessions::beside_carol("onekey");
    let card_of_the_earlier = full_card(FIRST_LINE_OF_THE_EARLIER);
    let card_of_the_later = full_card(FIRST_LINE_OF_THE_LATER);
    let file_of_the_earlier = anna.card_file("laptop.card.md", &card_of_the_earlier);
    let file_of_the_later = anna.card_file("server.card.md", &card_of_the_later);

    let mut earlier = anna.session_showing(&file_of_the_earlier);
    anna.is_shown_to(&mut carol, &card_of_the_earlier);
    anna.network.network.move_to_another_runtime_directory();
    let later = anna.session_showing(&file_of_the_later);
    let left = earlier.wait_for_event(SUPERSEDED_EVENT, LEFT_WITHIN);
    anna.is_shown_to(&mut carol, &card_of_the_later);

    let joined = left.value(JOINED_FIELD).unwrap();
    anna.a_late_word_is_dropped_by(&carol, joined, FIRST_LINE_OF_THE_EARLIER);
    assert_eq!(
        told_of_anna(&mut carol),
        told_to_be_here_with(&card_of_the_later)
    );

    fs::write(&file_of_the_earlier, full_card("anna, too late")).unwrap();
    earlier.inbox_bodies();
    let changed_card_of_the_later = full_card("anna, moved to another server");
    fs::write(&file_of_the_later, &changed_card_of_the_later).unwrap();
    anna.is_shown_to(&mut carol, &changed_card_of_the_later);
    let broadcast = earlier.wait_until("its lines", LEFT_WITHIN, |lines| {
        Some(broadcast_since_it_left(lines))
    });
    assert_eq!(broadcast, Vec::<Value>::new());
    drop(later);
}

#[test]
fn a_key_is_handed_in_point_1a_a_second_session_of_the_same_environment_is_refused_under_another_name_and_the_first_is_here_and_gets_a_message_five_seconds_later()
 {
    let (anna, mut carol) = AnnaInTwoSessions::beside_carol("onelock");
    let mut first = anna.network.member_claiming(&anna.anna);
    carol.server_mut().peer_within(ANNA, PRESENCE_WAIT, here);

    let mut second = anna.network.network.start_member();
    let refused = second
        .server_mut()
        .call(JOIN_TOOL, &join_arguments("helper"));
    carol.wait_for_time_to_pass(WallMs(wall_clock_ms()), STAYS_FOR);
    let listed = carol.server_mut().call("peers", &json!({}));
    let sent = carol.server_mut().send(ANNA, "still here?");
    let since_an_endpoint = second.wait_until(CLAIM_REFUSED_EVENT, PRESENCE_WAIT, |lines| {
        lines
            .iter()
            .any(|line| line.event == CLAIM_REFUSED_EVENT)
            .then(|| events_since_an_endpoint(lines))
    });

    assert_eq!(refused["code"], json!("name_in_use"), "{refused}");
    assert_eq!(since_an_endpoint, Vec::<String>::new());
    assert_eq!(listed["here"], json!([{ "name": ANNA }]), "{listed}");
    assert!(call_succeeded(&sent), "{sent}");
    first.wait_for_inbox_body("still here?", PRESENCE_WAIT);
}

/// How the keeper of the machine's own files ends that is asked for anna's key and let go of it at once.
fn end_of_a_look_at_anna(machine: &ScratchMachine) -> Option<i32> {
    machine
        .keeper_command()
        .args(["key", ANNA])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap()
        .status
        .code()
}

/// Requires the session that left to a later one to say so to its agent.
#[track_caller]
fn assert_says_that_it_left(earlier: &mut Member) {
    assert_eq!(
        earlier.server_mut().send(CAROL, "am I here?"),
        json!({ "code": "superseded", "message": SUPERSEDED })
    );
}

/// A keeper of the machine's own files that hands a key out and holds it from nobody, as one on another machine holds it from nobody here.
fn keeper_that_holds_no_key(machine: &ScratchMachine) -> PathBuf {
    let keeper = machine.root.join("holds-no-key");
    let real = real_keeper();
    let real = real.to_str().unwrap();
    let lines = format!(
        "#!/bin/sh\nif [ \"$1\" = key ]; then\n'{real}' \"$@\" < /dev/null\nexec cat > /dev/null\nfi\nexec '{real}' \"$@\"\n"
    );
    fs::write(&keeper, lines).unwrap();
    fs::set_permissions(&keeper, Permissions::from_mode(EXECUTABLE_BY_ITS_OWNER)).unwrap();
    keeper
}

#[test]
fn a_key_is_handed_in_point_8_of_two_sessions_the_earlier_one_of_a_keeper_leaves_to_the_one_that_opened_the_key_file()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("keptfile");
    let mut carol = network.member_claiming(&network.network.create_card(CAROL));
    let anna = network.network.create_card(ANNA);
    let keeper = keeper_that_holds_no_key(network.network.machine());
    let asking = network.network.start_member_of_the_keeper(&keeper);
    let (mut earlier, _claim) = network.member_joined(asking, &anna);
    carol.server_mut().peer_within(ANNA, PRESENCE_WAIT, here);

    network.network.move_to_another_runtime_directory();
    let (mut later, _claim) =
        network.member_joined(network.network.start_member_on_the_files(), &anna);
    earlier.wait_for_event(SUPERSEDED_EVENT, LEFT_WITHIN);

    assert_says_that_it_left(&mut earlier);
    let sent = carol.server_mut().send(ANNA, "is it you?");
    assert!(call_succeeded(&sent), "{sent}");
    later.wait_for_inbox_body("is it you?", PRESENCE_WAIT);
}

#[test]
fn a_key_is_handed_in_point_8_of_two_sessions_the_earlier_one_of_a_keeper_leaves_to_the_one_that_was_handed_the_key_and_its_keeper_lets_the_key_go_when_it_ends()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("keptkey");
    let machine = network.network.machine();
    let mut carol = network.member_claiming(&network.network.create_card(CAROL));
    let anna = network.network.create_card(ANNA);
    let asking = network.network.start_member();
    let (mut earlier, _claim) = network.member_joined(asking, &anna);
    carol.server_mut().peer_within(ANNA, PRESENCE_WAIT, here);

    let key = HandedKey::of(network.network.card_key(&anna));
    network
        .network
        .set_variable(KEY_VARIABLE, key.text().into());
    network.network.move_to_another_runtime_directory();
    let (later, _claim) = network.member_started_with(&anna, &[NAME_OPTION, ANNA]);
    earlier.wait_for_event(SUPERSEDED_EVENT, LEFT_WITHIN);
    assert_says_that_it_left(&mut earlier);
    let once_it_had_left = end_of_a_look_at_anna(machine);
    earlier.server_mut().close_standard_input();
    let exit = earlier.server_mut().wait_for_exit();
    let once_it_had_ended = end_of_a_look_at_anna(machine);

    assert_eq!(once_it_had_left, Some(HELD_STATUS.into()));
    assert!(exit.success(), "{exit:?}");
    assert_eq!(once_it_had_ended, Some(0));
    carol.server_mut().peer_within(ANNA, PRESENCE_WAIT, here);
    drop(later);
}
