//! A session that tells the clients of its inbox socket as whom it has joined, for which session it runs and whether anybody takes up its messages, points 1, 2, 2a, 4, 4a and 8 of spec/the-server-says-as-whom-and-for-whom.md, through the shipped binary.

use std::time::{Duration, Instant};

use super::handed_its_key::handed_text_of_the_card_file;
use super::handed_its_network_alone::home_that_keeps_no_network;
use super::*;
use crate::asking_client::AskingClient;
use crate::inbox_socket::inbox_socket_of;
use crate::name_in_use::NAME_IN_USE;
use crate::seen_environments::{
    leave_a_dead_socket_in, search_path_of_a_process_table_that_adds_its_environment_to,
};
use estafette::session_keys::HandedKey;
use estafette_trace::Variable;

/// The variable that hands a session its mark.
const SESSION_VARIABLE: &str = "ESTAFETTE_SESSION";
const MARK: &str = "window-7f3a";
/// The most characters a mark may have.
const LONGEST_MARK: usize = 128;
/// The longest a session takes to tell what a test awaits: chosen, not measured, past the 30 s for which a start asks for a name in use.
const TOLD_WITHIN: Duration = Duration::from_secs(60);
const JOIN_FIRST: &str = "Join first, with the name you were given.";
const SESSION_ENDING: &str = "This session is ending, so nothing was done. Once the server is started again, a new session joins by `join` with the same name.";
const NOBODY_TAKES_UP_MESSAGES: &str =
    "Nothing takes up your messages here: read `inbox` whenever you pause.";
/// What a session is told of a variable that holds no mark.
const NO_MARK: &str = "ESTAFETTE_SESSION holds no mark of a session, which is 1 to 128 characters from `!` to `~`, so it is not shown; start this server with another one, or without the variable";

impl Home {
    /// This home with the mark in its variable for every session from here on.
    fn marked(mut self, mark: &str) -> Self {
        self.variables.push((SESSION_VARIABLE, mark.to_owned()));
        self
    }

    /// A client that takes up the session's messages and asks whose it is.
    fn follower_of(&self, session: &Session) -> AskingClient {
        AskingClient::asking(
            &inbox_socket_of(&self.root, session),
            &json!({"since": 0, "whose": true}),
        )
    }

    /// The one line of a client that only looks whose the session is, after which the socket must be closed.
    #[track_caller]
    fn look_at(&self, session: &Session) -> Value {
        let mut looking = AskingClient::asking(
            &inbox_socket_of(&self.root, session),
            &json!({"whose": true}),
        );
        let told = looking.next_line().unwrap();
        assert_eq!(looking.next_line(), None);
        told
    }
}

/// Asks until what is told meets the condition, failing with what was awaited and the last thing told when the bound runs out.
#[track_caller]
fn told_in_time(
    awaited: &str,
    mut ask: impl FnMut() -> Value,
    condition: impl Fn(&Value) -> bool,
) -> Value {
    let asked_first = Instant::now();
    loop {
        let told = ask();
        if condition(&told) {
            return told;
        }
        assert!(
            asked_first.elapsed() < TOLD_WITHIN,
            "no {awaited} within {TOLD_WITHIN:?}: {told}"
        );
    }
}

/// The first line that tells of no join under way.
#[track_caller]
fn told_once_joined_or_refused(client: &mut AskingClient) -> Value {
    told_in_time(
        "line past the join under way",
        || client.next_line().unwrap(),
        |told| told.get("joining").is_none(),
    )
}

#[test]
fn says_before_and_after_its_join_as_whom_and_for_which_session_it_runs_and_nothing_at_its_end() {
    let home = Home::empty("whose").marked(MARK);
    let mut session = home.start_session_beside_the_keeper("session", &[]);
    session.shake_hands();
    let mut client = home.follower_of(&session);
    let socket = inbox_socket_of(&home.root, &session);

    let before = client.next_line();
    session.take_a_new_card_as("anna");
    let joined = told_in_time(
        "line of the join",
        || client.next_line().unwrap(),
        |told| told.get("name").is_some(),
    );
    session.join_as("anna");
    close_standard_input(&mut session.child);
    let past_the_end = client.next_line();
    session.ends_well_once_its_requests_end();

    assert_eq!(
        before,
        Some(json!({"mark": MARK, "not_joined": JOIN_FIRST}))
    );
    assert_eq!(
        joined,
        json!({"mark": MARK, "name": "anna", "network": LOCAL})
    );
    assert_eq!(past_the_end, None);
    assert!(!socket.exists(), "{} stayed", socket.display());
}

/// The ways a session comes to be in no network beside anna: by the options and the mark it is started with, and what the last line holds that it tells before its end.
const NOT_JOINED: [(&[&str], &str, &[&str]); 4] = [
    (&[], MARK, &["not_joined"]),
    (&[NAME_OPTION, "ben"], MARK, &["not_joined", "network"]),
    (&[NAME_OPTION, "anna"], MARK, &["joining", "network"]),
    (&[], "no mark", &["not_joined"]),
];

#[test]
fn that_never_joined_says_nothing_at_its_end_which_the_closed_connection_tells() {
    let home = Home::empty("whose-unjoined-end");
    let mut anna = home.start_session_beside_the_keeper("anna", &[]);
    anna.take_part_as("anna");

    for (arguments, mark, told_by) in NOT_JOINED {
        let mut session = Session::start(
            home.command_beside_the_keeper("mcp", &[NO_DEBUG])
                .args(arguments)
                .env(SESSION_VARIABLE, mark),
            home.root.join("unjoined.stderr"),
            &home.root.programs,
        );
        session.shake_hands();
        let mut client = home.follower_of(&session);
        let before = told_in_time(
            &format!("line with {told_by:?}"),
            || client.next_line().unwrap(),
            |told| told_by.iter().all(|field| told.get(field).is_some()),
        );
        close_standard_input(&mut session.child);
        let past_the_end = client.next_line();

        assert!(before.get("name").is_none(), "{before}");
        assert_eq!(past_the_end, None, "{arguments:?} {mark}");
        session.ends_well_once_its_requests_end();
    }
}

#[test]
fn that_departs_answers_a_look_in_the_words_of_its_tools_and_tells_a_client_that_follows_it_from_then_on_nothing()
 {
    let home = Home::empty("whose-departing");
    let mut anna = home.start_session_beside_the_keeper("anna", &[]);
    let mut ben = home.start_session_beside_the_keeper("ben", &[]);
    anna.take_part_as("anna");
    ben.take_part_as("ben");
    anna.wait_until_here("ben");
    close_standard_input(&mut anna.child);

    let of_the_end = told_in_time(
        "look told of the end",
        || home.look_at(&anna),
        |told| told.get("name").is_none(),
    );
    let mut late = home.follower_of(&anna);
    let told_late = late.next_line();

    assert_eq!(
        of_the_end,
        json!({"not_joined": SESSION_ENDING, "network": LOCAL, "attached": false})
    );
    assert_eq!(told_late, None);
    anna.ends_well_once_its_requests_end();
}

#[test]
fn tells_whose_it_is_before_the_first_message_and_messages_as_ever_after() {
    let home = Home::empty("whose-first");
    let mut anna = home.start_session_beside_the_keeper("anna", &[]);
    let mut ben = home.start_session_beside_the_keeper("ben", &[]);
    anna.take_part_as("anna");
    ben.take_part_as("ben");
    anna.wait_until_here("ben");
    anna.delivers_to(&mut ben, "ben");

    let mut client = home.follower_of(&ben);

    assert_eq!(
        client.next_line(),
        Some(json!({"name": "ben", "network": LOCAL}))
    );
    let first = client.next_line().unwrap();
    assert_eq!(first["seq"], json!(1), "{first}");
    assert_eq!(first["body"], json!("a first message to ben"), "{first}");
}

#[test]
fn answers_a_client_that_only_looks_with_one_line_which_says_whether_another_takes_up_messages() {
    let home = Home::empty("whose-look").marked(MARK);
    let mut session = home.start_session_beside_the_keeper("session", &[]);
    session.take_part_as("anna");

    let alone = home.look_at(&session);
    let mut client = home.follower_of(&session);
    let followed = client.next_line();
    let beside_the_client = home.look_at(&session);

    let joined = json!({"mark": MARK, "name": "anna", "network": LOCAL});
    assert_eq!(
        alone,
        json!({"mark": MARK, "name": "anna", "network": LOCAL, "attached": false})
    );
    assert_eq!(followed, Some(joined.clone()));
    assert_eq!(beside_the_client, joined);
}

#[test]
fn says_that_it_is_joining_while_the_join_at_its_start_asks_for_a_name_in_use() {
    let home = Home::empty("whose-joining");
    let mut first = home.start_session_beside_the_keeper("first", &[]);
    first.take_part_as("anna");
    let mut second = home.start_session_beside_the_keeper("second", &[NAME_OPTION, "anna"]);
    second.shake_hands();
    let mut client = home.follower_of(&second);

    let while_in_use = client.next_line().unwrap();
    first.ends_well_once_its_requests_end();
    let once_free = told_once_joined_or_refused(&mut client);

    assert_eq!(while_in_use["joining"], json!("anna"), "{while_in_use}");
    assert_eq!(once_free, json!({"name": "anna", "network": LOCAL}));
}

#[test]
fn whose_start_was_refused_its_name_says_so_in_the_sentence_of_its_tools() {
    let home = Home::empty("whose-refused").marked(MARK);
    let mut session = home.start_session_beside_the_keeper("session", &[NAME_OPTION, "anna"]);
    session.shake_hands();
    let mut client = home.follower_of(&session);

    let refused = told_once_joined_or_refused(&mut client);
    let told = session.call("peers", &json!({}));

    assert_eq!(told["code"], json!("not_joined"), "{told}");
    assert_eq!(
        refused,
        json!({"mark": MARK, "not_joined": told["message"], "network": LOCAL})
    );
}

#[test]
fn whose_name_stayed_in_use_says_so_past_its_tools_one_telling_until_it_is_asked_for_a_join() {
    let home = Home::empty("whose-in-use");
    let mut first = home.start_session_beside_the_keeper("first", &[]);
    first.take_part_as("anna");
    let mut second = home.start_session_beside_the_keeper("second", &[NAME_OPTION, "anna"]);
    second.shake_hands();
    let mut client = home.follower_of(&second);

    let refused = told_once_joined_or_refused(&mut client);
    let told = second.call("peers", &json!({}));
    let told_again = second.call("peers", &json!({}));
    let looks = [(); 2].map(|()| home.look_at(&second));
    let refused_again = second.call("join", &json!({"name": "anna"}));
    let past_that_join = client.next_line();

    let of_the_start = format!(
        "This session was started to join as anna and did not: {NAME_IN_USE} `join` is open to you."
    );
    assert_eq!(told["message"], json!(of_the_start));
    assert_eq!(told_again["message"], json!(JOIN_FIRST));
    assert_eq!(
        refused,
        json!({"not_joined": of_the_start, "network": LOCAL})
    );
    assert_eq!(looks, [(); 2].map(|()| refused.clone()));
    assert_eq!(
        refused_again,
        json!({"code": "name_in_use", "message": NAME_IN_USE})
    );
    assert_eq!(
        past_that_join,
        Some(json!({"not_joined": JOIN_FIRST, "network": LOCAL}))
    );
}

#[test]
fn that_no_network_is_handed_to_says_to_join_and_after_a_join_what_keeps_it_out() {
    let home = Home::empty("whose-kept-out").marked(MARK);
    home.create_network_told_by_its_card("garden");
    let mut session = home.start_session("session", &[]);
    session.shake_hands();
    let mut client = home.follower_of(&session);

    let before = client.next_line();
    let refused = session.call("join", &json!({"name": "garden"}));
    let after = client.next_line();
    let mut named = home.start_session("named", &[NAME_OPTION, "garden"]);
    named.shake_hands();
    let looks_at_a_named_one = [(); 3].map(|()| {
        let look = home.look_at(&named);
        assert_eq!(named.call("peers", &json!({})), refused);
        look
    });

    assert_eq!(
        before,
        Some(json!({"mark": MARK, "not_joined": JOIN_FIRST}))
    );
    assert_eq!(refused["code"], json!("no_network"), "{refused}");
    assert_eq!(
        after,
        Some(json!({"mark": MARK, "not_joined": refused["message"]}))
    );
    assert_eq!(
        looks_at_a_named_one,
        [(); 3]
            .map(|()| json!({"mark": MARK, "not_joined": refused["message"], "attached": false}))
    );
}

#[test]
fn that_was_handed_no_key_in_its_place_or_no_mark_says_so_past_every_telling() {
    for (variable, no_such) in [
        (Variable::MemberKey.name(), "no key"),
        (SESSION_VARIABLE, "no mark"),
    ] {
        let mut home = Home::empty("whose-kept-from-the-start");
        home.variables.push((variable, no_such.to_owned()));
        let mut session = home.start_session_beside_the_keeper("session", &[NAME_OPTION, "anna"]);
        session.shake_hands();

        let looks = [(); 3].map(|()| {
            let look = home.look_at(&session);
            let told = session.call("peers", &json!({}));
            assert!(told["message"].to_string().contains(variable), "{told}");
            assert_eq!(
                look,
                json!({"not_joined": told["message"], "attached": false})
            );
            look
        });

        assert_eq!(looks[0], looks[2]);
    }
}

#[test]
fn names_no_network_that_it_holds_from_an_invitation_alone() {
    let home = home_that_keeps_no_network("whose-invited");
    let mut session = home.start_session("session", &[]);
    session.shake_hands();

    session.join_as("anna");

    assert_eq!(
        home.look_at(&session),
        json!({"name": "anna", "attached": false})
    );
}

#[test]
fn names_the_network_of_its_keeper_once_the_keeper_has_handed_it_over() {
    let home = Home::empty("whose-kept");
    let mut session = home.start_session_beside_the_keeper("session", &[]);
    session.shake_hands();

    let before = home.look_at(&session);
    session.take_a_new_card_as("anna");
    let joined = home.look_at(&session);

    assert_eq!(before, json!({"not_joined": JOIN_FIRST, "attached": false}));
    assert_eq!(
        joined,
        json!({"name": "anna", "network": LOCAL, "attached": false})
    );
}

#[test]
fn takes_a_mark_of_the_most_characters_and_an_empty_variable_for_none() {
    let longest = "~".repeat(LONGEST_MARK);
    for (mark, told) in [
        (
            longest.as_str(),
            json!({"mark": longest, "not_joined": JOIN_FIRST, "attached": false}),
        ),
        ("", json!({"not_joined": JOIN_FIRST, "attached": false})),
    ] {
        let home = Home::empty("whose-mark").marked(mark);
        let mut session = home.start_session_beside_the_keeper("session", &[]);
        session.shake_hands();

        assert_eq!(home.look_at(&session), told);
    }
}

#[test]
fn joins_under_no_mark_that_is_none_and_shows_it_nowhere() {
    let too_long = "a".repeat(LONGEST_MARK.saturating_add(1));
    for mark in [too_long.as_str(), "two words", "two\nlines", "é"] {
        let home = Home::empty("whose-no-mark").marked(mark);
        let mut session = home.start_session_beside_the_keeper("session", &[]);
        session.shake_hands();

        let refused = session.call("join", &json!({"name": "anna", "new": true}));

        assert_eq!(
            refused,
            json!({"code": "unreachable", "message": format!("This session did not join: {NO_MARK}.")}),
            "{mark:?}"
        );
        assert_eq!(
            home.look_at(&session),
            json!({"not_joined": refused["message"], "attached": false}),
            "{mark:?}"
        );
        assert_eq!(session.standard_error(), "", "{mark:?}");
    }
}

#[test]
fn does_not_join_where_a_key_stands_in_place_of_its_mark_and_does_not_show_it() {
    let key = HandedKey::of(SecretKey::generate()).text();
    let home = Home::empty("whose-key").marked(&key);

    let cause = home.cause_told_at_a_join_beside_the_keeper(&[], VARIABLES_READ_ONCE);

    assert_eq!(
        cause,
        "ESTAFETTE_SESSION holds a member's key where the mark of a session belongs, so it is not shown and nothing was done; take it out, and hand it over through ESTAFETTE_KEY"
    );
}

#[test]
fn tells_its_mark_to_no_member_no_answer_no_trace_no_line_and_no_program_it_starts() {
    let mut home = Home::empty("whose-untold").marked(MARK);
    leave_a_dead_socket_in(&home.root);
    let environment_seen = home.root.join("environment-seen");
    let search_path = search_path_of_a_process_table_that_adds_its_environment_to(
        &environment_seen,
        &home.root.join("programs"),
    );
    home.variables.push(("PATH", search_path));
    let [mut anna, mut ben] = ["anna", "ben"].map(|name| {
        let mut session = home.start_session_beside_the_keeper(name, &[DEBUG]);
        session.take_part_as(name);
        session
    });
    let known_of_anna = ben.told_of("anna");
    ben.delivers_to(&mut anna, "anna");
    let look = home.look_at(&anna);

    let mut told = vec![
        known_of_anna.to_string(),
        anna.call("peers", &json!({})).to_string(),
        anna.call("join", &json!({"name": "anna"})).to_string(),
        anna.call("inbox", &json!({"last": 1})).to_string(),
    ];
    for session in [&mut anna, &mut ben] {
        session.ends_well_once_its_requests_end();
        told.push(session.standard_error());
    }
    let traces = home.trace_texts();
    let seen = fs::read_to_string(environment_seen).unwrap();

    assert_eq!(look["mark"], json!(MARK), "{look}");
    assert!(
        traces.iter().any(|trace| trace.contains("process.claimed")),
        "no trace of the join"
    );
    assert!(seen.contains("XDG_RUNTIME_DIR="), "the variables: {seen}");
    told.extend(traces);
    told.push(seen);
    for told in told {
        assert!(!told.contains(MARK), "{told}");
    }
}

#[test]
fn whose_messages_nobody_takes_up_is_told_so_by_join_and_by_peers_without_a_name_alone() {
    let home = Home::empty("whose-unread");
    let mut ben = home.start_session_beside_the_keeper("ben", &[]);
    ben.take_part_as("ben");
    let mut anna = home.start_session_beside_the_keeper("anna", &[]);
    anna.shake_hands();

    let joined = anna.call("join", &json!({"name": "anna", "new": true}));
    anna.wait_until_here("ben");
    let listed = anna.call("peers", &json!({}));
    let others = [
        anna.call("peers", &json!({"away": true})),
        anna.call("peers", &json!({"name": "ben"})),
        anna.call("send", &json!({"to": "ben", "message": "hi"})),
        anna.call("broadcast", &json!({"to": ["ben"], "message": "hi"})),
        anna.call("inbox", &json!({})),
    ];
    let mut client = home.follower_of(&anna);
    client.next_line().unwrap();
    let joined_beside_a_client = anna.call("join", &json!({"name": "anna"}));
    let listed_beside_a_client = anna.call("peers", &json!({}));

    for (alone, beside_a_client) in [
        (joined, joined_beside_a_client),
        (listed, listed_beside_a_client),
    ] {
        let mut told = beside_a_client.clone();
        told["attached"] = json!(false);
        told["note"] = json!(format!(
            "{}. {NOBODY_TAKES_UP_MESSAGES}",
            beside_a_client["note"].as_str().unwrap()
        ));
        assert_eq!(beside_a_client.get("attached"), None, "{beside_a_client}");
        assert_eq!(alone, told);
    }
    for other in others {
        let is_silent = !other.to_string().contains(NOBODY_TAKES_UP_MESSAGES);
        assert!(call_succeeded(&other) && is_silent, "{other}");
    }
}

/// The line as a server of 0.6.0 writes the message, with the id and the times that the line itself tells.
fn frame_as_ever(seq: u64, body: &str, line: &str) -> String {
    let told: Value = serde_json::from_str(line).unwrap();
    format!(
        "{{\"seq\":{seq},\"id\":{},\"from\":\"anna\",\"body\":\"{body}\",\"sent_at\":{},\"received_at\":{}}}\n",
        told["id"], told["sent_at"], told["received_at"]
    )
}

#[test]
fn gives_a_client_that_does_not_ask_byte_for_byte_what_it_ever_got() {
    let home = Home::empty("whose-unasked");
    let mut anna = home.start_session_beside_the_keeper("anna", &[]);
    let mut ben = home.start_session_beside_the_keeper("ben", &[]);
    anna.take_part_as("anna");
    ben.take_part_as("ben");
    anna.wait_until_here("ben");
    anna.delivers_to(&mut ben, "ben");
    let mut client = AskingClient::asking(&inbox_socket_of(&home.root, &ben), &json!({"since": 0}));

    let first = client.next_text().unwrap();
    let sent = anna.call("send", &json!({"to": "ben", "message": "a second one"}));
    let second = client.next_text().unwrap();
    ben.join_as("ben");
    close_standard_input(&mut ben.child);
    let past_the_end = client.next_text();

    assert_eq!(sent["delivered"], json!(true), "{sent}");
    assert_eq!(first, frame_as_ever(1, "a first message to ben", &first));
    assert_eq!(second, frame_as_ever(2, "a second one", &second));
    assert_eq!(past_the_end, None);
}

/// Has the session send the other member the text, which must be delivered.
#[track_caller]
fn send_text(from: &mut Session, to: &str, text: &str) {
    let sent = from.call("send", &json!({"to": to, "message": text}));
    assert_eq!(sent["delivered"], json!(true), "{sent}");
}

/// Has the session send the other member a file of its home, which must be delivered.
#[track_caller]
fn send_file(from: &mut Session, to: &str, home: &Home) {
    let file = home.root.join("notes");
    fs::write(&file, "a few words").unwrap();
    let sent = from.call("send_file", &json!({"to": to, "path": file}));
    assert_eq!(sent["delivered"], json!(true), "{sent}");
}

/// Whether the frame tells of a file that anna sent.
fn tells_of_a_file_of_anna(frame: &Value) -> bool {
    frame["body"]
        .as_str()
        .is_some_and(|body| body.starts_with("anna sent you a file: "))
}

/// A session that takes the place of ben's, which was killed, and what stands around it: anna, who has met ben and still lists him, and a client that asks whose the session is and has read its first line.
struct BenComesBack {
    anna: Session,
    again: Session,
    client: AskingClient,
    home: Home,
}

impl BenComesBack {
    /// Kills ben's session once the one that takes its place, started with the arguments, has told its client its first line.
    fn after_a_kill(tag: &str, arguments: &[&str]) -> Self {
        let home = Home::empty(tag);
        let mut anna = home.start_session_beside_the_keeper("anna", &[]);
        let mut killed = home.start_session_beside_the_keeper("killed", &[]);
        anna.take_part_as("anna");
        killed.take_part_as("ben");
        anna.wait_until_here("ben");
        let mut again = home.start_session_beside_the_keeper("again", arguments);
        again.shake_hands();
        let mut client = home.follower_of(&again);
        client.next_line().unwrap();
        killed.child.kill();
        killed.exit_in_time().unwrap();
        Self {
            anna,
            again,
            client,
            home,
        }
    }

    /// The next so many frames that the client is given, passing over every line that holds neither a message nor a name, and failing in words that say so where the line of the joined session comes before what they tell of, as it may on a slow machine.
    fn frames_before_the_line_of_the_join<const COUNT: usize>(
        &mut self,
        awaited: &str,
    ) -> [Value; COUNT] {
        [(); COUNT].map(|()| {
            let told = told_in_time(
                awaited,
                || self.client.next_line().unwrap(),
                |told| told.get("body").is_some() || told.get("name").is_some(),
            );
            assert!(
                told.get("name").is_none(),
                "the line of the joined session came before {awaited}, as a slow machine lets it: {told}"
            );
            told
        })
    }

    /// Requires the client to be told of a text and a file, which anna sends while the session joins as ben, that each was sent to ben, before it is told that the session has joined.
    fn assert_ben_is_named_by_what_comes_during(mut self, join: impl FnOnce(&mut Session)) {
        let (anna, again, home) = (&mut self.anna, &mut self.again, &self.home);
        std::thread::scope(|threads| {
            threads.spawn(|| {
                send_text(anna, "ben", "a word for ben");
                send_file(anna, "ben", home);
            });
            join(again);
        });

        let frames: [Value; 2] = self.frames_before_the_line_of_the_join("the text and the file");
        let joined = self.client.next_line();

        for frame in &frames {
            assert_eq!(frame["to"], json!("ben"), "{frame}");
        }
        assert!(
            frames
                .iter()
                .any(|frame| frame["body"] == json!("a word for ben")),
            "{frames:?}"
        );
        assert!(frames.iter().any(tells_of_a_file_of_anna), "{frames:?}");
        assert_eq!(joined, Some(json!({"name": "ben", "network": LOCAL})));
    }

    /// The session once its start as ben has made way for a join as carol, with a text that anna sent to ben before and one that she sent to carol since.
    fn made_way_for_carol(tag: &str) -> Self {
        let mut back = Self::after_a_kill(tag, &[NAME_OPTION, "ben"]);
        send_text(&mut back.anna, "ben", "a word for ben");
        let [during_the_start] = back.frames_before_the_line_of_the_join("the text");
        assert_eq!(
            during_the_start["body"],
            json!("a word for ben"),
            "{during_the_start}"
        );
        back.again.take_a_new_card_as("carol");
        let joined = told_in_time(
            "line of a joined session",
            || back.client.next_line().unwrap(),
            |told| told.get("name").is_some(),
        );
        assert_eq!(joined, json!({"name": "carol", "network": LOCAL}));
        back.anna.wait_until_here("carol");
        send_text(&mut back.anna, "carol", "a word for carol");
        back
    }
}

#[test]
fn names_whom_a_text_and_a_file_were_sent_to_that_come_while_its_agent_has_it_join_point_2a() {
    BenComesBack::after_a_kill("whose-sent-join", &[])
        .assert_ben_is_named_by_what_comes_during(|again| again.join_as("ben"));
}

#[test]
fn names_whom_a_text_and_a_file_were_sent_to_that_come_while_it_joins_at_its_start_point_2a() {
    BenComesBack::after_a_kill("whose-sent-start", &[NAME_OPTION, "ben"])
        .assert_ben_is_named_by_what_comes_during(|_again| {});
}

#[test]
fn names_in_each_message_read_again_the_name_it_had_as_the_message_came_point_2a() {
    let back = BenComesBack::made_way_for_carol("whose-sent-before");

    let mut late = back.home.follower_of(&back.again);
    let [whose, to_ben, to_carol] = [(); 3].map(|()| late.next_line().unwrap());

    assert_eq!(whose, json!({"name": "carol", "network": LOCAL}));
    assert_eq!(to_ben["body"], json!("a word for ben"), "{to_ben}");
    assert_eq!(to_ben["to"], json!("ben"), "{to_ben}");
    assert_eq!(to_carol["body"], json!("a word for carol"), "{to_carol}");
    assert_eq!(to_carol["to"], json!("carol"), "{to_carol}");
}

#[test]
fn names_to_a_client_that_does_not_ask_none_of_those_its_messages_were_sent_to_point_2a() {
    let back = BenComesBack::made_way_for_carol("whose-sent-unasked");

    let socket = inbox_socket_of(&back.home.root, &back.again);
    let mut client = AskingClient::asking(&socket, &json!({"since": 0}));
    let [to_ben, to_carol] = [(); 2].map(|()| client.next_text().unwrap());

    assert_eq!(to_ben, frame_as_ever(1, "a word for ben", &to_ben));
    assert_eq!(to_carol, frame_as_ever(2, "a word for carol", &to_carol));
}

#[test]
fn names_in_a_message_the_name_it_asked_for_and_not_the_one_the_others_know_it_by_point_2a() {
    let home = Home::empty("whose-sent-namesake");
    home.type_to_the_keeper(&["network", "create", LOCAL]);
    for member in ["anna", "ben"] {
        home.create_member(LOCAL, member);
    }
    let key_of_ben =
        handed_text_of_the_card_file(&home.root.join(CARDS_OF_LOCAL_FROM_HOME).join("ben.key"));
    let mut anna = home.start_session_beside_the_keeper("anna", &[]);
    anna.shake_hands();
    anna.join_as("anna");
    let mut namesake = Session::start(
        home.command_beside_the_keeper("mcp", &[NO_DEBUG])
            .env(Variable::MemberKey.name(), key_of_ben),
        home.root.join("namesake.stderr"),
        &home.root.programs,
    );
    namesake.shake_hands();
    let joined = namesake.call("join", &json!({"name": "anna"}));
    anna.wait_until_here("anna-2");
    send_text(&mut anna, "anna-2", "a word for the other anna");
    send_file(&mut anna, "anna-2", &home);

    let mut client = home.follower_of(&namesake);
    let [whose, text, of_the_file] = [(); 3].map(|()| client.next_line().unwrap());

    assert_eq!(joined["joined"], json!("anna-2"), "{joined}");
    assert_eq!(
        whose,
        json!({"name": "anna", "known_as": "anna-2", "network": LOCAL})
    );
    assert_eq!(text["body"], json!("a word for the other anna"), "{text}");
    assert_eq!(text["to"], json!("anna"), "{text}");
    assert!(tells_of_a_file_of_anna(&of_the_file), "{of_the_file}");
    assert_eq!(of_the_file["to"], json!("anna"), "{of_the_file}");
}

#[test]
fn closes_the_socket_without_a_line_on_a_client_whose_first_line_asks_for_nothing() {
    let home = Home::empty("whose-nothing");
    let mut session = home.start_session_beside_the_keeper("session", &[]);
    session.shake_hands();

    for nothing in [
        json!({}),
        json!({"since": null}),
        json!({"since": "0"}),
        json!({"since": 0, "until": 1}),
        json!(0),
    ] {
        let mut client = AskingClient::asking(&inbox_socket_of(&home.root, &session), &nothing);

        assert_eq!(client.next_text(), None, "{nothing}");
    }
}
