//! What a session asks its keeper for, when, and what it reads itself: nothing. The keys of its members, asked for again and again, stand in `meeting_by_the_kept_keys`.

use super::*;
use crate::tools_that_need_a_name::calls_that_need_a_name;

const USAGE_ERROR_CODE: i32 = 2;
const DESCRIPTION: &str = "what the card file says of anna";

/// The line of an invitation to a network of nobody else.
fn line_of_an_invitation() -> String {
    let (network, _owner) = network_without_a_host();
    line_of_an_invitation_to(&network)
}

#[test]
fn opens_none_of_the_files_of_its_own_home_where_none_of_them_may_be_read() {
    let home = Home::empty("closed")
        .with_closed(NETWORKS_FROM_HOME)
        .with_closed(CARDS_FROM_HOME);

    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let mut ben = home.session_past_the_stand_in("ben");
    ben.take_a_new_card_as("ben");

    ben.wait_until_here("anna");
    ben.delivers_to(&mut anna, "anna");
    assert_eq!(told_beside_the_usual_line(&anna.standard_error()), "");
}

#[test]
fn asks_for_nothing_before_a_join_and_then_for_the_network_and_the_key_each_once() {
    let home = Home::empty("once");
    let mut first = home.session("first", &[NO_DEBUG]);
    let before_a_join =
        calls_that_need_a_name().map(|(tool, arguments)| first.call(tool, &arguments));
    let asked_before_a_join = home.asked();

    first.take_a_new_card_as("anna");
    first.join_as("anna");
    first.take_a_new_card_as("anna");
    let after_the_joins = home.asked_but_for_members();
    drop(first);
    let mut second = home.session("second", &[NO_DEBUG, NAME_OPTION, "anna"]);
    second.join_as("anna");

    for told in before_a_join {
        assert_eq!(told["code"], json!("not_joined"), "{told}");
    }
    assert_eq!(asked_before_a_join, Vec::<String>::new());
    assert_eq!(after_the_joins, ["network", "new-key anna"]);
    assert_eq!(home.asked_but_for_members()[2..], ["network", "key anna"]);
}

#[test]
fn is_the_member_of_the_key_it_was_handed_and_asks_its_keeper_for_none() {
    let home =
        Home::empty("key").with_variable(KEY_VARIABLE, &handed_text_of(&SecretKey::generate()));
    let mut anna = home.session("anna", &[NO_DEBUG]);

    let new = anna.call("join", &json!({"name": "anna", "new": true}));
    anna.join_as("anna");

    assert_eq!(
        new,
        failure(
            "bad_request",
            "This session was handed its key; join without new."
        )
    );
    assert_eq!(home.asked_but_for_members(), ["network"]);
}

#[test]
fn serves_the_network_of_its_invitation_alone_where_its_keeper_does_not_have_it_and_says_nothing_of_that()
 {
    let home = Home::empty("invited").with_variable(INVITATION_VARIABLE, &line_of_an_invitation());
    let mut anna = home.session("anna", &[NO_DEBUG]);

    let joined = anna.call("join", &json!({"name": "anna", "new": true}));

    assert_eq!(joined["joined"], json!("anna"), "{joined}");
    let note = joined["note"].as_str().unwrap();
    assert!(
        note.starts_with("no host of this network answers this session"),
        "{note}"
    );
    assert!(
        note.contains(&format!("`estafette doctor --keeper '{STAND_IN}'`")),
        "{note}"
    );
    assert_eq!(home.asked_but_for_members(), ["network", "new-key anna"]);
    assert_eq!(lines_told_with(&anna, INVITATION_VARIABLE), "");
    home.assert_no_network_was_made();
}

#[test]
fn is_handed_its_key_and_its_network_both_and_asks_its_keeper_for_no_key() {
    let key = SecretKey::generate();
    let home = Home::empty("both")
        .with_variable(INVITATION_VARIABLE, &line_of_an_invitation())
        .with_variable(KEY_VARIABLE, &handed_text_of(&key));
    let mut anna = home.session("anna", &[NO_DEBUG, NAME_OPTION, "anna"]);

    anna.join_as("anna");
    anna.ends_well_once_its_requests_end();

    assert_eq!(home.asked(), ["network", CARDS]);
}

#[test]
fn takes_up_a_member_its_keeper_was_told_to_make_and_one_whose_card_file_has_a_description_which_nobody_is_shown()
 {
    let home = Home::empty("kept");
    let kept = home.of_the_keeper().join(CARDS_OF_LOCAL_FROM_HOME);
    for name in ["anna", "ben"] {
        home.type_to_the_keeper(&["create", name]);
    }
    let card_file = kept.join("ben.yaml");
    let made_now = fs::read_to_string(&card_file).unwrap();
    let made_before = format!("{made_now}public:\n  description: \"{DESCRIPTION}\"\n");
    fs::write(&card_file, &made_before).unwrap();
    let mut carol = home.session_past_the_stand_in("carol");
    carol.take_a_new_card_as("carol");

    let mut told = Vec::new();
    for name in ["anna", "ben"] {
        let mut member = home.session(name, &[NO_DEBUG]);
        member.join_as(name);
        let mut told_of_it = carol.told_of(name);
        told_of_it.as_object_mut().unwrap().retain(|field, _value| {
            ["name", "status", "description", "card"].contains(&field.as_str())
        });
        told.push(told_of_it);
    }

    assert_eq!(
        told,
        [
            json!({"name": "anna", "status": "here"}),
            json!({"name": "ben", "status": "here"}),
        ]
    );
    assert_eq!(fs::read_to_string(card_file).unwrap(), made_before);
}

#[test]
fn is_refused_the_name_of_a_network_or_a_cards_directory_beside_its_keeper_before_it_does_anything()
{
    let home = Home::empty("beside");
    for (beside, refusal) in [
        (&["local"][..], NAME_BESIDE_THE_KEEPER),
        (&["--cards-dir", "/tmp"], CARDS_DIRECTORY_BESIDE_THE_KEEPER),
    ] {
        let refused = home.estafette(&[&["mcp", KEEPER_OPTION, STAND_IN], beside].concat());

        assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{refused:?}");
        assert_eq!(refused.stdout, b"");
        let told = String::from_utf8(refused.stderr).unwrap();
        assert_eq!(told.lines().next(), Some(refusal), "{told}");
        assert_eq!(home.asked(), Vec::<String>::new());
    }
}

#[test]
fn takes_a_path_that_is_not_whole_from_the_directory_it_is_started_in() {
    let home = Home::empty("relative");
    let stand_in = Path::new(STAND_IN);
    let mut command = home.command(
        Path::new(ESTAFETTE),
        &[
            "mcp",
            NO_DEBUG,
            KEEPER_OPTION,
            stand_in.file_name().unwrap().to_str().unwrap(),
        ],
    );
    command.current_dir(stand_in.parent().unwrap());

    home.started("anna", command).take_a_new_card_as("anna");

    assert_eq!(home.asked_but_for_members(), ["network", "new-key anna"]);
}

#[test]
fn does_not_show_an_invitation_that_stands_where_its_keepers_path_belongs() {
    let line = line_of_an_invitation();

    let refused = Home::empty("misplaced").estafette(&["mcp", KEEPER_OPTION, &line]);

    assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE));
    let told = String::from_utf8(refused.stderr).unwrap();
    assert!(told.contains("--keeper holds an invitation"), "{told}");
    assert!(!told.contains("estafette-invite-1:"), "the line was shown");
}

#[test]
fn is_refused_a_port_where_its_keepers_network_names_no_host() {
    let home = Home::empty("port");
    let mut anna = home.session("anna", &[NO_DEBUG, "--udp-port", "4242"]);

    let told = anna.call("join", &json!({"name": "anna", "new": true}));

    assert_eq!(home.asked(), ["network"]);
    assert_eq!(
        told,
        failure(
            "unreachable",
            "This session did not join: --udp-port and --announce serve members of other machines, and the network that the keeper keeps names no host, so nobody elsewhere can meet its sessions: leave them out, or give the network a host first, as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host shows."
        )
    );
}
