//! A session handed its member's key in `ESTAFETTE_KEY`, points 1, 2, 3, 5 and 7 of the specification "A key is handed in", through the shipped binary.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixListener;

use super::handed_an_invitation::{assert_no_text_holds_the_secret, invitation, line_of};
use super::*;
use estafette::keys::render_secret_key;

const KEY_VARIABLE: &str = "ESTAFETTE_KEY";
const NAME_OPTION: &str = "--name";
/// What the start says of a variable that holds something else than a key.
const NO_KEY_REFUSAL: &str =
    "`ESTAFETTE_KEY` holds no key; 64 hexadecimal characters are wanted.\n";
/// The cards directory of the network `local`, from the home.
const CARDS_OF_LOCAL: &str = ".local/share/estafette/cards/local";
/// A process id past every one that macOS and Linux give out.
const ID_OF_NO_PROCESS: u32 = 4_194_305;
const EXECUTABLE_MODE: u32 = 0o700;

/// The key as the variable holds it, without the line end that its file has.
fn handed_text_of(key: &SecretKey) -> String {
    render_secret_key(key).trim_end().to_owned()
}

impl Home {
    /// This home with the text in the key's variable for every command from here on.
    fn with_the_key_variable_at(mut self, text: &str) -> Self {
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
}

#[test]
fn joins_under_a_name_that_has_no_card_and_makes_no_file_of_it() {
    let home = Home::with_a_network_and_no_card("key-joins")
        .with_the_key_variable_at(&handed_text_of(&SecretKey::generate()));
    let mut session = home.start_session("session", &[]);
    session.shake_hands();
    let before = home.paths();

    session.join_as("anna");

    assert_eq!(home.paths(), before);
    assert_eq!(session.standard_error(), "");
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

    assert_eq!(session.standard_error(), "");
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
    let key = fs::read_to_string(&key_file).unwrap();
    let held = File::open(&key_file).unwrap();
    held.lock().unwrap();
    fs::set_permissions(&key_file, Permissions::from_mode(CLOSED_FILE_MODE)).unwrap();
    let mut ben = home.start_session("ben", &[]);
    ben.take_part_as("ben");
    home = home.with_the_key_variable_at(key.trim_end());

    let mut anna = home.start_session("anna", &[NAME_OPTION, "anna"]);
    anna.shake_hands();

    ben.wait_until_here("anna");
    ben.delivers_to(&mut anna, "anna");
    assert_eq!(anna.standard_error(), "");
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

#[test]
fn is_a_session_with_card_files_where_the_key_variable_is_empty() {
    let home = Home::with_a_network_and_no_card("key-empty").with_the_key_variable_at("");
    let mut session = home.start_session("session", &[]);
    session.shake_hands();

    let cardless = session.call("join", &json!({"name": "anna"}));
    session.take_a_new_card_as("anna");

    assert_eq!(cardless["code"], json!("name_unknown"), "{cardless}");
    assert!(home.root.join(CARDS_OF_LOCAL).join("anna.key").exists());
}

#[test]
fn does_not_start_on_anything_else_than_a_key_and_says_so_without_what_was_there() {
    let key = handed_text_of(&SecretKey::generate());
    let (all_but_one, _) = key.split_at(key.len() - 1);
    let no_utf_8 = OsStr::from_bytes(&[0xff; 64]);
    for (case, text) in [
        " ",
        all_but_one,
        &format!("{key}0"),
        &format!("{all_but_one}g"),
        &format!(" {key}"),
        &format!("{key} "),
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
        .args(["-ww", "-o", "args=", "-p", &session.child.id().to_string()])
        .output()
        .unwrap();
    told.push(String::from_utf8(listed.stdout).unwrap());
    session.requests = None;
    let ended = session.child.wait().unwrap();

    assert!(ended.success(), "{ended}");
    told.push(session.standard_error());
    let traces = home.trace_texts();
    assert!(
        traces.iter().any(|trace| trace.contains("process.claimed")),
        "no trace of the join"
    );
    told.extend(traces);
    assert_no_text_holds_the_secret(&key.to_bytes(), &told, "a session handed its key");
}
