//! Whom a session met is told in the network it met them in, and in no other that takes the same name: `A line of cards and keep-cards` of section 3 of spec/what-estafette-is-handed.md.

use std::net::Ipv4Addr;

use iroh::{EndpointAddr, TransportAddr};

use super::keeping_the_hosts::REBOUND;
use super::remembering_whom_it_met::{key_of_nobody, line_of, mark_of, told_of_who_is_away};
use super::staying_in_its_network::move_the_network;
use super::*;
use crate::port_for_one_test::port_for_one_test;
use crate::tools_that_need_a_name::calls_that_need_a_name;

impl Home {
    /// A session of a new member of the name in the network that stands.
    fn session_of_a_new_member(&self, name: &str) -> Session {
        let mut session = self.session_past_the_stand_in(name);
        session.take_a_new_card_as(name);
        session
    }

    /// Has two new members of the names meet in the network that stands, and leave.
    fn have_two_meet(&self, names: [&str; 2]) {
        have_met_and_left(names.map(|name| (self.session_of_a_new_member(name), name)));
    }

    /// Moves the files of the network `local` aside.
    fn move_the_network_aside(&self) {
        let networks = self.of_the_keeper().join(NETWORKS_FROM_HOME);
        move_the_network(LOCAL_NETWORK, &networks, &self.root);
    }

    /// Puts a new network in the place of `local`, as the guide has it done where a secret has leaked.
    fn replace_the_network(&self) {
        self.move_the_network_aside();
        self.type_to_the_keeper(&["network", "create", LOCAL_NETWORK]);
    }

    /// The invitation to the network `local` that the keeper prints.
    fn printed_invitation(&self) -> String {
        let printed = self.typed_to_the_keeper(&["network", "show-invitation", LOCAL_NETWORK]);
        String::from_utf8(printed.stdout).unwrap().trim().to_owned()
    }
}

/// Has the sessions of the two members, each under its name, meet and end.
fn have_met_and_left([(mut first, first_name), (mut second, second_name)]: [(Session, &str); 2]) {
    first.wait_until_here(second_name);
    second.wait_until_here(first_name);
    close_standard_input(&mut second.child);
    first.ends_well_once_its_requests_end();
    second.ends_well_once_its_requests_end();
}

/// Requires the session to be told that the members of the names, in the order of the alphabet, are away, and nobody else.
fn assert_told_of_those_alone(session: &mut Session, names: &[&str]) {
    let told = told_of_who_is_away(session, names);
    let mut away: Vec<&str> = told[1]["away"]
        .as_array()
        .unwrap()
        .iter()
        .map(|member| member["name"].as_str().unwrap())
        .collect();
    away.sort_unstable();
    assert_eq!(away, names);
}

/// Requires the session to know no member of any of the names.
fn assert_knows_none_of(session: &mut Session, names: &[&str]) {
    for name in names {
        let told = session.call("peers", &json!({"name": name}));
        assert_eq!(told["code"], json!("name_unknown"), "{told}");
    }
}

#[test]
fn is_told_of_nobody_who_met_in_the_network_that_its_own_replaced() {
    let home = Home::empty("met-replaced");
    home.have_two_meet(["anna", "ben"]);

    home.replace_the_network();
    home.have_two_meet(["cleo", "dora"]);
    let mut eva = home.session_of_a_new_member("eva");

    assert_told_of_those_alone(&mut eva, &["cleo", "dora"]);
    assert_knows_none_of(&mut eva, &["anna", "ben"]);
}

#[test]
fn is_told_of_nobody_whom_a_session_left_in_the_replaced_network_met_after_that() {
    let home = Home::empty("met-left-behind");
    let anna = home.session_of_a_new_member("anna");
    let replaced = home.kept_network();

    home.replace_the_network();
    home.have_two_meet(["cleo", "dora"]);
    let home = home.with_network(&replaced);
    let mut ben = home.session("ben", &[NO_DEBUG]);
    ben.take_a_new_card_as("ben");
    have_met_and_left([(anna, "anna"), (ben, "ben")]);
    assert_eq!(home.lines_kept(), 4);
    let mut eva = home.session_of_a_new_member("eva");

    assert_told_of_those_alone(&mut eva, &["cleo", "dora"]);
    assert_knows_none_of(&mut eva, &["anna", "ben"]);
}

#[test]
fn is_told_of_those_met_before_its_network_was_joined_anew_by_an_invitation_that_names_a_host_more()
{
    let home = Home::empty("met-renewed");
    home.have_two_meet(["anna", "ben"]);

    home.have_the_kept_network_name(LOCAL_NETWORK, &SecretKey::generate(), RELAY_NOBODY_RUNS);
    let invitation = home.printed_invitation();
    home.move_the_network_aside();
    home.type_to_the_keeper(&["network", "join", &invitation]);
    let mut eva = home.session_of_a_new_member("eva");

    assert_eq!(home.kept_network().hosts.len(), 1);
    assert_told_of_those_alone(&mut eva, &["anna", "ben"]);
}

#[test]
fn shares_whom_it_met_with_the_sessions_that_are_in_its_network_by_an_invitation() {
    let home = Home::empty("met-invited");
    home.type_to_the_keeper(&["network", "create", INVITED_NETWORK]);
    home.have_two_meet(["anna", "ben"]);
    let invitation = line_of_an_invitation_to(&home.kept_network_named(INVITED_NETWORK));
    let port = port_for_one_test();

    let home = home.with_variable(INVITATION_VARIABLE, &invitation);
    let mut cleo = home.session("cleo", &["--debug", "--udp-port", &port.to_string()]);
    cleo.take_a_new_card_as("cleo");
    assert_told_of_those_alone(&mut cleo, &["anna", "ben"]);
    home.wait_until_traced("rebind of a session that met nobody", REBOUND);
    let at_its_port = TransportAddr::Ip((Ipv4Addr::LOCALHOST, port.get()).into());
    let id = home.kept_key_in(INVITED_NETWORK, "cleo").public();
    let dora =
        home.host_beside_the_one_at(INVITED_NETWORK, EndpointAddr::from_parts(id, [at_its_port]));
    dora.announces_itself_as("dora");
    cleo.wait_until_here("dora");
    drop(dora);
    cleo.ends_well_once_its_requests_end();

    let mut by_its_name = home.server_past_the_stand_in();
    by_its_name.env_remove(INVITATION_VARIABLE);
    let mut eva = home.started("eva", by_its_name);
    eva.take_a_new_card_as("eva");
    assert_told_of_those_alone(&mut eva, &["anna", "ben", "dora"]);
}

#[test]
fn passes_over_each_line_that_does_not_tell_the_mark_of_its_network_and_takes_those_beside_it() {
    let home = Home::empty("met-unmarked");
    let mark = home.mark_of_its_network();
    let (another, _owner) = network_without_a_host();
    let met = |mark: &str, name: &str| line_of(mark, &key_of_nobody(), name, 1, "maps");
    let mut without_the_field = met(&mark, "gina");
    without_the_field.as_object_mut().unwrap().remove("network");
    let mut without_a_text = met(&mark, "gina");
    without_a_text["network"] = json!(null);
    let mut one_digit_short = mark.clone();
    one_digit_short.pop();
    let home = home.with_lines_of_cards(&[
        met(&mark, "anna"),
        without_the_field,
        without_a_text,
        met("", "gina"),
        met(&one_digit_short, "gina"),
        met(&format!("{mark}0"), "gina"),
        met(&mark_of(&another), "gina"),
        met(&mark, "ben"),
    ]);

    let mut eva = home.session("eva", &[NO_DEBUG]);
    eva.take_a_new_card_as("eva");

    assert_told_of_those_alone(&mut eva, &["anna", "ben"]);
    assert_knows_none_of(&mut eva, &["gina"]);
}

#[test]
fn tells_the_mark_of_its_network_to_its_keeper_and_in_no_answer_no_trace_and_nothing_a_person_reads()
 {
    let home = Home::empty("met-marked");
    let mut anna = home.session("anna", &["--debug"]);
    anna.take_a_new_card_as("anna");
    have_met_and_left([(home.session_of_a_new_member("ben"), "ben"), (anna, "anna")]);

    let mut again = home.session("again", &["--debug"]);
    let mut told = vec![again.call("join", &json!({"name": "anna"}))];
    told.extend(told_of_who_is_away(&mut again, &["ben"]));
    told.extend(calls_that_need_a_name().map(|(tool, asked)| again.call(tool, &asked)));
    again.ends_well_once_its_requests_end();
    let mut told: Vec<String> = told.iter().map(Value::to_string).collect();
    for typed in [
        home.estafette(&["doctor", KEEPER_OPTION, STAND_IN]),
        home.typed_to_the_keeper(&["doctor"]),
        home.typed_to_the_keeper(&["list"]),
    ] {
        told.extend([typed.stdout, typed.stderr].map(|text| String::from_utf8(text).unwrap()));
    }
    for label in ["anna", "again"] {
        told.push(fs::read_to_string(home.root.join(format!("{label}.stderr"))).unwrap());
    }
    let traces = home.trace_texts();
    assert!(
        traces.iter().any(|trace| trace.contains("process.claimed")),
        "no trace of the join"
    );
    told.extend(traces);

    let mark = mark_of(&home.kept_network());
    let kept = home.members_kept();
    assert_eq!(kept.len(), 2);
    assert!(kept.iter().all(|member| member["network"] == json!(mark)));
    for text in told {
        assert!(!text.contains(&mark), "the mark was told: {text}");
    }
}

#[test]
fn is_in_the_network_of_the_mark_that_show_network_mark_prints_of_an_invitation_to_it_a_new_line_decision_1()
 {
    let home = Home::empty("met-mark-shown");
    let mark = home.mark_of_its_network();
    let invitation = line_of_an_invitation_to(&home.kept_network());

    let shown = home
        .with_variable(INVITATION_VARIABLE, &invitation)
        .estafette(&["show-network-mark"]);

    assert_eq!(
        String::from_utf8(shown.stdout).unwrap(),
        format!("{mark}\n")
    );
}
