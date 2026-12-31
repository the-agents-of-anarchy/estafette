//! The closed list of what the keeper refuses, point 6 of spec/the-program-keeps-no-identity-file.md and what the disk or a file keeps from it: after each refusal the disk is as it was before.

use std::os::unix::fs::symlink;

use estafette_trace::OWNER_KEY_VARIABLE;

use super::super::home::{DOMAIN, LINE_WITH_A_SECRET, host_line};
use super::kept_on_a_disk::{
    GIVEN_ELSEWHERE, HOST_IS_NO_KEY, OWNER_IS_NO_KEY, UNLISTABLE_DIRECTORY_MODE,
    with_a_host_of_no_key, with_an_owner_of_no_key,
};
use super::place::{Does, NAMING_OFFICE, NOT_DONE, OFFICE, TABLE, invited_to_office_and_named};
use super::*;
use crate::programs::KeeperBesideAScript;
use crate::words::{OWNER_KEY_OF_ANOTHER, another_office_stands_here, no_invitation};

/// The file of the members met on the network of the invitation, from the home.
const MET_ON_OFFICE_FROM_HOME: &str = ".local/share/estafette/met/office.jsonl";
/// The files of the networks and of anna, from the home.
const LOCALS_FILE_FROM_HOME: &str = ".config/estafette/networks/local.toml";
const LOCALS_OWNER_KEY_FROM_HOME: &str = ".config/estafette/networks/local.owner.key";
const OFFICES_FILE_FROM_HOME: &str = ".config/estafette/networks/office.toml";
const ANNAS_CARD_FROM_HOME: &str = ".local/share/estafette/cards/local/anna.yaml";
const ANNAS_KEY_FROM_HOME: &str = ".local/share/estafette/cards/local/anna.key";
/// The directory above the cards in the state that gives them through a missing one.
const ABOVE_THE_CARDS_GIVEN: &str = "above";
/// How the keeper ends that does not take the words as they are typed.
const NOT_UNDERSTOOD: i32 = 2;
/// The directory to which a link leads, from the home.
const LED_AWAY_TO: &str = "away";
const ASKING_FOR_THE_NETWORK: [&[&str]; 1] = [&["network"]];
const MAKING_BEN: [&[&str]; 2] = [&["create", "ben"], &["new-key", "ben"]];
const MAKING_ANNA: [&[&str]; 2] = [&["create", "anna"], &["new-key", "anna"]];
/// What the doctor adds where the network that the variable names has no file.
const EVERY_VERB_REFUSED_UNTIL_THEN: &str =
    "until it is here every other verb is refused, `create` too where a line below names it";

/// What is told of the path from the home, whose name is that of a link without its file.
fn a_link_to_nothing_at(from_home: &str) -> String {
    format!(
        "<home>/{from_home} is a link to a file that is not there: put that file back, or move the link to another place"
    )
}

/// What the system says of the path from the home, which the user may not read.
fn withheld(from_home: &str) -> String {
    format!("<home>/{from_home}: Permission denied (os error 13)")
}

/// What a doctor tells of each check, after its name: whether it passed, and the line.
#[derive(Clone)]
struct Checks {
    config: String,
    cards: String,
    sidecars: String,
    lone_keys: String,
    owner_key: String,
    removed_hosts: String,
    met_members: String,
    others: String,
}

impl Checks {
    /// Those of a disk on which nothing is kept of the network that it works on.
    fn of_nothing_kept_of(network: &str) -> Self {
        Self {
            config: "pass\tno network is here yet: the first session that joins makes `local`"
                .to_owned(),
            cards: "pass\tcards valid: 0".to_owned(),
            sidecars: "pass\tkey files matching: 0".to_owned(),
            lone_keys: "pass\tkey files without a card: 0".to_owned(),
            owner_key: format!(
                "pass\tno owner key of `{network}` is kept here: the machine that made the network keeps it"
            ),
            removed_hosts: format!("pass\tno host taken out of `{network}` is listed here"),
            met_members: format!("pass\tno member met on `{network}` is kept here"),
            others: "pass\tother networks with files here: 0".to_owned(),
        }
    }

    /// Those of the network `local` with its file and its owner key, and nobody in it.
    fn of_local() -> Self {
        Self {
            config: format!("pass\t<home>/{LOCALS_FILE_FROM_HOME} has permissions 0600"),
            owner_key: format!("pass\t<home>/{LOCALS_OWNER_KEY_FROM_HOME} has permissions 0600"),
            ..Self::of_nothing_kept_of("local")
        }
    }

    /// Those of a machine where no network can be made for the cause.
    fn of_no_first_network(cause: &str) -> Self {
        Self {
            config: format!("fail\tno network is here yet, and none can be made: {cause}"),
            ..Self::of_nothing_kept_of("local")
        }
    }
}

/// The words that are refused, the whole of what the keeper tells of them and how it ends.
#[derive(Clone)]
struct Refused<'texts> {
    words: &'texts [&'texts str],
    told: String,
    status: i32,
}

impl<'texts> Refused<'texts> {
    /// The words refused with this told of them, a command after `network` ending with a status of its own.
    fn told(words: &'texts [&'texts str], told: String) -> Self {
        let status = match words {
            ["network", _command, ..] => NOT_DONE,
            _ => REFUSED,
        };
        Self {
            words,
            told,
            status,
        }
    }
}

/// Each of the words refused for the cause, which whoever asks for a member's key is told as what keeps the member away.
fn refused_for<'texts>(cause: &str, words: &[&'texts [&'texts str]]) -> Vec<Refused<'texts>> {
    words
        .iter()
        .map(|&words| {
            let told = match words {
                ["key" | "new-key", member] => told_of_no_member(member, cause),
                _ => format!("{cause}\n"),
            };
            Refused::told(words, told)
        })
        .collect()
}

/// Each of the words, which name a member last, refused by what keeps that member away.
fn no_member_for<'texts>(cause: &str, words: &[&'texts [&'texts str]]) -> Vec<Refused<'texts>> {
    words
        .iter()
        .map(|&words| Refused::told(words, told_of_no_member(words.last().unwrap(), cause)))
        .collect()
}

/// The doctor that fails, with every line it tells.
fn failed_by(checks: &Checks) -> Vec<Refused<'static>> {
    let told = [
        ("config", &checks.config),
        ("cards", &checks.cards),
        ("sidecars", &checks.sidecars),
        ("lone-keys", &checks.lone_keys),
        ("owner-key", &checks.owner_key),
        ("removed-hosts", &checks.removed_hosts),
        ("met-members", &checks.met_members),
        ("others", &checks.others),
    ]
    .map(|(check, line)| format!("{check}\t{line}\n"))
    .concat();
    vec![Refused::told(&["doctor"], told)]
}

/// A state of a machine, and all that is refused in it.
struct State<'texts> {
    of: &'static str,
    variables: Vec<(&'static str, String)>,
    furnish: fn(Home) -> Home,
    /// The path that the user is kept from while the words are asked, with its mode.
    closed: Option<(&'static str, u32)>,
    /// The file whose lock another program holds meanwhile.
    held: Option<&'static str>,
    refused: Vec<Refused<'texts>>,
}

impl State<'_> {
    /// An empty disk with no variable set, on which nothing is asked yet.
    fn of_an_empty_disk(of: &'static str) -> Self {
        Self {
            of,
            variables: Vec::new(),
            furnish: |home| home,
            closed: None,
            held: None,
            refused: Vec::new(),
        }
    }

    /// Every answer that is not wholly the one written down for its words, up to one that changed a file, a directory or a mode, after which the state is another.
    fn answered_otherwise(self, programs: &KeeperBesideAScript, handed: &str) -> Vec<String> {
        let mut home = (self.furnish)(Home::empty("refusing"));
        home.keeper.clone_from(&programs.keeper);
        let root = home.root.to_str().unwrap().to_owned();
        home.variables = self
            .variables
            .into_iter()
            .map(|(name, value)| (name, value.replace("<home>", &root)))
            .collect();
        let stood = (home.files(), home.paths_with_modes());
        let _held = self.held.map(|held| {
            let file = File::open(home.root.join(held)).unwrap();
            file.lock().unwrap();
            file
        });
        assert!(!self.refused.is_empty(), "{}", self.of);
        let mut otherwise = Vec::new();
        for Refused {
            words,
            told,
            status,
        } in self.refused
        {
            let mode_before = self.closed.map(|(path, mode)| {
                let before = fs::metadata(home.root.join(path)).unwrap().permissions();
                home.set_mode(path, mode);
                (path, before)
            });

            let ended = home.asked(words, handed.as_bytes());

            if let Some((path, before)) = mode_before {
                fs::set_permissions(home.root.join(path), before).unwrap();
            }
            let printed = String::from_utf8(ended.stdout.clone()).unwrap();
            let answer = home.without_its_path(&(printed + &told_by(&ended)));
            let changed = (home.files(), home.paths_with_modes()) != stood;
            if answer != told || ended.status.code() != Some(status) || changed {
                let asked: Vec<_> = words.iter().take(2).copied().collect();
                otherwise.push(format!(
                    "{} where {}, {}, the disk {}:\n{}in place of {status} and\n{told}",
                    asked.join(" "),
                    self.of,
                    ended.status,
                    if changed { "changed" } else { "as it was" },
                    shown_in_a_refusal(&answer)
                ));
            }
            if changed {
                break;
            }
        }
        otherwise
    }
}

/// Requires of each state that everything refused in it is told in exactly the words written down and leaves the disk as it was, `keep-network` being handed the text.
#[track_caller]
fn assert_each_is_refused_in_these_words<'texts>(
    states: impl IntoIterator<Item = State<'texts>>,
    handed: &str,
) {
    let programs = KeeperBesideAScript::that_finds_no_fault();
    let otherwise: Vec<String> = states
        .into_iter()
        .flat_map(|state| state.answered_otherwise(&programs, handed))
        .collect();
    assert!(otherwise.is_empty(), "{}", otherwise.join("\n"));
}

/// The text of a network named `office`, which the verb that keeps a text is handed, and the invitation to it.
fn office_elsewhere() -> (String, String) {
    let elsewhere = Home::empty("refusals-from").with_networks(&[OFFICE]);
    let invitation = elsewhere.invitation_to(OFFICE);
    (elsewhere.network_text(OFFICE).0, invitation)
}

/// Anna with her card and her key in the network `local`, of which no file is left.
fn anna_without_a_network(home: Home) -> Home {
    home.with_members(&["anna"]).without_the_network("local")
}

/// The same with neither card nor key, whose directory is left.
fn no_member_without_a_network(home: Home) -> Home {
    let home = anna_without_a_network(home);
    for file in ["anna.yaml", "anna.key"] {
        fs::remove_file(home.among_the_cards(file)).unwrap();
    }
    home
}

/// A link to nothing in the place of the file at the path from the home.
fn with_a_link_to_nothing(home: Home, from_home: &str) -> Home {
    let path = home.root.join(from_home);
    if path.exists() {
        fs::remove_file(&path).unwrap();
    }
    symlink("nowhere", path).unwrap();
    home
}

/// The file at the path from the home moved into a directory of its own, and a link to it in its place.
fn led_away(home: Home, from_home: &str) -> Home {
    let home = home.with_directory(LED_AWAY_TO, PRIVATE_DIRECTORY_MODE);
    let path = home.root.join(from_home);
    let moved = home.root.join(LED_AWAY_TO).join(path.file_name().unwrap());
    fs::rename(&path, &moved).unwrap();
    symlink(moved, path).unwrap();
    home
}

/// The home with an empty file of the members met on `office`.
fn with_a_file_of_the_members_met(home: Home) -> Home {
    let home = home.with_directory(MET_FROM_HOME, PRIVATE_DIRECTORY_MODE);
    fs::write(home.root.join(MET_ON_OFFICE_FROM_HOME), "").unwrap();
    home
}

/// The networks' directory with nothing in it.
fn no_network(home: Home) -> Home {
    home.with_directory(NETWORKS_FROM_HOME, PRIVATE_DIRECTORY_MODE)
}

/// Each variable that a refusal is over, and whether the keeper that a server asks reads it.
const READ_FOR_A_SERVER: [(&str, bool); 6] = [
    (INVITATION_VARIABLE, true),
    (NETWORK_VARIABLE, true),
    (CARDS_VARIABLE, true),
    ("HOME", true),
    ("XDG_RUNTIME_DIR", true),
    (OWNER_KEY_VARIABLE.name(), false),
];

/// A refusal over a variable: the one it is over, what the variables hold, what stands and what is closed, and the words refused.
struct OverAVariable {
    variable: &'static str,
    variables: Vec<(&'static str, String)>,
    furnish: fn(Home) -> Home,
    closed: Option<(&'static str, u32)>,
    refused: Vec<&'static [&'static str]>,
}

impl OverAVariable {
    /// One over the variable on an empty disk, where none is set and nothing is asked yet.
    fn over(variable: &'static str) -> Self {
        Self {
            variable,
            variables: Vec::new(),
            furnish: |home| home,
            closed: None,
            refused: Vec::new(),
        }
    }
}

impl Home {
    /// What the keeper tells of the words it refuses, asked from a directory that is gone.
    fn told_from_a_directory_that_is_gone(&self, words: &[&str]) -> String {
        const FROM_NOWHERE: &str = "rmdir \"$PWD\" && exec \"$0\" \"$@\"";
        let gone = self.root.join("gone");
        fs::create_dir(&gone).unwrap();
        let keeper = self.keeper.to_str().unwrap();
        let ended = self
            .command(
                Path::new("/bin/sh"),
                &[&["-c", FROM_NOWHERE, keeper], words].concat(),
            )
            .current_dir(&gone)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert!(!ended.status.success(), "{words:?}");
        told_by(&ended)
    }
}

/// What a session asks its keeper.
const ASKED_BY_A_SESSION: [&[&str]; 2] = [&["network"], &["key", "anna"]];

/// Every refusal over a variable.
fn refusals_over_a_variable() -> Vec<OverAVariable> {
    let (_handed, invitation) = office_elsewhere();
    let invited = (INVITATION_VARIABLE, invitation);
    let with_a_typed_one = |typed| [&ASKED_BY_A_SESSION[..], &[typed]].concat();
    let creating: &[&str] = &["network", "create", "local"];
    let preparing: &[&str] = &["network", "prepare-host", OFFICE, DOMAIN];
    let over = OverAVariable::over;
    vec![
        OverAVariable {
            variables: vec![(INVITATION_VARIABLE, "no invitation".to_owned())],
            refused: with_a_typed_one(preparing),
            ..over(INVITATION_VARIABLE)
        },
        OverAVariable {
            variables: vec![invited.clone(), (NETWORK_VARIABLE, "home".to_owned())],
            refused: with_a_typed_one(&["network", "prepare-host", "home", DOMAIN]),
            ..over(INVITATION_VARIABLE)
        },
        OverAVariable {
            variables: vec![invited.clone()],
            furnish: |home| home.with_networks(&[OFFICE]),
            refused: with_a_typed_one(preparing),
            ..over(INVITATION_VARIABLE)
        },
        OverAVariable {
            refused: vec![preparing],
            ..over(INVITATION_VARIABLE)
        },
        OverAVariable {
            variables: vec![(NETWORK_VARIABLE, "An Office".to_owned())],
            refused: ASKED_BY_A_SESSION.to_vec(),
            ..over(NETWORK_VARIABLE)
        },
        OverAVariable {
            furnish: |home| home.with_networks(&["home", OFFICE]),
            refused: with_a_typed_one(&["list"]),
            ..over(NETWORK_VARIABLE)
        },
        OverAVariable {
            variables: vec![invited],
            refused: vec![preparing],
            ..over(OWNER_KEY_VARIABLE.name())
        },
        OverAVariable {
            refused: vec![&["network", "show-owner-key", OFFICE]],
            ..over(OWNER_KEY_VARIABLE.name())
        },
        OverAVariable {
            variables: vec![(OWNER_KEY_VARIABLE.name(), "no key".to_owned())],
            furnish: |home| home.with_networks(&[OFFICE]),
            refused: vec![preparing],
            ..over(OWNER_KEY_VARIABLE.name())
        },
        OverAVariable {
            variables: vec![(CARDS_VARIABLE, LINE_WITH_A_SECRET.to_owned())],
            refused: with_a_typed_one(creating),
            ..over(CARDS_VARIABLE)
        },
        OverAVariable {
            variables: vec![(CARDS_VARIABLE, "cards".to_owned())],
            refused: with_a_typed_one(creating),
            ..over(CARDS_VARIABLE)
        },
        OverAVariable {
            furnish: |home| home.with_members(&["anna"]),
            closed: Some((CARDS_OF_LOCAL_FROM_HOME, UNREADABLE_FILE_MODE)),
            refused: vec![
                &["key", "anna"],
                &["new-key", "ben"],
                &["create", "ben"],
                &["members"],
                &["list"],
            ],
            ..over(CARDS_VARIABLE)
        },
        OverAVariable {
            variables: vec![("HOME", String::new())],
            refused: with_a_typed_one(creating),
            ..over("HOME")
        },
        OverAVariable {
            variables: vec![("XDG_RUNTIME_DIR", "<home>/runtime".to_owned())],
            furnish: |home| home.with_directory("runtime", PRIVATE_DIRECTORY_MODE),
            closed: Some(("runtime", UNWRITABLE_DIRECTORY_MODE)),
            refused: vec![&["network"], creating],
            ..over("XDG_RUNTIME_DIR")
        },
    ]
}

#[test]
fn a_refusal_ends_with_the_start_that_a_running_server_needs_where_it_is_over_a_variable_read_for_one()
 {
    for OverAVariable {
        variable,
        variables,
        furnish,
        closed,
        refused,
    } in refusals_over_a_variable()
    {
        let mut home = furnish(Home::empty("over-a-variable"));
        let root = home.root.to_str().unwrap().to_owned();
        home.variables = variables
            .into_iter()
            .map(|(name, value)| (name, value.replace("<home>", &root)))
            .collect();
        if let Some((path, mode)) = closed {
            home.set_mode(path, mode);
        }
        let (_name, read_for_a_server) = READ_FOR_A_SERVER
            .into_iter()
            .find(|(name, _read)| *name == variable)
            .unwrap();
        for words in refused {
            let told = home.told_from_a_directory_that_is_gone(words);

            let case = format!("{words:?}: {}", shown_in_a_refusal(&told));
            assert_eq!(
                told.ends_with(&format!(". {STARTED_AGAIN}\n")),
                read_for_a_server,
                "{case}"
            );
            assert_eq!(
                told.matches(STARTED_AGAIN).count(),
                usize::from(read_for_a_server),
                "{case}"
            );
        }
        if let Some((path, _mode)) = closed {
            home.set_mode(path, PRIVATE_DIRECTORY_MODE);
        }
    }
}

/// The words of every verb but the doctor, whose answer is of many lines where it checks the files.
fn every_verb_but_the_doctor() -> Vec<&'static [&'static str]> {
    TABLE
        .iter()
        .map(|row| row.words)
        .filter(|words| **words != ["doctor"])
        .collect()
}

#[test]
fn what_the_table_and_its_sentences_refuse_changes_nothing_on_the_disk() {
    const INVITED_ONLY: &str = "network office has no file here, only the invitation to it in ESTAFETTE_INVITATION: `estafette-keeper network join \"$ESTAFETTE_INVITATION\"` keeps it here";
    let (handed, invitation) = office_elsewhere();
    let every_verb: Vec<_> = TABLE.iter().map(|row| row.words).collect();
    let needing_the_file: Vec<_> = TABLE
        .iter()
        .filter(|row| matches!(row.invited_only, Does::Refused))
        .map(|row| row.words)
        .collect();
    let invited = (INVITATION_VARIABLE, invitation);
    let named = (NETWORK_VARIABLE, OFFICE.to_owned());
    let no_office = no_network_here(OFFICE);
    let state = State::of_an_empty_disk;
    let states = [
        State {
            variables: vec![invited.clone()],
            refused: refused_for(INVITED_ONLY, &needing_the_file),
            ..state("an invitation alone names the network")
        },
        State {
            variables: vec![invited.clone(), named.clone()],
            refused: refused_for(INVITED_ONLY, &needing_the_file),
            ..state("an invitation and the variable name the network")
        },
        State {
            variables: vec![named],
            refused: [
                refused_for(&no_office, &every_verb_but_the_doctor()),
                failed_by(&Checks {
                    config: format!("fail\t{no_office}; {EVERY_VERB_REFUSED_UNTIL_THEN}"),
                    ..Checks::of_nothing_kept_of(OFFICE)
                }),
            ]
            .concat(),
            ..state("the variable alone names the network")
        },
        State {
            variables: vec![(INVITATION_VARIABLE, "no invitation".to_owned())],
            refused: refused_for(
                &no_invitation("the text must start with `estafette-invite-1:`"),
                &every_verb,
            ),
            ..state("the invitation cannot be read")
        },
        State {
            variables: vec![invited.clone(), (NETWORK_VARIABLE, "home".to_owned())],
            refused: refused_for(&invited_to_office_and_named("home"), &every_verb),
            ..state("the variable names another network than the invitation")
        },
        State {
            variables: vec![invited],
            furnish: |home| home.with_networks(&[OFFICE]),
            refused: refused_for(&another_office_stands_here(NAMING_OFFICE), &every_verb),
            ..state("the network of the invited name is another")
        },
        State {
            furnish: |home| home.with_networks(&["home", OFFICE]),
            refused: refused_for(&several_networks("home, office"), &every_verb),
            ..state("several networks stand and none is named")
        },
    ];

    assert_each_is_refused_in_these_words(states, &handed);
}

#[test]
fn a_text_that_names_another_network_is_refused_by_the_link_to_nothing_in_the_place_of_the_file() {
    let (handed, _invitation) = office_elsewhere();
    let home = Home::empty("refusals-named").with_networks(&["local"]);
    let home = with_a_link_to_nothing(home, LOCALS_FILE_FROM_HOME);

    let refused = home.keep_network(naming(OFFICE, &handed).as_bytes());

    assert_eq!(
        home.without_its_path(&refusal_of(&refused)),
        format!("{}\n", a_link_to_nothing_at(LOCALS_FILE_FROM_HOME))
    );
}

#[test]
fn a_networks_file_that_no_verb_can_serve_is_refused_and_changes_nothing_on_the_disk() {
    let (handed, _invitation) = office_elsewhere();
    let host = host_line(3, "garden");
    let reading_it: [&[&str]; 7] = [
        &["network"],
        &["keep-network"],
        &["network", "show-invitation", "local"],
        &["network", "show-owner-key", "local"],
        &["network", "certify", "local", &host],
        &["network", "add-host", "local", &host],
        &["network", "prepare-host", "local", DOMAIN],
    ];
    let reading_or_making_it = [&reading_it[..], &[&["network", "create", "local"][..]]].concat();
    let failed_config = |cause: &str| Checks {
        config: format!("fail\t{cause}"),
        ..Checks::of_local()
    };
    let linked = a_link_to_nothing_at(LOCALS_FILE_FROM_HOME);
    let out_of_reach = withheld(LOCALS_FILE_FROM_HOME);
    let of_no_owner = format!("<home>/{LOCALS_FILE_FROM_HOME}: {OWNER_IS_NO_KEY}");
    let of_no_host = format!("<home>/{LOCALS_FILE_FROM_HOME}: {HOST_IS_NO_KEY}");
    let state = State::of_an_empty_disk;
    let states = [
        State {
            furnish: |home| {
                with_a_link_to_nothing(home.with_networks(&["local"]), LOCALS_FILE_FROM_HOME)
            },
            refused: [
                refused_for(&linked, &reading_or_making_it),
                failed_by(&failed_config(&linked)),
            ]
            .concat(),
            ..state("the network's file is a link to nothing")
        },
        State {
            furnish: |home| led_away(home.with_networks(&["local"]), LOCALS_FILE_FROM_HOME),
            closed: Some((LED_AWAY_TO, UNREADABLE_FILE_MODE)),
            refused: [
                refused_for(&out_of_reach, &reading_or_making_it),
                failed_by(&Checks {
                    others: format!("fail\t{out_of_reach}; other networks with files here: 0"),
                    ..failed_config(&out_of_reach)
                }),
            ]
            .concat(),
            ..state("the network's file is a link into a closed directory")
        },
        State {
            furnish: |home| home.with_networks(&["local"]),
            closed: Some((LOCALS_FILE_FROM_HOME, UNREADABLE_FILE_MODE)),
            refused: [
                refused_for(
                    &format!(
                        "{out_of_reach}; open <home>/{LOCALS_FILE_FROM_HOME} to the user of this session alone"
                    ),
                    &ASKING_FOR_THE_NETWORK,
                ),
                refused_for(&out_of_reach, &[&["network", "show-invitation", "local"]]),
            ]
            .concat(),
            ..state("the network's file is closed")
        },
        State {
            furnish: |home| {
                let home = home.with_networks(&["local"]);
                let broken = with_an_owner_of_no_key(&home.local_network());
                fs::write(home.network_file("local"), broken).unwrap();
                home
            },
            refused: [
                refused_for(&of_no_owner, &reading_it),
                failed_by(&failed_config(&of_no_owner)),
            ]
            .concat(),
            ..state("the network's owner is no key")
        },
        State {
            furnish: |home| {
                let home = home.with_networks(&["local"]);
                let broken = with_a_host_of_no_key(&home.local_network());
                fs::write(home.network_file("local"), broken).unwrap();
                home
            },
            refused: [
                refused_for(&of_no_host, &reading_it),
                failed_by(&failed_config(&of_no_host)),
            ]
            .concat(),
            ..state("a host of the network is no key")
        },
    ];

    assert_each_is_refused_in_these_words(states, &handed);
}

#[test]
fn an_owner_key_of_another_network_and_a_second_name_are_refused_and_change_nothing_on_the_disk() {
    let host = host_line(3, "garden");
    let certifying = ["network", "certify", "local", &host];
    let states = [
        State {
            furnish: |home| {
                let home = home.with_networks(&["local"]);
                let another = Home::empty("refusals-other").with_networks(&["local"]);
                fs::copy(
                    another.owner_key_file("local"),
                    home.owner_key_file("local"),
                )
                .unwrap();
                home
            },
            refused: [
                refused_for(
                    OWNER_KEY_OF_ANOTHER,
                    &[
                        &certifying,
                        &["network", "show-owner-key", "local"],
                        &["network", "prepare-host", "local", DOMAIN],
                    ],
                ),
                failed_by(&Checks {
                    owner_key: format!("fail\t{OWNER_KEY_OF_ANOTHER}"),
                    ..Checks::of_local()
                }),
            ]
            .concat(),
            ..State::of_an_empty_disk("the owner key is another network's")
        },
        State {
            refused: vec![Refused {
                words: &["create", "anna", "ben"],
                told: "a member has one name, so give it once: `estafette-keeper create anna`\n"
                    .to_owned(),
                status: NOT_UNDERSTOOD,
            }],
            ..State::of_an_empty_disk("two names are given")
        },
    ];

    assert_each_is_refused_in_these_words(states, "");
}

/// What a person does where the cards of `local` are closed to the user.
fn cards_opened() -> String {
    format!(
        "open <home>/{CARDS_OF_LOCAL_FROM_HOME} to the user of this session alone; or {GIVEN_ELSEWHERE}. {STARTED_AGAIN}"
    )
}

#[test]
fn what_is_kept_of_members_and_closed_is_refused_and_changes_nothing_on_the_disk() {
    let unread = format!(
        "the card registry at <home>/{CARDS_OF_LOCAL_FROM_HOME} could not be read: Permission denied (os error 13); {}",
        cards_opened()
    );
    let unmade =
        format!("cannot create <home>/{CARDS_OF_LOCAL_FROM_HOME}: Permission denied (os error 13)");
    let states = [
        State {
            furnish: |home| home.with_members(&["anna"]),
            closed: Some((CARDS_OF_LOCAL_FROM_HOME, UNREADABLE_FILE_MODE)),
            refused: [
                refused_for(&unread, &[&["members"], &["list"], &["key", "anna"]]),
                no_member_for(&format!("{unmade}; {}", cards_opened()), &MAKING_BEN),
                failed_by(&Checks {
                    cards: format!("fail\tno card can be made here: {unmade}; {GIVEN_ELSEWHERE}"),
                    ..Checks::of_local()
                }),
            ]
            .concat(),
            ..State::of_an_empty_disk("the cards' directory is closed")
        },
        State {
            variables: vec![(NETWORK_VARIABLE, OFFICE.to_owned())],
            furnish: |home| with_a_file_of_the_members_met(home.with_networks(&[OFFICE])),
            closed: Some((MET_ON_OFFICE_FROM_HOME, UNREADABLE_FILE_MODE)),
            refused: refused_for(
                &format!("cannot read {}", withheld(MET_ON_OFFICE_FROM_HOME)),
                &[&["cards"], &["keep-cards"]],
            ),
            ..State::of_an_empty_disk("the file of the members met is closed")
        },
    ];

    assert_each_is_refused_in_these_words(states, "");
}

/// The words that make the network `local`, each refused for the cause: `network`, `create` and `new-key` with what a person does, and the doctor as well.
fn no_first_network_for<'texts>(
    cause: &str,
    act: &str,
    making_a_file: &[&'texts [&'texts str]],
) -> Vec<Refused<'texts>> {
    let with_its_act = format!("{cause}{act}");
    [
        refused_for(cause, making_a_file),
        refused_for(&with_its_act, &ASKING_FOR_THE_NETWORK),
        refused_for(&with_its_act, &MAKING_BEN),
        failed_by(&Checks::of_no_first_network(&with_its_act)),
    ]
    .concat()
}

#[test]
fn a_first_network_whose_directory_takes_none_is_refused_and_changes_nothing_on_the_disk() {
    let (handed, invitation) = office_elsewhere();
    let typed: [&[&str]; 2] = [
        &["network", "create", "local"],
        &["network", "join", &invitation],
    ];
    let making_a_file = [&[&["keep-network"][..]][..], &typed[..]].concat();
    let unlisted = withheld(NETWORKS_FROM_HOME);
    let telling_of_the_directory_alone: Vec<_> = TABLE
        .iter()
        .map(|row| row.words)
        .filter(|words| {
            !MAKING_BEN.contains(words)
                && !ASKING_FOR_THE_NETWORK.contains(words)
                && **words != ["key", "anna"]
        })
        .collect();
    let state = State::of_an_empty_disk;
    let states = [
        State {
            furnish: no_network,
            closed: Some((NETWORKS_FROM_HOME, UNWRITABLE_DIRECTORY_MODE)),
            refused: no_first_network_for(
                &format!("cannot write a network in {unlisted}"),
                &format!("; let the user of this session write in <home>/{NETWORKS_FROM_HOME}"),
                &making_a_file,
            ),
            ..state("the networks' directory takes no file")
        },
        State {
            furnish: no_network,
            closed: Some((NETWORKS_FROM_HOME, OPEN_DIRECTORY_MODE)),
            refused: no_first_network_for(
                &format!(
                    "cannot create <home>/{NETWORKS_FROM_HOME}: <home>/{NETWORKS_FROM_HOME} already exists and is mode 0755, which grants access to group or other; it must be a directory of yours with no access for group or other: run `chmod 700 '<home>/{NETWORKS_FROM_HOME}'`"
                ),
                "",
                &making_a_file,
            ),
            ..state("the networks' directory is open to others")
        },
        State {
            furnish: |home| home.with_directory(CONFIGURATION_FROM_HOME, PRIVATE_DIRECTORY_MODE),
            closed: Some((CONFIGURATION_FROM_HOME, UNWRITABLE_DIRECTORY_MODE)),
            refused: no_first_network_for(
                "cannot create <home>/.config/estafette: Permission denied (os error 13)",
                "; let the user of this session write in <home>/.config",
                &making_a_file,
            ),
            ..state("the networks' directory cannot be made")
        },
        State {
            furnish: no_network,
            closed: Some((NETWORKS_FROM_HOME, UNLISTABLE_DIRECTORY_MODE)),
            refused: [
                refused_for(&unlisted, &telling_of_the_directory_alone),
                refused_for(
                    &format!(
                        "{unlisted}; open <home>/{NETWORKS_FROM_HOME} to the user of this session alone"
                    ),
                    &[
                        &ASKING_FOR_THE_NETWORK[..],
                        &MAKING_BEN,
                        &[&["key", "anna"]],
                    ]
                    .concat(),
                ),
                refused_for(&format!("cannot open {unlisted}"), &typed),
            ]
            .concat(),
            ..state("the networks' directory cannot be listed")
        },
    ];

    assert_each_is_refused_in_these_words(states, &handed);
}

#[test]
fn what_stands_in_the_place_of_a_first_network_is_refused_and_changes_nothing_on_the_disk() {
    let (handed, invitation) = office_elsewhere();
    let creating: &[&str] = &["network", "create", "local"];
    let joining: &[&str] = &["network", "join", &invitation];
    let of_no_key = format!(
        "<home>/{LOCALS_OWNER_KEY_FROM_HOME}: the owner key is not usable: a key is exactly 64 hexadecimal characters, found 6"
    );
    let owner_linked = a_link_to_nothing_at(LOCALS_OWNER_KEY_FROM_HOME);
    let office_linked = a_link_to_nothing_at(OFFICES_FILE_FROM_HOME);
    let failed_owner_key = |cause: &str| Checks {
        owner_key: format!("fail\t{cause}"),
        ..Checks::of_no_first_network(cause)
    };
    let failed_office = |line: String| Checks {
        config: format!("fail\t{line}"),
        ..Checks::of_nothing_kept_of(OFFICE)
    };
    let making_a_network = [&[&["network"][..]][..], &MAKING_BEN[..]].concat();
    let state = State::of_an_empty_disk;
    let states = [
        State {
            furnish: |home| {
                let home = no_network(home);
                fs::write(home.owner_key_file("local"), "no key").unwrap();
                home
            },
            refused: [
                refused_for(&of_no_key, &making_a_network),
                failed_by(&failed_owner_key(&of_no_key)),
            ]
            .concat(),
            ..state("the owner key left alone is none")
        },
        State {
            furnish: |home| with_a_link_to_nothing(no_network(home), LOCALS_OWNER_KEY_FROM_HOME),
            refused: [
                refused_for(
                    &owner_linked,
                    &[&making_a_network[..], &[creating]].concat(),
                ),
                failed_by(&failed_owner_key(&owner_linked)),
            ]
            .concat(),
            ..state("the owner key is a link to nothing")
        },
        State {
            furnish: |home| {
                let home = home.with_networks(&["local"]);
                fs::remove_file(home.network_file("local")).unwrap();
                led_away(home, LOCALS_OWNER_KEY_FROM_HOME)
            },
            closed: Some((LED_AWAY_TO, UNREADABLE_FILE_MODE)),
            refused: refused_for(&withheld(LOCALS_OWNER_KEY_FROM_HOME), &making_a_network),
            ..state("the owner key left alone is a link into a closed directory")
        },
        State {
            variables: vec![(NETWORK_VARIABLE, OFFICE.to_owned())],
            furnish: |home| with_a_link_to_nothing(no_network(home), OFFICES_FILE_FROM_HOME),
            refused: [
                refused_for(&office_linked, &every_verb_but_the_doctor()),
                refused_for(&office_linked, &[&["network", "create", OFFICE], joining]),
                failed_by(&failed_office(format!(
                    "{office_linked}; {EVERY_VERB_REFUSED_UNTIL_THEN}"
                ))),
            ]
            .concat(),
            ..state("the file of the network that the variable names is a link to nothing")
        },
        State {
            variables: vec![(INVITATION_VARIABLE, invitation.clone())],
            furnish: |home| with_a_link_to_nothing(no_network(home), OFFICES_FILE_FROM_HOME),
            refused: [
                refused_for(
                    &office_linked,
                    &[
                        &["network"],
                        &["keep-network"],
                        joining,
                        &["network", "prepare-host", OFFICE, DOMAIN],
                    ],
                ),
                failed_by(&failed_office(office_linked.clone())),
            ]
            .concat(),
            ..state("the file of the invited network is a link to nothing")
        },
    ];

    assert_each_is_refused_in_these_words(states, &handed);
}

#[test]
fn a_name_that_is_taken_is_refused_without_a_network_and_changes_nothing_on_the_disk() {
    let card_linked = a_link_to_nothing_at(ANNAS_CARD_FROM_HOME);
    let key_linked = a_link_to_nothing_at(ANNAS_KEY_FROM_HOME);
    let asking_for_anna = [&MAKING_ANNA[..], &[&["key", "anna"][..]]].concat();
    let making_anna_is =
        |told: &str| MAKING_ANNA.map(|words| Refused::told(words, format!("{told}\n")));
    let nothing_kept = || Checks::of_nothing_kept_of("local");
    let state = State::of_an_empty_disk;
    let states = [
        State {
            furnish: anna_without_a_network,
            refused: making_anna_is(ANNA_IS_KEPT_ALREADY).to_vec(),
            ..state("anna is here")
        },
        State {
            furnish: |home| {
                let home = anna_without_a_network(home);
                fs::remove_file(home.among_the_cards("anna.yaml")).unwrap();
                fs::write(home.among_the_cards("anna.key"), "no key").unwrap();
                home
            },
            held: Some(ANNAS_KEY_FROM_HOME),
            refused: MAKING_ANNA
                .map(|words| Refused {
                    words,
                    told: "No member named anna was made, since another running session holds its key. Try again shortly.\n".to_owned(),
                    status: HELD_BY_A_LIVING_SESSION,
                })
                .to_vec(),
            ..state("a broken key without its card is held")
        },
        State {
            furnish: |home| {
                with_a_link_to_nothing(no_member_without_a_network(home), ANNAS_CARD_FROM_HOME)
            },
            refused: [
                no_member_for(&card_linked, &asking_for_anna),
                failed_by(&Checks { cards: format!("fail\t{card_linked}"), ..nothing_kept() }),
            ]
            .concat(),
            ..state("the card is a link to nothing")
        },
        State {
            furnish: |home| led_away(anna_without_a_network(home), ANNAS_CARD_FROM_HOME),
            closed: Some((LED_AWAY_TO, UNREADABLE_FILE_MODE)),
            refused: [
                making_anna_is(ANNA_IS_KEPT_ALREADY).to_vec(),
                vec![Refused::told(&["key", "anna"], format!("{CANNOT_BE_USED}\n"))],
                failed_by(&Checks { cards: format!("fail\tcannot read {}", withheld(ANNAS_CARD_FROM_HOME)), ..nothing_kept() }),
            ]
            .concat(),
            ..state("the card is a link into a closed directory")
        },
        State {
            furnish: |home| {
                with_a_link_to_nothing(no_member_without_a_network(home), ANNAS_KEY_FROM_HOME)
            },
            refused: [
                no_member_for(&key_linked, &asking_for_anna),
                failed_by(&Checks { lone_keys: format!("fail\t{key_linked}"), ..nothing_kept() }),
            ]
            .concat(),
            ..state("the key without its card is a link to nothing")
        },
        State {
            furnish: |home| {
                with_a_link_to_nothing(anna_without_a_network(home), ANNAS_KEY_FROM_HOME)
            },
            refused: [
                no_member_for(&key_linked, &[&["key", "anna"]]),
                failed_by(&Checks {
                    cards: "pass\tcards valid: 1".to_owned(),
                    sidecars: format!("fail\t{key_linked}"),
                    ..nothing_kept()
                }),
            ]
            .concat(),
            ..state("the key beside its card is a link to nothing")
        },
    ];

    assert_each_is_refused_in_these_words(states, "");
}

#[test]
fn a_member_whose_directory_takes_none_is_refused_without_a_network_and_changes_nothing_on_the_disk()
 {
    let (_handed, invitation) = office_elsewhere();
    let unwritten = format!(
        "cannot write a card in {}",
        withheld(CARDS_OF_LOCAL_FROM_HOME)
    );
    let unopened = format!("cannot open {}", withheld(CARDS_OF_LOCAL_FROM_HOME));
    let unmade = "cannot create <home>/above/cards/local: Permission denied (os error 13)";
    let failed_cards = |cause: &str| Checks {
        cards: format!("fail\tno card can be made here: {cause}; {GIVEN_ELSEWHERE}"),
        ..Checks::of_nothing_kept_of("local")
    };
    let state = State::of_an_empty_disk;
    let states = [
        State {
            furnish: anna_without_a_network,
            closed: Some((CARDS_OF_LOCAL_FROM_HOME, UNWRITABLE_DIRECTORY_MODE)),
            refused: no_member_for(&format!("{unwritten}; {}", cards_opened()), &MAKING_BEN),
            ..state("the cards' directory takes no file")
        },
        State {
            furnish: anna_without_a_network,
            closed: Some((CARDS_OF_LOCAL_FROM_HOME, UNLISTABLE_DIRECTORY_MODE)),
            refused: [
                refused_for(&unopened, &MAKING_BEN),
                failed_by(&Checks {
                    others: format!(
                        "fail\t{}; other networks with files here: 0",
                        withheld(CARDS_OF_LOCAL_FROM_HOME)
                    ),
                    ..failed_cards(&unwritten)
                }),
            ]
            .concat(),
            ..state("the cards' directory cannot be listed")
        },
        State {
            variables: vec![(
                CARDS_VARIABLE,
                format!("<home>/missing/../{ABOVE_THE_CARDS_GIVEN}/cards"),
            )],
            furnish: |home| home.with_directory(ABOVE_THE_CARDS_GIVEN, PRIVATE_DIRECTORY_MODE),
            closed: Some((ABOVE_THE_CARDS_GIVEN, UNWRITABLE_DIRECTORY_MODE)),
            refused: [
                no_member_for(
                    &format!(
                        "{unmade}; let the user of this session write in <home>/{ABOVE_THE_CARDS_GIVEN}; or {GIVEN_ELSEWHERE}. {STARTED_AGAIN}"
                    ),
                    &MAKING_BEN,
                ),
                failed_by(&failed_cards(unmade)),
            ]
            .concat(),
            ..state("the cards are given through a missing directory")
        },
        State {
            variables: vec![(INVITATION_VARIABLE, invitation)],
            furnish: with_a_file_of_the_members_met,
            closed: Some((MET_ON_OFFICE_FROM_HOME, UNREADABLE_FILE_MODE)),
            refused: refused_for(
                &format!("cannot read {}", withheld(MET_ON_OFFICE_FROM_HOME)),
                &[&["cards"], &["keep-cards"]],
            ),
            ..state("the members met of an invited network are closed")
        },
    ];

    assert_each_is_refused_in_these_words(states, "");
}

#[test]
fn cards_given_through_a_missing_directory_are_kept_where_it_leads_and_it_is_not_made() {
    let home = Home::empty("cards-through");
    let given = home.root.join("missing/../cards");
    let home = home.with_variable(CARDS_VARIABLE, given.to_str().unwrap());

    let made = printed_by(&home.keeper(&["new-key", "anna"]));

    assert_eq!(printed_by(&home.keeper(&["key", "anna"])), made);
    assert!(home.root.join("cards/local/anna.key").exists());
    assert!(!home.root.join("missing").exists());
}
