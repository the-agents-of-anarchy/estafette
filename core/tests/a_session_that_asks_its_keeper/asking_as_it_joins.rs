//! A session that serves its tools at once and asks its keeper for the network as it joins, point 3 of the specification "estafette keeps no file of who anybody is".

use super::refused_or_failed::{
    NO_ANSWER_IN_TIME, SENTENCE, any_runs, first_and_then, never_answering, told_of_a_failing,
};
use super::*;
use crate::inbox_socket::assert_takes_a_client;

#[test]
fn joins_at_the_next_call_though_its_keeper_was_late_with_the_network_once() {
    let (network, _owner) = network_without_a_host();
    let home = Home::empty("late-once").with_network(&network);
    home.have_the_keeper_do(
        "network",
        &first_and_then(
            "network",
            &never_answering(),
            "cat \"$STAND_IN/network.text\"",
        ),
    );
    let mut anna = home.session("anna", &[NO_DEBUG]);
    let asked = json!({"name": "anna", "new": true});

    let late = anna.call("join", &asked);
    let joined = anna.call("join", &asked);

    assert_eq!(
        late,
        failure(
            "keeper_failed",
            &told_of_a_failing("network", NO_ANSWER_IN_TIME)
        )
    );
    assert_eq!(joined["joined"], json!("anna"), "{joined}");
    assert_eq!(
        home.asked_but_for_members(),
        ["network", "network", "new-key anna"]
    );
}

#[test]
fn is_told_at_its_join_the_sentence_of_a_keeper_that_refuses_the_network() {
    let home = Home::empty("no-network")
        .with_keeper_doing("network", &format!("echo '{SENTENCE}' >&2\nexit 3"));
    let mut anna = home.session("anna", &[NO_DEBUG]);

    let told = anna.call("join", &json!({"name": "anna"}));

    assert_eq!(told, failure("keeper_failed", SENTENCE));
}

#[test]
fn serves_with_its_socket_and_its_debug_file_while_its_keeper_is_silent() {
    let home = Home::empty("serves-first").with_keeper_doing("network", &never_answering());

    let mut anna = home.session("anna", &["--debug", NAME_OPTION, "anna"]);
    home.wait_until_the_keeper_is_silent();

    assert_takes_a_client(&home.root, &anna);
    assert_ne!(home.trace_texts(), Vec::<String>::new());
    assert!(
        any_runs(&home.processes_written_down()),
        "the keeper had ended"
    );
    send_signal(anna.child.id(), Signal::SIGTERM);
    assert!(anna.exit_in_time().is_some_and(|exit| exit.success()));
}
