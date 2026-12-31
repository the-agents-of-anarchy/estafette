//! Where a member's key and a network's secret stand while a session with a keeper has them: nowhere that anybody else can read.

use super::keeping_the_hosts::FIRST_RELAY;
use super::*;
use crate::secret_told::{
    SECRET_DEBUG_CASES, assert_no_text_holds_the_secret, holds_a_part_of_the_secret,
};
use crate::seen_environments::{
    leave_a_dead_socket_in, search_path_of_a_process_table_that_adds_its_environment_to,
};
use crate::tools_that_need_a_name::calls_that_need_a_name;

/// Each way in which the program could print the secret's bytes, by its name.
fn printed_forms_of(secret: &SecretKey) -> [(&'static str, String); 9] {
    let bytes = secret.to_bytes();
    let digits = render_secret_key(secret);
    let digits = digits.trim_end();
    let uppercase_digits = digits.to_uppercase();
    [
        ("lowercase digits", digits.to_owned()),
        ("uppercase digits", uppercase_digits.clone()),
        ("debug text of the digits", format!("{digits:?}")),
        (
            "debug text of the lowercase digits' own bytes",
            format!("{:?}", digits.as_bytes()),
        ),
        (
            "debug text of the uppercase digits' own bytes",
            format!("{:?}", uppercase_digits.as_bytes()),
        ),
        ("debug text of the bytes", format!("{bytes:?}")),
        (
            "debug text of the bytes on many lines",
            format!("{bytes:#?}"),
        ),
        ("JSON of the digits", json!(digits).to_string()),
        ("JSON of the bytes", json!(bytes).to_string()),
    ]
}

#[test]
fn would_find_a_secret_and_the_middle_of_one_in_each_form_that_the_program_could_print_it_in() {
    for case in 0..SECRET_DEBUG_CASES {
        let secret = SecretKey::from_bytes(&[u8::try_from(case).unwrap(); 32]).public();
        let another = SecretKey::from_bytes(&[u8::MAX; 32]).public();

        for (form, printed) in printed_forms_of(&SecretKey::from_bytes(secret.as_bytes())) {
            let third = printed.len() / 3;
            let middle: String = printed.chars().skip(third).take(third).collect();

            for told in [&printed, &middle] {
                let told = format!("told: {told}!");
                assert!(
                    holds_a_part_of_the_secret(secret.as_bytes(), &told),
                    "case {case}: {form}"
                );
                assert!(
                    !holds_a_part_of_the_secret(another.as_bytes(), &told),
                    "case {case}: {form}"
                );
            }
        }
    }
}

/// The arguments of every process, as anybody on the machine can list them.
fn listed_processes() -> String {
    let listed = Command::new("ps")
        .args(["-axww", "-o", "args="])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();
    String::from_utf8_lossy(&listed.stdout).into_owned()
}

#[test]
fn tells_its_key_and_its_networks_secret_in_no_answer_no_line_no_trace_and_no_process_list() {
    let (network, _owner) = network_without_a_host();
    let key = SecretKey::generate();
    let home = Home::empty("told")
        .with_key(&key)
        .with_network(&network)
        .with_keeper_doing("key", GIVES_THE_KEY_WRITTEN_THERE)
        .with_keeper_doing("new-key", "cat \"$STAND_IN/key.text\" >&2\nexit 7");
    let mut anna = home.session("anna", &["--debug"]);

    let mut told: Vec<String> = [
        ("join", json!({"name": "anna", "new": true})),
        ("join", json!({"name": "anna"})),
    ]
    .into_iter()
    .chain(calls_that_need_a_name())
    .map(|(tool, arguments)| anna.call(tool, &arguments).to_string())
    .collect();
    told.push(listed_processes());
    told.push(home.environments_of_the_keeper());
    anna.ends_well_once_its_requests_end();

    told.push(anna.standard_error());
    let traces = home.trace_texts();
    assert!(
        traces.iter().any(|trace| trace.contains("process.claimed")),
        "no trace of the join"
    );
    told.extend(traces);
    assert_no_text_holds_the_secret(&key.to_bytes(), &told, "the key");
    assert_no_text_holds_the_secret(
        parse_network_secret(&network.secret).unwrap().as_bytes(),
        &told,
        "the network's secret",
    );
}

#[test]
fn keeps_what_it_alone_was_handed_out_of_what_its_keeper_inherits() {
    let home = Home::empty("inherits")
        .with_variable(KEY_VARIABLE, &handed_text_of(&SecretKey::generate()))
        .with_variable(SESSION_MARK_VARIABLE, "window-7f3a");

    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.join_as("anna");

    let environments = home.environments_of_the_keeper();
    assert!(
        environments.contains("XDG_RUNTIME_DIR="),
        "no environment was seen"
    );
    for handed in [KEY_VARIABLE, SESSION_MARK_VARIABLE] {
        assert!(!environments.contains(handed), "{handed} was handed on");
    }
}

#[test]
fn hands_the_key_its_keeper_gave_it_to_no_program_it_starts() {
    let home = Home::empty("started");
    home.session("maker", &[NO_DEBUG])
        .ends_well_once_its_requests_end();
    leave_a_dead_socket_in(&home.root);
    let by_the_process_table = home.root.join("environment-of-ps");
    let search_path = search_path_of_a_process_table_that_adds_its_environment_to(
        &by_the_process_table,
        &home.root.join("programs"),
    );
    let home = home.with_variable("PATH", &search_path);
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let host = home.host_beside_anna(&anna);
    host.tells_of_a_host_at(FIRST_RELAY);
    found_in_time("host at the keeper", || home.kept_network().hosts.pop());
    drop(host);
    anna.ends_well_once_its_requests_end();

    let by_the_keeper = home.environments_of_the_keeper();
    let by_the_process_table = fs::read_to_string(by_the_process_table).unwrap();
    let key = home.kept_key_of("anna");

    assert_eq!(
        home.asked_but_for_members(),
        ["network", "new-key anna", "keep-network"]
    );
    assert!(
        by_the_keeper.matches("XDG_RUNTIME_DIR=").count() >= home.asked_but_for_members().len(),
        "the environment of a run was not seen"
    );
    assert_eq!(by_the_process_table.matches("XDG_RUNTIME_DIR=").count(), 1);
    let environments = [by_the_keeper, by_the_process_table];
    assert_no_text_holds_the_secret(&key.to_bytes(), &environments, "the key");
    assert!(
        !environments.concat().contains(KEY_VARIABLE),
        "the key's variable was handed on"
    );
}

/// Requires that the ended command told the words on standard error.
fn assert_tells(ended: &Output, words: &str) {
    let told = String::from_utf8_lossy(&ended.stderr);
    assert!(told.contains(words), "no {words:?} was told");
}

#[test]
fn tells_the_operators_key_and_the_networks_secret_in_nothing_that_a_command_beside_it_leaves() {
    let (network, _owner) = network_without_a_host();
    let key = SecretKey::generate();
    let home = Home::empty("told-beside")
        .with_key(&key)
        .with_network(&network)
        .with_keeper_doing("key", GIVES_THE_KEY_WRITTEN_THERE);
    let sending = StartedProgram::spawned(
        home.command(
            Path::new(ESTAFETTE),
            &["test-send", KEEPER_OPTION, STAND_IN, "ben", "hello"],
        )
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped()),
        "test-send",
        &home.root.programs,
    )
    .unwrap();
    found_in_time("test-send that has its key", || {
        (home.times_asked("members") > 0).then_some(())
    });
    let listed = listed_processes();
    assert!(
        listed.contains(&format!("test-send {KEEPER_OPTION} {STAND_IN} ben hello")),
        "the running test-send is not listed"
    );
    let mut told = vec![listed];
    let sent = output_of_a_started_program(sending, COMMAND_ENDS_WITHIN).unwrap();
    assert_tells(
        &sent,
        "No present member has that name, so nothing was sent.",
    );
    let mut ended = vec![sent];
    for command in ["show-peers", "doctor"] {
        ended.push(home.estafette(&[command, KEEPER_OPTION, STAND_IN]));
    }
    home.have_the_keeper_do("key", "cat \"$STAND_IN/key.text\" >&2\nexit 7");
    let without_its_key = home.estafette(&["test-send", KEEPER_OPTION, STAND_IN, "ben", "hello"]);
    assert_tells(&without_its_key, "failed at key: it ended with status 7.");
    ended.push(without_its_key);
    home.have_the_keeper_do("network", "cat \"$STAND_IN/network.text\" >&2\nexit 7");
    let without_its_network = home.estafette(&["show-peers", KEEPER_OPTION, STAND_IN]);
    assert_tells(
        &without_its_network,
        "failed at network: it ended with status 7.",
    );
    ended.push(without_its_network);

    for ended in ended {
        for stream in [ended.stdout, ended.stderr] {
            told.push(String::from_utf8(stream).unwrap());
        }
    }
    let traces = home.trace_texts();
    assert!(
        traces.iter().any(|trace| trace.contains("test-send")),
        "no trace of the message"
    );
    told.extend(traces);
    assert_no_text_holds_the_secret(&key.to_bytes(), &told, "the key");
    assert_no_text_holds_the_secret(
        parse_network_secret(&network.secret).unwrap().as_bytes(),
        &told,
        "the network's secret",
    );
}
