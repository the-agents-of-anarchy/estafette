//! The start of a session where its data directory cannot be written, decision 3 of spec/session-from-what-it-is-handed.md, through the shipped binary.

use super::handed_an_invitation::{PERMISSION_BITS, invitation, line_of};
use super::*;

/// The length of a directory name that no socket address holds the path beneath.
const SOCKET_PATH_TOO_LONG: usize = 120;
/// The mode of a directory whose owner may list it but reach nothing in it.
const UNENTERABLE_DIRECTORY_MODE: u32 = 0o600;
/// How the name of a trace's file of events ends.
const EVENTS_FILE_ENDING: &str = ".events.jsonl";
/// Every directory on the way from the home to the cards of the network `local`.
const EVERY_DIRECTORY_ON_THE_WAY_TO_THE_CARDS: [&str; 5] = [
    ".local",
    ".local/share",
    ".local/share/estafette",
    ".local/share/estafette/cards",
    ".local/share/estafette/cards/local",
];

impl Home {
    /// The data directory of the program.
    fn data_directory(&self) -> PathBuf {
        self.root.join(".local/share/estafette")
    }

    /// The directory of the cards of the network `local`.
    fn cards_directory(&self) -> PathBuf {
        self.data_directory().join("cards").join(LOCAL)
    }

    /// What is told of the cards of the network `local` where a directory on the way to them is closed.
    fn told_of_unreadable_cards(&self) -> String {
        format!(
            "the card registry at {} could not be read: Permission denied (os error 13)",
            self.cards_directory().display()
        )
    }
}

/// The error `init` answers with where the cause keeps the cards out of reach.
fn not_found_for(cause: &str) -> Value {
    json!({
        "code": "card_not_found",
        "message": format!("{cause}; open that directory to the user of this session, or give the cards another one through ESTAFETTE_CARDS_DIR")
    })
}

/// The permission bits of the directory.
fn mode_of(directory: &Path) -> u32 {
    fs::metadata(directory).unwrap().permissions().mode() & PERMISSION_BITS
}

/// The one line a session or the doctor tells of the trace it does without, of which the system would not make this directory.
fn told_of_no_trace_at(unmade: &Path) -> String {
    format!(
        "no debug trace is written: cannot create the trace directory {}: Permission denied (os error 13); once that is put right, the next start writes one\n",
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
        &["show-peers"][..],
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

/// Refuses the commands that do without a trace where the disk cannot take one, as the bridge is refused, once the change made a directory of the trace unsafe.
#[track_caller]
fn assert_refused_for_an_unsafe_trace_directory(
    unsafe_directory: &str,
    change: impl Fn(&Path),
    found: &str,
) {
    let home = Home::empty("unsafe-trace");
    home.create_network_told_by_its_card(LOCAL);
    let traces = home.data_directory().join("traces");
    let refused_directory = home.data_directory().join(unsafe_directory);
    change(&refused_directory);
    let refused_directory = refused_directory.components().collect::<PathBuf>();

    for command in ["mcp", "doctor"] {
        let refused = home.run(&[command]);

        assert_eq!(
            refused.status.code(),
            Some(FAILURE_CODE),
            "{command}: {refused:?}"
        );
        assert!(refused.stdout.is_empty(), "{command}: {refused:?}");
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            format!(
                "cannot create the trace directory {path}: {path} already exists and is {found}; it must be a directory of yours with no access for group or other; run with --no-debug to write no trace\n",
                path = refused_directory.display()
            ),
            "{command}"
        );
    }
    assert!(
        fs::read_dir(traces).map_or(true, |mut files| files.next().is_none()),
        "a trace was written"
    );
}

#[test]
fn is_refused_a_trace_directory_that_is_not_private_as_the_bridge_is_decision_3() {
    let loosen = |directory: &Path| {
        fs::create_dir_all(directory).unwrap();
        fs::set_permissions(directory, Permissions::from_mode(LOOSE_DIRECTORY_MODE)).unwrap();
    };
    let loose = "mode 0755, which grants access to group or other";
    assert_refused_for_an_unsafe_trace_directory("traces", loosen, loose);
    assert_refused_for_an_unsafe_trace_directory("", loosen, loose);
    assert_refused_for_an_unsafe_trace_directory(
        "traces",
        |directory| {
            let elsewhere = directory.with_file_name("elsewhere");
            fs::create_dir(&elsewhere).unwrap();
            std::os::unix::fs::symlink(elsewhere, directory).unwrap();
        },
        "a symbolic link",
    );
    assert_refused_for_an_unsafe_trace_directory(
        "traces",
        |path| fs::write(path, "").unwrap(),
        "not a directory",
    );
}

/// Each check of the doctor's report with its verdict, in order.
fn verdicts_of(diagnosed: &Output) -> Vec<(&str, &str)> {
    std::str::from_utf8(&diagnosed.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            let mut columns = line.split('\t');
            (columns.next().unwrap(), columns.next().unwrap())
        })
        .collect()
}

/// Requires that the doctor judged the network's file right, said that no card can be made in the data directory and why, and went on to the last check.
fn assert_judged_to_the_end_without_cards(diagnosed: &Output, data: &Path) {
    let report = String::from_utf8(diagnosed.stdout.clone()).unwrap();
    let verdicts = verdicts_of(diagnosed);
    assert_eq!(
        verdicts[..3],
        [("config", "pass"), ("cards", "fail"), ("sidecars", "pass")],
        "{report}"
    );
    assert!(
        report.contains(&format!(
            "\ncards\tfail\tno card can be made here, since the data directory cannot stand: cannot create {}: Permission denied (os error 13); ESTAFETTE_CARDS_DIR gives the cards another directory\n",
            data.display()
        )),
        "{report}"
    );
    assert_eq!(verdicts.last().unwrap().0, "peers", "{report}");
}

#[test]
fn has_the_doctor_judge_the_rest_without_a_data_directory_decision_7() {
    let home = Home::empty("no-data-doctor");
    let made = home.run(&["network", "create", LOCAL]);
    assert!(made.status.success(), "{made:?}");
    let data = home.data_directory();
    fs::remove_dir(&data).unwrap();
    let home = home.with_unwritable(data.parent().unwrap().to_path_buf());

    for (flag, told) in [
        (NO_DEBUG, String::new()),
        (DEBUG, told_of_no_trace_at(&data)),
    ] {
        let diagnosed = home.run(&["doctor", flag]);

        assert_judged_to_the_end_without_cards(&diagnosed, &data);
        assert_eq!(String::from_utf8(diagnosed.stderr).unwrap(), told);
    }
}

#[test]
fn has_the_doctor_judge_the_rest_where_its_user_may_not_enter_the_home_decision_7() {
    let home = Home::empty("closed-home-doctor");
    let closed = home.root.join("home");
    let home = home.with_closed(closed.clone());
    let mut home = home.handed(&line_of(&invitation()));
    home.variables
        .push(("HOME", closed.to_str().unwrap().to_owned()));

    let diagnosed = home.run(&["doctor", DEBUG]);

    assert_judged_to_the_end_without_cards(&diagnosed, &closed.join(".local/share/estafette"));
    let told = String::from_utf8(diagnosed.stderr).unwrap();
    assert!(
        told.starts_with("no debug trace is written: cannot create the trace directory "),
        "{told}"
    );
    assert!(
        told.contains(
            "\nnetwork handed is held in memory alone, since its file cannot be written: "
        ),
        "{told}"
    );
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
                data.display()
            )
        }),
        "{refused}"
    );
}

#[test]
fn answers_alike_wherever_its_way_to_the_cards_is_closed_and_names_the_directory_decision_3() {
    for (closed, mode) in EVERY_DIRECTORY_ON_THE_WAY_TO_THE_CARDS
        .into_iter()
        .flat_map(|closed| {
            [CLOSED_DIRECTORY_MODE, UNENTERABLE_DIRECTORY_MODE].map(|mode| (closed, mode))
        })
    {
        let state = format!("{closed} at {mode:04o}");
        let home = Home::empty("closed-cards");
        home.create_network_told_by_its_card(LOCAL);
        let directory = home.root.join(closed);
        let home = home.with_mode(directory, mode);
        let mut session = home.start_session("session", &[]);
        session.shake_hands();

        let listed = session.listed_cards();
        let refused = session.call("init", &json!({"card": LOCAL}));

        let cause = home.told_of_unreadable_cards();
        assert_eq!(listed, Vec::<String>::new(), "{state}");
        assert_eq!(refused["error"], not_found_for(&cause), "{state}");
        assert_eq!(
            session.standard_error(),
            format!("list_cards answered no card: {cause}\n"),
            "{state}"
        );
    }
}

/// The events of the one trace that stands in the data directory, in order.
fn traced_events(data: &Path) -> Vec<Value> {
    fs::read_dir(data.join("traces"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().ends_with(EVENTS_FILE_ENDING))
        .flat_map(|path| {
            fs::read_to_string(path)
                .unwrap()
                .split_inclusive('\n')
                .filter(|line| line.ends_with('\n'))
                .map(|line| serde_json::from_str(line).unwrap())
                .collect::<Vec<Value>>()
        })
        .collect()
}

#[test]
fn traces_no_error_code_where_it_answered_no_card_decision_3() {
    let home = Home::empty("closed-trace");
    home.create_network_told_by_its_card(LOCAL);
    let cards = home.cards_directory();
    let home = home.with_closed(cards);
    let data = home.data_directory();
    let mut session = home.start_session("session", &[DEBUG]);
    session.shake_hands();

    session.call_until("list_cards", "answered call in the trace", |_answer| {
        traced_events(&data)
            .iter()
            .any(|event| event["event"] == json!("tool.answered"))
    });

    let told: Vec<Value> = traced_events(&data)
        .into_iter()
        .filter(|event| {
            event["event"]
                .as_str()
                .is_some_and(|name| name.starts_with("tool."))
        })
        .take(2)
        .collect();
    assert_eq!(
        told[0]["event"],
        json!("tool.list_cards_registry_unreadable"),
        "{told:?}"
    );
    assert_eq!(told[0].get("code"), None, "{told:?}");
    assert_eq!(told[1]["tool"], json!("list_cards"), "{told:?}");
    assert_eq!(told[1]["outcome"], json!("ok"), "{told:?}");
}

#[test]
fn lists_the_card_it_makes_once_the_disk_can_be_written_and_leaves_its_directory_private_decision_3()
 {
    for (tag, closing) in [
        ("later-unwritable", UNWRITABLE_DIRECTORY_MODE),
        ("later-closed", CLOSED_DIRECTORY_MODE),
    ] {
        let home = Home::empty(tag);
        let made = home.run(&["network", "create", LOCAL]);
        assert!(made.status.success(), "{made:?}");
        let data = home.data_directory();
        fs::remove_dir(&data).unwrap();
        let parent = data.parent().unwrap().to_path_buf();
        let home = home.with_mode(parent.clone(), closing);
        let mut session = home.start_session("session", &[]);
        session.shake_hands();
        assert_eq!(session.listed_cards(), Vec::<String>::new());
        fs::set_permissions(&parent, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();

        let made = session.call("create_card", &json!({"card": "ada", "handle": "ada"}));

        assert_eq!(made["ok"], json!(true), "{made}");
        assert_eq!(session.listed_cards(), ["ada"], "{tag}");
        assert_eq!(mode_of(&data), PRIVATE_DIRECTORY_MODE, "{tag}");
        let listed_later = home.run(&["list-cards", LOCAL]);
        assert!(listed_later.status.success(), "{tag}: {listed_later:?}");
    }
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
        &["show-peers", NO_DEBUG][..],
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
fn is_told_of_the_variable_that_shortens_a_socket_path_too_long_for_the_system_decision_3() {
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
