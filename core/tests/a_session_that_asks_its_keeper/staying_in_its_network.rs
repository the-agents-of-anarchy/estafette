//! The one network of a session, whatever network its keeper would choose a moment later: `One session, one network` of section 3 of spec/what-estafette-is-handed.md.

use std::collections::BTreeSet;

use estafette::config::Host as KeptHost;

use super::keeping_the_hosts::{FIRST_RELAY, SECOND_RELAY};
use super::refused_or_failed::{NO_ANSWER_IN_TIME, told_of_a_failing};
use super::remembering_whom_it_met::{
    OF_THE_MEMBERS_MET, assert_told_of_one_loss_to_a_silent_keeper, line_of_a_failure,
};
use super::*;
use crate::variables_read_once::VARIABLES_READ_ONCE;

/// The only network at the keeper when a session starts, which it chooses no more once `local` stands.
const FIRST_NETWORK: &str = "foo";
/// Such a network of a name that stands in no text by chance.
const TELLING_NETWORK: &str = "attic-of-anna";
/// What a session writes once it met a member of another network.
const OF_ANOTHER_NETWORK: &str = "the other side does not hold this network's secret";
/// What it writes where its keeper did not take the hosts it learned.
pub(super) const HOSTS_NOT_SAVED: &str = "the known hosts were not saved: ";
/// What it writes where its keeper did not give the keys of the members.
pub(super) const MEMBERS_NOT_READ: &str = "the members kept here could not be read, so only the sessions of those read before are looked for: ";

impl Home {
    /// This home, whose keeper keeps the network of the name.
    fn with_the_network(self, network: &str) -> Self {
        self.type_to_the_keeper(&["network", "create", network]);
        self
    }

    /// The host that the session of anna learns from another one, once it stands in the file of the network.
    fn host_that_anna_has_kept(&self, network: &str, anna: &Session) -> KeptHost {
        let host = self.host_beside_anna_in(network, anna);
        host.tells_of_a_host_at(FIRST_RELAY);
        found_in_time("host in the file of the network", || {
            self.kept_network_named(network).hosts.pop()
        })
    }

    /// Requires that the traces of a session that joined hold the name of its network nowhere.
    fn assert_traces_without_the_name(&self, network: &str) {
        let traces = self.trace_texts();
        assert!(
            traces.iter().any(|trace| trace.contains("process.claimed")),
            "no trace of the join"
        );
        let told = traces.iter().any(|trace| trace.contains(network));
        assert!(!told, "a trace holds {network}");
    }

    /// Waits until the keeper was asked for the members met, which a session does beside its join.
    fn wait_until_the_members_met_were_asked_for(&self) {
        found_in_time("question for the members met", || {
            self.asked_of()
                .iter()
                .any(|asked| asked.starts_with(CARDS))
                .then_some(())
        });
    }

    /// Each verb that the keeper was asked so far with the network that the variable named to it, each told once.
    fn asked_of(&self) -> BTreeSet<String> {
        fs::read_to_string(self.of_the_keeper().join("asked-of"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

/// Has the session, which asks for a member that nobody keeps, take its network from its keeper without joining it.
fn take_a_network_without_a_join(session: &mut Session) {
    let told = session.call("join", &json!({"name": "nobody"}));
    assert_eq!(told["code"], json!("name_unknown"), "{told}");
}

/// Moves each file of the network from the one directory to the other.
pub(super) fn move_the_network(network: &str, from: &Path, to: &Path) {
    for ending in ["toml", "owner.key"] {
        let file = format!("{network}.{ending}");
        fs::rename(from.join(&file), to.join(file)).unwrap();
    }
}

/// Requires that no session told of a member of another network that it met, or of a keeper that did not do what it was asked.
pub(super) fn assert_told_of_no_other_network_and_no_refusal(sessions: &[&Session]) {
    for session in sessions {
        let told = session.standard_error();
        for words in [
            OF_ANOTHER_NETWORK,
            HOSTS_NOT_SAVED,
            MEMBERS_NOT_READ,
            NO_MEMBER_READ,
            OF_THE_MEMBERS_MET,
        ] {
            assert!(!told.contains(words), "{told}");
        }
    }
}

#[test]
fn meets_the_others_of_its_network_and_nobody_else_though_another_one_is_made_that_its_keeper_would_choose()
 {
    let home = Home::empty("stays").with_the_network(FIRST_NETWORK);
    let mut anna = home.session("anna", &[NO_DEBUG]);
    let mut ben = home.session("ben", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    take_a_network_without_a_join(&mut ben);

    let home = home.with_the_network(LOCAL_NETWORK);
    let mut carol = home.session_past_the_stand_in("carol");
    carol.take_a_new_card_as("carol");
    let local_before = fs::read(home.kept_file("local.toml")).unwrap();
    home.wait_until_members_were_taken();
    ben.take_a_new_card_as("ben");

    assert_deliver_both_ways((&mut anna, "anna"), (&mut ben, "ben"));
    assert_told_of_no_other_network_and_no_refusal(&[&anna, &ben, &carol]);
    let learned = home.host_that_anna_has_kept(FIRST_NETWORK, &anna);

    assert_eq!(learned.relay, FIRST_RELAY);
    let local_is_unchanged = fs::read(home.kept_file("local.toml")).unwrap() == local_before;
    assert!(local_is_unchanged);
    assert_told_of_no_other_network_and_no_refusal(&[&anna, &ben, &carol]);
    close_standard_input(&mut ben.child);
    anna.ends_well_once_its_requests_end();
    ben.ends_well_once_its_requests_end();
}

/// A home whose keeper keeps the member of the name in the first network, and a session that took that network while it was the only one, before `local` was made with a member of the same name.
fn session_from_before_another_network(tag: &str, kept: &str) -> (Home, Session) {
    let home = Home::empty(tag).with_the_network(FIRST_NETWORK);
    home.type_to_the_keeper(&["create", kept]);
    let mut session = home.session("session", &[NO_DEBUG]);
    take_a_network_without_a_join(&mut session);
    let home = home.with_the_network(LOCAL_NETWORK);
    home.type_to_the_keeper(&["create", kept]);
    (home, session)
}

#[test]
fn takes_up_the_kept_member_of_its_network_and_leaves_the_one_of_that_name_in_another() {
    let (home, mut anna) = session_from_before_another_network("key", "anna");

    anna.join_as("anna");

    let [of_its_own, of_another] = [FIRST_NETWORK, LOCAL_NETWORK].map(|network| {
        home.command(&real_keeper(), &["key", "anna"])
            .env("HOME", home.of_the_keeper())
            .env(NETWORK_VARIABLE, network)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap()
            .status
            .code()
    });
    assert_eq!(of_its_own, Some(HELD_BY_A_LIVING_SESSION));
    assert_eq!(of_another, Some(0));
    anna.ends_well_once_its_requests_end();
}

#[test]
fn makes_a_new_member_among_those_of_its_network() {
    let (home, mut anna) = session_from_before_another_network("new-key", "ben");

    anna.take_a_new_card_as("anna");

    let is_kept_in = |network: &str| {
        let cards = home.of_the_keeper().join(CARDS_FROM_HOME).join(network);
        assert!(cards.join("ben.key").exists());
        cards.join("anna.key").exists()
    };
    assert!(is_kept_in(FIRST_NETWORK));
    assert!(!is_kept_in(LOCAL_NETWORK));
    anna.ends_well_once_its_requests_end();
}

#[test]
fn finds_a_kept_member_of_its_network_that_cannot_find_it() {
    let key_that_nobody_keeps = SecretKey::generate();
    let home = Home::empty("members")
        .with_the_network(FIRST_NETWORK)
        .with_variable(KEY_VARIABLE, &handed_text_of(&key_that_nobody_keeps));
    home.type_to_the_keeper(&["create", "ben"]);
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.join_as("anna");
    let home = home.with_the_network(LOCAL_NETWORK);
    home.type_to_the_keeper(&["create", "ben"]);
    let mut ben = home.session_past_the_stand_in_of(FIRST_NETWORK, "ben");
    ben.join_as("ben");

    assert_deliver_both_ways((&mut anna, "anna"), (&mut ben, "ben"));
    anna.ends_well_once_its_requests_end();
}

#[test]
fn hands_a_host_that_it_learned_to_the_file_of_its_network() {
    let (home, mut anna) = session_from_before_another_network("keep-network", "anna");
    anna.join_as("anna");

    let kept = home.host_that_anna_has_kept(FIRST_NETWORK, &anna);

    assert_eq!(kept.relay, FIRST_RELAY);
    assert_eq!(home.kept_network().hosts, []);
    anna.ends_well_once_its_requests_end();
}

/// Has a session of anna in the network `local` learn two hosts once the network's files were taken from its keeper and what is put in their place stands, and requires each to be handed over, the files there to stay as they are, and the refusal to be told once.
#[track_caller]
fn assert_no_host_is_kept_of_a_network_taken_away(
    tag: &str,
    put_in_its_place: fn(&Home),
    refusal: &str,
) {
    let home = Home::empty(tag);
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let host = home.host_beside_anna(&anna);
    let networks = home.of_the_keeper().join(NETWORKS_FROM_HOME);
    move_the_network(LOCAL_NETWORK, &networks, &home.root);
    put_in_its_place(&home);
    let files =
        || ["local.toml", "local.owner.key"].map(|file| fs::read(home.kept_file(file)).ok());
    let before = files();

    host.tells_of_a_host_at(FIRST_RELAY);
    found_in_time("line of the refusal", || {
        (!lines_told_with(&anna, HOSTS_NOT_SAVED).is_empty()).then_some(())
    });
    host.tells_of_a_host_at(SECOND_RELAY);
    home.wait_until_asked_to_keep_the_network(2);
    drop(host);
    anna.ends_well_once_its_requests_end();

    assert!(files() == before, "the keeper's files changed");
    assert_eq!(
        lines_told_with(&anna, HOSTS_NOT_SAVED),
        format!("{HOSTS_NOT_SAVED}{refusal}\n")
    );
}

#[test]
fn has_no_host_kept_in_another_network_that_took_the_name_of_its_own_and_says_so_once() {
    assert_no_host_is_kept_of_a_network_taken_away(
        "replaced",
        |home| home.type_to_the_keeper(&["network", "create", LOCAL_NETWORK]),
        "The text on the standard input is of another network than `local` here, so it was not kept.",
    );
}

#[test]
fn has_no_network_made_for_a_host_where_its_own_was_moved_away_and_says_so_once() {
    assert_no_host_is_kept_of_a_network_taken_away(
        "moved-away",
        |_home| {},
        "there is no network local here: `estafette-keeper network create local` makes it, `estafette-keeper network join '<invitation>'` joins one",
    );
}

/// What a keeper does that, asked the verb about the network of the name, tells without end, and about any other answers as ever.
fn flooding_about(network: &str, verb: &str) -> String {
    format!(
        "[ \"$ESTAFETTE_NETWORK\" = {network} ] && exec yes >&2\nHOME=\"$STAND_IN\" exec \"$REAL_KEEPER\" {verb}"
    )
}

/// A session of anna from before another network, whose keeper floods at the verb where it is asked about the session's network.
fn session_flooded_at(verb: &str) -> (Home, Session) {
    let (home, anna) = session_from_before_another_network(&format!("flooded-{verb}"), "anna");
    home.have_the_keeper_do(verb, &flooding_about(FIRST_NETWORK, verb));
    (home, anna)
}

#[test]
fn names_its_network_at_members_and_ends_in_time_a_keeper_that_floods_there() {
    let (_home, mut anna) = session_flooded_at(MEMBERS);

    anna.join_as("anna");

    let unread = line_of_no_member_read(&told_of_a_failing(MEMBERS, NO_ANSWER_IN_TIME));
    found_in_time("line of the members not read", || {
        anna.standard_error().contains(&unread).then_some(())
    });
    anna.ends_well_once_its_requests_end();
}

#[test]
fn names_its_network_at_cards_and_ends_in_time_a_keeper_that_floods_there() {
    let (_home, mut anna) = session_flooded_at(CARDS);

    anna.join_as("anna");

    let unread = line_of_a_failure(CARDS, &told_of_a_failing(CARDS, NO_ANSWER_IN_TIME));
    found_in_time("line of the members met not read", || {
        anna.standard_error().contains(&unread).then_some(())
    });
    anna.ends_well_once_its_requests_end();
}

#[test]
fn names_its_network_at_keep_cards_and_ends_in_time_a_keeper_that_floods_there() {
    let (home, mut anna) = session_flooded_at(KEEP_CARDS);
    anna.join_as("anna");
    let mut ben = home.session_past_the_stand_in_of(FIRST_NETWORK, "ben");
    ben.take_a_new_card_as("ben");
    anna.wait_until_here("ben");

    anna.ends_well_once_its_requests_end();

    assert_told_of_one_loss_to_a_silent_keeper(&anna.standard_error());
}

/// What a session tells its agent that joins as anna, by the key handed to it or else as a new member, invited to the network `invited` beside the person's variable for the network, and what its keeper was asked of.
fn told_beside_an_invitation(
    variable: Option<&str>,
    key: Option<&SecretKey>,
) -> (Value, BTreeSet<String>) {
    let (network, _owner) = network_without_a_host();
    let mut home = Home::empty("beside-invitation")
        .with_the_network(LOCAL_NETWORK)
        .with_variable(INVITATION_VARIABLE, &line_of_an_invitation_to(&network));
    if let Some(variable) = variable {
        home = home.with_variable(NETWORK_VARIABLE, variable);
    }
    if let Some(key) = key {
        home = home.with_variable(KEY_VARIABLE, &handed_text_of(key));
    }
    let mut anna = home.session("anna", &[NO_DEBUG]);
    let told = anna.call("join", &json!({"name": "anna", "new": key.is_none()}));
    if told["joined"] == json!("anna") {
        home.wait_until_the_members_met_were_asked_for();
    }
    (told, home.asked_of())
}

#[test]
fn names_the_invited_network_to_its_keeper_where_a_person_named_none_or_the_same() {
    for variable in [None, Some(""), Some(INVITED_NETWORK)] {
        let (told, asked) = told_beside_an_invitation(variable, None);

        assert_eq!(told["joined"], json!("anna"), "{variable:?}: {told}");
        let of_the_invited =
            ["network", "new-key", CARDS].map(|verb| format!("{verb} of {INVITED_NETWORK}"));
        assert_eq!(asked, of_the_invited.into());
    }
}

#[test]
fn asks_its_keeper_nothing_and_joins_nobody_where_a_person_named_another_network_than_the_invited()
{
    const NAMES_NONE: &str =
        "holds no network's name: set ESTAFETTE_NETWORK to invited, or leave it out";
    let key = SecretKey::generate();
    for (variable, names_another) in [
        (
            "garden",
            "names garden: to be in invited, set ESTAFETTE_NETWORK to invited, or leave it out; to be in garden, leave out ESTAFETTE_INVITATION",
        ),
        ("An Office", NAMES_NONE),
        (" ", NAMES_NONE),
    ] {
        for key in [None, Some(&key)] {
            let (told, asked) = told_beside_an_invitation(Some(variable), key);

            assert_eq!(
                told,
                failure(
                    "no_network",
                    &format!(
                        "This session did not join: the invitation in ESTAFETTE_INVITATION is to the network invited, and ESTAFETTE_NETWORK {names_another}. {VARIABLES_READ_ONCE}"
                    )
                )
            );
            assert_eq!(asked, BTreeSet::new(), "{variable:?}");
        }
    }
}

#[test]
fn joins_by_a_handed_key_the_invited_network_that_a_person_named_too_where_its_keeper_has_no_file_of_it()
 {
    let (told, asked) =
        told_beside_an_invitation(Some(INVITED_NETWORK), Some(&SecretKey::generate()));

    assert_eq!(told["joined"], json!("anna"), "{told}");
    assert_eq!(
        asked,
        ["network", CARDS]
            .map(|verb| format!("{verb} of {INVITED_NETWORK}"))
            .into()
    );
}

#[test]
fn follows_the_name_that_its_keeper_told_and_not_the_one_a_person_set() {
    let (network, _owner) = network_without_a_host();
    let home = Home::empty("told-another").with_network(&network);
    home.have_the_keeper_do(
        "network",
        "printf 'name = \"garden\"\\n'\ncat \"$STAND_IN/network.text\"",
    );
    let home = home
        .with_keeper_doing("new-key", "exit 7")
        .with_variable(NETWORK_VARIABLE, "office");
    let mut anna = home.session("anna", &[NO_DEBUG]);

    anna.call("join", &json!({"name": "anna", "new": true}));

    let asked = ["network of office", "new-key of garden"].map(str::to_owned);
    assert_eq!(home.asked_of(), asked.into());
}

#[test]
fn stays_in_the_invited_network_where_its_keeper_tells_of_another_one() {
    let (another, _owner) = network_without_a_host();
    let (invited, _owner) = network_without_a_host();
    let home = Home::empty("told-besides")
        .with_network(&another)
        .with_keeper_doing("new-key", "exit 7")
        .with_variable(INVITATION_VARIABLE, &line_of_an_invitation_to(&invited))
        .with_variable(NETWORK_VARIABLE, INVITED_NETWORK);
    home.have_the_keeper_do(
        "network",
        "printf 'name = \"garden\"\\n'\ncat \"$STAND_IN/network.text\"",
    );
    let mut anna = home.session("anna", &[NO_DEBUG]);

    anna.call("join", &json!({"name": "anna", "new": true}));

    let asked = ["network", "new-key"].map(|verb| format!("{verb} of {INVITED_NETWORK}"));
    assert_eq!(home.asked_of(), asked.into());
}

#[test]
fn asks_a_keeper_that_tells_no_name_as_it_is_asked_without_one() {
    let (network, _owner) = network_without_a_host();
    for named_by_a_person in ["", "office"] {
        let home = Home::empty("each-verb-unnamed")
            .with_network(&network)
            .with_key(&SecretKey::generate())
            .with_keeper_doing("key", GIVES_THE_KEY_WRITTEN_THERE)
            .with_keeper_doing(MEMBERS, "exit 0")
            .with_keeper_doing(CARDS, "exit 0")
            .with_variable(NETWORK_VARIABLE, named_by_a_person);
        let mut anna = home.session("anna", &[NO_DEBUG]);

        anna.join_as("anna");
        home.wait_until_members_were_taken();
        home.wait_until_the_members_met_were_asked_for();

        let asked =
            ["network", "key", MEMBERS, CARDS].map(|verb| format!("{verb} of {named_by_a_person}"));
        assert_eq!(home.asked_of(), asked.into());
        assert_told_of_no_other_network_and_no_refusal(&[&anna]);
        anna.ends_well_once_its_requests_end();
    }
}

#[test]
fn goes_on_where_its_network_is_gone_from_its_keeper_and_takes_and_writes_nothing_of_another() {
    let not_here = format!("there is no network {TELLING_NETWORK} here: ");
    let mut home = Home::empty("gone-network").with_the_network(TELLING_NETWORK);
    let mut anna = home.session("anna", &["--debug"]);
    let mut ben = home.session("ben", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    take_a_network_without_a_join(&mut ben);
    home = home.with_the_network(LOCAL_NETWORK);
    let mut carol = home.session_past_the_stand_in("carol");
    carol.take_a_new_card_as("carol");
    let networks = home.of_the_keeper().join(NETWORKS_FROM_HOME);
    let elsewhere = home.root.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let local_before = fs::read(home.kept_file("local.toml")).unwrap();

    move_the_network(TELLING_NETWORK, &networks, &elsewhere);
    home.wait_until_members_were_taken();
    let refused = ben.call("join", &json!({"name": "ben", "new": true}));
    move_the_network(TELLING_NETWORK, &elsewhere, &networks);
    let host = home.host_beside_anna_in(TELLING_NETWORK, &anna);
    move_the_network(TELLING_NETWORK, &networks, &elsewhere);
    host.tells_of_a_host_at(FIRST_RELAY);
    let hosts_not_saved = format!("{HOSTS_NOT_SAVED}{not_here}");
    found_in_time("line of the hosts that were not kept", || {
        anna.standard_error()
            .contains(&hosts_not_saved)
            .then_some(())
    });
    drop(host);

    let members_not_read = format!("{MEMBERS_NOT_READ}{not_here}");
    let told = anna.standard_error();
    assert!(told.contains(&members_not_read), "{told}");
    assert_eq!(refused["code"], json!("keeper_failed"));
    assert!(
        refused["message"].as_str().unwrap().contains(&not_here),
        "{refused}"
    );
    assert_eq!(anna.call("peers", &json!({}))["you"], json!("anna"));
    assert_told_of_no_other_network_and_no_refusal(&[&ben, &carol]);
    let local_is_unchanged = fs::read(home.kept_file("local.toml")).unwrap() == local_before;
    assert!(local_is_unchanged);
    assert!(!home.kept_file(&format!("{TELLING_NETWORK}.toml")).exists());
    let local_cards = home.of_the_keeper().join(CARDS_OF_LOCAL_FROM_HOME);
    assert!(!local_cards.join("ben.key").exists());
    anna.ends_well_once_its_requests_end();
    home.assert_traces_without_the_name(TELLING_NETWORK);
}

#[test]
fn writes_the_name_of_its_network_in_no_trace_and_on_no_stream() {
    let home = Home::empty("untraced").with_the_network(TELLING_NETWORK);
    let mut anna = home.session("anna", &["--debug"]);
    let joined = anna.call("join", &json!({"name": "anna", "new": true}));
    home.have_the_keeper_do(MEMBERS, "exit 7");
    home.wait_until_members_were_taken();
    home.host_that_anna_has_kept(TELLING_NETWORK, &anna);
    let listed = anna.call("peers", &json!({}));
    anna.ends_well_once_its_requests_end();

    home.assert_traces_without_the_name(TELLING_NETWORK);
    for told in [
        joined.to_string(),
        listed.to_string(),
        anna.standard_error(),
    ] {
        assert!(!told.contains(TELLING_NETWORK), "{told}");
    }
}

/// How long a session alone may take to connect anew: the 20 seconds in which it hears nobody and the looks at the relays, with slack.
const CONNECTS_ANEW_WITHIN: Duration = Duration::from_secs(60);

/// Point 4b of spec/the-server-says-as-whom-and-for-whom.md: the shell in which the command is typed knows nothing of the session's network.
#[test]
fn names_its_network_in_each_command_that_checks_it_be_it_the_one_its_keeper_would_choose_or_not() {
    for network in [FIRST_NETWORK, LOCAL_NETWORK] {
        let home = Home::empty("doctor").with_the_network(network);
        home.type_to_the_keeper(&[
            "network",
            "prepare-host",
            network,
            "relay.estafette.invalid",
        ]);
        let mut anna = home.session("anna", &[NO_DEBUG]);

        let joined = anna.call("join", &json!({"name": "anna", "new": true}));

        let command =
            format!("`{NETWORK_VARIABLE}={network} estafette doctor {KEEPER_OPTION} '{STAND_IN}'`");
        let note = joined["note"].as_str().unwrap();
        assert!(note.contains(&command), "{note}");
        let line = found_within(
            CONNECTS_ANEW_WITHIN,
            "line of a session that connects anew",
            || {
                anna.standard_error()
                    .lines()
                    .find(|line| line.starts_with("connecting anew"))
                    .map(str::to_owned)
            },
        );
        assert!(line.contains(&command), "{line}");
    }
}
