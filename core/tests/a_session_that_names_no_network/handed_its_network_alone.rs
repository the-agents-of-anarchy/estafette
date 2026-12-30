//! A session handed its network, and neither a key nor a keeper, point 3 of the specification "estafette keeps no file of who anybody is", through the shipped binary.

use std::io::Write;
use std::process::Stdio;

use super::handed_an_invitation::{invitation, line_of};
use super::handed_its_key::line_on;
use super::*;
use crate::bounded_command::wait_with_output_within;
use crate::no_key_handed::NO_KEY_HANDED;
use crate::runtime_directory_without_locks::runtime_directory_without_locks_in;

/// What a session of the network `handed`, whose host nobody runs, is told as it joins.
const NOTE_OF_ITS_JOIN: &str = "no host of this network answers this session, and this session has met no member since its start. It goes on trying by itself and sees the others once a host answers; `estafette doctor` in a shell tells more. Nothing takes up your messages here: read `inbox` whenever you pause. You will be another member after a restart.";
/// What each later list of the session says, whose messages no client takes up.
const NOTE_OF_A_LIST: &str =
    "Nothing takes up your messages here: read `inbox` whenever you pause.";

/// How many numbers a message counts up to so that its line takes several reads of standard input, of 8192 bytes at the most.
const NUMBERS_OF_A_LONG_MESSAGE: u32 = 5_000;

/// The directory under a home in which a person's networks are kept, which their keeper alone makes and judges.
const NETWORKS_KEPT_FROM_HOME: &str = ".config/estafette";
/// The permission bits of a directory that every user may write in.
const OPEN_TO_EVERYBODY: u32 = 0o777;

/// A home with the invitation in the environment.
pub fn home_that_keeps_no_network(tag: &str) -> Home {
    Home::empty(tag).handed(&line_of(&invitation()))
}

#[test]
fn joins_with_and_without_new_under_a_name_nobody_kept_makes_no_file_and_is_told_that_it_lasts_until_a_restart()
 {
    for (tag, asked) in [
        ("alone", json!({"name": "anna"})),
        ("alone-new", json!({"name": "anna", "new": true})),
    ] {
        let home = home_that_keeps_no_network(tag);
        let mut session = home.start_session("session", &[]);
        session.shake_hands();
        let before = home.paths();

        let joined = session.call("join", &asked);

        assert_eq!(
            joined,
            json!({"joined": "anna", "attached": false, "note": NOTE_OF_ITS_JOIN}),
            "{asked}"
        );
        assert_eq!(home.paths(), before, "{asked}");
    }
}

#[test]
fn a_key_is_handed_in_point_1a_joins_beside_a_runtime_directory_that_takes_sockets_and_no_locks() {
    let home = home_that_keeps_no_network("alone-no-locks");
    runtime_directory_without_locks_in(&home.root);
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    session.join_as("anna");
}

#[test]
fn a_key_is_handed_in_point_3_beside_a_blank_variable_is_said_by_the_doctor_to_join_under_a_key_of_its_run_as_it_does()
 {
    const NO_KEY_AND_NONE_KEPT: &str = "key\tpass\t`ESTAFETTE_KEY` is set and empty, so no key was handed in by it; a session started here joins under a key made for that run alone, so it will be another member after a restart";
    for text in NO_KEY_HANDED {
        let home = home_that_keeps_no_network("alone-blank").with_the_key_variable_at(text);
        let mut session = home.start_session("session", &[]);
        session.shake_hands();

        let diagnosed = home.run(&["doctor", NO_DEBUG]);
        let joined = session.call("join", &json!({"name": "anna"}));

        let report = String::from_utf8(diagnosed.stdout).unwrap();
        assert_eq!(
            line_on(&report, "key"),
            Some(NO_KEY_AND_NONE_KEPT),
            "{text:?}"
        );
        assert_eq!(joined["note"], json!(NOTE_OF_ITS_JOIN), "{text:?}");
    }
}

#[test]
fn answers_a_second_join_of_its_name_as_the_first_refuses_another_name_and_tells_of_the_restart_in_no_other_answer()
 {
    let home = home_that_keeps_no_network("alone-again");
    let mut session = home.start_session("session", &[]);
    session.shake_hands();

    let joined = session.call("join", &json!({"name": "anna"}));
    let again = session.call("join", &json!({"name": "anna", "new": true}));
    let second = session.call("join", &json!({"name": "ben"}));
    let listed = session.call("peers", &json!({}));
    let read = session.call("inbox", &json!({}));

    assert_eq!(joined["note"], json!(NOTE_OF_ITS_JOIN));
    assert_eq!(again, joined);
    assert_eq!(second, told_to_go_on_as_anna());
    assert_eq!(
        listed,
        json!({"you": "anna", "here": [], "attached": false, "note": NOTE_OF_A_LIST})
    );
    assert_eq!(read, json!({"messages": []}));
}

#[test]
fn started_with_its_name_joins_under_it_and_is_told_in_its_first_answer_alone_that_it_lasts_until_a_restart()
 {
    let home = home_that_keeps_no_network("alone-named");
    let mut session = home.start_session("session", &[NAME_OPTION, "anna"]);
    session.shake_hands();

    let first = session.call("peers", &json!({}));
    let second = session.call("peers", &json!({}));

    assert_eq!(
        first,
        json!({"you": "anna", "here": [], "attached": false, "note": NOTE_OF_ITS_JOIN})
    );
    assert_eq!(
        second,
        json!({"you": "anna", "here": [], "attached": false, "note": NOTE_OF_A_LIST})
    );
}

/// The nodes that sessions of this home joined as, in no order.
fn nodes_that_joined(home: &Home) -> Vec<Value> {
    home.trace_texts()
        .iter()
        .flat_map(|text| text.lines())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["event"] == json!("process.claimed"))
        .map(|line| line["node"].clone())
        .collect()
}

#[test]
fn is_another_member_once_it_is_started_again() {
    let home = home_that_keeps_no_network("alone-restarted");

    for start in ["first", "second"] {
        let mut session = home.start_session(start, &[DEBUG]);
        session.shake_hands();
        session.join_as("anna");
        session.ends_well_once_its_requests_end();
    }

    let nodes = nodes_that_joined(&home);
    let [one, other] = nodes.as_slice() else {
        panic!("two joins: {nodes:?}");
    };
    assert!(one.is_string() && other.is_string(), "{nodes:?}");
    assert_ne!(one, other);
}

#[test]
fn neither_makes_nor_judges_the_directory_of_a_persons_networks_the_program_keeps_no_identity_file_point_2()
 {
    for (tag, mode) in [("kept-none", None), ("kept-open", Some(OPEN_TO_EVERYBODY))] {
        let home = home_that_keeps_no_network(tag);
        let kept = home.root.join(NETWORKS_KEPT_FROM_HOME);
        if let Some(mode) = mode {
            fs::create_dir_all(&kept).unwrap();
            fs::set_permissions(&kept, Permissions::from_mode(mode)).unwrap();
        }
        let mut session = home.start_session("session", &[]);
        session.shake_hands();

        session.join_as("anna");
        let diagnosed = home.run(&["doctor", NO_DEBUG]);

        let report = String::from_utf8(diagnosed.stdout).unwrap();
        assert!(!report.contains(NETWORKS_KEPT_FROM_HOME), "{report}");
        assert_eq!(
            fs::metadata(&kept)
                .ok()
                .map(|kept| kept.permissions().mode() & OPEN_TO_EVERYBODY),
            mode,
            "{tag}"
        );
    }
}

#[test]
fn spec_3_9_whose_standard_input_cannot_be_read_ends_well_and_says_why() {
    let home = home_that_keeps_no_network("alone-unreadable");
    let served = home
        .command(&["mcp", NO_DEBUG])
        .stdin(File::open(&home.root).unwrap())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let ended = wait_with_output_within(served, COMMAND_ENDS_WITHIN).unwrap();

    let told = String::from_utf8(ended.stderr).unwrap();
    assert!(
        told.starts_with("reading standard input failed and is treated as its end: Is a directory"),
        "{told}"
    );
    assert!(ended.status.success(), "{}", ended.status);
}

#[test]
fn spec_3_10_whose_client_interrupts_its_join_has_joined_for_every_later_call() {
    const INTERRUPTED: &str = "interrupted";
    let home = home_that_keeps_no_network("alone-interrupted");
    let mut session = home.start_session("session", &[]);
    session.shake_hands();
    let requests = session.requests.as_mut().unwrap();
    for message in [
        json!({"jsonrpc": "2.0", "id": INTERRUPTED, "method": "tools/call", "params": {"name": "join", "arguments": {"name": "anna"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": INTERRUPTED}}),
    ] {
        writeln!(requests, "{message}").unwrap();
    }

    session.join_as("anna");
    let listed = session.call("peers", &json!({}));

    assert_eq!(listed["you"], json!("anna"), "{listed}");
}

#[test]
fn spec_3_10_sends_a_message_whole_whose_line_is_longer_than_one_read_of_standard_input() {
    let home = Home::empty("alone-long");
    let mut anna = home.start_session_beside_the_keeper("anna", &[]);
    let mut ben = home.start_session_beside_the_keeper("ben", &[]);
    anna.take_part_as("anna");
    ben.take_part_as("ben");
    anna.wait_until_here("ben");
    let numbers: Vec<String> = (0..NUMBERS_OF_A_LONG_MESSAGE)
        .map(|number| number.to_string())
        .collect();
    let counted = numbers.join(" ");

    let sent = anna.call("send", &json!({"to": "ben", "message": counted}));

    assert_eq!(sent["delivered"], json!(true), "{sent}");
    ben.wait_until_received(&counted);
}
