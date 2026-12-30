//! Whom a session met is told in the network it met them in, and in no other that takes the same name: `A line of cards and keep-cards` of section 3 of spec/what-estafette-is-handed.md.

use super::remembering_whom_it_met::told_of_who_is_away;
use super::staying_in_its_network::move_the_network;
use super::*;

impl Home {
    /// A session of a new member of the name in the network `local` that stands.
    fn session_of_a_new_member(&self, name: &str) -> Session {
        let mut session = self.session_past_the_stand_in(name);
        session.take_a_new_card_as(name);
        session
    }

    /// Has two new members of the names meet in the network `local` that stands, and leave.
    fn have_two_meet(&self, names: [&str; 2]) {
        have_met_and_left(names.map(|name| (self.session_of_a_new_member(name), name)));
    }

    /// Puts a new network in the place of `local`, whose files are moved aside.
    fn replace_the_network(&self) {
        move_the_network(LOCAL_NETWORK, &self.kept_file(""), &self.root);
        self.type_to_the_keeper(&["network", "create", LOCAL_NETWORK]);
    }
}

/// Has the sessions of the two members, each under its name, meet and end.
fn have_met_and_left([(mut first, first_name), (mut second, second_name)]: [(Session, &str); 2]) {
    first.wait_until_here(second_name);
    second.wait_until_here(first_name);
    second.requests = None;
    first.ends_well_once_its_requests_end();
    second.ends_well_once_its_requests_end();
}

/// Requires the session to be told, by each way to ask, of those who met in its network and of none who met in another.
fn assert_told_of_its_own_network_alone(
    session: &mut Session,
    met_there: [&str; 2],
    met_elsewhere: [&str; 2],
) {
    let told = told_of_who_is_away(session, &met_there);
    let mut away: Vec<&str> = told[1]["away"]
        .as_array()
        .unwrap()
        .iter()
        .map(|member| member["name"].as_str().unwrap())
        .collect();
    away.sort_unstable();
    assert_eq!(away, met_there);
    for name in met_elsewhere {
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

    assert_told_of_its_own_network_alone(&mut eva, ["cleo", "dora"], ["anna", "ben"]);
}
