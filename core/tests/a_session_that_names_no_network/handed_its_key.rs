//! A session handed its member's key in `ESTAFETTE_KEY`, points 1, 1a, 2, 3, 4, 5 and 7 of the specification "A key is handed in", through the shipped binary.

use std::ffi::OsStr;
use std::net::TcpListener;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixListener;

use super::handed_an_invitation::{
    FIRST_RELAY, assert_no_text_holds_the_secret, invitation, line_of,
};
use super::*;
use estafette::session_keys::HandedKey;
use estafette::wire::Invitation;

const KEY_VARIABLE: &str = "ESTAFETTE_KEY";
/// The text that tells a member's key from a public one.
pub const KEY_BEGINNING: &str = "estafette-key-1:";
/// What the start says of a variable that holds something else than a key.
const NO_KEY_REFUSAL: &str = "`ESTAFETTE_KEY` holds no key: `estafette-key-1:` and 64 hexadecimal digits are wanted, as `estafette make-key` prints them. A public key, as `estafette list-cards` prints it, is no key to join with.\n";
/// The cards directory of the network `local`, from the home.
pub const CARDS_OF_LOCAL: &str = ".local/share/estafette/cards/local";
/// A process id past every one that macOS and Linux give out.
const ID_OF_NO_PROCESS: u32 = 4_194_305;
const EXECUTABLE_MODE: u32 = 0o700;
/// What a session is told that has a card file whose key another session here lives by.
const NAME_IN_USE: &str = "Another running session here has that name. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its name.";
/// What a session is told whose handed key another session here lives by.
const HANDED_KEY_IN_USE: &str = "Another running session here has the key that this one was handed, so another name does not help. Do not end it yourself: tell your user, and if you are to be somebody else, ask to be started with `env -u ESTAFETTE_KEY` before the command. A session that died has already freed its key.";
/// The way out of a runtime directory in which no lock can be made.
const ANOTHER_RUNTIME_DIRECTORY: &str = "Is a directory (os error 21); give the runtime directory another place through XDG_RUNTIME_DIR";

/// The key as the variable holds it.
fn handed_text_of(key: &SecretKey) -> String {
    HandedKey::of(key.clone()).text()
}

/// The text that hands over the key of the card's file.
pub fn handed_text_of_the_card_file(key_file: &Path) -> String {
    let digits = fs::read_to_string(key_file).unwrap();
    format!("{KEY_BEGINNING}{}", digits.trim_end())
}

impl Home {
    /// This home with the text in the key's variable for every command from here on.
    pub fn with_the_key_variable_at(mut self, text: &str) -> Self {
        self.variables.push((KEY_VARIABLE, text.to_owned()));
        self
    }

    /// A home that has the network `local` and no card in it.
    fn with_a_network_and_no_card(tag: &str) -> Self {
        let home = Self::empty(tag);
        let made = home.run(&["network", "create", LOCAL]);
        assert!(made.status.success(), "{made:?}");
        home
    }

    /// The directory of the inbox sockets, which any command makes.
    fn sockets_directory(&self) -> PathBuf {
        fs::read_dir(&self.root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("estafette-"))
            })
            .unwrap()
    }

    /// The file whose lock the session of the key holds.
    fn lock_file_of(&self, key: &SecretKey) -> PathBuf {
        self.sockets_directory()
            .join(format!("{}.lock", render_public_key(&key.public())))
    }

    /// A home that has the network `local` and the card anna in it, with the key of that card.
    fn with_annas_card(tag: &str) -> (Self, SecretKey) {
        let home = Self::with_a_network_and_no_card(tag);
        let made = home.run(&["create-card", LOCAL, "anna"]);
        assert!(made.status.success(), "{made:?}");
        let key_file = home.root.join(CARDS_OF_LOCAL).join("anna.key");
        let key = parse_secret_key(&fs::read_to_string(key_file).unwrap()).unwrap();
        (home, key)
    }
}

#[test]
fn joins_under_a_name_that_has_no_card_and_makes_no_file_of_it_but_an_empty_lock_that_stays() {
    let key = SecretKey::generate();
    let home = Home::with_a_network_and_no_card("key-joins")
        .with_the_key_variable_at(&handed_text_of(&key));
    let mut session = home.start_session("session", &[]);
    session.shake_hands();
    let mut with_the_lock = home.paths();
    let lock_file = home.lock_file_of(&key);
    with_the_lock.push(lock_file.clone());
    with_the_lock.sort();

    session.join_as("anna");

    assert_eq!(home.paths(), with_the_lock);
    assert_eq!(told_beside_the_usual_line(&session.standard_error()), "");
    session.child().kill().unwrap();
    session.child().wait().unwrap();
    assert_eq!(fs::read(lock_file).unwrap(), b"");
}

#[test]
fn shares_its_key_with_no_session_that_has_the_card_file_of_it_whichever_came_first() {
    for the_handed_one_is_first in [true, false] {
        let (with_the_card, key) = Home::with_annas_card("key-both");
        let mut of_the_card = with_the_card.start_session("card", &[]);
        let handed_home = with_the_card.with_the_key_variable_at(&handed_text_of(&key));
        let mut handed = handed_home.start_session("handed", &[]);
        for session in [&mut of_the_card, &mut handed] {
            session.shake_hands();
        }
        let (first, second, told) = if the_handed_one_is_first {
            (&mut handed, &mut of_the_card, NAME_IN_USE)
        } else {
            (&mut of_the_card, &mut handed, HANDED_KEY_IN_USE)
        };

        first.join_as("anna");
        let refused = second.call("join", &json!({"name": "anna"}));

        assert_eq!(refused, json!({"code": "name_in_use", "message": told}));
        assert_eq!(first.call("peers", &json!({}))["you"], json!("anna"));
    }
}

/// Requires that a session started with a handed key and its name while another lives by that key goes on asking, tells of the key in use to a call that waits, and is met by a third once that one has ended so.
fn comes_back_with_its_key_once_the_first_has_ended(tag: &str, end: impl FnOnce(&mut Session)) {
    let (home, key) = Home::with_annas_card(tag);
    let mut ben = home.start_session("ben", &[]);
    ben.take_part_as("ben");
    let home = home.with_the_key_variable_at(&handed_text_of(&key));
    let mut first = home.start_session("first", &[NAME_OPTION, "anna"]);
    first.shake_hands();
    ben.wait_until_here("anna");
    let mut second = home.start_session("second", &[NAME_OPTION, "anna"]);
    second.shake_hands();
    let told_while_it_asks = second.call("peers", &json!({}));

    end(&mut first);
    second.wait_until_here("ben");

    ben.delivers_to(&mut second, "anna");
    assert_eq!(told_while_it_asks["code"], json!("not_joined"));
    assert!(
        told_while_it_asks["message"]
            .as_str()
            .unwrap()
            .contains("found the key it was handed in use"),
        "{told_while_it_asks}"
    );
    assert_eq!(told_beside_the_usual_line(&second.standard_error()), "");
}

#[test]
fn is_met_with_the_key_of_a_session_that_was_killed() {
    comes_back_with_its_key_once_the_first_has_ended("key-killed", |first| {
        first.child().kill().unwrap();
    });
}

#[test]
fn is_met_with_the_key_of_a_session_that_was_closed() {
    comes_back_with_its_key_once_the_first_has_ended("key-closed", |first| {
        first.requests = None;
    });
}

#[test]
fn is_told_at_its_join_of_a_lock_that_cannot_be_made_and_of_another_runtime_directory() {
    let key = SecretKey::generate();
    let home = Home::with_a_network_and_no_card("key-no-lock")
        .with_the_key_variable_at(&handed_text_of(&key));
    let lock_file = home.lock_file_of(&key);
    fs::create_dir(&lock_file).unwrap();
    let mut session = home.start_session("session", &[]);
    session.shake_hands();

    let refused = session.call("join", &json!({"name": "anna"}));

    assert_eq!(
        refused,
        json!({
            "code": "unreachable",
            "message": format!(
                "This session did not join: cannot lock {}: {ANOTHER_RUNTIME_DIRECTORY}.",
                lock_file.display()
            )
        })
    );
}

#[test]
fn does_not_start_in_a_runtime_directory_where_no_lock_can_be_made() {
    let home = Home::with_a_network_and_no_card("key-no-locks");
    let trial = home.sockets_directory().join("trial.lock");
    fs::create_dir(&trial).unwrap();

    let refused = home.run(&["mcp", NO_DEBUG]);

    assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
    assert_eq!(refused.stdout, b"");
    assert_eq!(
        String::from_utf8(refused.stderr).unwrap(),
        format!(
            "cannot lock {}: {ANOTHER_RUNTIME_DIRECTORY}\n",
            trial.display()
        )
    );
}

#[test]
fn looks_for_no_card_of_the_others_where_a_session_with_card_files_would_say_that_it_can_list_none()
{
    let home = Home::with_a_network_and_no_card("key-unlisted")
        .with_the_key_variable_at(&handed_text_of(&SecretKey::generate()));
    let cards = home.root.join(CARDS_OF_LOCAL);
    let home = home.with_mode(cards, UNLISTABLE_MODE);
    let mut session = home.start_session("session", &[]);
    session.shake_hands();

    session.join_as("anna");

    assert_eq!(told_beside_the_usual_line(&session.standard_error()), "");
}

#[test]
fn joins_where_no_directory_can_be_entered_or_written() {
    let home = Home::empty("key-closed-home");
    let closed = home.root.join("home");
    let mut home = home
        .with_closed(closed.clone())
        .handed(&line_of(&invitation()))
        .with_the_key_variable_at(&handed_text_of(&SecretKey::generate()));
    home.variables
        .push(("HOME", closed.to_str().unwrap().to_owned()));
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    session.join_as("anna");
}

#[test]
fn is_met_at_its_start_as_the_member_of_its_key_though_the_card_of_its_name_is_held_and_its_key_file_closed()
 {
    let mut home = Home::with_a_network_and_no_card("key-member");
    let made = home.run(&["create-card", LOCAL, "anna"]);
    assert!(made.status.success(), "{made:?}");
    let key_file = home.root.join(CARDS_OF_LOCAL).join("anna.key");
    let key = handed_text_of_the_card_file(&key_file);
    let held = File::open(&key_file).unwrap();
    held.lock().unwrap();
    fs::set_permissions(&key_file, Permissions::from_mode(CLOSED_FILE_MODE)).unwrap();
    let mut ben = home.start_session("ben", &[]);
    ben.take_part_as("ben");
    home = home.with_the_key_variable_at(&key);

    let mut anna = home.start_session("anna", &[NAME_OPTION, "anna"]);
    anna.shake_hands();

    ben.wait_until_here("anna");
    ben.delivers_to(&mut anna, "anna");
    assert_eq!(told_beside_the_usual_line(&anna.standard_error()), "");
}

#[test]
fn joins_under_the_name_its_agent_gives_while_it_joins_under_that_of_its_start() {
    let home = Home::with_a_network_and_no_card("key-overruled")
        .with_the_key_variable_at(&handed_text_of(&SecretKey::generate()));
    let mut session = home.start_session("session", &[NAME_OPTION, "anna"]);
    session.shake_hands();

    session.join_as("ben");

    assert_eq!(session.call("peers", &json!({}))["you"], json!("ben"));
    assert_eq!(told_beside_the_usual_line(&session.standard_error()), "");
}

#[test]
fn is_refused_a_new_name_and_a_second_one_and_answered_alike_when_it_asks_again() {
    let home = Home::with_a_network_and_no_card("key-new")
        .with_the_key_variable_at(&handed_text_of(&SecretKey::generate()));
    let mut session = home.start_session("session", &[]);
    session.shake_hands();
    let new_refused = json!({
        "code": "bad_request",
        "message": "This session was handed its key; join without new."
    });

    let new_before = session.call("join", &json!({"name": "anna", "new": true}));
    let joined = session.call("join", &json!({"name": "anna"}));
    let again = session.call("join", &json!({"name": "anna"}));
    let new_after = session.call("join", &json!({"name": "anna", "new": true}));
    let second = session.call("join", &json!({"name": "ben"}));

    assert_eq!(new_before, new_refused);
    assert_eq!(joined["joined"], json!("anna"), "{joined}");
    assert_eq!(again, joined);
    assert_eq!(new_after, new_refused);
    assert_eq!(
        second,
        json!({
            "code": "bad_request",
            "message": "This server has joined as anna and keeps that name until it ends. If that is your name, go on. If you have another, you need a server started for your own session, which your user can do."
        })
    );
}

/// What the key's variable holds where it hands no key.
const NO_KEY_HANDED: [&str; 2] = ["", " \n"];
/// The doctor's line on a variable that is set and hands no key.
const NO_KEY_HANDED_IN: &str = "key\tpass\t`ESTAFETTE_KEY` is set and empty, so no key was handed in by it; a session started here joins by a card";

#[test]
fn is_a_session_with_card_files_where_the_key_variable_is_empty_or_holds_blanks_alone() {
    for text in NO_KEY_HANDED {
        let home = Home::with_a_network_and_no_card("key-empty").with_the_key_variable_at(text);
        let mut session = home.start_session("session", &[]);
        session.shake_hands();

        let cardless = session.call("join", &json!({"name": "anna"}));
        session.take_a_new_card_as("anna");

        assert_eq!(cardless["code"], json!("name_unknown"), "{text:?}");
        assert!(home.root.join(CARDS_OF_LOCAL).join("anna.key").exists());
    }
}

#[test]
fn joins_with_the_very_text_that_make_key_prints_and_passes_the_doctor_with_it() {
    let home = Home::with_a_network_and_no_card("key-printed");
    let printed = String::from_utf8(home.run(&["make-key"]).stdout).unwrap();
    let home = home.with_the_key_variable_at(&printed);
    let mut session = home.start_session("session", &[]);
    session.shake_hands();

    session.join_as("anna");
    let (_, report) = home.diagnosed(&[]);

    assert!(
        line_on(&report, "key").is_some_and(|line| line.starts_with("key\tpass\t")),
        "{report}"
    );
}

#[test]
fn is_the_member_of_its_key_whatever_blanks_stand_around_it_and_with_its_digits_in_capitals() {
    let key = SecretKey::generate();
    let text = handed_text_of(&key);
    let digits = text.strip_prefix(KEY_BEGINNING).unwrap();
    let public_key = render_public_key(&key.public());
    for (case, handed) in [
        format!("{text}\n"),
        format!("{text}\r\n"),
        format!(" \t{text} "),
        format!("{KEY_BEGINNING}{}", digits.to_uppercase()),
    ]
    .iter()
    .enumerate()
    {
        let home = Home::empty("key-blanks").with_the_key_variable_at(handed);

        let (_, report) = home.diagnosed(&[]);

        assert!(
            line_on(&report, "key").is_some_and(|line| line.starts_with("key\tpass\t")
                && line.ends_with(&format!(" its public key is {public_key}"))),
            "text {case}: {report}"
        );
    }
}

#[test]
fn does_not_start_on_anything_else_than_a_key_and_says_so_without_what_was_there() {
    let key = handed_text_of(&SecretKey::generate());
    let (all_but_one, _) = key.split_at(key.len() - 1);
    let digits = key.strip_prefix(KEY_BEGINNING).unwrap();
    let no_utf_8 = OsStr::from_bytes(&[0xff; 64]);
    for (case, text) in [
        all_but_one,
        &format!("{key}0"),
        &format!("{all_but_one}g"),
        digits,
        &format!("{KEY_BEGINNING} {digits}"),
        &format!("{KEY_BEGINNING}{key}"),
        &format!("estafette-key-2:{digits}"),
        &format!("ESTAFETTE-KEY-1:{digits}"),
        &format!("estafette-owner-1:{digits}"),
        KEY_BEGINNING,
        "anna",
        &line_of(&invitation()),
    ]
    .map(OsStr::new)
    .into_iter()
    .chain([no_utf_8])
    .enumerate()
    {
        let home = Home::empty("key-none");

        for arguments in [&["mcp"][..], &["mcp", NAME_OPTION, "anna"]] {
            let refused = home
                .command(arguments)
                .env(KEY_VARIABLE, text)
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap();

            assert_eq!(
                refused.status.code(),
                Some(USAGE_ERROR_CODE),
                "text {case}, {arguments:?}"
            );
            assert_eq!(refused.stdout, b"", "text {case}, {arguments:?}");
            assert_eq!(
                String::from_utf8(refused.stderr).unwrap(),
                NO_KEY_REFUSAL,
                "text {case}, {arguments:?}"
            );
            assert_eq!(
                fs::read_dir(&home.root).unwrap().count(),
                0,
                "text {case}, {arguments:?}"
            );
        }
    }
}

#[test]
fn does_not_start_on_a_public_key_as_list_cards_prints_it() {
    let home = Home::with_a_network_and_no_card("key-public");
    let made = home.run(&["create-card", LOCAL, "anna"]);
    assert!(made.status.success(), "{made:?}");
    let listed = String::from_utf8(home.run(&["list-cards", LOCAL]).stdout).unwrap();
    let public_key = listed.trim_end().strip_prefix("anna	").unwrap();

    let refused = home.with_the_key_variable_at(public_key).run(&["mcp"]);

    assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE));
    assert_eq!(refused.stdout, b"");
    assert_eq!(String::from_utf8(refused.stderr).unwrap(), NO_KEY_REFUSAL);
}

#[test]
fn starts_no_process_that_has_the_key_in_its_environment() {
    let mut home = Home::with_a_network_and_no_card("key-child")
        .with_the_key_variable_at(&handed_text_of(&SecretKey::generate()));
    drop(
        UnixListener::bind(
            home.sockets_directory()
                .join(format!("{ID_OF_NO_PROCESS}.sock")),
        )
        .unwrap(),
    );
    let programs = home.root.join("programs");
    let environment_seen = home.root.join("environment-seen");
    fs::create_dir(&programs).unwrap();
    let process_status = programs.join("ps");
    fs::write(
        &process_status,
        format!(
            "#!/bin/sh\n/usr/bin/env > '{}'\nexit 1\n",
            environment_seen.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&process_status, Permissions::from_mode(EXECUTABLE_MODE)).unwrap();
    home.variables
        .push(("PATH", programs.to_str().unwrap().to_owned()));
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    let seen = fs::read_to_string(environment_seen).unwrap();
    assert!(seen.contains("XDG_RUNTIME_DIR="), "the variables: {seen}");
    assert!(
        !seen.contains(KEY_VARIABLE),
        "the key's variable was handed on"
    );
}

#[test]
fn tells_its_key_in_no_answer_no_error_no_trace_and_no_process_list() {
    let key = SecretKey::generate();
    let home = Home::with_a_network_and_no_card("key-told")
        .with_the_key_variable_at(&handed_text_of(&key));
    let mut session = home.start_session("session", &[DEBUG]);
    session.shake_hands();

    let mut told: Vec<String> = [
        ("join", json!({"name": "anna", "new": true})),
        ("join", json!({"name": "anna"})),
        ("join", json!({"name": "ben"})),
        ("peers", json!({})),
        ("inbox", json!({})),
    ]
    .iter()
    .map(|(tool, arguments)| session.call(tool, arguments).to_string())
    .collect();
    let listed = Command::new("ps")
        .args([
            "-ww",
            "-o",
            "args=",
            "-p",
            &session.child().id().to_string(),
        ])
        .output()
        .unwrap();
    told.push(String::from_utf8(listed.stdout).unwrap());
    session.end_its_input_and_wait();

    told.push(session.standard_error());
    let traces = home.trace_texts();
    assert!(
        traces.iter().any(|trace| trace.contains("process.claimed")),
        "no trace of the join"
    );
    told.extend(traces);
    assert_no_text_holds_the_secret(&key.to_bytes(), &told, "a session handed its key");
}

/// The line of the doctor's report on the check.
fn line_on<'report>(report: &'report str, check: &str) -> Option<&'report str> {
    report
        .lines()
        .find(|line| line.split('\t').next() == Some(check))
}

#[test]
fn is_told_by_the_doctor_that_it_is_handed_its_key_and_shown_the_public_one_as_list_cards_shows_it()
{
    let mut home = Home::with_a_network_and_no_card("key-doctor");
    let made = home.run(&["create-card", LOCAL, "anna"]);
    assert!(made.status.success(), "{made:?}");
    let listed = String::from_utf8(home.run(&["list-cards", LOCAL]).stdout).unwrap();
    let public_key = listed.trim_end().strip_prefix("anna\t").unwrap();
    let key = handed_text_of_the_card_file(&home.root.join(CARDS_OF_LOCAL).join("anna.key"));
    home = home.with_the_key_variable_at(&key);

    let (_, report) = home.diagnosed(&[]);

    assert_eq!(
        line_on(&report, "key"),
        Some(
            format!(
                "key\tpass\ta session started here is handed its key by `ESTAFETTE_KEY`; its public key is {public_key}"
            )
            .as_str()
        )
    );
}

/// The checks of the doctor's report, in order.
fn checks_of(report: &str) -> Vec<&str> {
    report
        .lines()
        .map(|line| line.split('\t').next().unwrap())
        .collect()
}

#[test]
fn is_told_by_the_doctor_of_no_card_where_a_damaged_one_stands_and_none_can_be_written() {
    let home = Home::with_a_network_and_no_card("key-cardless");
    let cards = home.root.join(CARDS_OF_LOCAL);
    fs::create_dir_all(&cards).unwrap();
    fs::write(cards.join("ben.yaml"), "handle: [unclosed").unwrap();
    let home = home
        .with_unwritable(cards)
        .with_the_key_variable_at(&handed_text_of(&SecretKey::generate()));

    let (_, report) = home.diagnosed(&[]);

    assert_eq!(checks_of(&report), ["config", "key", "relays"], "{report}");
}

#[test]
fn is_told_by_the_doctor_with_the_words_of_join_that_it_meets_nobody_where_no_host_is_named() {
    let home = Home::with_a_network_and_no_card("key-hostless")
        .with_the_key_variable_at(&handed_text_of(&SecretKey::generate()));
    let mut session = home.start_session("session", &[]);
    session.shake_hands();
    let joined = session.call("join", &json!({"name": "anna"}));
    let said_by_join = joined["note"].as_str().unwrap();

    let (code, report) = home.diagnosed(&[]);

    assert_eq!(
        line_on(&report, "relays"),
        Some(format!("relays\tfail\t{said_by_join}").as_str())
    );
    assert_eq!(code, Some(FAILED_CHECK_CODE), "{report}");
}

#[test]
fn is_told_by_the_doctor_which_relay_does_not_answer_where_an_invitation_names_a_host() {
    let home = Home::empty("key-hosted")
        .handed(&line_of(&invitation()))
        .with_the_key_variable_at(&handed_text_of(&SecretKey::generate()));

    let (_, report) = home.diagnosed(&[]);

    assert_eq!(
        checks_of(&report),
        ["config", "key", "relays", "peers"],
        "{report}"
    );
    assert!(
        line_on(&report, "relays")
            .unwrap()
            .starts_with(&format!("relays\tfail\t{FIRST_RELAY} ")),
        "{report}"
    );
}

#[test]
fn is_told_by_the_doctor_of_no_peers_where_no_host_is_named_though_a_session_with_card_files_is_here()
 {
    let home = Home::with_a_network_and_no_card("key-alone");
    let mut ben = home.start_session("ben", &[]);
    ben.take_part_as("ben");
    let home = home.with_the_key_variable_at(&handed_text_of(&SecretKey::generate()));

    let (_, report) = home.diagnosed(&[]);

    assert_eq!(checks_of(&report), ["config", "key", "relays"], "{report}");
}

#[test]
fn has_the_doctor_fail_anything_else_than_a_key_in_the_words_of_the_start() {
    let key = handed_text_of(&SecretKey::generate());
    let (all_but_one, _) = key.split_at(key.len() - 1);
    let public_key = render_public_key(&SecretKey::generate().public());
    let home = Home::empty("key-doctor-none");
    for (case, text) in [&public_key, all_but_one, "anna", &line_of(&invitation())]
        .map(OsStr::new)
        .into_iter()
        .chain([OsStr::from_bytes(&[0xff; 64])])
        .enumerate()
    {
        let diagnosed = home
            .command(&["doctor", NO_DEBUG])
            .env(KEY_VARIABLE, text)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();

        let report = String::from_utf8(diagnosed.stdout).unwrap();
        assert_eq!(
            diagnosed.status.code(),
            Some(FAILED_CHECK_CODE),
            "text {case}"
        );
        assert_eq!(diagnosed.stderr, b"", "text {case}");
        assert_eq!(
            report,
            format!(
                "config\tpass\tno network is here yet: the first session that joins makes `local`\nkey\tfail\t{NO_KEY_REFUSAL}"
            ),
            "text {case}"
        );
    }
}

#[test]
fn has_the_doctor_say_of_relays_and_peers_what_it_says_with_card_files_where_the_variable_holds_no_key()
 {
    let home = Home::with_a_network_and_no_card("key-doctor-on");
    let mut ben = home.start_session("ben", &[]);
    ben.take_part_as("ben");
    let (_, unset) = home.diagnosed(&[]);
    let home = home.with_the_key_variable_at("anna");

    let (_, report) = home.diagnosed(&[]);

    assert_eq!(
        checks_of(&report),
        ["config", "key", "relays", "peers"],
        "{report}"
    );
    assert_eq!(
        line_on(&report, "key"),
        Some(format!("key\tfail\t{}", NO_KEY_REFUSAL.trim_end()).as_str())
    );
    for check in ["relays", "peers"] {
        assert_eq!(line_on(&report, check), line_on(&unset, check));
    }
}

/// The invitation of the tests with its host at the relay.
fn invitation_to_a_host_at(relay: &str) -> Invitation {
    let mut invitation = invitation();
    for host in &mut invitation.hosts {
        host.relay = WireRelayUrl::try_from(relay.to_owned()).unwrap();
    }
    invitation
}

#[test]
fn has_the_doctor_say_of_a_named_host_what_it_says_with_card_files_where_the_variable_holds_no_key()
{
    let never_answering = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let silent_relay = format!("https://{}/", never_answering.local_addr().unwrap());
    let home =
        Home::empty("key-none-hosted").handed(&line_of(&invitation_to_a_host_at(&silent_relay)));
    let (_, unset) = home.diagnosed(&[]);
    let home = home.with_the_key_variable_at("anna");

    let (_, report) = home.diagnosed(&[]);

    let relays = line_on(&report, "relays");
    assert_eq!(relays, line_on(&unset, "relays"));
    assert!(
        relays.is_some_and(|line| line.starts_with(&format!("relays\tfail\t{silent_relay} "))),
        "{report}"
    );
}

#[test]
fn is_told_by_the_doctor_of_its_key_and_that_it_meets_nobody_before_any_network_is_here() {
    let key = SecretKey::generate();
    let home = Home::empty("key-doctor-first").with_the_key_variable_at(&handed_text_of(&key));

    let (code, report) = home.diagnosed(&[]);

    assert_eq!(
        report,
        format!(
            "config\tpass\tno network is here yet: the first session that joins makes `local`\nkey\tpass\ta session started here is handed its key by `ESTAFETTE_KEY`; its public key is {}\nrelays\tfail\tthis network names no host, and a session that was handed its key meets others through a host. To meet them, a person joins their network by its invitation, or gives this one a host; once a host is added, every session of this network must be started again\n",
            render_public_key(&key.public())
        )
    );
    assert_eq!(code, Some(FAILED_CHECK_CODE));
    assert!(!home.networks_directory().exists());
}

#[test]
fn is_told_by_the_doctor_that_no_key_was_handed_in_where_the_variable_holds_nothing_or_blanks_and_else_what_it_says_where_it_is_not_set()
 {
    for text in NO_KEY_HANDED {
        let home = Home::with_a_network_and_no_card("key-doctor-empty");
        let (code_unset, unset) = home.diagnosed(&[]);
        let home = home.with_the_key_variable_at(text);

        let (code, report) = home.diagnosed(&[]);

        assert_eq!(line_on(&report, "key"), Some(NO_KEY_HANDED_IN), "{text:?}");
        assert_eq!(
            checks_of(&report),
            ["config", "key", "cards", "sidecars", "relays", "peers"],
            "{text:?}"
        );
        assert_eq!(
            report.replace(&format!("{NO_KEY_HANDED_IN}\n"), ""),
            unset,
            "{text:?}"
        );
        assert_eq!(code, code_unset, "{text:?}");
    }
}

#[test]
fn is_told_by_the_doctor_that_no_key_was_handed_in_before_any_network_is_here_and_fails_nothing_by_it()
 {
    for text in NO_KEY_HANDED {
        let home = Home::empty("key-doctor-first-empty").with_the_key_variable_at(text);

        let (code, report) = home.diagnosed(&[]);

        assert_eq!(
            report,
            format!(
                "config\tpass\tno network is here yet: the first session that joins makes `local`\n{NO_KEY_HANDED_IN}\n"
            ),
            "{text:?}"
        );
        assert_eq!(code, Some(0), "{text:?}");
    }
}

#[test]
fn has_its_key_told_by_the_doctor_in_no_line_no_error_and_no_trace() {
    let key = SecretKey::generate();
    let home = Home::with_a_network_and_no_card("key-doctor-told")
        .with_the_key_variable_at(&handed_text_of(&key));

    let diagnosed = home.run(&["doctor", DEBUG]);

    let report = String::from_utf8(diagnosed.stdout.clone()).unwrap();
    assert!(line_on(&report, "key").is_some(), "{report}");
    assert!(
        home.trace_texts()
            .iter()
            .any(|trace| trace.contains("process.exited")),
        "no trace of the doctor"
    );
    home.assert_nothing_holds_the_secret(&key.to_bytes(), &diagnosed, "the doctor");
}

#[test]
fn ends_no_command_that_reads_no_key() {
    let home = Home::with_a_network_and_no_card("key-others")
        .with_the_key_variable_at(&handed_text_of(&SecretKey::generate()));
    let to_nobody = ["test-send", LOCAL, "anna", "hello", NO_DEBUG];
    let unset = Home::with_a_network_and_no_card("key-others-unset");

    let shown = home.run(&["show-peers", NO_DEBUG]);
    let network_made = home.run(&["network", "create", "garden"]);
    let [sent, sent_without_a_key] = [&home, &unset].map(|home| home.run(&to_nobody));

    assert!(shown.status.success(), "{shown:?}");
    assert!(network_made.status.success(), "{network_made:?}");
    assert_eq!(sent, sent_without_a_key);
}
