//! What the keeper says and does where the disk keeps it from a file, or where a file holds what it cannot use, points 5 and 6 of spec/the-program-keeps-no-identity-file.md: each cause and each act in the words that an agent or a person reads, and what works once the act is done.

use std::collections::BTreeMap;

use estafette::keys::render_public_key;
use iroh::PublicKey;

use super::super::home::{A_CHECK_FAILED, INVITATION_VARIABLE, public_key_in};
use super::*;
use crate::programs::KeeperBesideAScript;

/// The mode of a directory whose owner may list it and reach nothing in it.
const UNENTERABLE_DIRECTORY_MODE: u32 = 0o600;
/// The mode of a directory whose owner may reach what is in it and not list it.
const UNLISTABLE_DIRECTORY_MODE: u32 = 0o300;
/// The mode of a file that everybody reads and its owner alone writes.
const OPEN_FILE_MODE: u32 = 0o644;
const CARDS_OF_EVERY_NETWORK_FROM_HOME: &str = ".local/share/estafette/cards";
const OWN_DATA_FROM_HOME: &str = ".local/share/estafette";
const ABOVE_THE_OWN_DATA_FROM_HOME: &str = ".local/share";
/// What ends each sentence on cards that the disk keeps away.
const OR_ELSEWHERE: &str = "or give the cards another directory through ESTAFETTE_CARDS_DIR";
/// What is told of a member whose card or key cannot be used.
const CANNOT_BE_USED: &str = "What is kept under that name cannot be used. Tell your user: `estafette-keeper doctor` names the fault.\n";
/// The refusal of a key that nobody here has, where one could be made.
fn no_member_is_kept_as(name: &str) -> String {
    format!(
        "No member named `{name}` is kept. If {name} was a member before, tell your user, and do not join as {name}. If the name is new, call `join` again with `new: true`.\n"
    )
}

/// What a keeper's doctor told line by line, and how it ended.
#[derive(Debug, PartialEq, Eq)]
struct Checked {
    status: Option<i32>,
    lines: Vec<String>,
}

impl Checked {
    /// The line of the check.
    fn line(&self, check: &str) -> &str {
        self.lines
            .iter()
            .find(|line| line.split('\t').next() == Some(check))
            .unwrap()
    }
}

impl Home {
    /// This home with the directory at the path from it made anew at the mode, and every one above it that is missing.
    fn with_directory(self, from_home: &str, mode: u32) -> Self {
        drop(self.held_directory(from_home));
        self.set_mode(from_home, mode);
        self
    }

    /// Gives the file or directory at the path from the home the mode.
    fn set_mode(&self, from_home: &str, mode: u32) {
        fs::set_permissions(self.root.join(from_home), Permissions::from_mode(mode)).unwrap();
    }

    /// The one line by which the keeper refuses the words, without the path of this home.
    #[track_caller]
    fn refused(&self, words: &[&str]) -> String {
        self.without_its_path(&refusal_of(&self.keeper(words)))
    }

    /// What the keeper's doctor tells of the files here.
    fn checked(&self) -> Checked {
        let programs = KeeperBesideAScript::that_finds_no_fault();
        let ended = self
            .command(&programs.keeper, &["doctor"])
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert_eq!(told_by(&ended), "");
        let lines = self.without_its_path(std::str::from_utf8(&ended.stdout).unwrap());
        Checked {
            status: ended.status.code(),
            lines: lines.lines().map(str::to_owned).collect(),
        }
    }

    /// The file of the network `local` among the cards.
    fn among_the_cards(&self, file_name: &str) -> PathBuf {
        self.root.join(CARDS_OF_LOCAL_FROM_HOME).join(file_name)
    }

    /// Has a shell run the command from the root of the disk, the keeper being on its path.
    #[track_caller]
    fn typed_elsewhere(&self, command: &str) -> Output {
        let ended = self
            .command(Path::new("/bin/sh"), &["-c", command])
            .env("PATH", format!("{}:/usr/bin:/bin", programs_directory()))
            .current_dir("/")
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert_ne!(ended.status.code(), None, "{command}");
        ended
    }
}

/// The directory in which cargo built the keeper.
fn programs_directory() -> &'static str {
    Path::new(KEEPER).parent().unwrap().to_str().unwrap()
}

/// The command that the text names between backticks and that starts so.
fn command_in<'text>(text: &'text str, start: &str) -> &'text str {
    text.split('`')
        .find(|quoted| quoted.starts_with(start))
        .unwrap_or_else(|| panic!("no command {start} in: {text}"))
}

#[test]
fn a_directory_closed_on_the_way_to_the_cards_is_named_with_its_act_and_the_member_is_there_after()
{
    for closed in [
        ".local",
        ABOVE_THE_OWN_DATA_FROM_HOME,
        OWN_DATA_FROM_HOME,
        CARDS_OF_EVERY_NETWORK_FROM_HOME,
        CARDS_OF_LOCAL_FROM_HOME,
    ] {
        for mode in [UNREADABLE_FILE_MODE, UNENTERABLE_DIRECTORY_MODE] {
            let home = Home::empty("way-closed").with_members(&["anna"]);
            let stood = (home.files(), home.paths_with_modes());
            home.set_mode(closed, mode);
            let case = format!("{closed} at {mode:04o}");
            let unmade = if closed.starts_with(CARDS_OF_EVERY_NETWORK_FROM_HOME) {
                CARDS_OF_LOCAL_FROM_HOME
            } else {
                OWN_DATA_FROM_HOME
            };
            let open = |alone: &str| {
                format!("open <home>/{closed} to the user of this session{alone}; {OR_ELSEWHERE}")
            };
            let alone_where = |named: &str| if named == closed { " alone" } else { "" };
            let unread = format!("<home>/{CARDS_OF_LOCAL_FROM_HOME}");
            let unwritten =
                format!("cannot create <home>/{unmade}: Permission denied (os error 13)");

            for name in ["anna", "zed"] {
                let act = open(alone_where(CARDS_OF_LOCAL_FROM_HOME));
                assert_eq!(
                    home.refused(&["key", name]),
                    told_of_no_member(
                        name,
                        &format!(
                            "the card registry at {unread} could not be read: Permission denied (os error 13); {act}"
                        )
                    ),
                    "{case}"
                );
            }
            for makes_a_member in ["new-key", "create"] {
                assert_eq!(
                    home.refused(&[makes_a_member, "zed"]),
                    told_of_no_member(
                        "zed",
                        &format!("{unwritten}; {}", open(alone_where(unmade)))
                    ),
                    "{case}"
                );
            }
            assert_eq!(
                home.refused(&["list"]),
                format!("cannot read {unread}: Permission denied (os error 13)\n"),
                "{case}"
            );
            assert_eq!(
                home.refused(&["members"]),
                format!(
                    "the card registry at {unread} could not be read: Permission denied (os error 13); {}\n",
                    open(alone_where(CARDS_OF_LOCAL_FROM_HOME))
                ),
                "{case}"
            );
            let checked = home.checked();
            assert_eq!(checked.status, Some(A_CHECK_FAILED), "{case}");
            assert_eq!(
                [checked.line("cards"), checked.line("sidecars")],
                [
                    format!(
                        "cards\tfail\tno card can be made here: {unwritten}; {}",
                        OR_ELSEWHERE.strip_prefix("or ").unwrap()
                    ),
                    "sidecars\tpass\tkey files matching: 0".to_owned(),
                ],
                "{case}"
            );

            home.set_mode(closed, PRIVATE_DIRECTORY_MODE);
            if mode_before(&stood.1, closed) != PRIVATE_DIRECTORY_MODE {
                home.set_mode(closed, mode_before(&stood.1, closed));
            }
            assert_eq!((home.files(), home.paths_with_modes()), stood, "{case}");
            assert_eq!(
                printed_by(&home.keeper(&["key", "anna"])),
                home.printed_key("anna"),
                "{case}"
            );
        }
    }
}

/// The mode that the path had.
fn mode_before(paths: &[(PathBuf, u32)], from_home: &str) -> u32 {
    paths
        .iter()
        .find(|(path, _mode)| path == Path::new(from_home))
        .unwrap()
        .1
}

/// A home in which the cards of `local` are missing and a directory above them takes nothing.
struct Untaking {
    home: Home,
    /// The directory that takes nothing, from the home.
    unwritable: &'static str,
    /// The directory that is missing, as it is named.
    missing: String,
}

impl Untaking {
    /// Each way in which this comes about.
    fn in_each_way() -> [Self; 3] {
        let with_local = |tag: &str| Home::empty(tag).with_networks(&["local"]);
        let without_data = with_local("no-data");
        fs::remove_dir(without_data.root.join(OWN_DATA_FROM_HOME)).unwrap();
        without_data.set_mode(ABOVE_THE_OWN_DATA_FROM_HOME, UNWRITABLE_DIRECTORY_MODE);
        let without_cards = with_local("no-cards")
            .with_directory(CARDS_OF_EVERY_NETWORK_FROM_HOME, UNWRITABLE_DIRECTORY_MODE);
        let given = |tag: &str, unwritable: &str, cards: &str| {
            let home = with_local(tag).with_directory(unwritable, UNWRITABLE_DIRECTORY_MODE);
            let cards = home.root.join(cards).to_str().unwrap().to_owned();
            home.with_variable(CARDS_VARIABLE, &cards)
        };
        [
            Self {
                home: without_data,
                unwritable: ABOVE_THE_OWN_DATA_FROM_HOME,
                missing: OWN_DATA_FROM_HOME.to_owned(),
            },
            Self {
                home: without_cards,
                unwritable: CARDS_OF_EVERY_NETWORK_FROM_HOME,
                missing: CARDS_OF_LOCAL_FROM_HOME.to_owned(),
            },
            Self {
                home: given("cards-apart", "apart", "apart/cards"),
                unwritable: "apart",
                missing: "apart/cards/local".to_owned(),
            },
        ]
    }
}

#[test]
fn a_directory_that_takes_no_cards_is_named_with_its_act_after_which_the_member_is_made() {
    for Untaking {
        home,
        unwritable,
        missing,
    } in Untaking::in_each_way()
    {
        let way_taken = format!("{missing} missing in {unwritable}");
        let stood = (home.files(), home.paths_with_modes());
        let cause = format!("cannot create <home>/{missing}: Permission denied (os error 13)");
        let told = told_of_no_member(
            "zed",
            &format!(
                "{cause}; let the user of this session write in <home>/{unwritable}; {OR_ELSEWHERE}"
            ),
        );

        for asks_for_a_member in ["key", "new-key", "create"] {
            assert_eq!(
                home.refused(&[asks_for_a_member, "zed"]),
                told,
                "{way_taken}"
            );
        }
        for tells_of_nobody in ["list", "members"] {
            assert_eq!(
                printed_by(&home.keeper(&[tells_of_nobody])),
                Unshown(String::new()),
                "{way_taken}"
            );
        }
        let checked = home.checked();
        assert_eq!(checked.status, Some(A_CHECK_FAILED), "{way_taken}");
        assert_eq!(
            checked.line("cards"),
            format!(
                "cards\tfail\tno card can be made here: {cause}; give the cards another directory through ESTAFETTE_CARDS_DIR"
            ),
            "{way_taken}"
        );
        assert_eq!(
            (home.files(), home.paths_with_modes()),
            stood,
            "{way_taken}"
        );

        home.set_mode(unwritable, PRIVATE_DIRECTORY_MODE);
        let public_key = printed_by(&home.keeper(&["create", "zed"]));
        assert_eq!(
            printed_by(&home.keeper(&["list"])),
            Unshown(format!("zed\t{}", public_key.0)),
            "{way_taken}"
        );
        assert_eq!(home.checked().status, Some(0), "{way_taken}");
    }
}

#[test]
fn cards_apart_need_no_data_directory_and_a_network_typed_there_does() {
    for above in [UNWRITABLE_DIRECTORY_MODE, UNREADABLE_FILE_MODE] {
        let home = Home::empty("cards-need-no-data").with_networks(&["local"]);
        fs::remove_dir(home.root.join(OWN_DATA_FROM_HOME)).unwrap();
        home.set_mode(ABOVE_THE_OWN_DATA_FROM_HOME, above);
        let cards = home.root.join("apart").to_str().unwrap().to_owned();
        let home = home.with_variable(CARDS_VARIABLE, &cards);

        let public_key = printed_by(&home.keeper(&["create", "anna"])).0;
        let listed = printed_by(&home.keeper(&["list"])).0;
        let key = printed_by(&home.keeper(&["key", "anna"]));
        let checked = home.checked();
        let refused = home.keeper(&["network", "create", "garden"]);
        home.set_mode(ABOVE_THE_OWN_DATA_FROM_HOME, PRIVATE_DIRECTORY_MODE);

        assert_eq!(listed, format!("anna\t{public_key}"));
        let key_file = Unshown(fs::read_to_string(home.root.join("apart/local/anna.key")).unwrap());
        assert_eq!(key, printed_key_in(&key_file));
        assert_eq!(checked.line("cards"), "cards\tpass\tcards valid: 1");
        assert_eq!(
            checked.line("sidecars"),
            "sidecars\tpass\tkey files matching: 1"
        );
        assert_eq!(
            home.without_its_path(&line_told_at(1, &refused)),
            format!("cannot create <home>/{OWN_DATA_FROM_HOME}: Permission denied (os error 13)\n")
        );
        assert_eq!(home.paths_of_networks().len(), 2);
    }
}

#[test]
fn a_way_to_the_cards_past_a_missing_directory_and_back_is_looked_at_and_nothing_is_made() {
    let passes = "cards\tpass\tcards valid: 0";
    let fails = "cards\tfail\tno card can be made here: cannot create <home>/kept/missing/../data/estafette: Permission denied (os error 13); give the cards another directory through ESTAFETTE_CARDS_DIR";
    for (variable, way, checked) in [
        (CARDS_VARIABLE, "missing/../apart/cards", passes),
        (CARDS_VARIABLE, "a/../b/../a/cards", passes),
        (CARDS_VARIABLE, "a/x/../y/../x/cards", passes),
        (CARDS_VARIABLE, "m/a/../../m", passes),
        (CARDS_VARIABLE, "kept/missing/../../apart/cards", passes),
        ("XDG_DATA_HOME", "kept/missing/../data", fails),
    ] {
        let home = Home::empty("a-parent")
            .with_networks(&["local"])
            .with_directory("apart/cards/local", PRIVATE_DIRECTORY_MODE)
            .with_directory("kept", UNWRITABLE_DIRECTORY_MODE);
        let named = format!("{}/{way}", home.root.display());
        let home = home.with_variable(variable, &named);
        let stood = home.paths_with_modes();

        assert_eq!(
            home.refused(&["key", "zed"]),
            no_member_is_kept_as("zed"),
            "{way}"
        );
        assert_eq!(home.checked().line("cards"), checked, "{way}");

        assert_eq!(home.paths_with_modes(), stood, "{way}");
    }
}

#[test]
fn a_member_that_stands_is_handed_out_where_no_other_can_be_made() {
    for (mode, of_no_member, of_a_new_one) in [
        (
            UNWRITABLE_DIRECTORY_MODE,
            told_of_no_member(
                "zed",
                &format!(
                    "cannot write a card in <home>/{CARDS_OF_LOCAL_FROM_HOME}: Permission denied (os error 13); open <home>/{CARDS_OF_LOCAL_FROM_HOME} to the user of this session alone; {OR_ELSEWHERE}"
                ),
            ),
            None,
        ),
        (
            OPEN_DIRECTORY_MODE,
            no_member_is_kept_as("zed"),
            Some(told_of_no_member(
                "zed",
                &format!(
                    "cannot create <home>/{CARDS_OF_LOCAL_FROM_HOME}: <home>/{CARDS_OF_LOCAL_FROM_HOME} already exists and is mode 0755, which grants access to group or other; it must be a directory of yours with no access for group or other: run `chmod 700 '<home>/{CARDS_OF_LOCAL_FROM_HOME}'`"
                ),
            )),
        ),
    ] {
        let home = Home::empty("one-card").with_members(&["anna"]);
        home.set_mode(CARDS_OF_LOCAL_FROM_HOME, mode);
        let stood = (home.files(), home.paths_with_modes());

        assert_eq!(
            printed_by(&home.keeper(&["key", "anna"])),
            home.printed_key("anna")
        );
        assert_eq!(home.refused(&["key", "zed"]), of_no_member);
        assert_eq!(
            home.refused(&["new-key", "zed"]),
            of_a_new_one.unwrap_or(of_no_member)
        );
        let checked = home.checked();
        assert_eq!(checked.status, Some(0), "{checked:?}");
        assert_eq!(checked.line("cards"), "cards\tpass\tcards valid: 1");
        assert_eq!((home.files(), home.paths_with_modes()), stood);

        home.set_mode(CARDS_OF_LOCAL_FROM_HOME, PRIVATE_DIRECTORY_MODE);
        printed_by(&home.keeper(&["new-key", "zed"]));
    }

    let unlistable = Home::empty("one-card-unlisted").with_members(&["anna"]);
    unlistable.set_mode(CARDS_OF_LOCAL_FROM_HOME, UNLISTABLE_DIRECTORY_MODE);
    let handed_out = printed_by(&unlistable.keeper(&["key", "anna"]));
    unlistable.set_mode(CARDS_OF_LOCAL_FROM_HOME, PRIVATE_DIRECTORY_MODE);
    assert_eq!(handed_out, unlistable.printed_key("anna"));
}

#[test]
fn the_doctor_says_that_no_card_can_be_made_beside_a_file_that_is_none() {
    let home = Home::empty("doctor-broken-closed").with_networks(&["local"]);
    let home = home.with_directory(CARDS_OF_LOCAL_FROM_HOME, PRIVATE_DIRECTORY_MODE);
    fs::write(home.among_the_cards("broken.yaml"), "no card").unwrap();
    home.set_mode(CARDS_OF_LOCAL_FROM_HOME, UNWRITABLE_DIRECTORY_MODE);

    let checked = home.checked();
    home.set_mode(CARDS_OF_LOCAL_FROM_HOME, PRIVATE_DIRECTORY_MODE);

    assert_eq!(checked.status, Some(A_CHECK_FAILED));
    assert_eq!(
        checked.line("cards"),
        format!(
            "cards\tfail\tno card can be made here: cannot write a card in <home>/{CARDS_OF_LOCAL_FROM_HOME}: Permission denied (os error 13); give the cards another directory through ESTAFETTE_CARDS_DIR; <home>/{CARDS_OF_LOCAL_FROM_HOME}/broken.yaml is not a valid card: card must be exactly one YAML document holding a mapping"
        )
    );
}

/// What a person does to a file so that a member cannot be used, or to mend it.
type Change = fn(&Home);

#[test]
fn a_card_or_a_key_at_fault_is_told_of_at_its_name_and_the_member_is_handed_out_once_it_is_mended()
{
    let faults: [(&str, Change); 6] = [
        ("a card that is none", |home| {
            fs::write(home.among_the_cards("anna.yaml"), "no card").unwrap();
        }),
        ("a card of another network", |home| {
            let card = home.among_the_cards("anna.yaml");
            let text = fs::read_to_string(&card).unwrap();
            fs::write(card, text + "network: garden\n").unwrap();
        }),
        ("a card that nests too deep", |home| {
            let card = home.among_the_cards("anna.yaml");
            let text = fs::read_to_string(&card).unwrap();
            fs::write(card, format!("{text}public:\n{}1\n", "- ".repeat(TOO_DEEP))).unwrap();
        }),
        ("a key that others may read", |home| {
            fs::set_permissions(
                home.among_the_cards("anna.key"),
                Permissions::from_mode(OPEN_FILE_MODE),
            )
            .unwrap();
        }),
        ("a key behind a word", |home| {
            let key = home.key_text("anna").0;
            fs::write(home.among_the_cards("anna.key"), format!("the key: {key}")).unwrap();
        }),
        ("no key file", |home| {
            fs::remove_file(home.among_the_cards("anna.key")).unwrap();
        }),
    ];
    for (fault, spoil) in faults {
        let home = Home::empty("member-at-fault").with_members(&["anna", "ben"]);
        let [card, key] = ["anna.yaml", "anna.key"].map(|file| home.among_the_cards(file));
        let kept = (fs::read(&card).unwrap(), fs::read(&key).unwrap());
        spoil(&home);
        let spoiled = home.files();

        assert_eq!(home.refused(&["key", "anna"]), CANNOT_BE_USED, "{fault}");
        assert_eq!(
            home.refused(&["new-key", "anna"]),
            "A member named anna is kept already. If that is you, call `join` without `new`; if not, choose another name.\n",
            "{fault}"
        );
        assert_eq!(home.checked().status, Some(A_CHECK_FAILED), "{fault}");
        assert_eq!(home.files(), spoiled, "{fault}");
        assert_eq!(
            printed_by(&home.keeper(&["key", "ben"])),
            home.printed_key("ben"),
            "{fault}"
        );

        fs::write(&card, kept.0).unwrap();
        fs::write(&key, kept.1).unwrap();
        fs::set_permissions(&key, Permissions::from_mode(PRIVATE_FILE_MODE)).unwrap();
        assert_eq!(
            printed_by(&home.keeper(&["key", "anna"])),
            home.printed_key("anna"),
            "{fault}"
        );
    }
}

/// How deep the `public` of a card nests that no reader of cards takes, and how deep one nests that is passed over with the field it stands in.
const TOO_DEEP: usize = 100_000;
const DEEP_AND_IGNORED: usize = 2000;

#[test]
fn a_card_that_nests_deep_in_a_field_nobody_reads_is_used_and_one_too_deep_is_passed_over() {
    let deep = "- ".repeat(DEEP_AND_IGNORED);
    for ignored in [
        format!("ignored:\n{deep}1\n"),
        format!("ignored:\n{deep}&anchor [7]\npublic:\n  seen: *anchor\n"),
    ] {
        let home = Home::empty("card-deep-ignored").with_members(&["anna"]);
        let listed = printed_by(&home.keeper(&["list"]));
        let card = home.among_the_cards("anna.yaml");
        fs::write(&card, fs::read_to_string(&card).unwrap() + &ignored).unwrap();

        assert_eq!(printed_by(&home.keeper(&["list"])), listed);
        assert_eq!(
            printed_by(&home.keeper(&["key", "anna"])),
            home.printed_key("anna")
        );
        assert_eq!(home.checked().line("cards"), "cards\tpass\tcards valid: 1");
    }

    let mapping_in_mappings = |depth: usize| {
        let levels = (1..=depth).fold(String::new(), |levels, level| {
            levels + &" ".repeat(level) + "a:\n"
        });
        format!("public:\n{levels}{}1\n", " ".repeat(depth + 1))
    };
    for (public, reason) in [
        (
            format!("public:\n{}1\n", "- ".repeat(TOO_DEEP)),
            NESTS_TOO_DEEP,
        ),
        (mapping_in_mappings(3000), NESTS_TOO_DEEP),
        (
            format!(
                "public: {}1{}\n",
                "[".repeat(TOO_DEEP),
                "]".repeat(TOO_DEEP)
            ),
            NOT_READ_SO_DEEP,
        ),
        (
            format!(
                "public: {}1{}\n",
                "{a: ".repeat(TOO_DEEP),
                "}".repeat(TOO_DEEP)
            ),
            NOT_READ_SO_DEEP,
        ),
    ] {
        let home = Home::empty("card-too-deep").with_members(&["anna", "ben"]);
        let card = home.among_the_cards("anna.yaml");
        fs::write(&card, fs::read_to_string(&card).unwrap() + &public).unwrap();

        let listed = home.keeper(&["list"]);

        assert_eq!(listed.status.code(), Some(0));
        let [(_anna, _), (ben, public_key)] = &home.members_by_their_files("local")[..] else {
            panic!("two cards stand");
        };
        assert_eq!(
            String::from_utf8(listed.stdout.clone()).unwrap(),
            format!("{ben}\t{public_key}\n")
        );
        let fault =
            format!("<home>/{CARDS_OF_LOCAL_FROM_HOME}/anna.yaml is not a valid card: {reason}");
        let told = home.without_its_path(&told_by(&listed));
        assert!(told.starts_with(&format!("not listed: {fault}")), "{told}");
        let checked = home.checked();
        let line = checked.line("cards");
        assert!(line.starts_with(&format!("cards\tfail\t{fault}")), "{line}");
    }
}

const NESTS_TOO_DEEP: &str = "card `public` nests mappings and sequences more than 256 deep";
const NOT_READ_SO_DEEP: &str = "card is not valid YAML: recursion limit exceeded at byte ";

#[test]
fn a_fault_among_cards_of_their_own_is_found_by_the_run_that_the_refusal_names_from_anywhere() {
    let home = Home::empty("own-cards").with_networks(&["local"]);
    let home = home.with_variable(CARDS_VARIABLE, "ann's cards");
    let from_the_home = |words: &[&str]| {
        home.command(Path::new(KEEPER), words)
            .current_dir(&home.root)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap()
    };
    printed_by(&from_the_home(&["create", "anna"]));
    let as_the_system_names_it = home.root.canonicalize().unwrap();
    let cards = as_the_system_names_it.join("ann's cards/local");
    fs::remove_file(cards.join("anna.key")).unwrap();

    let refused = refusal_of(&from_the_home(&["key", "anna"]));

    assert_eq!(
        refused,
        format!(
            "What is kept under that name cannot be used. Tell your user: `ESTAFETTE_CARDS_DIR='{}/ann'\\''s cards' estafette-keeper doctor` names the fault.\n",
            as_the_system_names_it.display()
        )
    );
    let found = home.typed_elsewhere(command_in(&refused, "ESTAFETTE_CARDS_DIR="));
    let found = String::from_utf8(found.stdout).unwrap();
    assert!(
        found.contains(&format!(
            "sidecars\tfail\t{}: the card's key file is missing: ",
            cards.join("anna.key").display()
        )),
        "{found}"
    );

    fs::rename(
        cards.join("anna.yaml"),
        home.root.join("the card moved away"),
    )
    .unwrap();
    let made_anew = home.typed_elsewhere(command_in(&found, "ESTAFETTE_CARDS_DIR="));
    let public_key = printed_by(&made_anew).0;
    assert_eq!(
        printed_by(&from_the_home(&["list"])).0,
        format!("anna\t{public_key}")
    );
}

#[test]
fn a_new_member_is_a_card_with_its_name_and_the_public_half_of_the_key_beside_it() {
    for (makes_a_member, name) in [
        ("create", "anna"),
        ("new-key", "anna"),
        ("create", "operator"),
    ] {
        for umask in ["000", "022", "077"] {
            let home = Home::empty("member-made").with_networks(&["local"]);
            let stood = home.paths_with_modes();
            let under_the_umask = format!("umask {umask}; exec \"$0\" \"$@\"");

            let made = home
                .command(
                    Path::new("/bin/sh"),
                    &["-c", &under_the_umask, KEEPER, makes_a_member, name],
                )
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap();

            printed_by(&made);
            let key = parse_secret_key(&home.key_text(name).0).unwrap().public();
            let card = fs::read_to_string(home.among_the_cards(&format!("{name}.yaml"))).unwrap();
            assert_eq!(
                card,
                format!("handle: {name}\npublic_key: {}\n", public_key_in(&card))
            );
            assert_eq!(public_key_in(&card).parse::<PublicKey>().unwrap(), key);
            let mut came = home.paths_with_modes();
            came.retain(|path| {
                !stood.contains(path) && path.0.starts_with(CARDS_OF_LOCAL_FROM_HOME)
            });
            let cards = Path::new(CARDS_OF_LOCAL_FROM_HOME);
            assert_eq!(
                came,
                [
                    (cards.to_owned(), PRIVATE_DIRECTORY_MODE),
                    (cards.join(format!("{name}.key")), PRIVATE_FILE_MODE),
                    (cards.join(format!("{name}.yaml")), OPEN_FILE_MODE),
                ],
                "{makes_a_member} under the umask {umask}"
            );
        }
    }
}

#[test]
fn a_member_whose_key_cannot_be_written_leaves_no_file_and_is_made_once_it_can() {
    const RUN_WITH_EVERY_WRITE_FAILING: &str =
        "ulimit -c 0; ulimit -f 0; trap '' XFSZ; exec \"$0\" \"$@\"";
    for makes_a_member in ["create", "new-key"] {
        let home = Home::empty("key-unwritten").with_networks(&["local"]);
        let stood = home.files();

        let refused = home
            .command(
                Path::new("/bin/sh"),
                &[
                    "-c",
                    RUN_WITH_EVERY_WRITE_FAILING,
                    KEEPER,
                    makes_a_member,
                    "anna",
                ],
            )
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();

        assert_eq!(
            home.without_its_path(&refusal_of(&refused)),
            told_of_no_member(
                "anna",
                &format!(
                    "cannot write a card in <home>/{CARDS_OF_LOCAL_FROM_HOME}: File too large (os error 27); give the cards another directory through ESTAFETTE_CARDS_DIR"
                )
            )
        );
        assert_eq!(home.files(), stood);
        printed_by(&home.keeper(&[makes_a_member, "anna"]));
    }
}

/// Requires that the keeper asked for the network, for a new member and for its doctor refuses each with the cause, that whoever asks for a key is told the act too, and that no network's file came.
#[track_caller]
fn assert_no_network_can_be_told(home: &Home, cause: &str, act: &str) {
    for words in [&["network"][..], &["create", "ben"], &["doctor"]] {
        assert_eq!(home.refused(words), format!("{cause}\n"), "{words:?}");
    }
    assert_eq!(
        home.refused(&["key", "anna"]),
        told_of_no_member("anna", &format!("{cause}; {act}"))
    );
}

#[test]
fn networks_that_cannot_be_listed_are_told_of_and_never_taken_for_none() {
    for mode in [UNREADABLE_FILE_MODE, UNLISTABLE_DIRECTORY_MODE] {
        for standing in [&[][..], &["office"]] {
            let home = Home::empty("networks-unlisted").with_networks(standing);
            let home = home.with_directory(NETWORKS_FROM_HOME, PRIVATE_DIRECTORY_MODE);
            let stood = home.files();
            home.set_mode(NETWORKS_FROM_HOME, mode);

            assert_no_network_can_be_told(
                &home,
                &format!("<home>/{NETWORKS_FROM_HOME}: Permission denied (os error 13)"),
                &format!("open <home>/{NETWORKS_FROM_HOME} to the user of this session alone"),
            );

            home.set_mode(NETWORKS_FROM_HOME, PRIVATE_DIRECTORY_MODE);
            assert_eq!(home.files(), stood);
        }
    }
}

#[test]
fn a_directory_that_takes_no_network_is_named_and_none_is_made() {
    for (directory, mode, told) in [
        (
            NETWORKS_FROM_HOME,
            UNWRITABLE_DIRECTORY_MODE,
            format!(
                "<home>/{NETWORKS_FROM_HOME}/local.owner.key: Permission denied (os error 13)\n"
            ),
        ),
        (
            NETWORKS_FROM_HOME,
            OPEN_DIRECTORY_MODE,
            format!(
                "cannot create <home>/{NETWORKS_FROM_HOME}: <home>/{NETWORKS_FROM_HOME} already exists and is mode 0755, which grants access to group or other; it must be a directory of yours with no access for group or other: run `chmod 700 '<home>/{NETWORKS_FROM_HOME}'`\n"
            ),
        ),
        (
            CONFIGURATION_FROM_HOME,
            UNWRITABLE_DIRECTORY_MODE,
            "cannot create <home>/.config/estafette: Permission denied (os error 13)\n".to_owned(),
        ),
    ] {
        let home = Home::empty("networks-untaken").with_directory(directory, mode);

        for makes_the_network in [&["network"][..], &["create", "anna"]] {
            assert_eq!(
                home.refused(makes_the_network),
                told,
                "{directory} at {mode:04o}"
            );
        }

        assert_eq!(home.files(), BTreeMap::new());
        home.set_mode(directory, PRIVATE_DIRECTORY_MODE);
        assert_eq!(
            printed_by(&home.keeper(&["network"])),
            home.told_network("local")
        );
    }
}

/// What the doctor says of the network where none is here and the first cannot be made.
fn no_first_network(cause_and_act: &str) -> String {
    format!("config\tfail\tno network is here yet, and none can be made: {cause_and_act}")
}

const FIRST_NETWORK_TO_COME: &str =
    "config\tpass\tno network is here yet: the first session that joins makes `local`";

#[test]
fn a_disk_that_takes_no_network_fails_the_doctor_as_it_refuses_each_verb_and_nothing_is_left() {
    let elsewhere = Home::empty("network-to-hand").with_networks(&["local"]);
    let handed = elsewhere.network_text("local").0;
    let invitation = elsewhere.invitation_to("local");
    let written_first = format!("<home>/{NETWORKS_FROM_HOME}/local.owner.key");
    for (directory, mode, cause, act) in [
        (
            NETWORKS_FROM_HOME,
            UNWRITABLE_DIRECTORY_MODE,
            format!("{written_first}: Permission denied (os error 13)"),
            format!("; let the user of this session write in <home>/{NETWORKS_FROM_HOME}"),
        ),
        (
            NETWORKS_FROM_HOME,
            OPEN_DIRECTORY_MODE,
            format!(
                "cannot create <home>/{NETWORKS_FROM_HOME}: <home>/{NETWORKS_FROM_HOME} already exists and is mode 0755, which grants access to group or other; it must be a directory of yours with no access for group or other: run `chmod 700 '<home>/{NETWORKS_FROM_HOME}'`"
            ),
            String::new(),
        ),
        (
            CONFIGURATION_FROM_HOME,
            UNWRITABLE_DIRECTORY_MODE,
            "cannot create <home>/.config/estafette: Permission denied (os error 13)".to_owned(),
            format!("; let the user of this session write in <home>/{CONFIGURATION_FROM_HOME}"),
        ),
    ] {
        let home = Home::empty("network-untaken").with_directory(directory, mode);
        let stood = home.paths_with_modes();
        let case = format!("{directory} at {mode:04o}");

        let checked = home.checked();
        assert_eq!(checked.status, Some(A_CHECK_FAILED), "{case}");
        assert_eq!(
            checked.line("config"),
            no_first_network(&format!("{cause}{act}")),
            "{case}"
        );
        for makes_the_network in [&["network"][..], &["create", "anna"]] {
            assert_eq!(
                home.refused(makes_the_network),
                format!("{cause}\n"),
                "{case}"
            );
        }
        assert_eq!(
            home.refused(&["new-key", "anna"]),
            told_of_no_member("anna", &format!("{cause}{act}")),
            "{case}"
        );
        let of_its_file = cause.replace("local.owner.key", "local.toml");
        assert_eq!(
            home.without_its_path(&refusal_of(&home.keep_network(handed.as_bytes()))),
            format!("{of_its_file}\n"),
            "{case}"
        );
        for (typed, told) in [
            (&["network", "create", "local"][..], &cause),
            (&["network", "join", &invitation], &of_its_file),
        ] {
            assert_eq!(
                home.without_its_path(&line_told_at(1, &home.keeper(typed))),
                format!("{told}\n"),
                "{case}"
            );
        }
        assert_eq!(home.paths_with_modes(), stood, "{case}");

        home.set_mode(directory, PRIVATE_DIRECTORY_MODE);
        let mended = home.checked();
        assert_eq!(mended.status, Some(0), "{case}");
        assert_eq!(mended.line("config"), FIRST_NETWORK_TO_COME, "{case}");
        printed_by(&home.keeper(&["network"]));
    }
}

#[test]
fn a_first_network_that_the_runtime_directory_keeps_away_is_told_of_with_the_variable_that_helps() {
    let home =
        Home::empty("network-no-runtime").with_directory("runtime", UNWRITABLE_DIRECTORY_MODE);
    let runtime = home.root.join("runtime").to_str().unwrap().to_owned();
    let home = home.with_variable("XDG_RUNTIME_DIR", &runtime);
    let stood = home.paths_with_modes();
    let cause = format!(
        "cannot create <home>/runtime/estafette-{}: Permission denied (os error 13); give the runtime directory another place through XDG_RUNTIME_DIR",
        process_user_id().unwrap()
    );

    assert_eq!(home.checked().line("config"), no_first_network(&cause));
    assert_eq!(home.refused(&["network"]), format!("{cause}\n"));
    assert_eq!(home.paths_with_modes(), stood);
}

/// What keeps a further member from being made beside anna, whose network has no file.
type InTheWayOfAMember = fn(&Home);

#[test]
fn a_member_that_is_not_made_where_no_network_is_leaves_none_behind() {
    let faults: [(&str, InTheWayOfAMember, &str, &str); 3] = [
        (
            "member-twice",
            |_home| {},
            "anna",
            "A member named anna is kept already. ",
        ),
        (
            "member-untaken",
            |home| home.set_mode(CARDS_OF_LOCAL_FROM_HOME, UNWRITABLE_DIRECTORY_MODE),
            "ben",
            "No member named ben can be found or made until a person mends this: cannot write a card in <home>/.local/share/estafette/cards/local: Permission denied (os error 13); ",
        ),
        (
            "member-lone-key",
            |home| {
                fs::remove_file(home.among_the_cards("anna.yaml")).unwrap();
                let key = home.among_the_cards("anna.key");
                fs::set_permissions(key, Permissions::from_mode(OPEN_FILE_MODE)).unwrap();
            },
            "anna",
            "No member named anna can be found or made until a person mends this: cannot use the key file <home>/.local/share/estafette/cards/local/anna.key, which stands without its card: ",
        ),
    ];
    for (root, put_in_the_way, member, told) in faults {
        for makes_a_member in ["create", "new-key"] {
            let home = Home::empty(&format!("{root}-{makes_a_member}"))
                .with_members(&["anna"])
                .without_the_network("local");
            put_in_the_way(&home);
            let stood = (home.files(), home.paths_with_modes());

            let refusal = home.refused(&[makes_a_member, member]);

            assert!(refusal.starts_with(told), "{refusal}");
            assert_eq!((home.files(), home.paths_with_modes()), stood, "{told}");
            home.set_mode(CARDS_OF_LOCAL_FROM_HOME, PRIVATE_DIRECTORY_MODE);
        }
    }
}

#[test]
fn an_owner_key_that_stands_alone_gets_its_network_and_one_that_is_closed_is_named() {
    let home = Home::empty("owner-key-alone").with_networks(&["local"]);
    let owner = home.local_network().owner;
    let owner_key = Unshown(fs::read_to_string(home.owner_key_file("local")).unwrap());
    fs::remove_file(home.network_file("local")).unwrap();
    let closed = home.twin();
    fs::set_permissions(
        closed.owner_key_file("local"),
        Permissions::from_mode(UNREADABLE_FILE_MODE),
    )
    .unwrap();

    let completed = printed_by(&home.keeper(&["network"]));

    assert_eq!(completed, home.told_network("local"));
    assert_eq!(home.local_network().owner, owner);
    let kept = Unshown(fs::read_to_string(home.owner_key_file("local")).unwrap());
    assert_eq!(kept, owner_key);
    assert_eq!(
        closed.refused(&["network"]),
        format!("<home>/{NETWORKS_FROM_HOME}/local.owner.key: Permission denied (os error 13)\n")
    );
    assert!(!closed.network_file("local").exists());
}

#[test]
fn an_owner_key_left_alone_that_is_none_keeps_the_first_network_away_and_nothing_is_left() {
    let home = Home::empty("owner-key-none").with_networks(&["local"]);
    fs::remove_file(home.network_file("local")).unwrap();
    fs::remove_dir_all(home.root.join(".local")).unwrap();
    fs::write(home.owner_key_file("local"), "no key").unwrap();
    let stood = home.paths_with_modes();
    let cause = "<home>/.config/estafette/networks/local.owner.key: the owner key is not usable: a key is exactly 64 hexadecimal characters, found 6";

    let checked = home.checked();
    assert_eq!(checked.status, Some(A_CHECK_FAILED));
    assert_eq!(checked.line("config"), no_first_network(cause));
    for makes_the_network in [&["network"][..], &["create", "anna"]] {
        assert_eq!(home.refused(makes_the_network), format!("{cause}\n"));
    }
    assert_eq!(home.paths_with_modes(), stood);
}

/// The refusal of a network whose owner is no key, after the name of its text.
const OWNER_IS_NO_KEY: &str = "the configuration's owner is not usable: the 32 bytes are not an Ed25519 public key; take the owner's line from a backup or join the network again by its invitation";
/// The refusal of a network one of whose hosts is no key, after the name of its text.
const HOST_IS_NO_KEY: &str =
    "the configuration's host id is not usable: the 32 bytes are not an Ed25519 public key";
/// What a refusal of the text handed to `keep-network` names in place of a file.
const THE_TEXT_HANDED: &str = "the text on the standard input";

/// The hexadecimal digits of 32 bytes that are no public key.
fn digits_of_no_key() -> String {
    format!("02{}", "00".repeat(KEY_LEN - 1))
}

/// The text of the network with 32 bytes that are no public key in the place of its owner.
pub(super) fn with_an_owner_of_no_key(network: &NetworkConfig) -> String {
    text_with_hosts(
        &NetworkConfig {
            owner: digits_of_no_key(),
            ..network.clone()
        },
        &network.hosts,
    )
}

/// The text of the network with a host whose id is 32 bytes that are no public key.
pub(super) fn with_a_host_of_no_key(network: &NetworkConfig) -> String {
    let id = render_public_key(&SecretKey::from_bytes(&[1; KEY_LEN]).public());
    text_with_hosts(network, &[host(1, "cellar", 1)]).replace(&id, &digits_of_no_key())
}

#[test]
fn refuses_a_file_whose_owner_or_host_is_no_key_wherever_it_is_read_and_fails_it_in_the_doctors_line()
 {
    let whole = Home::empty("file-no-key").with_members(&["anna"]);
    let network = whole.local_network();
    let handed = whole.network_text("local").0;
    for (broken, fault) in [
        (with_an_owner_of_no_key(&network), OWNER_IS_NO_KEY),
        (with_a_host_of_no_key(&network), HOST_IS_NO_KEY),
    ] {
        let home = whole.twin();
        fs::write(home.network_file("local"), broken).unwrap();
        let stood = (home.files(), home.paths_with_modes());
        let told = format!("<home>/{NETWORKS_FROM_HOME}/local.toml: {fault}");

        for ended in [
            home.keeper(&["network"]),
            home.keep_network(handed.as_bytes()),
        ] {
            assert_eq!(
                home.without_its_path(&refusal_of(&ended)),
                format!("{told}\n")
            );
        }
        let checked = home.checked();
        assert_eq!(checked.status, Some(A_CHECK_FAILED));
        assert_eq!(checked.line("config"), format!("config\tfail\t{told}"));
        assert_eq!(
            printed_by(&home.keeper(&["key", "anna"])),
            home.printed_key("anna")
        );
        assert_eq!((home.files(), home.paths_with_modes()), stood);
    }
}

#[test]
fn a_file_whose_owner_is_no_key_is_refused_beside_the_invitation_to_its_network_too() {
    let home = Home::empty("invited-no-key").with_members(&["anna"]);
    let invitation = home.invitation_to("local");
    let broken = with_an_owner_of_no_key(&home.local_network());
    fs::write(home.network_file("local"), broken).unwrap();
    let invited = home.with_variable(INVITATION_VARIABLE, &invitation);
    let stood = (invited.files(), invited.paths_with_modes());

    for words in [&["network"][..], &["create", "ben"], &["doctor"]] {
        assert_eq!(
            invited.refused(words),
            format!("<home>/{NETWORKS_FROM_HOME}/local.toml: {OWNER_IS_NO_KEY}\n"),
            "{words:?}"
        );
    }
    assert_eq!((invited.files(), invited.paths_with_modes()), stood);
}

#[test]
fn keeps_no_text_whose_owner_or_host_is_no_key_whether_or_not_a_network_is_here() {
    let standing = Home::empty("keep-no-key").with_networks(&["local"]);
    let texts = [
        (
            with_an_owner_of_no_key(&standing.local_network()),
            OWNER_IS_NO_KEY,
        ),
        (
            with_a_host_of_no_key(&standing.local_network()),
            HOST_IS_NO_KEY,
        ),
    ];
    for home in [Home::empty("keep-first-no-key"), standing] {
        let stood = (home.files(), home.paths_with_modes());

        for (text, fault) in &texts {
            let ended = home.keep_network(text.as_bytes());

            assert_eq!(refusal_of(&ended), format!("{THE_TEXT_HANDED}: {fault}\n"));
            assert_eq!((home.files(), home.paths_with_modes()), stood);
        }
    }
}

#[test]
fn a_file_among_the_networks_that_is_none_is_passed_over() {
    let home = Home::empty("networks-among-others").with_networks(&["office"]);
    let networks = home.root.join(NETWORKS_FROM_HOME);
    for file in ["notes.txt", "An Office.toml", "attic.owner.key"] {
        fs::write(networks.join(file), "bread and milk").unwrap();
    }
    fs::create_dir(networks.join("attic")).unwrap();

    assert_eq!(
        printed_by(&home.keeper(&["network"])),
        home.told_network("office")
    );
}

#[test]
fn a_networks_file_that_another_program_holds_keeps_no_member_away_and_takes_no_host() {
    let home = Home::empty("network-held").with_members(&["anna"]);
    let handed = text_with_hosts(&home.local_network(), &[host(1, "learned", 1)]);
    let stood = home.network_text("local");
    let held = File::open(home.network_file("local")).unwrap();
    held.lock().unwrap();

    assert_eq!(
        printed_by(&home.keeper(&["key", "anna"])),
        home.printed_key("anna")
    );
    let refused = home.keep_network(handed.as_bytes());
    assert_eq!(
        home.without_its_path(&refusal_of(&refused)),
        format!("<home>/{NETWORKS_FROM_HOME}/local.toml: another program holds the file\n")
    );
    assert_eq!(home.network_text("local"), stood);

    drop(held);
    printed_by(&home.keep_network(handed.as_bytes()));
    assert_eq!(home.network_text("local"), Unshown(handed));
}

#[test]
fn a_member_of_an_invited_network_is_found_with_blanks_around_the_invitation_and_none_with_blanks_alone()
 {
    let elsewhere = Home::empty("invited-from").with_networks(&["office"]);
    let invitation = elsewhere.invitation_to("office");
    let home = Home::empty("invited-to");
    for around in [("", ""), ("", "\n"), (" \t", "\r\n")] {
        let line = format!("{}{invitation}{}", around.0, around.1);
        let home = home.twin().with_variable(INVITATION_VARIABLE, &line);

        let made = printed_by(&home.keeper(&["new-key", "anna"]));

        assert_eq!(printed_by(&home.keeper(&["key", "anna"])), made);
        let members = home.members_by_their_files("office");
        assert_eq!(members.len(), 1, "{around:?}");
        assert_eq!(home.paths_of_networks(), Vec::<PathBuf>::new());
    }

    let home = home.with_variable(INVITATION_VARIABLE, " \n");
    assert_eq!(
        printed_by(&home.keeper(&["network"])),
        home.told_network("local")
    );
}

#[test]
fn makes_one_member_of_an_invited_network_for_all_who_ask_at_the_same_moment_on_an_empty_disk() {
    let elsewhere = Home::empty("together-from").with_networks(&["office"]);
    let invitation = elsewhere.invitation_to("office");
    for round in 0..STARTS_TOGETHER {
        let home = Home::empty("together-to").with_variable(INVITATION_VARIABLE, &invitation);

        let (made, refused): (Vec<_>, Vec<_>) = home
            .keepers_together(&["create", "anna"])
            .into_iter()
            .partition(|ended| ended.status.success());

        let [(_name, public_key)] = &home.members_by_their_files("office")[..] else {
            panic!("round {round}: not one member");
        };
        let made: Vec<_> = made.iter().map(printed_by).collect();
        assert_eq!(made, [Unshown(format!("{public_key}\n"))], "round {round}");
        for ended in refused {
            let told = refusal_of(&ended);
            assert!(
                told.starts_with("A member named anna is kept already."),
                "{told}"
            );
        }
        assert_eq!(home.paths_of_networks(), Vec::<PathBuf>::new());
    }
}

#[test]
fn names_every_card_at_fault_in_one_line_of_the_doctor_and_in_a_line_each_of_the_list() {
    let home = Home::empty("four-faults").with_members(&["anna"]);
    for file in ["Bad.yaml", "closed.yaml", "damaged.yaml"] {
        fs::write(home.among_the_cards(file), "no card").unwrap();
    }
    fs::set_permissions(
        home.among_the_cards("closed.yaml"),
        Permissions::from_mode(UNREADABLE_FILE_MODE),
    )
    .unwrap();
    let of_garden =
        fs::read_to_string(home.among_the_cards("anna.yaml")).unwrap() + "network: garden\n";
    fs::write(home.among_the_cards("garden.yaml"), of_garden).unwrap();
    let cards = format!("<home>/{CARDS_OF_LOCAL_FROM_HOME}");
    let faults = [
        format!(
            "{cards}/Bad.yaml is not a valid card name: a name starts with a lowercase letter and holds only lowercase letters, digits and hyphens, at most 32 characters"
        ),
        format!("cannot read {cards}/closed.yaml: Permission denied (os error 13)"),
        format!(
            "{cards}/damaged.yaml is not a valid card: card must be exactly one YAML document holding a mapping"
        ),
        format!("{cards}/garden.yaml is not usable here: names network garden, not this one"),
    ];
    let acts = [
        "give it the name of its member, or move it to another place",
        "open it to your user, or move it to another place and run `estafette-keeper create closed`, which makes a new member",
        "mend it, or move it to another place and run `estafette-keeper create damaged`, which makes a new member",
        "mend it, or move it to another place and run `estafette-keeper create garden`, which makes a new member",
    ];

    let listed = home.keeper(&["list"]);

    assert_eq!(
        home.checked().line("cards"),
        format!("cards\tfail\t{}", faults.join("; "))
    );
    let lines = faults
        .iter()
        .zip(acts)
        .fold(String::new(), |lines, (fault, act)| {
            lines + "not listed: " + fault + ": " + act + "\n"
        });
    assert_eq!(home.without_its_path(&told_by(&listed)), lines);
    assert_eq!(
        String::from_utf8(listed.stdout).unwrap(),
        format!(
            "anna\t{}\n",
            public_key_in(&fs::read_to_string(home.among_the_cards("anna.yaml")).unwrap())
        )
    );
}
