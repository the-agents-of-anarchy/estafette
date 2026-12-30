//! How the sessions of one machine meet in a network without a host by the keys that their keeper names, point 12 of spec/the-program-keeps-no-identity-file.md and decisions 3 and 4 of spec/network-on-one-machine.md.

use super::*;

#[test]
fn meets_another_session_of_its_keeper_and_each_delivers_to_the_other() {
    let home = Home::empty("both");
    let mut anna = home.session_of_the_real_keeper("anna");
    anna.take_a_new_card_as("anna");
    let mut ben = home.session_of_the_real_keeper("ben");
    ben.take_a_new_card_as("ben");

    assert_deliver_both_ways((&mut anna, "anna"), (&mut ben, "ben"));
}

/// What a keeper does that prints each key of its members three times spoiled among bytes that are no text, and then right, the last without a line end.
const AMONG_LINES_THAT_ARE_NO_KEY: &str = "HOME=\"$STAND_IN\" \"$REAL_KEEPER\" members > \"$STAND_IN/kept\"\nprintf '\\n\\377\\376\\n'\nsed -e 's/.$//' \"$STAND_IN/kept\"\nsed -e 's/$/0/' \"$STAND_IN/kept\"\nsed -e 's/^/ /' \"$STAND_IN/kept\"\nprintf '%s' \"$(cat \"$STAND_IN/kept\")\"";

impl Home {
    /// This home, whose sessions with a keeper are handed a key that stands in no file, so that nobody finds them by the files.
    fn with_a_key_that_nobody_keeps(self) -> Self {
        self.with_variable(KEY_VARIABLE, &handed_text_of(&SecretKey::generate()))
    }
}

#[test]
fn meets_another_session_of_its_keeper_though_neither_may_read_the_files_of_its_own_home() {
    let home = Home::empty("both-closed")
        .with_closed(NETWORKS_FROM_HOME)
        .with_closed(CARDS_FROM_HOME);
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let mut ben = home.session("ben", &[NO_DEBUG]);
    ben.take_a_new_card_as("ben");

    assert_deliver_both_ways((&mut anna, "anna"), (&mut ben, "ben"));

    assert_eq!(told_beside_the_usual_line(&anna.standard_error()), "");
    assert_eq!(told_beside_the_usual_line(&ben.standard_error()), "");
}

#[test]
fn finds_a_member_made_after_it_began_that_cannot_find_it() {
    let home = Home::empty("finds").with_a_key_that_nobody_keeps();
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.join_as("anna");
    home.wait_until_members_were_taken();

    let mut ben = home.session_past_the_stand_in("ben");
    ben.take_a_new_card_as("ben");

    assert_deliver_both_ways((&mut anna, "anna"), (&mut ben, "ben"));
}

#[test]
fn is_found_by_a_session_of_another_keeper_though_its_own_names_nobody() {
    let home = Home::empty("is-found").with_keeper_doing(MEMBERS, "exit 0");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let mut ben = home.session_past_the_stand_in("ben");
    ben.take_a_new_card_as("ben");

    assert_deliver_both_ways((&mut anna, "anna"), (&mut ben, "ben"));
    assert_eq!(told_beside_the_usual_line(&anna.standard_error()), "");
}

#[test]
fn passes_over_each_line_that_is_no_key_and_takes_its_neighbors() {
    let home = Home::empty("no-key-lines")
        .with_a_key_that_nobody_keeps()
        .with_keeper_doing(MEMBERS, AMONG_LINES_THAT_ARE_NO_KEY);
    let mut ben = home.session_past_the_stand_in("ben");
    ben.take_a_new_card_as("ben");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.join_as("anna");

    assert_deliver_both_ways((&mut anna, "anna"), (&mut ben, "ben"));
    assert_eq!(told_beside_the_usual_line(&anna.standard_error()), "");
}

#[test]
fn is_told_at_its_join_that_only_sessions_that_ask_the_same_keeper_here_can_meet_it() {
    let joined = json!({
        "joined": "anna",
        "attached": false,
        "note": "this network names no host: only sessions that ask the same keeper here can meet you. To meet others, a person joins their network by its invitation, or gives this one a host; once a host is added, every session of this network must be started again. Nothing takes up your messages here: read `inbox` whenever you pause."
    });
    let kept = Home::empty("note-kept");
    let handed = Home::empty("note-handed").with_a_key_that_nobody_keeps();

    let told_a_kept_member = kept
        .session("anna", &[NO_DEBUG])
        .call("join", &json!({"name": "anna", "new": true}));
    let told_one_of_a_handed_key = handed
        .session("anna", &[NO_DEBUG])
        .call("join", &json!({"name": "anna"}));

    assert_eq!(told_a_kept_member, joined);
    assert_eq!(told_one_of_a_handed_key, joined);
}
