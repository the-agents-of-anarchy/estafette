//! The start of a session where its data directory cannot be written, decision 3 of spec/session-from-what-it-is-handed.md, through the shipped binary.

use super::*;

/// The length of a directory name that no socket address holds the path beneath.
const SOCKET_PATH_TOO_LONG: usize = 120;

impl Home {
    /// The data directory of the program.
    fn data_directory(&self) -> PathBuf {
        self.root.join(".local/share/estafette")
    }
}

/// The one line a session tells of the trace it does without, of which the system would not make this directory.
fn told_of_no_trace_at(unmade: &Path) -> String {
    format!(
        "this session writes no debug trace: cannot create the trace directory {}: Permission denied (os error 13); once that is put right, the next session writes one\n",
        unmade.display()
    )
}

#[test]
fn runs_without_its_debug_trace_and_says_so_in_one_line_decision_3() {
    let home = Home::empty("no-trace");
    home.create_network_told_by_its_card(LOCAL);
    let data = home.data_directory();
    let home = home.with_unwritable(data);
    let mut session = home.start_session("session", &[DEBUG]);

    session.shake_hands();

    assert_eq!(session.listed_cards(), [LOCAL]);
    assert_eq!(
        session.standard_error(),
        told_of_no_trace_at(&home.data_directory().join("traces"))
    );
}

#[test]
fn has_every_other_command_end_without_its_debug_trace_as_before_decision_3() {
    let home = Home::empty("no-trace-others");
    home.create_network_told_by_its_card(LOCAL);
    let data = home.data_directory();
    let traces = data.join("traces");
    let home = home.with_unwritable(data);

    for arguments in [
        &["doctor"][..],
        &["show-peers"],
        &["tail", LOCAL],
        &["test-send", LOCAL, LOCAL, "hello"],
    ] {
        let refused = home.run(arguments);

        assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            format!(
                "cannot create the trace directory {}: Permission denied (os error 13); run with --no-debug to write no trace\n",
                traces.display()
            )
        );
    }
}

#[test]
fn starts_without_a_data_directory_and_has_create_card_name_the_cause_decision_3() {
    let home = Home::empty("no-data");
    let made = home.run(&["network", "create", LOCAL]);
    assert!(made.status.success(), "{made:?}");
    let data = home.data_directory();
    fs::remove_dir(&data).unwrap();
    let home = home.with_unwritable(data.parent().unwrap().to_path_buf());
    let mut session = home.start_session("session", &[]);

    session.shake_hands();
    let listed = session.listed_cards();
    let refused = session.call("create_card", &json!({"card": "ada", "handle": "ada"}));

    assert_eq!(listed, Vec::<String>::new());
    assert_eq!(session.standard_error(), "");
    assert_eq!(
        refused["error"],
        json!({
            "code": "card_not_created",
            "message": format!(
                "cannot create {}: Permission denied (os error 13)",
                data.join("cards").join(LOCAL).display()
            )
        }),
        "{refused}"
    );
}

#[test]
fn makes_cards_in_a_cards_directory_that_can_be_written_with_no_data_directory_decision_3() {
    let home = Home::empty("cards-apart");
    let made = home.run(&["network", "create", LOCAL]);
    assert!(made.status.success(), "{made:?}");
    let data = home.data_directory();
    fs::remove_dir(&data).unwrap();
    let home = home.with_unwritable(data.parent().unwrap().to_path_buf());
    let cards = home.root.join("cards");
    let mut session =
        home.start_session("session", &[DEBUG, "--cards-dir", cards.to_str().unwrap()]);

    session.shake_hands();
    let made = session.call("create_card", &json!({"card": LOCAL, "handle": LOCAL}));

    assert_eq!(made["result"]["handle"], json!(LOCAL), "{made}");
    assert_eq!(session.listed_cards(), [LOCAL]);
    assert_eq!(
        session.call("init", &json!({"card": LOCAL}))["ok"],
        json!(true)
    );
    assert_eq!(session.standard_error(), told_of_no_trace_at(&data));
}

#[test]
fn has_every_other_command_end_without_a_data_directory_as_before_decision_3() {
    let home = Home::empty("no-data-others");
    let made = home.run(&["network", "create", LOCAL]);
    assert!(made.status.success(), "{made:?}");
    let data = home.data_directory();
    fs::remove_dir(&data).unwrap();
    let home = home.with_unwritable(data.parent().unwrap().to_path_buf());

    for arguments in [
        &["doctor", NO_DEBUG][..],
        &["show-peers", NO_DEBUG],
        &["tail", LOCAL, NO_DEBUG],
        &["test-send", LOCAL, LOCAL, "hello", NO_DEBUG],
        &["list-cards", LOCAL],
        &["create-card", LOCAL, LOCAL, LOCAL],
        &["network", "create", "garden"],
    ] {
        let refused = home.run(arguments);

        assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            format!(
                "cannot create {}: Permission denied (os error 13)\n",
                data.display()
            ),
            "{arguments:?}"
        );
    }
}

#[test]
fn ends_as_before_where_the_runtime_directory_cannot_be_made_decision_3() {
    let home = Home::empty("no-runtime");
    home.create_network_told_by_its_card(LOCAL);
    let unwritable = home.root.join("runtime");
    let home = home.with_unwritable(unwritable.clone());

    let refused = home
        .command(&["mcp", NO_DEBUG])
        .env("XDG_RUNTIME_DIR", &unwritable)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
    let told = String::from_utf8(refused.stderr).unwrap();
    assert!(
        told.starts_with(&format!(
            "cannot create {}/estafette-",
            unwritable.display()
        )),
        "{told}"
    );
    assert!(
        told.ends_with(
            ": Permission denied (os error 13); give the runtime directory another place through XDG_RUNTIME_DIR\n"
        ),
        "{told}"
    );
}

#[test]
fn ends_as_before_where_the_data_directory_is_open_to_others_decision_3() {
    let home = Home::empty("loose-data");
    home.create_network_told_by_its_card(LOCAL);
    let data = home.data_directory();
    fs::set_permissions(&data, Permissions::from_mode(LOOSE_DIRECTORY_MODE)).unwrap();

    let refused = home.run(&["mcp", NO_DEBUG]);

    assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
    let told = String::from_utf8(refused.stderr).unwrap();
    assert!(
        told.starts_with(&format!("cannot create {}: ", data.display())),
        "{told}"
    );
}

#[test]
fn is_told_of_the_variable_that_shortens_a_socket_path_too_long_for_the_system() {
    let home = Home::empty("long-runtime");
    home.create_network_told_by_its_card(LOCAL);
    let runtime = home.root.join("r".repeat(SOCKET_PATH_TOO_LONG));

    let refused = home
        .command(&["mcp", NO_DEBUG])
        .env("XDG_RUNTIME_DIR", &runtime)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
    let told = String::from_utf8(refused.stderr).unwrap();
    assert!(
        told.starts_with(&format!("cannot listen on {}/", runtime.display())),
        "{told}"
    );
    assert!(
        told.ends_with("; give the runtime directory a shorter path through XDG_RUNTIME_DIR\n"),
        "{told}"
    );
}
