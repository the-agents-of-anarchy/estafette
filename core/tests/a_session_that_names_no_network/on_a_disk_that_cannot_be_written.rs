//! The start of a session where its data directory cannot be written, decision 3 of spec/session-from-what-it-is-handed.md, through the shipped binary.

use std::os::unix::fs::DirBuilderExt;

use super::handed_an_invitation::{PERMISSION_BITS, invitation, line_of};
use super::*;

/// The length of a directory name that no socket address holds the path beneath.
const SOCKET_PATH_TOO_LONG: usize = 120;
/// The mode of a directory whose owner may list it but reach nothing in it.
const UNENTERABLE_DIRECTORY_MODE: u32 = 0o600;
/// How the name of a trace's file of events ends.
const EVENTS_FILE_ENDING: &str = ".events.jsonl";
/// What a session or a doctor given `--cards-dir` says a person does to have cards elsewhere.
const THE_CARDS_ELSEWHERE_BY_THE_FLAG: &str = " give the cards another directory through `--cards-dir`, or through ESTAFETTE_CARDS_DIR where a session is started without that option";
/// What `init` says of a name that no card has, where cards can be made.
const NO_CARD_OF_THAT_NAME: &str = "No card with that name here. `list_cards` shows the cards there are; to make one, call `create_card`.";
/// Every directory on the way from the home to the cards of the network `local`.
const EVERY_DIRECTORY_ON_THE_WAY_TO_THE_CARDS: [&str; 5] = [
    ".local",
    ".local/share",
    DEFAULT_DATA,
    DEFAULT_CARDS,
    DEFAULT_CARDS_OF_LOCAL,
];
/// The data directory, from the home.
const DEFAULT_DATA: &str = ".local/share/estafette";
/// The variable that names the directory the data directory stands in.
const DATA_HOME: &str = "XDG_DATA_HOME";
/// The directory of the cards of every network, from the home.
const DEFAULT_CARDS: &str = ".local/share/estafette/cards";
/// The cards directory of the network `local`, from the home.
const DEFAULT_CARDS_OF_LOCAL: &str = ".local/share/estafette/cards/local";
/// The cards directory of a home whose cards stand apart from its data, from the home.
const CARDS_APART: &str = "apart/cards";

impl Home {
    /// The data directory of the program.
    fn data_directory(&self) -> PathBuf {
        self.root.join(DEFAULT_DATA)
    }

    /// The directory of the cards of the network `local`.
    fn cards_directory(&self) -> PathBuf {
        self.root.join(DEFAULT_CARDS_OF_LOCAL)
    }
}

/// What is told of a cards directory that is closed, or stands beneath one that is.
fn told_of_unreadable(cards: &Path) -> String {
    format!(
        "the card registry at {} could not be read: Permission denied (os error 13)",
        cards.display()
    )
}

/// The directory that keeps the cards away.
enum InTheWay {
    /// One above the cards that the user may not enter.
    Closed(PathBuf),
    /// One above the cards that the user may enter and not write in.
    Unwritable(PathBuf),
    /// The one the cause names.
    TheOneNamed,
}

/// What a person does about cards kept away, by the directory in the way.
fn act_for(in_the_way: &InTheWay) -> String {
    let act = match in_the_way {
        InTheWay::Closed(closed) => {
            format!("open {} to the user of this session", closed.display())
        }
        InTheWay::Unwritable(unwritable) => format!(
            "let the user of this session write in {}",
            unwritable.display()
        ),
        InTheWay::TheOneNamed => {
            "make that directory if it is missing, and open it to the user of this session alone"
                .to_owned()
        }
    };
    format!("{act}; or give the cards another directory through ESTAFETTE_CARDS_DIR")
}

/// The error `init` answers with where the cause keeps the cards out of reach.
fn not_found_for(cause: &str, in_the_way: &InTheWay) -> Value {
    json!({
        "code": "card_not_found",
        "message": format!("{cause}; {}", act_for(in_the_way))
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
    act: impl Fn(&Path) -> String,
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
                "cannot create the trace directory {path}: {path} already exists and is {found}; it must be a directory of yours with no access for group or other{act}\n",
                path = refused_directory.display(),
                act = act(&refused_directory)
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
    let close_it = |directory: &Path| format!(": run `chmod 700 '{}'`", directory.display());
    let do_without = |_: &Path| "; run with --no-debug to write no trace".to_owned();
    assert_refused_for_an_unsafe_trace_directory("traces", loosen, loose, close_it);
    assert_refused_for_an_unsafe_trace_directory("", loosen, loose, close_it);
    assert_refused_for_an_unsafe_trace_directory(
        "traces",
        |directory| {
            let elsewhere = directory.with_file_name("elsewhere");
            fs::create_dir(&elsewhere).unwrap();
            std::os::unix::fs::symlink(elsewhere, directory).unwrap();
        },
        "a symbolic link",
        do_without,
    );
    assert_refused_for_an_unsafe_trace_directory(
        "traces",
        |path| fs::write(path, "").unwrap(),
        "not a directory",
        do_without,
    );
}

#[test]
fn is_refused_a_data_directory_that_others_can_enter_with_the_command_that_ends_the_refusal() {
    for arguments in [
        &["mcp"][..],
        &["mcp", NO_DEBUG],
        &["doctor"],
        &["doctor", NO_DEBUG],
        &["show-peers"],
        &["show-peers", NO_DEBUG],
    ] {
        let home = Home::empty("ana's data");
        let data = home.data_directory();
        fs::create_dir_all(&data).unwrap();
        fs::set_permissions(&data, Permissions::from_mode(LOOSE_DIRECTORY_MODE)).unwrap();

        let refused = home.run(arguments);

        let told = first_line_told(&refused);
        assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
        assert!(!told.contains(NO_DEBUG), "{arguments:?}: {told}");
        run_the_chmod_in(&told);
        let made = home.run(&["network", "create", LOCAL]);
        assert!(made.status.success(), "{arguments:?}: {made:?}");
    }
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
            "\ncards\tfail\tno card can be made here: cannot create {}: Permission denied (os error 13); give the cards another directory through ESTAFETTE_CARDS_DIR\n",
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
    let above = data.parent().unwrap().to_path_buf();
    let home = home.with_unwritable(above.clone());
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
                "cannot create {}: Permission denied (os error 13); {}",
                data.display(),
                act_for(&InTheWay::Unwritable(above))
            )
        }),
        "{refused}"
    );
}

#[test]
fn answers_alike_wherever_its_way_to_the_cards_is_closed_until_the_directory_it_names_is_open_decision_3()
 {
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
        let home = home.with_mode(directory.clone(), mode);
        let mut session = home.start_session("session", &[]);
        session.shake_hands();

        let listed = session.listed_cards();
        let refused = session.call("init", &json!({"card": LOCAL}));
        fs::set_permissions(&directory, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();
        let claimed = session.call("init", &json!({"card": LOCAL}));

        let cards = home.cards_directory();
        let cause = told_of_unreadable(&cards);
        let in_the_way = if directory == cards {
            InTheWay::TheOneNamed
        } else {
            InTheWay::Closed(directory)
        };
        assert_eq!(listed, Vec::<String>::new(), "{state}");
        assert_eq!(
            refused["error"],
            not_found_for(&cause, &in_the_way),
            "{state}"
        );
        assert_eq!(claimed["ok"], json!(true), "{state}: {claimed}");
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

/// Where the cards of a home stand, and at which mode one directory on the way to them stands.
struct CardsState {
    /// The deepest directory that stands, from the home, and whether a card stands in it, which only the cards directory of `local` holds.
    standing: &'static str,
    holds_a_card: bool,
    kept_from_its_user: &'static str,
    mode: u32,
    /// The value of `ESTAFETTE_CARDS_DIR`, from the home, where the cards have a directory of their own.
    cards_of_their_own: Option<&'static str>,
}

impl CardsState {
    /// The cards of `local` with one card among them, a directory on the way to them at the mode.
    const fn holding_a_card(kept_from_its_user: &'static str, mode: u32) -> Self {
        Self {
            standing: DEFAULT_CARDS_OF_LOCAL,
            holds_a_card: true,
            kept_from_its_user,
            mode,
            cards_of_their_own: None,
        }
    }

    /// No card, the way to the cards ending in a directory at the mode.
    const fn ending_in(standing: &'static str, mode: u32) -> Self {
        Self {
            standing,
            holds_a_card: false,
            kept_from_its_user: standing,
            mode,
            cards_of_their_own: None,
        }
    }

    /// No card, in a cards directory of its own beneath the directory at the mode.
    const fn apart_beneath(standing: &'static str, mode: u32) -> Self {
        Self {
            cards_of_their_own: Some(CARDS_APART),
            ..Self::ending_in(standing, mode)
        }
    }

    /// A home in this state.
    fn home(&self, tag: &str) -> Home {
        let mut home = Home::empty(tag);
        if self.holds_a_card {
            home.create_network_told_by_its_card(LOCAL);
        } else {
            let made = home.run(&["network", "create", LOCAL]);
            assert!(made.status.success(), "{made:?}");
        }
        if let Some(cards) = self.cards_of_their_own {
            let cards = home.root.join(cards).to_str().unwrap().to_owned();
            home.variables.push(("ESTAFETTE_CARDS_DIR", cards));
        }
        let last_standing = home.root.join(self.standing);
        let data = home.data_directory();
        for left_out in data
            .ancestors()
            .take_while(|path| path.starts_with(&last_standing) && *path != last_standing)
        {
            fs::remove_dir(left_out).unwrap();
        }
        let mut made = home.root.clone();
        for name in Path::new(self.standing) {
            made.push(name);
            if !made.exists() {
                fs::DirBuilder::new()
                    .mode(PRIVATE_DIRECTORY_MODE)
                    .create(&made)
                    .unwrap();
            }
        }
        let kept = home.root.join(self.kept_from_its_user);
        home.with_mode(kept, self.mode)
    }

    /// Whether a card stands that a session can list and claim, though the disk takes no other.
    fn leaves_its_card_to_be_taken(&self) -> bool {
        self.holds_a_card && [UNWRITABLE_DIRECTORY_MODE, LOOSE_DIRECTORY_MODE].contains(&self.mode)
    }

    /// The cards directory of `local` in a home of this state.
    fn cards_directory_of(&self, home: &Home) -> PathBuf {
        home.root
            .join(self.cards_of_their_own.unwrap_or(DEFAULT_CARDS))
            .join(LOCAL)
    }

    /// The directory in the way of the one named.
    fn in_the_way_of(&self, named: &Path, home: &Home) -> InTheWay {
        let kept = home.root.join(self.kept_from_its_user);
        if named == kept || !named.starts_with(&kept) {
            return InTheWay::TheOneNamed;
        }
        match self.mode {
            CLOSED_DIRECTORY_MODE | UNENTERABLE_DIRECTORY_MODE => InTheWay::Closed(kept),
            UNWRITABLE_DIRECTORY_MODE => InTheWay::Unwritable(kept),
            _ => InTheWay::TheOneNamed,
        }
    }

    /// The state in words, for a failing assertion.
    fn told(&self) -> String {
        format!(
            "{} at {:04o}, a card: {}, apart: {:?}",
            self.kept_from_its_user, self.mode, self.holds_a_card, self.cards_of_their_own
        )
    }
}

/// Every state of the directories in which no card can be made.
fn every_state_that_takes_no_card() -> Vec<CardsState> {
    let closed_with_a_card = EVERY_DIRECTORY_ON_THE_WAY_TO_THE_CARDS
        .into_iter()
        .flat_map(|closed| {
            [CLOSED_DIRECTORY_MODE, UNENTERABLE_DIRECTORY_MODE]
                .map(|mode| CardsState::holding_a_card(closed, mode))
        });
    let ending = EVERY_DIRECTORY_ON_THE_WAY_TO_THE_CARDS
        .into_iter()
        .flat_map(|last| {
            [
                CLOSED_DIRECTORY_MODE,
                UNENTERABLE_DIRECTORY_MODE,
                UNWRITABLE_DIRECTORY_MODE,
            ]
            .map(|mode| CardsState::ending_in(last, mode))
        });
    let apart = ["apart", CARDS_APART, "apart/cards/local"]
        .into_iter()
        .flat_map(|last| {
            [CLOSED_DIRECTORY_MODE, UNWRITABLE_DIRECTORY_MODE]
                .map(|mode| CardsState::apart_beneath(last, mode))
        });
    let of_the_cards_directory_alone = [
        CardsState::holding_a_card(DEFAULT_CARDS_OF_LOCAL, UNWRITABLE_DIRECTORY_MODE),
        CardsState::holding_a_card(DEFAULT_CARDS_OF_LOCAL, UNLISTABLE_MODE),
        CardsState::holding_a_card(DEFAULT_CARDS_OF_LOCAL, LOOSE_DIRECTORY_MODE),
        CardsState::ending_in(DEFAULT_CARDS_OF_LOCAL, UNLISTABLE_MODE),
        CardsState::apart_beneath("apart/cards/local", LOOSE_DIRECTORY_MODE),
    ];
    closed_with_a_card
        .chain(ending)
        .chain(apart)
        .chain(of_the_cards_directory_alone)
        .collect()
}

/// The doctor's report in each home, asked in all of them at once.
fn diagnosed_at_once(homes: &[Home]) -> Vec<Output> {
    let mut reports: Vec<Option<Output>> = homes.iter().map(|_undiagnosed| None).collect();
    std::thread::scope(|scope| {
        for (home, report) in homes.iter().zip(&mut reports) {
            scope.spawn(|| *report = Some(home.run(&["doctor", NO_DEBUG])));
        }
    });
    reports.into_iter().map(Option::unwrap).collect()
}

/// The report's line of the check.
fn line_of_check<'report>(diagnosed: &'report Output, check: &str) -> &'report str {
    std::str::from_utf8(&diagnosed.stdout)
        .unwrap()
        .lines()
        .find(|line| line.split('\t').next() == Some(check))
        .unwrap()
}

#[test]
fn has_the_doctor_say_what_create_card_says_only_where_no_card_can_be_had_decision_7() {
    let states = every_state_that_takes_no_card();
    let homes: Vec<Home> = states.iter().map(|state| state.home("no-card")).collect();

    let reports = diagnosed_at_once(&homes);

    let disagreements: Vec<String> = states
        .iter()
        .zip(&homes)
        .zip(&reports)
        .filter_map(|((state, home), report)| {
            let line = line_of_check(report, "cards");
            let mut session = home.start_session("session", &[]);
            session.shake_hands();
            let refused = session.call("create_card", &json!({"card": "zed", "handle": "zed"}));
            let why = refused["error"]["message"].as_str().unwrap();
            let data = home.data_directory();
            let named = [data, state.cards_directory_of(home)]
                .into_iter()
                .find(|directory| why.contains(&format!(" {}: ", directory.display())))
                .unwrap();
            let act = format!("; {}", act_for(&state.in_the_way_of(&named, home)));
            let cause = why.strip_suffix(&act).unwrap_or(why);
            let names_a_chmod = why.contains(": run `chmod 700 '");
            let expected = if state.leaves_its_card_to_be_taken() {
                "cards\tpass\tcards valid: 1".to_owned()
            } else {
                let or = if names_a_chmod { "or " } else { "" };
                format!("cards\tfail\tno card can be made here: {cause}; {or}give the cards another directory through ESTAFETTE_CARDS_DIR")
            };
            let says_what_to_do = cause != why || names_a_chmod;
            let agreed = line == expected && says_what_to_do;
            (!agreed).then(|| format!("{}\n  doctor: {line}\n  create_card: {refused}", state.told()))
        })
        .collect();

    assert!(disagreements.is_empty(), "{}", disagreements.join("\n"));
}

#[test]
fn given_a_cards_directory_by_the_flag_is_told_of_the_flag_in_place_of_the_variable_it_overrides_told_at_a_refusal_decision_6()
 {
    let home = Home::empty("flagged-cards");
    home.run(&["network", "create", LOCAL]);
    let closed = home.root.join("closed");
    let cards = closed.join("cards");
    let flag = ["--cards-dir", cards.to_str().unwrap()];
    let home = home.with_closed(closed);
    let mut session = home.start_session("session", &flag);
    session.shake_hands();

    let refused_claim = session.call("init", &json!({"card": "ada"}));
    let refused_card = session.call("create_card", &json!({"card": "ada", "handle": "ada"}));
    let diagnosed = home.run(&["doctor", NO_DEBUG, flag[0], flag[1]]);

    for told in [
        refused_claim["error"]["message"].as_str().unwrap(),
        refused_card["error"]["message"].as_str().unwrap(),
        line_of_check(&diagnosed, "cards"),
    ] {
        assert!(told.ends_with(THE_CARDS_ELSEWHERE_BY_THE_FLAG), "{told}");
    }
    let elsewhere = home.root.join("elsewhere");
    let mut session = home.start_session("again", &[flag[0], elsewhere.to_str().unwrap()]);
    session.take_part_as("ada");
}

#[test]
fn makes_the_card_once_the_unwritable_directory_that_create_card_names_lets_it_write_told_at_a_refusal_decision_7()
 {
    for mode in [UNWRITABLE_DIRECTORY_MODE, 0o555] {
        let state = CardsState::apart_beneath("apart", mode);
        let home = state.home("open-above");
        let mut session = home.start_session("session", &[]);
        session.shake_hands();
        let refused = session.call("create_card", &json!({"card": "ada", "handle": "ada"}));
        let named = home.root.join("apart");
        let told = refused["error"]["message"].as_str().unwrap();
        assert!(
            told.contains(&format!(
                "; let the user of this session write in {};",
                named.display()
            )),
            "{told}"
        );

        let opened = Command::new("/bin/chmod")
            .args([Path::new("u+w"), &named])
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();

        assert!(opened.status.success(), "{opened:?}");
        session.take_a_new_card_as("ada");
    }
}

/// States of the directories in which a card can be made.
fn states_that_take_a_card() -> Vec<CardsState> {
    vec![
        CardsState::ending_in(DEFAULT_DATA, PRIVATE_DIRECTORY_MODE),
        CardsState::ending_in(DEFAULT_CARDS, PRIVATE_DIRECTORY_MODE),
        CardsState::ending_in(DEFAULT_CARDS, UNLISTABLE_MODE),
        CardsState::ending_in(DEFAULT_CARDS_OF_LOCAL, PRIVATE_DIRECTORY_MODE),
        CardsState::holding_a_card(DEFAULT_CARDS_OF_LOCAL, PRIVATE_DIRECTORY_MODE),
        CardsState::holding_a_card(DEFAULT_CARDS, UNWRITABLE_DIRECTORY_MODE),
        CardsState::holding_a_card(DEFAULT_DATA, UNWRITABLE_DIRECTORY_MODE),
        CardsState::apart_beneath(DEFAULT_DATA, UNWRITABLE_DIRECTORY_MODE),
        CardsState::apart_beneath("apart", PRIVATE_DIRECTORY_MODE),
    ]
}

/// Every path under the home, from the home, once the directories kept from its user are open to it.
fn paths_once_open(home: &Home) -> Vec<PathBuf> {
    for kept in &home.unwritable {
        fs::set_permissions(kept, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();
    }
    home.paths()
        .iter()
        .map(|path| path.strip_prefix(&home.root).unwrap().to_path_buf())
        .collect()
}

#[test]
fn has_init_name_the_directory_that_keeps_a_card_from_being_found_or_made_decision_3() {
    let disagreements: Vec<String> = every_state_that_takes_no_card()
        .iter()
        .flat_map(|state| {
            let home = state.home("no-init");
            let mut session = home.start_session("session", &[]);
            session.shake_hands();
            let unmade = session.call("create_card", &json!({"card": "zed", "handle": "zed"}));
            let expected = match state.mode {
                LOOSE_DIRECTORY_MODE => {
                    json!({"code": "card_not_found", "message": NO_CARD_OF_THAT_NAME})
                }
                UNWRITABLE_DIRECTORY_MODE => {
                    json!({"code": "card_not_found", "message": unmade["error"]["message"]})
                }
                _ => {
                    let cards = state.cards_directory_of(&home);
                    not_found_for(
                        &told_of_unreadable(&cards),
                        &state.in_the_way_of(&cards, &home),
                    )
                }
            };
            ["zed", "No Handle"]
                .into_iter()
                .filter_map(|name| {
                    let refused = session.call("init", &json!({"card": name}));
                    (refused["error"] != expected)
                        .then(|| format!("{}, init {name}\n  {}", state.told(), refused["error"]))
                })
                .collect::<Vec<String>>()
        })
        .collect();

    assert!(disagreements.is_empty(), "{}", disagreements.join("\n"));
}

#[test]
fn has_init_name_a_missing_directory_that_can_be_made_by_hand_decision_3() {
    let home = Home::empty("made-by-hand");
    home.run(&["network", "create", LOCAL]);
    let above = home.root.join(DEFAULT_CARDS);
    fs::create_dir(&above).unwrap();
    let missing = home.cards_directory();
    let home = home.with_unwritable(above.clone());
    let mut session = home.start_session("session", &[]);
    session.shake_hands();

    let refused = session.call("init", &json!({"card": "zed"}));
    fs::set_permissions(&above, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();
    fs::DirBuilder::new()
        .mode(PRIVATE_DIRECTORY_MODE)
        .create(&missing)
        .unwrap();
    fs::set_permissions(&above, Permissions::from_mode(UNWRITABLE_DIRECTORY_MODE)).unwrap();
    let answered = session.call("init", &json!({"card": "zed"}));

    assert_eq!(
        refused["error"],
        not_found_for(
            &format!(
                "cannot create {}: Permission denied (os error 13)",
                missing.display()
            ),
            &InTheWay::Unwritable(above)
        )
    );
    assert_eq!(answered["error"]["message"], json!(NO_CARD_OF_THAT_NAME));
}

#[test]
fn takes_the_card_that_stands_where_no_other_can_be_made_decision_3() {
    for mode in [UNWRITABLE_DIRECTORY_MODE, LOOSE_DIRECTORY_MODE] {
        let home = CardsState::holding_a_card(DEFAULT_CARDS_OF_LOCAL, mode).home("one-card");
        let mut session = home.start_session("session", &[]);
        session.shake_hands();

        assert_eq!(session.listed_cards(), [LOCAL], "{mode:04o}");
        let claimed = session.call("init", &json!({"card": LOCAL}));

        assert_eq!(claimed["ok"], json!(true), "{mode:04o}: {claimed}");
        assert_eq!(session.standard_error(), "", "{mode:04o}");
    }
}

#[test]
fn has_the_doctor_say_that_no_card_can_be_made_beside_a_file_that_is_none_decision_7() {
    let home = CardsState::ending_in(DEFAULT_CARDS_OF_LOCAL, PRIVATE_DIRECTORY_MODE).home("broken");
    let cards = home.cards_directory();
    fs::write(cards.join("broken.yaml"), "handle: [unclosed").unwrap();
    let home = home.with_unwritable(cards.clone());

    let diagnosed = home.run(&["doctor", NO_DEBUG]);

    let line = line_of_check(&diagnosed, "cards");
    assert!(
        line.starts_with(&format!(
            "cards\tfail\tno card can be made here: cannot write a card in {}: ",
            cards.display()
        )),
        "{line}"
    );
    assert!(line.contains("broken.yaml is not a valid card"), "{line}");
}

#[test]
fn has_the_doctor_count_no_sidecar_wherever_the_cards_are_closed_decision_7() {
    let states: Vec<CardsState> = EVERY_DIRECTORY_ON_THE_WAY_TO_THE_CARDS
        .into_iter()
        .map(|closed| CardsState::holding_a_card(closed, CLOSED_DIRECTORY_MODE))
        .collect();
    let homes: Vec<Home> = states.iter().map(|state| state.home("no-key")).collect();

    let reports = diagnosed_at_once(&homes);

    for (state, report) in states.iter().zip(&reports) {
        assert_eq!(
            line_of_check(report, "sidecars"),
            "sidecars\tpass\tkey files matching: 0",
            "{}",
            state.told()
        );
    }
}

#[test]
fn has_the_doctor_pass_the_cards_wherever_one_can_be_made_decision_7() {
    let states = states_that_take_a_card();
    let homes: Vec<Home> = states.iter().map(|state| state.home("a-card")).collect();

    let reports = diagnosed_at_once(&homes);

    for ((state, home), report) in states.iter().zip(&homes).zip(&reports) {
        let cards = usize::from(state.holds_a_card);
        assert_eq!(
            line_of_check(report, "cards"),
            format!("cards\tpass\tcards valid: {cards}"),
            "{}",
            state.told()
        );
        let mut session = home.start_session("session", &[]);
        session.shake_hands();
        let made = session.call("create_card", &json!({"card": "zed", "handle": "zed"}));
        assert_eq!(made["ok"], json!(true), "{}: {made}", state.told());
    }
}

#[test]
fn answers_as_ever_and_touches_nothing_where_the_way_to_the_cards_holds_a_parent_decision_7() {
    let ways_to_the_cards = [
        ("ESTAFETTE_CARDS_DIR", "missing/../apart/cards"),
        ("ESTAFETTE_CARDS_DIR", "a/../b/../a/cards"),
        ("ESTAFETTE_CARDS_DIR", "a/x/../y/../x/cards"),
        ("ESTAFETTE_CARDS_DIR", "m/a/../../m"),
        ("ESTAFETTE_CARDS_DIR", "kept/missing/../../apart/cards"),
        (DATA_HOME, "kept/missing/../data"),
    ];
    let homes = ways_to_the_cards.map(|(variable, way)| {
        let home = Home::empty("a-parent");
        let made = home.run(&["network", "create", LOCAL]);
        assert!(made.status.success(), "{made:?}");
        let (apart, kept) = (home.root.join("apart/cards/local"), home.root.join("kept"));
        let mut home = home
            .with_mode(apart, PRIVATE_DIRECTORY_MODE)
            .with_unwritable(kept);
        let named = home.root.join(way).to_str().unwrap().to_owned();
        home.variables.push((variable, named));
        home
    });
    let mut sessions = homes
        .each_ref()
        .map(|home| home.start_session("session", &[]));
    for session in &mut sessions {
        session.shake_hands();
    }
    let stood = homes.each_ref().map(Home::paths);

    let refusals = sessions
        .each_mut()
        .map(|session| session.call("init", &json!({"card": "zed"})));
    let reports = diagnosed_at_once(&homes);

    for (index, (variable, way)) in ways_to_the_cards.into_iter().enumerate() {
        let home = &homes[index];
        let expected = if variable == DATA_HOME {
            format!(
                "cards\tfail\tno card can be made here: cannot create {}: Permission denied (os error 13); give the cards another directory through ESTAFETTE_CARDS_DIR",
                home.root.join(way).join("estafette").display()
            )
        } else {
            "cards\tpass\tcards valid: 0".to_owned()
        };
        assert_eq!(home.paths(), stood[index], "{way}");
        assert_eq!(line_of_check(&reports[index], "cards"), expected, "{way}");
        assert_eq!(
            refusals[index]["error"],
            json!({"code": "card_not_found", "message": NO_CARD_OF_THAT_NAME}),
            "{way}"
        );
    }
}

#[test]
fn has_the_doctor_leave_every_path_as_it_stood_decision_7() {
    let states: Vec<CardsState> = every_state_that_takes_no_card()
        .into_iter()
        .chain(states_that_take_a_card())
        .collect();
    let homes: Vec<Home> = states.iter().map(|state| state.home("as-stood")).collect();

    diagnosed_at_once(&homes);

    for (state, home) in states.iter().zip(&homes) {
        assert_eq!(
            paths_once_open(home),
            paths_once_open(&state.home("undiagnosed")),
            "{}",
            state.told()
        );
    }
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
