//! Where the keeper works, point 6 of spec/the-program-keeps-no-identity-file.md: which network each verb works on, and under which lock it writes.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use estafette::handle::LOCAL_NETWORK;

use super::super::home::{
    DOMAIN, INVITATION_VARIABLE, LENGTH_OF_A_CARELESS_COPY,
    assert_names_commands_of_the_keeper_alone, host_line, of_another_version, public_key_in,
};
use super::*;
use crate::key_lock_file::key_lock_file;
use crate::name_in_use::NAME_IN_USE;
use crate::programs::KeeperBesideAScript;

/// The network of every row that has a name of its own; beside it stands `local`, which no such row may touch.
pub(super) const OFFICE: &str = "office";
/// What stands for the name of the network in the paths of a row.
const NETWORK_WORKED_ON: &str = "<network>";
const NETWORKS_FILE: &str = ".config/estafette/networks/<network>.toml";
const OWNER_KEY: &str = ".config/estafette/networks/<network>.owner.key";
const CARD_OF_BEN: &str = ".local/share/estafette/cards/<network>/ben.yaml";
const KEY_OF_BEN: &str = ".local/share/estafette/cards/<network>/ben.key";
const MEMBERS_MET: &str = ".local/share/estafette/met/<network>.jsonl";
/// The seed of a host that the text handed to `keep-network` names and no file here does.
const LEARNED_HOST_SEED: u8 = 9;

/// What a verb does in one column of the table.
#[derive(Debug, Clone, Copy)]
pub(super) enum Does {
    /// It answers for the network, and these files alone come or change.
    Changing(&'static [&'static str]),
    /// It refuses, and nothing changes.
    Refused,
}

/// Where a verb is asked: the column of the table.
#[derive(Debug, Clone, Copy)]
enum Column {
    Standing,
    InvitedOnly,
    /// The variable names the network of the invitation too.
    InvitedByName,
    NoneYet,
    NamedAndMissing,
}

/// One verb with what it does in each column of the table but the last, in which every verb refuses.
pub(super) struct Row {
    pub(super) words: &'static [&'static str],
    standing: Does,
    pub(super) invited_only: Does,
    none_yet: Does,
}

/// The table of point 6.
pub(super) const TABLE: [Row; 10] = [
    Row {
        words: &["network"],
        standing: Does::Changing(&[]),
        invited_only: Does::Refused,
        none_yet: Does::Changing(&[OWNER_KEY, NETWORKS_FILE]),
    },
    Row {
        words: &["keep-network"],
        standing: Does::Changing(&[NETWORKS_FILE]),
        invited_only: Does::Refused,
        none_yet: Does::Changing(&[NETWORKS_FILE]),
    },
    Row {
        words: &["create", "ben"],
        standing: Does::Changing(&[KEY_OF_BEN, CARD_OF_BEN]),
        invited_only: Does::Changing(&[KEY_OF_BEN, CARD_OF_BEN]),
        none_yet: Does::Changing(&[OWNER_KEY, NETWORKS_FILE, KEY_OF_BEN, CARD_OF_BEN]),
    },
    Row {
        words: &["new-key", "ben"],
        standing: Does::Changing(&[KEY_OF_BEN, CARD_OF_BEN]),
        invited_only: Does::Changing(&[KEY_OF_BEN, CARD_OF_BEN]),
        none_yet: Does::Changing(&[OWNER_KEY, NETWORKS_FILE, KEY_OF_BEN, CARD_OF_BEN]),
    },
    Row {
        words: &["key", "anna"],
        standing: Does::Changing(&[]),
        invited_only: Does::Changing(&[]),
        none_yet: Does::Changing(&[]),
    },
    Row {
        words: &["members"],
        standing: Does::Changing(&[]),
        invited_only: Does::Changing(&[]),
        none_yet: Does::Changing(&[]),
    },
    Row {
        words: &["list"],
        standing: Does::Changing(&[]),
        invited_only: Does::Changing(&[]),
        none_yet: Does::Changing(&[]),
    },
    Row {
        words: &["cards"],
        standing: Does::Changing(&[]),
        invited_only: Does::Changing(&[]),
        none_yet: Does::Changing(&[]),
    },
    Row {
        words: &["keep-cards"],
        standing: Does::Changing(&[MEMBERS_MET]),
        invited_only: Does::Changing(&[MEMBERS_MET]),
        none_yet: Does::Changing(&[MEMBERS_MET]),
    },
    Row {
        words: &["doctor"],
        standing: Does::Changing(&[]),
        invited_only: Does::Changing(&[]),
        none_yet: Does::Changing(&[]),
    },
];

/// The network `local` with anna, and `office`, which names a host, with another anna and clara, each with a member met, and the invitation to `office`.
struct TwoNetworks {
    home: Home,
    invitation: String,
}

impl TwoNetworks {
    /// Both networks and what is kept of them.
    fn furnished() -> Self {
        let home = Home::empty("place").with_members(&["anna"]);
        printed_by(&home.keep_cards(card_line(1, 1).as_bytes()));
        let home = home
            .with_networks(&[OFFICE])
            .with_variable(NETWORK_VARIABLE, OFFICE);
        let invitation = home.invitation_to(OFFICE);
        for member in ["anna", "clara"] {
            let made = home.keeper(&["create", member]);
            assert!(made.status.success());
        }
        printed_by(&home.keep_cards(card_line(2, 2).as_bytes()));
        Self { home, invitation }
    }

    /// A home of the column, whose verbs work on the network that is returned with it.
    fn in_column(&self, column: Column) -> (Home, &'static str) {
        let home = self.home.twin();
        match column {
            Column::Standing => (
                home.with_variable(INVITATION_VARIABLE, &self.invitation),
                OFFICE,
            ),
            Column::InvitedOnly => (
                home.without_the_network(OFFICE)
                    .with_variable(INVITATION_VARIABLE, &self.invitation),
                OFFICE,
            ),
            Column::InvitedByName => {
                let (mut home, network) = self.in_column(Column::InvitedOnly);
                home.variables.push((NETWORK_VARIABLE, network.to_owned()));
                (home, network)
            }
            Column::NoneYet => (
                home.without_the_network(OFFICE)
                    .without_the_network(LOCAL_NETWORK)
                    .with_variable(INVITATION_VARIABLE, ""),
                LOCAL_NETWORK,
            ),
            Column::NamedAndMissing => (
                home.without_the_network(OFFICE)
                    .with_variable(NETWORK_VARIABLE, OFFICE),
                OFFICE,
            ),
        }
    }
}

impl Home {
    /// This home with the keeper asked from here on.
    fn asking(mut self, keeper: &Path) -> Self {
        keeper.clone_into(&mut self.keeper);
        self
    }

    /// The invitation to the network here, which is given its first host.
    pub(super) fn invitation_to(&self, network: &str) -> String {
        let prepared = self.keeper(&["network", "prepare-host", network, DOMAIN]);
        assert!(prepared.status.success());
        let shown = self.keeper(&["network", "show-invitation", network]);
        assert!(shown.status.success());
        String::from_utf8(shown.stdout).unwrap().trim().to_owned()
    }

    /// The path of a row, from the root of the disk.
    fn path_of(&self, path: &str, network: &str) -> PathBuf {
        self.root.join(path.replace(NETWORK_WORKED_ON, network))
    }

    /// The text of the file of a row.
    fn text_of(&self, path: &str, network: &str) -> Unshown {
        Unshown(fs::read_to_string(self.path_of(path, network)).unwrap())
    }

    /// The output of the keeper asked the words, a verb that keeps a text being handed one of its kind.
    pub(super) fn asked(&self, words: &[&str], network_text: &[u8]) -> Output {
        match words {
            ["keep-network"] => self.keep_network(network_text),
            ["keep-cards"] => self.keep_cards(card_line(3, 3).as_bytes()),
            _ => self.keeper(words),
        }
    }

    /// Requires that what the words printed is what the network's own files hold, a verb that tells of members in whatever order.
    fn assert_answered_for(&self, network: &str, words: &[&str], printed: &Unshown) {
        let members = self.members_by_their_files(network);
        let expected = match words {
            ["network"] => self.told_network(network),
            ["create", made] => {
                let (_name, key) = members.iter().find(|(name, _key)| name == made).unwrap();
                Unshown(format!("{key}\n"))
            }
            ["new-key" | "key", member] => {
                printed_key_in(&self.text_of(&KEY_OF_BEN.replace("ben", member), network))
            }
            ["members"] => {
                let mut keys: Vec<_> = printed.0.lines().collect();
                let mut listed_keys: Vec<_> = members.iter().map(|(_name, key)| key).collect();
                keys.sort_unstable();
                listed_keys.sort_unstable();
                assert_eq!(keys, listed_keys);
                return;
            }
            ["list"] => {
                let mut listed = String::new();
                for (name, key) in &members {
                    writeln!(listed, "{name}\t{key}").unwrap();
                }
                Unshown(listed)
            }
            ["cards"] => self.text_of(MEMBERS_MET, network),
            ["keep-network" | "keep-cards"] => Unshown(String::new()),
            ["doctor"] => {
                let cards = format!("cards\tpass\tcards valid: {}\n", members.len());
                assert!(printed.0.contains(&cards), "{}", printed.0);
                return;
            }
            _ => panic!("no row asks {words:?}"),
        };
        assert_eq!(*printed, expected, "{words:?}");
    }
}

/// The paths of the files that came, changed or went from the one state to the other, in order.
fn files_changed(
    before: &BTreeMap<PathBuf, Unshown>,
    after: &BTreeMap<PathBuf, Unshown>,
) -> Vec<PathBuf> {
    let mut changed: Vec<_> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .cloned()
        .collect();
    changed.sort();
    changed.dedup();
    changed
}

#[test]
fn each_verb_does_in_each_column_of_the_table_what_the_table_says_and_changes_no_other_file() {
    let programs = KeeperBesideAScript::that_finds_no_fault();
    let mut networks = TwoNetworks::furnished();
    networks.home.keeper.clone_from(&programs.keeper);
    let learned = host(LEARNED_HOST_SEED, "learned", 1);
    let mut handed = crate::network_in_file::network_in_file(&networks.home.network_file(OFFICE));
    handed.hosts.push(learned.clone());
    let handed = handed
        .validated_text(Path::new("a test's network"))
        .unwrap();
    for row in &TABLE {
        for (column, does) in [
            (Column::Standing, row.standing),
            (Column::InvitedOnly, row.invited_only),
            (Column::InvitedByName, row.invited_only),
            (Column::NoneYet, row.none_yet),
            (Column::NamedAndMissing, Does::Refused),
        ] {
            let case = format!("{:?} in {column:?}", row.words);
            let (home, network) = networks.in_column(column);
            let before = home.files();
            let paths_before = home.paths_with_modes();

            let ended = home.asked(row.words, handed.as_bytes());

            let changed = files_changed(&before, &home.files());
            match does {
                Does::Changing(files) => {
                    assert_eq!(ended.status.code(), Some(0), "{case}: {}", told_by(&ended));
                    let mut expected: Vec<_> = files
                        .iter()
                        .map(|path| PathBuf::from(path.replace(NETWORK_WORKED_ON, network)))
                        .collect();
                    expected.sort();
                    assert_eq!(changed, expected, "{case}");
                    let printed = Unshown(String::from_utf8(ended.stdout).unwrap());
                    home.assert_answered_for(network, row.words, &printed);
                    if row.words == ["keep-network"] {
                        let kept =
                            crate::network_in_file::network_in_file(&home.network_file(network));
                        assert!(kept.hosts.contains(&learned), "{case}");
                    }
                }
                Does::Refused => {
                    assert_eq!(ended.status.code(), Some(REFUSED), "{case}");
                    assert_eq!(changed, Vec::<PathBuf>::new(), "{case}");
                    assert_eq!(home.paths_with_modes(), paths_before, "{case}");
                    let told = format!(
                        "{}{}",
                        String::from_utf8(ended.stdout.clone()).unwrap(),
                        told_by(&ended)
                    );
                    assert!(told.contains(network), "{case}: {told}");
                }
            }
        }
    }
}

#[test]
fn keep_network_compares_the_name_of_a_text_with_a_network_that_stands_and_with_nothing_else() {
    let networks = TwoNetworks::furnished();
    let learned = host(LEARNED_HOST_SEED, "learned", 1);
    let mut handed = crate::network_in_file::network_in_file(&networks.home.network_file(OFFICE));
    handed.hosts.push(learned);
    let unnamed = handed
        .validated_text(Path::new("a test's network"))
        .unwrap();
    for (column, names_kept) in [
        (Column::Standing, &[OFFICE][..]),
        (Column::InvitedOnly, &[]),
        (Column::InvitedByName, &[]),
        (Column::NoneYet, &[OFFICE, LOCAL_NETWORK, "garden"]),
        (Column::NamedAndMissing, &[]),
    ] {
        let kept_unnamed = {
            let (home, _network) = networks.in_column(column);
            home.keep_network(unnamed.as_bytes());
            home.files()
        };
        for name in [OFFICE, LOCAL_NETWORK, "garden"] {
            let case = format!("a text that names {name} in {column:?}");
            let (home, _network) = networks.in_column(column);
            let (before, paths_before) = (home.files(), home.paths_with_modes());

            let ended = home.keep_network(naming(name, &unnamed).as_bytes());

            if names_kept.contains(&name) {
                printed_by(&ended);
                assert_eq!(home.files(), kept_unnamed, "{case}");
                assert_ne!(home.files(), before, "{case}");
            } else {
                refusal_of(&ended);
                assert_eq!(home.files(), before, "{case}");
                assert_eq!(home.paths_with_modes(), paths_before, "{case}");
            }
        }
    }
}

#[test]
fn keeps_on_an_empty_disk_what_a_keeper_elsewhere_told_of_a_network_of_another_name() {
    let elsewhere = Home::empty("piped-from").with_networks(&[OFFICE]);
    let told = printed_by(&elsewhere.keeper(&["network"]));
    let home = Home::empty("piped-to");

    printed_by(&home.keep_network(told.0.as_bytes()));

    assert_eq!(
        home.network_text(LOCAL_NETWORK),
        elsewhere.network_text(OFFICE)
    );
    assert_eq!(home.paths_of_networks(), [home.network_file(LOCAL_NETWORK)]);
}

#[test]
fn speaks_at_the_verbs_of_cards_and_at_doctor_of_the_network_it_told_first_where_it_is_run_with_that_name()
 {
    let home = Home::empty("told-first").with_networks(&[OFFICE]);
    let give_a_host = |home: &Home, network: &str| {
        let line = host_line(1, "garden");
        let added = home.keeper(&["network", "add-host", network, &line]);
        assert!(added.status.success(), "{:?}", added.status);
    };
    give_a_host(&home, OFFICE);
    printed_by(&home.keeper(&["create", "anna"]));
    let told = printed_by(&home.keeper(&["network"])).0;
    let name = told.split('"').nth(1).unwrap();
    let home = home.with_networks(&[LOCAL_NETWORK]);
    give_a_host(&home, LOCAL_NETWORK);
    let answers = |home: &Home| {
        printed_by(&home.keep_cards(card_line(1, 1).as_bytes()));
        let cards = home.cards();
        let doctor = String::from_utf8(home.keeper(&["doctor"]).stdout).unwrap();
        (cards, doctor.contains("cards\tpass\tcards valid: 1\n"))
    };

    let of_the_first = home.twin().with_variable(NETWORK_VARIABLE, name);
    let unnamed = home.twin();

    assert_eq!(answers(&of_the_first), (card_line(1, 1), true));
    assert!(of_the_first.path_of(MEMBERS_MET, OFFICE).exists());
    assert!(!of_the_first.path_of(MEMBERS_MET, LOCAL_NETWORK).exists());
    assert_eq!(answers(&unnamed), (card_line(1, 1), false));
    assert!(unnamed.path_of(MEMBERS_MET, LOCAL_NETWORK).exists());
    assert!(!unnamed.path_of(MEMBERS_MET, OFFICE).exists());
}

/// What ends each refusal of an invitation in the variable.
const FROM_A_FILE: &str = "`ESTAFETTE_INVITATION=\"$(cat <file>)\"` before the command puts it there from a file that only you can read; https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#add-a-second-machine shows how to bring one here";
const SEVERAL_NETWORKS: &str = "There are several networks here and none is named `local`: home, office. Set ESTAFETTE_NETWORK to the name of the one to work on.";
const SEVERAL_NETWORKS_TO_AN_AGENT: &str = "several networks are kept and none is named `local`: home, office; start this server with ESTAFETTE_NETWORK set to the name of one of them";
const OF_ANOTHER_SECRET_OR_OWNER: &str = "network office already stands here with another secret or owner than the invitation in ESTAFETTE_INVITATION, so nothing was written. To use it as it is, unset ESTAFETTE_INVITATION and set ESTAFETTE_NETWORK to office. To put the invited one in its place, end its sessions, and its host if one runs here, and move office.toml, and office.owner.key if it is there, out of `<home>/.config/estafette/networks`. Keep the owner key: without it that network never gets another host";

/// The refusal of the invitation to `office` where the variable names the other network.
fn invited_to_office_and_named(named: &str) -> String {
    format!(
        "the invitation in ESTAFETTE_INVITATION is of another network than {named}: set ESTAFETTE_NETWORK to office, or put into ESTAFETTE_INVITATION the one that `estafette-keeper network show-invitation {named}` prints, or unset ESTAFETTE_INVITATION. {FROM_A_FILE}"
    )
}

/// A network that no verb may settle on: the networks here, what the variable and the invitation name, and why it is refused, to whoever asks and, as the cause, to an agent.
struct Unsettled<'texts> {
    standing: &'static [&'static str],
    variable: &'static str,
    invitation: &'texts str,
    told: String,
    told_to_an_agent: Option<&'static str>,
}

#[test]
fn every_verb_refuses_a_network_it_cannot_settle_in_one_sentence_and_writes_nothing() {
    let networks = TwoNetworks::furnished();
    let invitation = networks.invitation.as_str();
    let a_networks_text = networks.home.network_text(OFFICE);
    let (cut_short, _rest) = invitation.split_at(LENGTH_OF_A_CARELESS_COPY);
    let of_another_version = of_another_version(invitation);
    let cut = format!(
        "ESTAFETTE_INVITATION holds no invitation: the text is cut short or damaged; put the whole line there that `estafette-keeper network show-invitation <network>` prints where the network was made. {FROM_A_FILE}"
    );
    let another_version = format!(
        "ESTAFETTE_INVITATION holds an invitation of another version of estafette: use the version that printed it, or an invitation that this one prints. {FROM_A_FILE}"
    );
    let another_secret = OF_ANOTHER_SECRET_OR_OWNER.to_owned();
    for unsettled in [
        (&[][..], "", cut_short, cut.clone(), None),
        (&[LOCAL_NETWORK], "", cut_short, cut, None),
        (&[], "", &of_another_version, another_version, None),
        (
            &[],
            "home",
            invitation,
            invited_to_office_and_named("home"),
            None,
        ),
        (
            &[],
            LOCAL_NETWORK,
            invitation,
            invited_to_office_and_named("local"),
            None,
        ),
        (
            &["home", OFFICE],
            "home",
            invitation,
            invited_to_office_and_named("home"),
            None,
        ),
        (&[OFFICE], "", invitation, another_secret.clone(), None),
        (&[OFFICE], OFFICE, invitation, another_secret, None),
        (
            &["home", OFFICE],
            "",
            "",
            SEVERAL_NETWORKS.to_owned(),
            Some(SEVERAL_NETWORKS_TO_AN_AGENT),
        ),
    ]
    .map(
        |(standing, variable, invitation, told, told_to_an_agent)| Unsettled {
            standing,
            variable,
            invitation,
            told,
            told_to_an_agent,
        },
    ) {
        let mut home = Home::empty("unsettled").with_networks(unsettled.standing);
        home.variables = vec![
            (INVITATION_VARIABLE, unsettled.invitation.to_owned()),
            (NETWORK_VARIABLE, unsettled.variable.to_owned()),
        ];
        let before = (home.files(), home.paths_with_modes());
        for row in &TABLE {
            let refusal = refusal_of(&home.asked(row.words, a_networks_text.0.as_bytes()));

            let cause = unsettled.told_to_an_agent.unwrap_or(&unsettled.told);
            let expected = match row.words {
                ["key" | "new-key", member] => told_of_no_member(member, cause),
                _ => format!("{}\n", unsettled.told),
            };
            assert_eq!(home.without_its_path(&refusal), expected, "{:?}", row.words);
            assert_eq!(
                (home.files(), home.paths_with_modes()),
                before,
                "{:?}",
                row.words
            );
        }
    }
}

/// The two verbs that make a member.
const MAKING_A_MEMBER: [&str; 2] = ["create", "new-key"];

#[test]
fn a_member_made_where_no_network_is_leaves_local_standing_as_the_verb_makes_it() {
    for makes_a_member in MAKING_A_MEMBER {
        let home = Home::empty("member-first");
        let network_first = Home::empty("network-first");
        printed_by(&network_first.keeper(&["network"]));

        printed_by(&home.keeper(&[makes_a_member, "anna"]));
        printed_by(&network_first.keeper(&[makes_a_member, "anna"]));

        assert_eq!(home.paths_with_modes(), network_first.paths_with_modes());
        let kept = printed_by(&home.keeper(&["list"]));
        let home = home.with_networks(&[OFFICE]);
        assert_eq!(printed_by(&home.keeper(&["list"])), kept);
        assert!(kept.0.starts_with("anna\t"));
    }
}

#[test]
fn a_disk_that_takes_no_member_is_left_without_a_network() {
    for makes_a_member in MAKING_A_MEMBER {
        let home = Home::empty("member-refused");
        let data = home.root.join(DATA_FROM_HOME);
        fs::create_dir(&data).unwrap();
        fs::set_permissions(&data, Permissions::from_mode(UNWRITABLE_DIRECTORY_MODE)).unwrap();

        let refusal = refusal_of(&home.keeper(&[makes_a_member, "anna"]));

        assert!(refusal.contains("Permission denied"), "{refusal}");
        assert_eq!(home.files(), BTreeMap::new());
        fs::set_permissions(&data, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();
    }
}

#[test]
fn what_an_invited_member_keeps_needs_no_configuration_directory() {
    let invitation = TwoNetworks::furnished().invitation;
    for closed in [UNWRITABLE_DIRECTORY_MODE, UNREADABLE_FILE_MODE] {
        for words in [
            &["create", "ben"][..],
            &["new-key", "ben"],
            &["keep-cards"],
            &["key", "anna"],
        ] {
            let home =
                Home::empty("configuration-closed").with_variable(INVITATION_VARIABLE, &invitation);
            printed_by(&home.keeper(&["create", "anna"]));
            let configuration = home.root.join(CONFIGURATION_FROM_HOME);
            fs::create_dir(&configuration).unwrap();
            fs::set_permissions(&configuration, Permissions::from_mode(closed)).unwrap();

            let ended = home.asked(words, b"");

            fs::set_permissions(
                &configuration,
                Permissions::from_mode(PRIVATE_DIRECTORY_MODE),
            )
            .unwrap();
            let printed = printed_by(&ended);
            home.assert_answered_for(OFFICE, words, &printed);
        }
    }
}

impl Home {
    /// What the asked gives while the directory at the path from the home is closed to its owner.
    fn while_closed<Given>(&self, from_home: &str, asked: impl FnOnce() -> Given) -> Given {
        let closed = self.root.join(from_home);
        fs::set_permissions(&closed, Permissions::from_mode(UNREADABLE_FILE_MODE)).unwrap();
        let given = asked();
        fs::set_permissions(&closed, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();
        given
    }
}

#[test]
fn a_configuration_directory_that_is_closed_is_told_of_and_never_taken_for_a_missing_file() {
    let networks = TwoNetworks::furnished();
    for closed in [NETWORKS_FROM_HOME, CONFIGURATION_FROM_HOME] {
        let (home, _network) = networks.in_column(Column::Standing);
        let told = format!(
            "the invitation in ESTAFETTE_INVITATION names network office, and its file cannot be looked for: {} is closed to your user, so open it",
            home.root.join(closed).display()
        );
        home.while_closed(closed, || {
            assert_eq!(refusal_of(&home.keeper(&["network"])), format!("{told}\n"));
            assert_eq!(
                home.doctors_line("config"),
                (Some(REFUSED), format!("config\tfail\t{told}"))
            );
        });

        let named = networks.home.twin().with_variable(NETWORK_VARIABLE, OFFICE);
        let path = named.root.join(closed);
        named.while_closed(closed, || {
            assert_eq!(
                named.doctors_line("config"),
                (
                    Some(REFUSED),
                    format!(
                        "config\tfail\t{}: Permission denied (os error 13); until the file of office can be looked for every other verb is refused, `create` too where a line below names it",
                        path.display()
                    )
                )
            );
        });
    }
}

/// How many pairs of keepers write at the same moment: chosen, so that a loss seen in two of three pairs is missed once in tens of thousands of runs.
const PAIRS: usize = 10;

impl Home {
    /// The keeper of one of two containers that share this home's data directory, each with a configuration directory of its own.
    fn keeper_in_container(&self, container: usize, arguments: &[&str]) -> Command {
        let mut keeper = self.command(Path::new(KEEPER), arguments);
        keeper.env(
            "XDG_CONFIG_HOME",
            self.root.join(format!("configuration-{container}")),
        );
        keeper
    }

    /// The outputs of the keepers of the two containers, asked at the same moment, the one refused saying who is listed there at once.
    fn asked_in_both_containers(&self, arguments: &[&str]) -> [(Output, Option<String>); 2] {
        std::thread::scope(|scope| {
            [0, 1]
                .map(|container| {
                    scope.spawn(move || {
                        let ended = self
                            .keeper_in_container(container, arguments)
                            .output_within(COMMAND_ENDS_WITHIN)
                            .unwrap();
                        let listed = (!ended.status.success()).then(|| {
                            let listing = self
                                .keeper_in_container(container, &["list"])
                                .output_within(COMMAND_ENDS_WITHIN);
                            printed_by(&listing.unwrap()).0
                        });
                        (ended, listed)
                    })
                })
                .map(|asked| asked.join().unwrap())
        })
    }
}

#[test]
fn a_name_is_refused_only_once_its_member_stands_whole_whoever_shares_the_data() {
    for makes_a_member in MAKING_A_MEMBER {
        for pair in 0..PAIRS {
            let home = Home::empty("member-pair");

            let ended = home.asked_in_both_containers(&[makes_a_member, "anna"]);

            let (refused, made): (Vec<_>, Vec<_>) =
                ended.iter().partition(|(_ended, listed)| listed.is_some());
            assert_eq!((refused.len(), made.len()), (1, 1), "pair {pair}");
            for (ended, listed) in refused {
                assert!(refusal_of(ended).starts_with("A member named anna is kept already."));
                assert!(
                    listed.as_ref().unwrap().starts_with("anna\t"),
                    "pair {pair} of {makes_a_member}: refused, and nobody of that name is listed"
                );
            }
        }
    }
}

#[test]
fn keeps_the_members_met_that_two_containers_over_one_data_directory_hand_it() {
    for pair in 0..PAIRS {
        let home = Home::empty("met-pair");
        let lines = [card_line(1, 2), card_line(2, 1)];

        let mut keepers = [0, 1].map(|container| {
            home.keeper_in_container(container, &["keep-cards"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        });
        for (keeper, line) in keepers.iter_mut().zip(&lines) {
            let mut input = keeper.stdin.take().unwrap();
            input.write_all(line.as_bytes()).unwrap();
        }
        for keeper in keepers {
            printed_by(&wait_with_output_within(keeper, COMMAND_ENDS_WITHIN).unwrap());
        }

        assert_eq!(home.cards(), lines.concat(), "pair {pair}");
    }
}

/// The directories in which something is kept of the network `local`, each written under the lock on it.
const DIRECTORIES_WRITTEN_IN: [&str; 3] =
    [NETWORKS_FROM_HOME, CARDS_OF_LOCAL_FROM_HOME, MET_FROM_HOME];

impl Home {
    /// The locks on every directory written in but the one, held by this test.
    fn every_lock_but(&self, own: Option<&str>) -> Vec<File> {
        DIRECTORIES_WRITTEN_IN
            .into_iter()
            .filter(|directory| Some(*directory) != own)
            .map(|directory| self.held_directory(directory))
            .collect()
    }

    /// Requires that the keeper asked the words waits for the lock on the directory it writes in, changing nothing, and ends well once that lock alone is let go.
    fn assert_waits_for_its_own_lock_alone(&self, words: &[&str], handed: &[u8], own: &str) {
        let others = self.every_lock_but(Some(own));
        let lock = self.held_directory(own);
        let before = self.files();
        let mut keeper = self.started_keeper(words);
        let mut input = keeper.stdin.take().unwrap();
        input.write_all(handed).unwrap();
        drop(input);

        wait_until_it_waits_for_the_lock(&mut keeper, own);
        assert_eq!(
            files_changed(&before, &self.files()),
            Vec::<PathBuf>::new(),
            "{words:?}"
        );
        drop(lock);

        let ended = wait_with_output_within(keeper, COMMAND_ENDS_WITHIN).unwrap();
        assert_eq!(
            ended.status.code(),
            Some(0),
            "{words:?}: {}",
            told_by(&ended)
        );
        drop(others);
    }

    /// Requires that the keeper asked the words ends well while every lock is held by another.
    fn assert_waits_for_no_lock(&self, words: &[&str]) {
        let locks = self.every_lock_but(None);
        let ended = self.keeper(words);
        assert_eq!(
            ended.status.code(),
            Some(0),
            "{words:?}: {}",
            told_by(&ended)
        );
        drop(locks);
    }
}

/// The file whose lock keeps the key of the card's member to one session of the machine, from the home.
fn lock_of_the_member_of(home: &Home, card: &Path) -> PathBuf {
    key_lock_file(&public_key_in(
        &fs::read_to_string(home.root.join(card)).unwrap(),
    ))
}

#[test]
fn test_send_is_the_operator_of_the_network_it_is_invited_to_and_makes_nothing_in_the_other_one() {
    let networks = TwoNetworks::furnished();
    let sending = [
        "test-send",
        KEEPER_FLAG,
        KEEPER,
        "--no-debug",
        "ben",
        "hello",
    ];
    for column in [Column::Standing, Column::InvitedOnly] {
        let (home, network) = networks.in_column(column);
        let before = home.files();

        let undelivered = home.estafette(&sending);

        assert!(
            told_by(&undelivered).contains("No present member has that name"),
            "{column:?}: {}",
            told_by(&undelivered)
        );
        let [key, card] = [KEY_OF_BEN, CARD_OF_BEN].map(|path| {
            PathBuf::from(
                path.replace("ben", "operator")
                    .replace(NETWORK_WORKED_ON, network),
            )
        });
        let lock = lock_of_the_member_of(&home, &card);
        assert_eq!(
            files_changed(&before, &home.files()),
            [key, card, lock],
            "{column:?}"
        );

        let held = home.holding_keeper(&["key", "operator"]);
        let refused = home.estafette(&sending);
        held.let_go();
        assert!(
            told_by(&refused).starts_with(NAME_IN_USE),
            "{column:?}: {}",
            told_by(&refused)
        );
    }
}

#[test]
fn each_verb_waits_for_the_lock_on_the_directory_it_writes_in_and_for_no_other() {
    let programs = KeeperBesideAScript::that_finds_no_fault();
    let standing = Home::empty("locks")
        .with_members(&["anna"])
        .asking(&programs.keeper);
    printed_by(&standing.keep_cards(card_line(1, 1).as_bytes()));
    let network = standing.network_text(LOCAL_NETWORK);
    let line = card_line(2, 2);

    for (words, handed, own) in [
        (
            &["keep-network"][..],
            network.0.as_bytes(),
            NETWORKS_FROM_HOME,
        ),
        (&["create", "ben"], b"", CARDS_OF_LOCAL_FROM_HOME),
        (&["new-key", "clara"], b"", CARDS_OF_LOCAL_FROM_HOME),
        (&["doctor"], b"", CARDS_OF_LOCAL_FROM_HOME),
        (&["keep-cards"], line.as_bytes(), MET_FROM_HOME),
    ] {
        standing.assert_waits_for_its_own_lock_alone(words, handed, own);
    }
    for words in [
        &["network"][..],
        &["key", "anna"],
        &["members"],
        &["list"],
        &["cards"],
    ] {
        standing.assert_waits_for_no_lock(words);
    }
    Home::empty("locks-of-nothing").assert_waits_for_its_own_lock_alone(
        &["network"],
        b"",
        NETWORKS_FROM_HOME,
    );
}

#[test]
fn a_first_member_waits_for_the_lock_on_the_cards_before_anything_of_its_network_is_made() {
    for makes_a_member in MAKING_A_MEMBER {
        let home = Home::empty("locks-in-turn");
        let cards = home.held_directory(CARDS_OF_LOCAL_FROM_HOME);
        let mut making = home.started_keeper(&[makes_a_member, "anna"]);
        drop(making.stdin.take());
        wait_until_it_waits_for_the_lock(&mut making, CARDS_OF_LOCAL_FROM_HOME);

        assert!(!home.root.join(CONFIGURATION_FROM_HOME).exists());

        drop(cards);
        printed_by(&wait_with_output_within(making, COMMAND_ENDS_WITHIN).unwrap());
    }
}

#[test]
fn a_first_member_lets_go_of_the_lock_on_the_networks_before_it_waits_for_the_one_on_the_cards() {
    for makes_a_member in MAKING_A_MEMBER {
        let home = Home::empty("locks-let-go");
        let networks = home.held_directory(NETWORKS_FROM_HOME);
        let mut making = home.started_keeper(&[makes_a_member, "anna"]);
        drop(making.stdin.take());
        wait_until_it_waits_for_the_lock(&mut making, NETWORKS_FROM_HOME);
        let cards = home.held_directory(CARDS_OF_LOCAL_FROM_HOME);

        drop(networks);
        wait_until_it_waits_for_the_lock(&mut making, CARDS_OF_LOCAL_FROM_HOME);

        let beside = File::open(home.root.join(NETWORKS_FROM_HOME)).unwrap();
        assert!(beside.try_lock().is_ok(), "{makes_a_member}");
        drop(cards);
        printed_by(&wait_with_output_within(making, COMMAND_ENDS_WITHIN).unwrap());
    }
}

/// How a typed command ends that is refused.
const NOT_DONE: i32 = 1;

#[test]
fn a_typed_network_beside_one_that_comes_while_it_waits_for_the_lock_is_told_as_beside_one_that_stood()
 {
    let elsewhere = TwoNetworks::furnished();
    let maker = Home::empty("came-from").with_networks(&[LOCAL_NETWORK]);
    for (typed, ends_with, told) in [
        (
            &["network", "create", LOCAL_NETWORK][..],
            NOT_DONE,
            "network local is here already and was left unchanged. Use it, or ",
        ),
        (
            &["network", "join", &elsewhere.invitation],
            0,
            "joined network office, but a session for which nobody names a network serves network local, which is here too. ",
        ),
    ] {
        let home = Home::empty("came-meanwhile");
        let networks = home.held_directory(NETWORKS_FROM_HOME);
        let mut waiting = home.started_keeper(typed);
        drop(waiting.stdin.take());
        wait_until_it_waits_for_the_lock(&mut waiting, NETWORKS_FROM_HOME);
        fs::copy(
            maker.owner_key_file(LOCAL_NETWORK),
            home.owner_key_file(LOCAL_NETWORK),
        )
        .unwrap();
        fs::copy(
            maker.network_file(LOCAL_NETWORK),
            home.network_file(LOCAL_NETWORK),
        )
        .unwrap();
        drop(networks);

        let ended = wait_with_output_within(waiting, COMMAND_ENDS_WITHIN).unwrap();

        assert_eq!(ended.status.code(), Some(ends_with), "{typed:?}");
        assert!(told_by(&ended).starts_with(told), "{}", told_by(&ended));
    }
}

#[test]
fn the_doctor_of_an_empty_disk_waits_for_no_lock_on_the_networks() {
    let programs = KeeperBesideAScript::that_finds_no_fault();
    let home = Home::empty("doctor-beside-networks").asking(&programs.keeper);
    let networks = home.held_directory(NETWORKS_FROM_HOME);

    let ended = home.keeper(&["doctor"]);

    assert_eq!(ended.status.code(), Some(0), "{}", told_by(&ended));
    drop(networks);
}

#[test]
fn the_doctor_calls_no_key_alone_whose_card_another_keeper_is_writing() {
    let programs = KeeperBesideAScript::that_finds_no_fault();
    let home = Home::empty("doctor-beside-a-maker")
        .with_members(&["anna"])
        .asking(&programs.keeper);
    let card = home.path_of(&CARD_OF_BEN.replace("ben", "anna"), LOCAL_NETWORK);
    let text = fs::read(&card).unwrap();
    let lock = home.held_directory(CARDS_OF_LOCAL_FROM_HOME);
    fs::remove_file(&card).unwrap();

    let mut doctor = home.started_keeper(&["doctor"]);
    wait_until_it_waits_for_the_lock(&mut doctor, CARDS_OF_LOCAL_FROM_HOME);
    fs::write(&card, text).unwrap();
    drop(lock);

    let lines = printed_by(&wait_with_output_within(doctor, COMMAND_ENDS_WITHIN).unwrap()).0;
    assert!(
        lines.contains("lone-keys\tpass\tkey files without a card: 0\n"),
        "{lines}"
    );
    assert!(lines.contains("cards\tpass\tcards valid: 1\n"), "{lines}");
}

#[test]
fn the_doctor_tells_of_a_closed_cards_directory_in_its_lines() {
    let programs = KeeperBesideAScript::that_finds_no_fault();
    let home = Home::empty("doctor-closed-cards")
        .with_members(&["anna"])
        .asking(&programs.keeper);
    let cards = home.root.join(CARDS_OF_LOCAL_FROM_HOME);
    fs::set_permissions(&cards, Permissions::from_mode(UNREADABLE_FILE_MODE)).unwrap();

    let ended = home.keeper(&["doctor"]);

    fs::set_permissions(&cards, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();
    assert_eq!(
        (ended.status.code(), told_by(&ended).len()),
        (Some(REFUSED), 0)
    );
    let lines = String::from_utf8(ended.stdout).unwrap();
    assert!(lines.contains("\ncards\tfail\t"), "{lines}");
}

/// The first command between backticks that the line names.
fn command_named_in(line: &str) -> &str {
    line.split('`').nth(1).unwrap()
}

impl Home {
    /// The line of the check that the doctor of the keeper prints of the files, and how it ends.
    fn doctors_line(&self, check: &str) -> (Option<i32>, String) {
        let programs = KeeperBesideAScript::that_finds_no_fault();
        let ended = self
            .command(&programs.keeper, &["doctor"])
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert_names_commands_of_the_keeper_alone(&ended);
        let lines = String::from_utf8(ended.stdout).unwrap();
        let line = lines
            .lines()
            .find(|line| line.split('\t').next() == Some(check))
            .unwrap()
            .to_owned();
        (ended.status.code(), line)
    }

    /// Requires that the command, typed in the shell from which the keeper was asked, ends well.
    fn assert_works_in_the_same_shell(&self, typed: &str) {
        let programs = Path::new(KEEPER).parent().unwrap();
        let ended = self
            .command(Path::new("/bin/sh"), &["-c", typed])
            .env("PATH", programs)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert_eq!(ended.status.code(), Some(0), "{typed}: {}", told_by(&ended));
    }
}

#[test]
fn the_doctor_fails_a_named_network_that_is_not_here_and_its_advice_works_in_the_same_shell() {
    for named in [LOCAL_NETWORK, OFFICE] {
        let home = Home::empty("doctor-named").with_variable(NETWORK_VARIABLE, named);
        let key = home.path_of(&KEY_OF_BEN.replace("ben", "anna"), named);
        let made = Home::empty("doctor-key").with_members(&["anna"]);
        drop(
            home.held_directory(
                key.parent()
                    .unwrap()
                    .strip_prefix(&home.root)
                    .unwrap()
                    .to_str()
                    .unwrap(),
            ),
        );
        fs::copy(
            made.path_of(&KEY_OF_BEN.replace("ben", "anna"), LOCAL_NETWORK),
            &key,
        )
        .unwrap();

        let (status, config) = home.doctors_line("config");
        let (_status, lone_keys) = home.doctors_line("lone-keys");

        assert_eq!(status, Some(REFUSED));
        assert!(
            config.starts_with(&format!(
                "config\tfail\tthere is no network {named} here: `estafette-keeper network create {named}` makes it"
            )) && config.ends_with("; until it is here every other verb is refused, `create` too where a line below names it"),
            "{config}"
        );
        home.assert_works_in_the_same_shell(command_named_in(&config));
        home.assert_works_in_the_same_shell(command_named_in(&lone_keys));
        assert_eq!(home.doctors_line("config").0, Some(0));
    }
}

#[test]
fn an_invited_network_that_is_not_here_is_told_with_the_command_that_keeps_it() {
    let invitation = TwoNetworks::furnished().invitation;
    let home = Home::empty("doctor-invited")
        .with_networks(&[LOCAL_NETWORK])
        .with_variable(INVITATION_VARIABLE, &invitation);
    let told = "network office has no file here, only the invitation to it in ESTAFETTE_INVITATION: `estafette-keeper network join \"$ESTAFETTE_INVITATION\"` keeps it here";

    assert_eq!(
        home.doctors_line("config"),
        (Some(0), format!("config\tpass\t{told}"))
    );
    assert_eq!(
        home.doctors_line("others").1,
        "others\tpass\tother networks with files here: local; unset ESTAFETTE_INVITATION and set ESTAFETTE_NETWORK to the name of one to check it"
    );
    assert_eq!(refusal_of(&home.keeper(&["network"])), format!("{told}\n"));
    home.assert_works_in_the_same_shell(command_named_in(told));
    assert_eq!(
        printed_by(&home.keeper(&["network"])),
        home.told_network(OFFICE)
    );
}

#[test]
fn a_typed_command_waits_for_the_lock_on_the_networks_where_it_writes_one_and_for_none_else() {
    let networks = TwoNetworks::furnished();
    let home = Home::empty("locks-of-typed").with_networks(&[LOCAL_NETWORK]);
    let line = host_line(1, "garden");

    for typed in [
        &["create", "attic"][..],
        &["join", &networks.invitation],
        &["add-host", LOCAL_NETWORK, &line],
        &["prepare-host", LOCAL_NETWORK, DOMAIN],
    ] {
        home.assert_waits_for_its_own_lock_alone(
            &[&["network"], typed].concat(),
            b"",
            NETWORKS_FROM_HOME,
        );
    }
    for typed in [
        &["show-invitation", LOCAL_NETWORK][..],
        &["show-owner-key", LOCAL_NETWORK],
        &["certify", LOCAL_NETWORK, &line],
    ] {
        home.assert_waits_for_no_lock(&[&["network"], typed].concat());
    }
    Home::empty("locks-of-first-create").assert_waits_for_its_own_lock_alone(
        &["network", "create", LOCAL_NETWORK],
        b"",
        NETWORKS_FROM_HOME,
    );
}

#[test]
fn keeps_both_hosts_of_a_typed_command_and_of_whoever_writes_the_network_beside_it() {
    let first = host_line(1, "garden");
    let learned = host(LEARNED_HOST_SEED, "learned", 1);
    for typed in [
        &["add-host", LOCAL_NETWORK, &first][..],
        &["prepare-host", LOCAL_NETWORK, DOMAIN],
    ] {
        for pair in 0..PAIRS {
            let home = Home::empty("hosts-pair").with_networks(&[LOCAL_NETWORK]);
            let handed = text_with_hosts(&home.local_network(), std::slice::from_ref(&learned));

            let typing = home.started_keeper(&[&["network"], typed].concat());
            let keeping = home.keeping_keeper(handed.as_bytes());
            for keeper in [typing, keeping] {
                let ended = wait_with_output_within(keeper, COMMAND_ENDS_WITHIN).unwrap();
                assert_eq!(ended.status.code(), Some(0));
            }

            let kept = home.local_network().hosts;
            assert!(
                kept.len() == 2 && kept.contains(&learned),
                "pair {pair} of {}: {kept:?}",
                typed[0]
            );
        }
    }
}
