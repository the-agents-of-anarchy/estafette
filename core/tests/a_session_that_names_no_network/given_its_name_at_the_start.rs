//! A session started with its name, decision 18 of spec/one-plugin-a-harness.md, through the shipped binary.

use super::*;

/// The option that gives a session its name.
const NAME_OPTION: &str = "--name";
/// What `join` says of a name without a card.
const CARDLESS_REFUSAL: &str = "No card here has the name ana. If you were given ana and it is new, call `join` again with `new: true`, which makes its card.";

#[test]
fn reads_in_the_help_what_the_name_does_one_plugin_a_harness_decision_18() {
    let home = Home::empty("named-help");

    let help = String::from_utf8(home.run(&["mcp", "--help"]).stdout).unwrap();

    let told: Vec<&str> = help
        .lines()
        .skip_while(|line| !line.contains("--name <NAME>"))
        .take_while(|line| !line.is_empty())
        .collect();
    assert_eq!(
        told.concat()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        "--name <NAME> Join under this name at the start, before `join` is called; its card must be here already",
        "{help}"
    );
}

#[test]
fn is_refused_a_name_that_is_none_as_a_usage_error_before_it_makes_anything_one_plugin_a_harness_decision_18()
 {
    let home = Home::empty("named-none");
    let before = home.paths();

    let refused = home.run(&["mcp", NAME_OPTION, "No Name"]);

    assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{refused:?}");
    assert_eq!(refused.stdout, b"");
    assert!(
        first_line_told(&refused)
            .starts_with("error: invalid value 'No Name' for '--name <NAME>': "),
        "{refused:?}"
    );
    assert_eq!(home.paths(), before);
}

#[test]
fn whose_name_has_no_card_goes_on_unjoined_makes_none_and_says_why_in_one_line_and_to_the_next_call_one_plugin_a_harness_decision_18()
 {
    let home = Home::empty("named-cardless");
    let mut session = home.start_session("session", &[NAME_OPTION, "ana"]);

    session.shake_hands();
    let told = [(); 2].map(|()| session.call("peers", &json!({})));

    assert_eq!(
        told,
        [
            json!({
                "code": "not_joined",
                "message": format!("This session was started to join as ana and did not: {CARDLESS_REFUSAL} `join` is open to you.")
            }),
            json!({ "code": "not_joined", "message": "Join first, with the name you were given." }),
        ]
    );
    assert_eq!(
        session.standard_error(),
        format!("{LOCAL_CREATED}did not join as ana at the start: {CARDLESS_REFUSAL}\n")
    );
    assert_eq!(home.run(&["list-cards", LOCAL]).stdout, b"");
    session.take_a_new_card_as("ana");
}

/// Requires that a session started under the name of one that still runs is met under it, by a third, once that one has ended so.
fn comes_back_once_the_first_has_ended(tag: &str, end: impl FnOnce(&mut Session)) {
    let home = Home::empty(tag);
    let mut third = home.start_session("third", &[]);
    third.take_part_as("cleo");
    let mut first = home.start_session("first", &[]);
    first.take_part_as("ana");
    third.wait_until_here("ana");
    let mut second = home.start_session("second", &[NAME_OPTION, "ana"]);
    second.shake_hands();

    end(&mut first);
    second.wait_until_here("cleo");

    third.delivers_to(&mut second, "ana");
    assert_eq!(second.standard_error(), "");
}

#[test]
fn is_met_under_the_name_of_a_session_that_was_killed_one_plugin_a_harness_decision_18() {
    comes_back_once_the_first_has_ended("named-killed", |first| {
        first.child.kill().unwrap();
    });
}

#[test]
fn is_met_under_the_name_of_a_session_that_was_closed_one_plugin_a_harness_decision_18() {
    comes_back_once_the_first_has_ended("named-closed", |first| {
        first.requests = None;
    });
}
