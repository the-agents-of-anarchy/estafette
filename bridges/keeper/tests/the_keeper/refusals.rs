//! The closed list of what the keeper refuses, point 6 of spec/the-program-keeps-no-identity-file.md and what the disk or a file keeps from it: after each refusal the disk is as it was before.

use std::os::unix::fs::symlink;

use estafette_trace::OWNER_KEY_VARIABLE;

use super::super::home::{DOMAIN, LINE_WITH_A_SECRET, STARTED_AGAIN, host_line};
use super::kept_on_a_disk::{
    UNLISTABLE_DIRECTORY_MODE, with_a_host_of_no_key, with_an_owner_of_no_key,
};
use super::place::{Does, OFFICE, TABLE};
use super::*;
use crate::programs::KeeperBesideAScript;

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
/// The verbs that make the first network, and the one that tells whether it can be made.
const NEEDING_A_FIRST_NETWORK: [&[&str]; 4] = [
    &["network"],
    &["create", "ben"],
    &["new-key", "ben"],
    &["doctor"],
];
/// The verbs that make a further member, and the one that tells whether one can be made.
const NEEDING_A_NEW_MEMBER: [&[&str]; 3] = [&["create", "ben"], &["new-key", "ben"], &["doctor"]];
const MAKING_ANNA: [&[&str]; 2] = [&["create", "anna"], &["new-key", "anna"]];
/// The verbs that read or make the card and the key of anna, and the one that tells of both.
const ASKING_FOR_ANNA: [&[&str]; 4] = [
    &["create", "anna"],
    &["new-key", "anna"],
    &["key", "anna"],
    &["doctor"],
];

/// What is told of the path from the home, whose name is that of a link without its file.
fn a_link_to_nothing_at(from_home: &str) -> String {
    format!(
        "<home>/{from_home} is a link to a file that is not there: put that file back, or move the link to another place"
    )
}

/// A state in which each of the words is refused, and what every refusal tells.
struct State<'texts> {
    of: &'static str,
    variables: Vec<(&'static str, String)>,
    furnish: fn(Home) -> Home,
    /// The path that the user is kept from while the words are asked, with its mode.
    closed: Option<(&'static str, u32)>,
    /// The file whose lock another program holds meanwhile.
    held: Option<&'static str>,
    refused: Vec<&'texts [&'texts str]>,
    told: String,
}

impl State<'_> {
    /// An empty disk with no variable set, on which nothing is asked yet.
    fn of_an_empty_disk<Told: Into<String>>(of: &'static str, told: Told) -> Self {
        Self {
            of,
            variables: Vec::new(),
            furnish: |home| home,
            closed: None,
            held: None,
            refused: Vec::new(),
            told: told.into(),
        }
    }

    /// Requires that each of the words is refused for the cause of the state and changes no file, no directory and no mode.
    fn assert_refuses_and_changes_nothing(self, programs: &KeeperBesideAScript, handed: &str) {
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
        for words in self.refused {
            let mode_before = self.closed.map(|(path, mode)| {
                let before = fs::metadata(home.root.join(path)).unwrap().permissions();
                home.set_mode(path, mode);
                (path, before)
            });

            let ended = home.asked(words, handed.as_bytes());

            if let Some((path, before)) = mode_before {
                fs::set_permissions(home.root.join(path), before).unwrap();
            }
            let asked: Vec<_> = words.iter().take(2).copied().collect();
            let case = format!("{} where {}", asked.join(" "), self.of);
            assert!(
                ended.status.code().is_some_and(|status| status != 0),
                "{case}"
            );
            let printed = String::from_utf8(ended.stdout.clone()).unwrap();
            let told = home.without_its_path(&(printed + &told_by(&ended)));
            assert!(
                told.contains(&self.told),
                "{case}: {}",
                shown_in_a_refusal(&told)
            );
            assert_eq!((home.files(), home.paths_with_modes()), stood, "{case}");
        }
    }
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

#[test]
fn what_the_table_and_its_sentences_refuse_changes_nothing_on_the_disk() {
    let programs = KeeperBesideAScript::that_finds_no_fault();
    let (handed, invitation) = office_elsewhere();
    let every_verb: Vec<_> = TABLE.iter().map(|row| row.words).collect();
    let needing_the_file: Vec<_> = TABLE
        .iter()
        .filter(|row| matches!(row.invited_only, Does::Refused))
        .map(|row| row.words)
        .collect();
    let invited = (INVITATION_VARIABLE, invitation);
    let named = (NETWORK_VARIABLE, OFFICE.to_owned());
    let empty = State::of_an_empty_disk::<&str>;
    for state in [
        State {
            variables: vec![invited.clone()],
            refused: needing_the_file.clone(),
            ..empty(
                "an invitation alone names the network",
                "network office has no file here, only the invitation to it",
            )
        },
        State {
            variables: vec![invited.clone(), named.clone()],
            refused: needing_the_file,
            ..empty(
                "an invitation and the variable name the network",
                "network office has no file here, only the invitation to it",
            )
        },
        State {
            variables: vec![named],
            refused: every_verb.clone(),
            ..empty(
                "the variable alone names the network",
                "there is no network office here: ",
            )
        },
        State {
            variables: vec![(INVITATION_VARIABLE, "no invitation".to_owned())],
            refused: every_verb.clone(),
            ..empty("the invitation cannot be read", "holds no invitation")
        },
        State {
            variables: vec![invited.clone(), (NETWORK_VARIABLE, "home".to_owned())],
            refused: every_verb.clone(),
            ..empty(
                "the variable names another network than the invitation",
                "is of another network than home",
            )
        },
        State {
            variables: vec![invited],
            furnish: |home| home.with_networks(&[OFFICE]),
            refused: every_verb.clone(),
            ..empty(
                "the network of the invited name is another",
                "another secret or owner",
            )
        },
        State {
            furnish: |home| home.with_networks(&["home", OFFICE]),
            refused: every_verb,
            ..empty(
                "several networks stand and none is named",
                "There are several networks here and none is named `local`: ",
            )
        },
    ] {
        state.assert_refuses_and_changes_nothing(&programs, &handed);
    }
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
fn what_no_verb_can_serve_is_refused_and_changes_nothing_on_the_disk() {
    let programs = KeeperBesideAScript::that_finds_no_fault();
    let (handed, _invitation) = office_elsewhere();
    let host = host_line(3, "garden");
    let reading_the_networks_file = [
        &["network"][..],
        &["keep-network"],
        &["doctor"],
        &["network", "show-invitation", "local"],
        &["network", "show-owner-key", "local"],
        &["network", "certify", "local", &host],
        &["network", "add-host", "local", &host],
        &["network", "prepare-host", "local", DOMAIN],
    ];
    let reading_or_making_it = [
        &reading_the_networks_file[..],
        &[&["network", "create", "local"][..]],
    ]
    .concat();
    let empty = State::of_an_empty_disk::<&str>;
    for state in [
        State {
            furnish: |home| {
                with_a_link_to_nothing(home.with_networks(&["local"]), LOCALS_FILE_FROM_HOME)
            },
            refused: reading_or_making_it,
            ..State::of_an_empty_disk(
                "the network's file is a link to nothing",
                a_link_to_nothing_at(LOCALS_FILE_FROM_HOME),
            )
        },
        State {
            furnish: |home| {
                let home = home.with_networks(&["local"]);
                let broken = with_an_owner_of_no_key(&home.local_network());
                fs::write(home.network_file("local"), broken).unwrap();
                home
            },
            refused: reading_the_networks_file.to_vec(),
            ..empty(
                "the network's owner is no key",
                "the configuration's owner is not usable",
            )
        },
        State {
            furnish: |home| {
                let home = home.with_networks(&["local"]);
                let broken = with_a_host_of_no_key(&home.local_network());
                fs::write(home.network_file("local"), broken).unwrap();
                home
            },
            refused: reading_the_networks_file.to_vec(),
            ..empty(
                "a host of the network is no key",
                "the configuration's host id is not usable",
            )
        },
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
            refused: vec![
                &["doctor"],
                &["network", "certify", "local", &host],
                &["network", "show-owner-key", "local"],
                &["network", "prepare-host", "local", DOMAIN],
            ],
            ..empty(
                "the owner key is another network's",
                "is not the owner key of the network `local` here",
            )
        },
        State {
            refused: vec![&["create", "anna", "ben"]],
            ..empty("two names are given", "has one name")
        },
    ] {
        state.assert_refuses_and_changes_nothing(&programs, &handed);
    }
}

#[test]
fn what_is_kept_of_members_and_closed_is_refused_and_changes_nothing_on_the_disk() {
    let programs = KeeperBesideAScript::that_finds_no_fault();
    let empty = State::of_an_empty_disk::<&str>;
    for state in [
        State {
            furnish: |home| home.with_members(&["anna"]),
            closed: Some((CARDS_OF_LOCAL_FROM_HOME, UNREADABLE_FILE_MODE)),
            refused: vec![
                &["members"],
                &["list"],
                &["key", "anna"],
                &["create", "ben"],
                &["new-key", "ben"],
                &["doctor"],
            ],
            ..empty("the cards' directory is closed", "Permission denied")
        },
        State {
            variables: vec![(NETWORK_VARIABLE, OFFICE.to_owned())],
            furnish: |home| {
                let home = home
                    .with_networks(&[OFFICE])
                    .with_directory(MET_FROM_HOME, PRIVATE_DIRECTORY_MODE);
                fs::write(home.root.join(MET_ON_OFFICE_FROM_HOME), "").unwrap();
                home
            },
            closed: Some((MET_ON_OFFICE_FROM_HOME, UNREADABLE_FILE_MODE)),
            refused: vec![&["cards"], &["keep-cards"]],
            ..empty("the file of the members met is closed", "Permission denied")
        },
    ] {
        state.assert_refuses_and_changes_nothing(&programs, "");
    }
}

#[test]
fn a_first_network_that_cannot_be_made_is_refused_and_changes_nothing_on_the_disk() {
    let programs = KeeperBesideAScript::that_finds_no_fault();
    let (handed, invitation) = office_elsewhere();
    let creating: &[&str] = &["network", "create", "local"];
    let joining: &[&str] = &["network", "join", &invitation];
    let making_a_file = [
        &NEEDING_A_FIRST_NETWORK[..],
        &[&["keep-network"], creating, joining],
    ]
    .concat();
    let making_office: [&[&str]; 2] = [&["network", "create", OFFICE], joining];
    let every_verb = TABLE.iter().map(|row| row.words);
    let empty = State::of_an_empty_disk::<&str>;
    for state in [
        State {
            furnish: no_network,
            closed: Some((NETWORKS_FROM_HOME, UNWRITABLE_DIRECTORY_MODE)),
            refused: making_a_file.clone(),
            ..empty(
                "the networks' directory takes no file",
                "cannot write a network in <home>/.config/estafette/networks: Permission denied",
            )
        },
        State {
            furnish: no_network,
            closed: Some((NETWORKS_FROM_HOME, OPEN_DIRECTORY_MODE)),
            refused: making_a_file.clone(),
            ..empty("the networks' directory is open to others", "mode 0755")
        },
        State {
            furnish: |home| home.with_directory(CONFIGURATION_FROM_HOME, PRIVATE_DIRECTORY_MODE),
            closed: Some((CONFIGURATION_FROM_HOME, UNWRITABLE_DIRECTORY_MODE)),
            refused: making_a_file,
            ..empty(
                "the networks' directory cannot be made",
                "cannot create <home>/.config/estafette",
            )
        },
        State {
            furnish: no_network,
            closed: Some((NETWORKS_FROM_HOME, UNLISTABLE_DIRECTORY_MODE)),
            refused: every_verb.clone().chain([creating, joining]).collect(),
            ..empty(
                "the networks' directory cannot be listed",
                "Permission denied",
            )
        },
        State {
            furnish: |home| {
                let home = no_network(home);
                fs::write(home.owner_key_file("local"), "no key").unwrap();
                home
            },
            refused: NEEDING_A_FIRST_NETWORK.to_vec(),
            ..empty(
                "the owner key left alone is none",
                "the owner key is not usable",
            )
        },
        State {
            furnish: |home| with_a_link_to_nothing(no_network(home), LOCALS_OWNER_KEY_FROM_HOME),
            refused: [&NEEDING_A_FIRST_NETWORK[..], &[creating]].concat(),
            ..State::of_an_empty_disk(
                "the owner key is a link to nothing",
                a_link_to_nothing_at(LOCALS_OWNER_KEY_FROM_HOME),
            )
        },
        State {
            variables: vec![(NETWORK_VARIABLE, OFFICE.to_owned())],
            furnish: |home| with_a_link_to_nothing(no_network(home), OFFICES_FILE_FROM_HOME),
            refused: every_verb.chain(making_office).collect(),
            ..State::of_an_empty_disk(
                "the file of the network that the variable names is a link to nothing",
                a_link_to_nothing_at(OFFICES_FILE_FROM_HOME),
            )
        },
        State {
            variables: vec![(INVITATION_VARIABLE, invitation.clone())],
            furnish: |home| with_a_link_to_nothing(no_network(home), OFFICES_FILE_FROM_HOME),
            refused: vec![&["network"], &["keep-network"], &["doctor"], joining],
            ..State::of_an_empty_disk(
                "the file of the invited network is a link to nothing",
                a_link_to_nothing_at(OFFICES_FILE_FROM_HOME),
            )
        },
    ] {
        state.assert_refuses_and_changes_nothing(&programs, &handed);
    }
}

#[test]
fn a_member_that_cannot_be_made_is_refused_without_a_network_and_changes_nothing_on_the_disk() {
    let programs = KeeperBesideAScript::that_finds_no_fault();
    let (handed, invitation) = office_elsewhere();
    let empty = State::of_an_empty_disk::<&str>;
    for state in [
        State {
            furnish: anna_without_a_network,
            refused: MAKING_ANNA.to_vec(),
            ..empty("anna is here", "A member named anna is kept already.")
        },
        State {
            furnish: anna_without_a_network,
            closed: Some((CARDS_OF_LOCAL_FROM_HOME, UNWRITABLE_DIRECTORY_MODE)),
            refused: vec![&["create", "ben"], &["new-key", "ben"]],
            ..empty("the cards' directory takes no file", "Permission denied")
        },
        State {
            furnish: anna_without_a_network,
            closed: Some((CARDS_OF_LOCAL_FROM_HOME, UNLISTABLE_DIRECTORY_MODE)),
            refused: NEEDING_A_NEW_MEMBER.to_vec(),
            ..empty("the cards' directory cannot be listed", "Permission denied")
        },
        State {
            furnish: |home| {
                let home = anna_without_a_network(home);
                fs::remove_file(home.among_the_cards("anna.yaml")).unwrap();
                fs::write(home.among_the_cards("anna.key"), "no key").unwrap();
                home
            },
            held: Some(".local/share/estafette/cards/local/anna.key"),
            refused: MAKING_ANNA.to_vec(),
            ..empty(
                "a broken key without its card is held",
                "No member named anna was made, since another running session holds its key.",
            )
        },
        State {
            furnish: |home| {
                with_a_link_to_nothing(no_member_without_a_network(home), ANNAS_CARD_FROM_HOME)
            },
            refused: ASKING_FOR_ANNA.to_vec(),
            ..State::of_an_empty_disk(
                "the card is a link to nothing",
                a_link_to_nothing_at(ANNAS_CARD_FROM_HOME),
            )
        },
        State {
            furnish: |home| {
                with_a_link_to_nothing(no_member_without_a_network(home), ANNAS_KEY_FROM_HOME)
            },
            refused: ASKING_FOR_ANNA.to_vec(),
            ..State::of_an_empty_disk(
                "the key without its card is a link to nothing",
                a_link_to_nothing_at(ANNAS_KEY_FROM_HOME),
            )
        },
        State {
            furnish: |home| {
                with_a_link_to_nothing(anna_without_a_network(home), ANNAS_KEY_FROM_HOME)
            },
            refused: vec![&["key", "anna"], &["doctor"]],
            ..State::of_an_empty_disk(
                "the key beside its card is a link to nothing",
                a_link_to_nothing_at(ANNAS_KEY_FROM_HOME),
            )
        },
        State {
            variables: vec![(
                CARDS_VARIABLE,
                format!("<home>/missing/../{ABOVE_THE_CARDS_GIVEN}/cards"),
            )],
            furnish: |home| home.with_directory(ABOVE_THE_CARDS_GIVEN, PRIVATE_DIRECTORY_MODE),
            closed: Some((ABOVE_THE_CARDS_GIVEN, UNWRITABLE_DIRECTORY_MODE)),
            refused: NEEDING_A_NEW_MEMBER.to_vec(),
            ..empty(
                "the cards are given through a missing directory",
                "cannot create <home>/above/cards",
            )
        },
        State {
            variables: vec![(INVITATION_VARIABLE, invitation)],
            furnish: |home| {
                let home = home.with_directory(MET_FROM_HOME, PRIVATE_DIRECTORY_MODE);
                fs::write(home.root.join(MET_ON_OFFICE_FROM_HOME), "").unwrap();
                home
            },
            closed: Some((MET_ON_OFFICE_FROM_HOME, UNREADABLE_FILE_MODE)),
            refused: vec![&["cards"], &["keep-cards"]],
            ..empty(
                "the members met of an invited network are closed",
                "Permission denied",
            )
        },
    ] {
        state.assert_refuses_and_changes_nothing(&programs, &handed);
    }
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
