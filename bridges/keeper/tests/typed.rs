#[cfg(test)]
#[path = "../../../core/tests/common/bounded_command.rs"]
mod bounded_command;
#[cfg(test)]
#[path = "../../../core/tests/common/files_of_a_home.rs"]
mod files_of_a_home;
#[cfg(test)]
#[path = "../../../core/tests/common/fresh_directory.rs"]
mod fresh_directory;
#[cfg(test)]
#[path = "support/home.rs"]
mod home;
#[cfg(test)]
#[path = "support/programs.rs"]
mod programs;
#[cfg(test)]
#[path = "../../../core/tests/common/remove_scratch.rs"]
mod remove_scratch;
#[cfg(test)]
#[path = "../../../core/tests/common/rust_sources.rs"]
mod rust_sources;
#[cfg(test)]
#[path = "../../../core/tests/common/this_process_directory.rs"]
mod this_process_directory;

/// What a person or a script types to the keeper, points 8 and 10 of spec/the-program-keeps-no-identity-file.md, through the shipped program and beside the real estafette.
#[cfg(test)]
mod typed_to_the_keeper {
    use std::collections::BTreeSet;
    use std::fmt::Write;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::process::Output;

    use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound, wait_with_output_within};
    use super::files_of_a_home::{CARDS_OF_LOCAL_FROM_HOME, NETWORKS_FROM_HOME};
    use super::home::{
        A_CHECK_FAILED, CARDS_VARIABLE, DOMAIN, HELD_BY_A_LIVING_SESSION, Home,
        INVITATION_VARIABLE, KEEPER, LENGTH_OF_A_CARELESS_COPY, LINE_WITH_A_SECRET, LINES_OF_FILES,
        NETWORK_VARIABLE, assert_names_commands_of_the_keeper_alone, commands_taken, host_line,
        of_another_version,
    };
    use super::programs::KeeperBesideAScript;
    use super::rust_sources::rust_sources_beneath;
    use estafette::crypto::KEY_LEN;
    use estafette::invite::parse_invitation;
    use estafette::wire::{self, Invitation, WirePublicKey};
    use estafette_trace::INVITATION_PREFIX;

    const REFUSED: i32 = 3;
    /// How a command after `network` ends where an argument or a variable holds what does not belong there.
    const MISUSED: i32 = 2;
    /// The mode of what not even its owner reads.
    const CLOSED_TO_ALL: u32 = 0o000;
    /// The mode of a directory that nobody but its owner enters.
    const OPEN_TO_ITS_OWNER_ALONE: u32 = 0o700;
    /// The mode of a file that everybody reads and its owner alone writes.
    const OPEN_TO_EVERY_READER: u32 = 0o644;
    /// How many lines the doctor of the keeper prints of what that of estafette does not check.
    const LINES_OF_THE_KEEPER_ALONE: usize = 4;
    const NO_KEY_ALONE: &str = "lone-keys\tpass\tkey files without a card: 0";
    const OWNER_KEY_VARIABLE: &str = "ESTAFETTE_OWNER_KEY";
    /// How many hexadecimal digits in a row are taken for a key, a secret or a time, which two runs do not share.
    const DIGITS_OF_ONE_RUN: usize = 10;
    /// The bytes of no public key.
    const NO_PUBLIC_KEY: [u8; KEY_LEN] = {
        let mut bytes = [0; KEY_LEN];
        bytes[0] = 2;
        bytes
    };
    /// What estafette says of what it alone can do, and of the word that it alone needs after `network`, beside what the keeper says there.
    const SAID_OTHERWISE_BY_THE_KEEPER: [(&str, &str); 5] = [
        (
            "Usage: estafette network <COMMAND>",
            "Usage: estafette-keeper network [COMMAND]",
        ),
        (
            "wherever `estafette run-prepared-host <bind IP>` is to run",
            "where the host is to start, as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host shows",
        ),
        (
            "also starts from its own files, with run-infrastructure.",
            "also starts from its own files.",
        ),
        (
            "from its own files: `estafette run-infrastructure local <bind IP> relay.example.com`, with `--behind-proxy <port>` if it had that.",
            "from its own files, as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host shows.",
        ),
        (
            "Where you start the server yourself, name it, as in `estafette mcp office`",
            "Where you start the server yourself, name it",
        ),
    ];

    /// What stands in a home before a command is typed there.
    #[derive(Debug, Clone, Copy)]
    enum Standing {
        Nothing,
        Local,
        LocalWithAHost,
        LocalWithAPreparedHost,
        LocalWithoutItsOwnerKey,
        LocalsOwnerKeyAlone,
        LocalWithABrokenFile,
    }

    impl Standing {
        /// A home in which this stands.
        fn home(self) -> Home {
            let home = Home::empty("typed");
            let local = |home: Home| home.with_networks(&["local"]);
            match self {
                Self::Nothing => home,
                Self::Local => local(home),
                Self::LocalWithAHost => {
                    let home = local(home);
                    line_printed(&home.keeper(&[
                        "network",
                        "add-host",
                        "local",
                        &host_line(1, "cellar"),
                    ]));
                    home
                }
                Self::LocalWithAPreparedHost => {
                    let home = local(home);
                    let prepared = home.keeper(&["network", "prepare-host", "local", DOMAIN]);
                    assert!(prepared.status.success());
                    home
                }
                Self::LocalWithoutItsOwnerKey => {
                    let home = local(home);
                    fs::remove_file(home.owner_key_file("local")).unwrap();
                    home
                }
                Self::LocalsOwnerKeyAlone => {
                    let home = local(home);
                    fs::remove_file(home.network_file("local")).unwrap();
                    home
                }
                Self::LocalWithABrokenFile => {
                    let home = local(home);
                    let file = home.network_file("local");
                    let broken = fs::read_to_string(&file)
                        .unwrap()
                        .replace("secret = \"", "secret = ");
                    fs::write(&file, broken).unwrap();
                    home
                }
            }
        }
    }

    impl Home {
        /// This home with one more variable set for every program from here on.
        fn and_variable(mut self, name: &'static str, value: &str) -> Self {
            self.variables.push((name, value.to_owned()));
            self
        }

        /// The text without the path of this home.
        fn without_its_path(&self, text: &str) -> String {
            text.replace(self.root.to_str().unwrap(), "<home>")
        }

        /// The keys, secrets and times that stand in the files here or are handed over by the arguments or a variable.
        fn numbers_known(&self, arguments: &[&str]) -> String {
            self.files()
                .into_values()
                .map(|text| text.0)
                .chain(arguments.iter().map(|&argument| argument.to_owned()))
                .chain(self.variables.iter().map(|(_name, value)| value.clone()))
                .collect::<Vec<_>>()
                .join("\n")
        }

        /// The files of the networks here, each with its entries in form but for the known numbers, sorted since a new host's random key gives it its place.
        fn networks_in_form(&self, known: &str) -> Vec<(PathBuf, Vec<String>)> {
            let mut files: Vec<_> = fs::read_dir(self.root.join(NETWORKS_FROM_HOME))
                .into_iter()
                .flatten()
                .map(|entry| {
                    let path = entry.unwrap().path();
                    let text = in_form_but_for(&fs::read_to_string(&path).unwrap(), known);
                    let mut entries: Vec<_> = text.split("\n\n").map(str::to_owned).collect();
                    entries.sort();
                    (path.strip_prefix(&self.root).unwrap().to_owned(), entries)
                })
                .collect();
            files.sort();
            files
        }
    }

    /// The text with each key, secret and time in it replaced by the count of its digits.
    fn in_form(text: &str) -> String {
        in_form_but_for(text, "")
    }

    /// The text with each key, secret and time in it that the known text does not hold replaced by the count of its digits.
    fn in_form_but_for(text: &str, known: &str) -> String {
        let mut form = String::new();
        let mut digits = String::new();
        for character in text.chars().chain(['\n']) {
            if character.is_ascii_hexdigit() {
                digits.push(character);
                continue;
            }
            if digits.len() >= DIGITS_OF_ONE_RUN && !known.contains(&digits) {
                write!(form, "<{} digits>", digits.len()).unwrap();
            } else {
                form.push_str(&digits);
            }
            digits.clear();
            form.push(character);
        }
        form
    }

    /// The one line that a run of estafette which succeeded printed, or nothing, whatever it told beside it.
    fn line_printed(ended: &Output) -> String {
        assert!(ended.status.success(), "{:?}", ended.status);
        String::from_utf8(ended.stdout.clone())
            .unwrap()
            .trim_end()
            .to_owned()
    }

    /// The network `office` elsewhere, which names a host, as the lines that hand it over.
    struct Office {
        invitation: String,
        owner_key: String,
    }

    impl Office {
        /// The lines that the machine prints which made the network.
        fn made_elsewhere() -> Self {
            let elsewhere = Home::empty("typed-office").with_networks(&["office"]);
            line_printed(&elsewhere.keeper(&[
                "network",
                "add-host",
                "office",
                &host_line(2, "attic"),
            ]));
            Self {
                invitation: line_printed(&elsewhere.keeper(&[
                    "network",
                    "show-invitation",
                    "office",
                ])),
                owner_key: line_printed(&elsewhere.keeper(&[
                    "network",
                    "show-owner-key",
                    "office",
                ])),
            }
        }

        /// The invitation as far as a careless copy took it.
        fn invitation_cut_short(&self) -> &str {
            self.invitation.split_at(LENGTH_OF_A_CARELESS_COPY).0
        }

        /// The line of the invitation after the change, which no machine prints.
        fn invitation_changed(&self, change: impl FnOnce(&mut Invitation)) -> String {
            let mut invitation = parse_invitation(&self.invitation).unwrap();
            change(&mut invitation);
            let mut line = INVITATION_PREFIX.to_owned();
            for byte in wire::encode(&invitation).unwrap() {
                write!(line, "{byte:02x}").unwrap();
            }
            line
        }
    }

    /// What the keeper must say where estafette says the text, with the sentences noted in which the two differ by more than the program's name.
    fn as_the_keeper_says_it(text: &str, met: &mut BTreeSet<&'static str>) -> String {
        let mut said = text.to_owned();
        for (by_estafette, by_the_keeper) in SAID_OTHERWISE_BY_THE_KEEPER {
            if said.contains(by_estafette) {
                met.insert(by_estafette);
                said = said.replace(by_estafette, by_the_keeper);
            }
        }
        said.replace("estafette network", "estafette-keeper network")
    }

    /// Requires that the keeper does in a twin of the home what estafette does in it, and says so in the same words.
    fn assert_both_do_the_same(home: &Home, arguments: &[&str], met: &mut BTreeSet<&'static str>) {
        let twin = home.twin();
        let typed: Vec<&str> = std::iter::once("network")
            .chain(arguments.iter().copied())
            .collect();
        let shown = in_form(&format!("{typed:?}"));
        let known = home.numbers_known(arguments);

        let by_estafette = home.estafette(&typed);
        let by_the_keeper = twin.keeper(&typed);

        assert_eq!(by_the_keeper.status, by_estafette.status, "{shown}");
        let mut in_both = |of: fn(&Output) -> &[u8]| {
            let text = |ended| String::from_utf8(of(ended).to_vec()).unwrap();
            (
                as_the_keeper_says_it(&home.without_its_path(&text(&by_estafette)), met),
                twin.without_its_path(&text(&by_the_keeper)),
            )
        };
        let (expected, answered) = in_both(|ended| &ended.stdout);
        assert_eq!(in_form(&answered), in_form(&expected), "{shown}");
        let makes_a_key = matches!(arguments, ["prepare-host", ..]);
        assert!(makes_a_key || answered == expected, "{shown}");
        let (expected, told) = in_both(|ended| &ended.stderr);
        assert_eq!(in_form(&told), in_form(&expected), "{shown}");
        assert!(told == expected, "{shown}");
        assert_eq!(
            twin.networks_in_form(""),
            home.networks_in_form(""),
            "{shown}"
        );
        assert!(
            twin.networks_in_form(&known) == home.networks_in_form(&known),
            "{shown}: a key, a secret or a time that stood here or was handed over is another now"
        );
        assert_eq!(twin.paths_with_modes(), home.paths_with_modes(), "{shown}");
    }

    /// What a run that succeeded printed, its standard error being empty.
    fn printed(ended: &Output) -> String {
        assert_eq!((ended.status.code(), told(ended)), (Some(0), String::new()));
        String::from_utf8(ended.stdout.clone()).unwrap()
    }

    /// What the run wrote to standard error.
    fn told(ended: &Output) -> String {
        String::from_utf8(ended.stderr.clone()).unwrap()
    }

    /// What a refused run wrote to standard error, its standard output being empty.
    fn refusal(ended: &Output) -> String {
        assert_eq!(
            (ended.status.code(), ended.stdout.len()),
            (Some(REFUSED), 0)
        );
        told(ended)
    }

    #[test]
    fn list_prints_the_name_and_the_public_key_of_each_member_as_list_cards_does() {
        let home = Home::empty("list")
            .with_members(&["ben", "anna"])
            .with_networks(&["office"]);
        let listed_by_estafette = printed(&home.estafette(&["list-cards", "local"]));

        assert_eq!(printed(&home.keeper(&["list"])), listed_by_estafette);
        assert_eq!(listed_by_estafette.lines().count(), 2);
        let home = home.with_variable(NETWORK_VARIABLE, "office");
        let made = home.keeper(&["create", "clara"]);
        assert_eq!(
            printed(&home.keeper(&["list"])),
            format!("clara\t{}", printed(&made))
        );
    }

    #[test]
    fn list_does_not_ask_for_the_networks_file_and_makes_nothing() {
        let home = Home::empty("list-of-broken").with_members(&["anna"]);
        let listed = printed(&home.keeper(&["list"]));
        fs::write(home.network_file("local"), "no network").unwrap();
        let nothing_here = Home::empty("list-of-nothing");

        assert_eq!(printed(&home.keeper(&["list"])), listed);
        assert_eq!(printed(&nothing_here.keeper(&["list"])), "");
        assert_eq!(nothing_here.paths_with_modes(), []);
    }

    /// The commands of a person that work on the network the keeper chooses.
    const ON_THE_CHOSEN_NETWORK: [&[&str]; 3] = [&["list"], &["create", "anna"], &["doctor"]];

    #[test]
    fn refuses_to_choose_among_several_networks_and_one_that_is_none_before_it_makes_anything() {
        let home = Home::empty("typed-choice").with_networks(&["attic", "office"]);
        let several = "There are several networks here and none is named `local`: attic, office. Set ESTAFETTE_NETWORK to the name of the one to work on.\n";
        let none = "invalid value '<an argument which may hold a secret, not shown>' for 'ESTAFETTE_NETWORK': ";
        let before = home.paths_with_modes();

        for typed in ON_THE_CHOSEN_NETWORK {
            assert_eq!(refusal(&home.keeper(typed)), several);
        }
        let home = home.with_variable(NETWORK_VARIABLE, LINE_WITH_A_SECRET);
        for typed in ON_THE_CHOSEN_NETWORK {
            assert!(refusal(&home.keeper(typed)).starts_with(none));
        }
        assert_eq!(home.paths_with_modes(), before);
    }

    /// What makes the card of anna one that nobody can use.
    const WAYS_TO_SPOIL_A_CARD: [(Spoiling, &str, &str); 6] = [
        (
            |home| {
                let target = home.root.join("a card that is gone.yaml");
                fs::remove_file(home.card_or_key("anna.yaml")).unwrap();
                symlink(target, home.card_or_key("anna.yaml")).unwrap();
            },
            "cannot read <card>: No such file or directory (os error 2)",
            "put back the file that this link leads to, or",
        ),
        (
            |home| {
                let closed = fs::Permissions::from_mode(CLOSED_TO_ALL);
                fs::set_permissions(home.card_or_key("anna.yaml"), closed).unwrap();
            },
            "cannot read <card>: Permission denied (os error 13)",
            "open it to your user, or",
        ),
        (
            |home| fs::write(home.card_or_key("anna.yaml"), "no card").unwrap(),
            "<card> is not a valid card: card must be exactly one YAML document holding a mapping",
            "mend it, or",
        ),
        (
            |home| fs::write(home.card_or_key("anna.yaml"), "name: [\nkey: }\n").unwrap(),
            "<card> is not a valid card: card is not valid YAML: ",
            "mend it, or",
        ),
        (
            |home| home.append_to_the_card_of_anna("network: office\n"),
            "<card> is not usable here: ",
            "mend it, or",
        ),
        (
            |home| home.append_to_the_card_of_anna("public: none\n"),
            "<card> is not a valid card: card `public` must be a mapping",
            "mend it, or",
        ),
    ];

    #[test]
    fn list_passes_over_a_card_that_cannot_be_used_and_says_what_is_wrong_and_what_to_do() {
        for (spoil, fault, act) in WAYS_TO_SPOIL_A_CARD {
            let home = Home::empty("list-spoiled").with_members(&["anna", "ben", "clara"]);
            let kept = printed(&home.keeper(&["list"]));
            spoil(&home);
            let card = home.card_or_key("anna.yaml").display().to_string();

            let listed = home.keeper(&["list"]);

            assert_eq!(listed.status.code(), Some(0));
            let others: String = kept.split_inclusive('\n').skip(1).collect();
            assert_eq!(String::from_utf8(listed.stdout.clone()).unwrap(), others);
            let told = told(&listed);
            assert_eq!(told.lines().count(), 1, "{told}");
            assert!(
                told.starts_with(&format!("not listed: {}", fault.replace("<card>", &card))),
                "{told}"
            );
            assert!(
                told.ends_with(&format!(
                    ": {act} move it to another place and run `estafette-keeper create anna`, which gives the key kept beside it a new card\n"
                )),
                "{told}"
            );

            let (status, lines) = home.keepers_doctor();
            assert_eq!(status, Some(A_CHECK_FAILED), "{lines}");
            assert_eq!(lines.matches("\tfail\t").count(), 1, "{lines}");
            assert!(
                lines.contains(&format!("cards\tfail\t{}", fault.replace("<card>", &card))),
                "{lines}"
            );

            fs::rename(card, home.root.join("the card moved away")).unwrap();
            printed(&home.keeper(&["create", "anna"]));
            assert_eq!(printed(&home.keeper(&["list"])), kept);
        }
    }

    #[test]
    fn list_tells_of_a_card_without_a_members_name_and_of_one_without_its_key() {
        let home = Home::empty("list-misnamed").with_members(&["anna", "ben"]);
        let misnamed = home.card_or_key("Ann A.yaml");
        fs::rename(home.card_or_key("anna.yaml"), &misnamed).unwrap();
        fs::write(home.card_or_key("ben.yaml"), "no card").unwrap();
        fs::remove_file(home.card_or_key("ben.key")).unwrap();

        let listed = home.keeper(&["list"]);

        assert_eq!((listed.status.code(), listed.stdout.len()), (Some(0), 0));
        let told = told(&listed);
        let [of_the_misnamed, of_ben] = told.lines().collect::<Vec<_>>()[..] else {
            panic!("{told}");
        };
        assert!(
            of_the_misnamed.starts_with(&format!(
                "not listed: {} is not a valid card name: ",
                misnamed.display()
            )) && of_the_misnamed
                .ends_with(": give it the name of its member, or move it to another place"),
            "{told}"
        );
        assert!(
            of_ben.ends_with(
                ": mend it, or move it to another place and run `estafette-keeper create ben`, which makes a new member"
            ),
            "{told}"
        );
    }

    #[test]
    fn doctor_names_every_key_alone_and_every_other_network_beside_one_it_cannot_look_into() {
        let home = Home::empty("doctor-beside").with_members(&["anna", "ben"]);
        let closed = home.root.join("closed");
        fs::create_dir(&closed).unwrap();
        fs::remove_file(home.card_or_key("anna.yaml")).unwrap();
        symlink(closed.join("anna.yaml"), home.card_or_key("anna.yaml")).unwrap();
        fs::remove_file(home.card_or_key("ben.yaml")).unwrap();
        let home = home.with_networks(&["office"]);
        let cards = home.root.join(CARDS_OF_LOCAL_FROM_HOME);
        let attic = cards.with_file_name("attic");
        fs::create_dir(&attic).unwrap();
        for directory in [&closed, &attic] {
            fs::set_permissions(directory, fs::Permissions::from_mode(CLOSED_TO_ALL)).unwrap();
        }

        let (status, _shared, of_the_keeper) = home.keepers_doctor_in_two();

        for directory in [&closed, &attic] {
            fs::set_permissions(
                directory,
                fs::Permissions::from_mode(OPEN_TO_ITS_OWNER_ALONE),
            )
            .unwrap();
        }
        assert_eq!(status, Some(A_CHECK_FAILED));
        assert_eq!(
            of_the_keeper[0],
            "lone-keys\tfail\tthe key file <home>/.local/share/estafette/cards/local/ben.key stands without its card: `estafette-keeper create ben` completes it"
        );
        assert_eq!(
            of_the_keeper.last().unwrap(),
            "others\tfail\t<home>/.local/share/estafette/cards/attic: Permission denied (os error 13); other networks with files here: office; set ESTAFETTE_NETWORK to the name of one to check it"
        );
    }

    #[test]
    fn a_network_command_does_what_it_does_in_estafette_and_says_so_in_the_same_words() {
        use Standing::{
            Local, LocalWithABrokenFile, LocalWithAHost, LocalWithAPreparedHost,
            LocalWithoutItsOwnerKey, LocalsOwnerKeyAlone, Nothing,
        };
        let office = Office::made_elsewhere();
        let host = host_line(3, "garden");
        let the_same_host_moved = host_line(1, "shed");
        let of_another_version = of_another_version(&office.invitation);
        let cut_short = office.invitation_cut_short();
        let mut met = BTreeSet::new();
        for (standing, arguments) in [
            (Nothing, &["create", "local"][..]),
            (Nothing, &["create", "office"]),
            (Local, &["create", "local"]),
            (LocalsOwnerKeyAlone, &["create", "local"]),
            (Nothing, &["create"]),
            (Nothing, &["create", "An Office"]),
            (Nothing, &["create", "local", "office"]),
            (Nothing, &["create", LINE_WITH_A_SECRET]),
            (Nothing, &["join", &office.invitation]),
            (Local, &["join", &office.invitation]),
            (Nothing, &["join", "no invitation"]),
            (Nothing, &["join", cut_short]),
            (Nothing, &["join", &of_another_version]),
            (Nothing, &["join"]),
            (Local, &["add-host", "local", &host]),
            (LocalWithAHost, &["add-host", "local", &host]),
            (LocalWithAHost, &["add-host", "local", &the_same_host_moved]),
            (Nothing, &["add-host", "local", &host]),
            (Local, &["add-host", "local", "no line"]),
            (LocalWithAHost, &["show-invitation", "local"]),
            (Local, &["show-invitation", "local"]),
            (Nothing, &["show-invitation", "local"]),
            (LocalWithABrokenFile, &["show-invitation", "local"]),
            (Local, &["show-owner-key", "local"]),
            (Nothing, &["show-owner-key", "local"]),
            (LocalWithoutItsOwnerKey, &["show-owner-key", "local"]),
            (Local, &["prepare-host", "local", DOMAIN]),
            (LocalWithAHost, &["prepare-host", "local", DOMAIN]),
            (LocalWithAPreparedHost, &["prepare-host", "local", DOMAIN]),
            (LocalWithoutItsOwnerKey, &["prepare-host", "local", DOMAIN]),
            (Nothing, &["prepare-host", "local", DOMAIN]),
            (Local, &["prepare-host", "local", "relay.example.com."]),
            (Local, &["certify", "local", &host]),
            (LocalWithoutItsOwnerKey, &["certify", "local", &host]),
            (Local, &["certify", "local"]),
            (Nothing, &["found"]),
            (Nothing, &["create", "--help"]),
            (Nothing, &["join", "--help"]),
            (Nothing, &["add-host", "--help"]),
            (Nothing, &["show-invitation", "--help"]),
            (Nothing, &["show-owner-key", "--help"]),
            (Nothing, &["prepare-host", "--help"]),
            (Nothing, &["certify", "--help"]),
            (Nothing, &["prepare-host", "-h"]),
            (Nothing, &["help", "join"]),
        ] {
            assert_both_do_the_same(&standing.home(), arguments, &mut met);
        }
        assert_eq!(
            met,
            BTreeSet::from(SAID_OTHERWISE_BY_THE_KEEPER.map(|(by_estafette, _)| by_estafette)),
            "each sentence that the keeper says otherwise is met"
        );
    }

    #[test]
    fn a_network_command_takes_from_the_environment_what_estafette_takes_and_refuses_what_it_refuses()
     {
        let office = Office::made_elsewhere();
        let cut_short = office.invitation_cut_short();
        let without_a_host = office.invitation_changed(|invited| invited.hosts.clear());
        let of_no_name = office.invitation_changed(|invited| invited.network = "An Office".into());
        let of_no_owner = office.invitation_changed(|invited| {
            invited.owner = WirePublicKey::from_bytes(NO_PUBLIC_KEY);
        });
        let prepares_a_host_of_office = &["prepare-host", "office", DOMAIN][..];
        for (variables, arguments) in [
            (
                &[
                    (INVITATION_VARIABLE, office.invitation.as_str()),
                    (OWNER_KEY_VARIABLE, &office.owner_key),
                ][..],
                prepares_a_host_of_office,
            ),
            (
                &[(INVITATION_VARIABLE, &office.invitation)],
                prepares_a_host_of_office,
            ),
            (
                &[(INVITATION_VARIABLE, &office.invitation)],
                &["prepare-host", "local", DOMAIN],
            ),
            (
                &[(INVITATION_VARIABLE, cut_short)],
                prepares_a_host_of_office,
            ),
            (
                &[(INVITATION_VARIABLE, "no invitation")],
                prepares_a_host_of_office,
            ),
            (
                &[(INVITATION_VARIABLE, &without_a_host)],
                prepares_a_host_of_office,
            ),
            (
                &[(INVITATION_VARIABLE, &of_no_name)],
                prepares_a_host_of_office,
            ),
            (
                &[(INVITATION_VARIABLE, &of_no_owner)],
                prepares_a_host_of_office,
            ),
            (
                &[
                    (INVITATION_VARIABLE, &office.invitation),
                    (OWNER_KEY_VARIABLE, "no key"),
                ],
                prepares_a_host_of_office,
            ),
            (
                &[(CARDS_VARIABLE, LINE_WITH_A_SECRET)],
                &["create", "local"],
            ),
            (&[(NETWORK_VARIABLE, "An Office")], &["create", "local"]),
            (&[("HOME", "")], &["create", "local"]),
        ] {
            let home = variables
                .iter()
                .fold(Home::empty("typed"), |home, (name, value)| {
                    home.and_variable(name, value)
                });
            assert_both_do_the_same(&home, arguments, &mut BTreeSet::new());
        }
    }

    /// The line with the blanks around it that come along where a person copies it.
    fn pasted(line: &str) -> String {
        format!(" \t{line}\r\n")
    }

    #[test]
    fn a_line_pasted_with_blanks_around_it_does_what_the_line_alone_does() {
        let office = Office::made_elsewhere();
        let host = host_line(3, "garden");
        for (standing, words, line) in [
            (
                Standing::Nothing,
                &["network", "join"][..],
                &office.invitation,
            ),
            (Standing::Local, &["network", "add-host", "local"], &host),
            (Standing::Local, &["network", "certify", "local"], &host),
        ] {
            let home = standing.home();
            let twin = home.twin();
            let known = home.numbers_known(&[line.as_str()]);

            let by_the_line = home.keeper(&[words, &[line.as_str()]].concat());
            let by_the_pasted = twin.keeper(&[words, &[pasted(line).as_str()]].concat());

            assert!(by_the_line.status.success(), "{words:?}");
            assert!(by_the_pasted.status.success(), "{words:?}");
            assert!(by_the_pasted.stdout == by_the_line.stdout, "{words:?}");
            assert_eq!(
                twin.networks_in_form(""),
                home.networks_in_form(""),
                "{words:?}"
            );
            assert!(
                twin.networks_in_form(&known) == home.networks_in_form(&known),
                "{words:?}: a key or a secret that stood here or was handed over is another now"
            );
        }

        let prepared = Home::empty("pasted")
            .and_variable(INVITATION_VARIABLE, &pasted(&office.invitation))
            .and_variable(OWNER_KEY_VARIABLE, &pasted(&office.owner_key))
            .keeper(&["network", "prepare-host", "office", DOMAIN]);

        assert!(prepared.status.success(), "{:?}", prepared.status);
    }

    /// Requires that the keeper refuses the command in the home and leaves every file there as it stood, byte for byte.
    fn assert_refused_with_every_file_as_it_stood(standing: Standing, arguments: &[&str]) {
        let home = standing.home();
        let stood = (home.files(), home.paths_with_modes());

        let refused = home.keeper(arguments);

        let case = format!("{arguments:?} beside {standing:?}");
        assert!(!refused.status.success(), "{case}");
        assert_eq!((home.files(), home.paths_with_modes()), stood, "{case}");
    }

    #[test]
    fn a_refused_create_leaves_the_owner_key_and_the_network_that_stood() {
        for standing in [Standing::Local, Standing::LocalsOwnerKeyAlone] {
            assert_refused_with_every_file_as_it_stood(standing, &["network", "create", "local"]);
        }
    }

    #[test]
    fn a_refused_prepare_host_leaves_the_networks_file_as_it_stood() {
        for (standing, domain) in [
            (Standing::LocalWithAPreparedHost, DOMAIN),
            (Standing::LocalWithoutItsOwnerKey, DOMAIN),
            (Standing::Local, "relay.example.com."),
        ] {
            assert_refused_with_every_file_as_it_stood(
                standing,
                &["network", "prepare-host", "local", domain],
            );
        }
    }

    #[test]
    fn the_line_of_a_prepared_host_hands_on_every_key_and_secret_of_the_networks_file() {
        let home = Standing::LocalWithAHost.home();
        let stood = fs::read_to_string(home.network_file("local")).unwrap();
        let numbers: Vec<&str> = stood
            .split(|character: char| !character.is_ascii_hexdigit())
            .filter(|digits| digits.len() >= DIGITS_OF_ONE_RUN)
            .collect();

        let line = line_printed(&home.keeper(&["network", "prepare-host", "local", DOMAIN]));

        let [secret, owner, other_host] = numbers[..] else {
            panic!("the file holds {} keys and secrets", numbers.len());
        };
        assert!(line.contains(secret));
        assert!(line.contains(owner));
        assert!(line.contains(other_host));
    }

    #[test]
    fn an_invitation_of_another_version_is_refused_with_what_to_use_in_its_place() {
        let of_another_version = of_another_version(&Office::made_elsewhere().invitation);
        let typed = Home::empty("typed-version");
        let handed =
            Home::empty("handed-version").with_variable(INVITATION_VARIABLE, &of_another_version);
        for (home, arguments, cause) in [
            (
                typed,
                &["network", "join", of_another_version.as_str()][..],
                "for '<INVITATION>': the text is of another version of estafette",
            ),
            (
                handed,
                &["network", "prepare-host", "office", DOMAIN],
                "ESTAFETTE_INVITATION holds an invitation of another version of estafette",
            ),
        ] {
            let refused = home.keeper(arguments);

            assert_eq!(
                (refused.status.code(), refused.stdout.len()),
                (Some(MISUSED), 0)
            );
            let told = told(&refused);
            assert!(
                told.contains(&format!("{cause}: use the version that printed it, or an invitation that this one prints")),
                "{told}"
            );
            assert!(home.files().is_empty());
        }
    }

    #[test]
    fn create_makes_the_member_that_new_key_makes_prints_its_public_key_alone_and_holds_nothing() {
        let home = Home::empty("create");
        let made_by_new_key = Home::empty("create-new-key");
        assert!(
            made_by_new_key
                .keeper(&["new-key", "anna"])
                .status
                .success()
        );

        let public_key = printed(&home.keeper(&["create", "anna"]));

        assert_eq!(home.paths_with_modes(), made_by_new_key.paths_with_modes());
        assert_eq!(
            printed(&home.keeper(&["list"])),
            format!("anna\t{public_key}")
        );
        assert_eq!(printed(&home.keeper(&["members"])), public_key);
        assert!(home.keeper(&["key", "anna"]).status.success());
    }

    #[test]
    fn create_refuses_what_new_key_refuses_in_the_same_words_and_leaves_the_member_kept() {
        let home = Home::empty("create-refused").with_members(&["anna"]);
        let stood = home.files();

        for name in ["anna", "An Anna", LINE_WITH_A_SECRET] {
            assert_eq!(
                refusal(&home.keeper(&["create", name])),
                refusal(&home.keeper(&["new-key", name]))
            );
        }
        assert_eq!(home.files(), stood);
    }

    #[test]
    fn create_gives_a_key_that_stands_alone_its_card() {
        let home = Home::empty("create-lone-key").with_members(&["anna"]);
        let kept = printed(&home.keeper(&["list"]));
        let card = home.root.join(CARDS_OF_LOCAL_FROM_HOME).join("anna.yaml");
        fs::remove_file(card).unwrap();

        let public_key = printed(&home.keeper(&["create", "anna"]));

        assert_eq!(format!("anna\t{public_key}"), kept);
        assert_eq!(printed(&home.keeper(&["list"])), kept);
    }

    #[test]
    fn create_makes_the_member_in_the_network_that_the_variable_names() {
        let home = Home::empty("create-which")
            .with_networks(&["local", "office"])
            .with_variable(NETWORK_VARIABLE, "office");

        let public_key = printed(&home.keeper(&["create", "anna"]));

        assert_eq!(
            home.members_by_their_files("office"),
            [("anna".to_owned(), public_key.trim_end().to_owned())]
        );
        assert_eq!(home.members_by_their_files("local"), []);
    }

    impl Home {
        /// The file of the name's card or key in the network `local`.
        fn card_or_key(&self, file_name: &str) -> PathBuf {
            self.root.join(CARDS_OF_LOCAL_FROM_HOME).join(file_name)
        }

        /// Adds the line to the card of anna, in place of one of its field.
        fn append_to_the_card_of_anna(&self, line: &str) {
            let card = self.card_or_key("anna.yaml");
            let field = line.split_inclusive(':').next().unwrap();
            let mut text: String = fs::read_to_string(&card)
                .unwrap()
                .split_inclusive('\n')
                .filter(|kept| !kept.starts_with(field))
                .collect();
            text.push_str(line);
            fs::write(card, text).unwrap();
        }

        /// Hands the keeper the line of a member met, to be kept.
        fn keep_a_member_met(&self) {
            let line = self.root.join("line");
            fs::write(&line, LINE_OF_A_MEMBER_MET).unwrap();
            let keeping = self
                .command(Path::new(KEEPER), &["keep-cards"])
                .stdin(fs::File::open(line).unwrap())
                .spawn()
                .unwrap();
            let kept = wait_with_output_within(keeping, COMMAND_ENDS_WITHIN).unwrap();
            assert!(kept.status.success(), "{kept:?}");
        }

        /// What the keeper's doctor prints beside an estafette that says nothing and finds no fault, its standard error being empty, and how it ends.
        fn keepers_doctor(&self) -> (Option<i32>, String) {
            let programs = KeeperBesideAScript::that_finds_no_fault();
            let ended = self
                .command(&programs.keeper, &["doctor"])
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap();
            assert_names_commands_of_the_keeper_alone(&ended);
            assert_eq!(told(&ended), "");
            (
                ended.status.code(),
                String::from_utf8(ended.stdout).unwrap(),
            )
        }

        /// What the keeper's doctor prints beside the lines of the doctor of estafette, how it ends, and those lines.
        fn keepers_doctor_in_two(&self) -> (Option<i32>, String, Vec<String>) {
            let (status, lines) = self.keepers_doctor();
            let mut shared: Vec<String> = lines.split_inclusive('\n').map(str::to_owned).collect();
            let of_the_keeper = shared.split_off(LINES_OF_FILES);
            (
                status,
                shared.concat(),
                of_the_keeper
                    .iter()
                    .map(|line| self.without_its_path(line.trim_end()))
                    .collect(),
            )
        }

        /// What the doctor of estafette prints of the files of the network.
        fn lines_of_estafettes_doctor(&self, network: &str) -> String {
            let ended = self.estafette(&["doctor", network, "--no-debug"]);
            String::from_utf8(ended.stdout)
                .unwrap()
                .split_inclusive('\n')
                .take(LINES_OF_FILES)
                .collect()
        }
    }

    /// What puts a file of a home at fault.
    type Spoiling = fn(&Home);

    /// Opens the file to every reader, as the owner's own slip does.
    fn open_to_all(file: PathBuf) {
        fs::set_permissions(file, fs::Permissions::from_mode(OPEN_TO_EVERY_READER)).unwrap();
    }

    #[test]
    fn doctor_prints_the_lines_of_the_files_that_the_doctor_of_estafette_prints_and_no_other_check()
    {
        let home = Home::empty("doctor").with_members(&["anna", "ben"]);
        line_printed(&home.keeper(&["network", "add-host", "local", &host_line(1, "cellar")]));

        let (status, shared, of_the_keeper) = home.keepers_doctor_in_two();

        assert_eq!(status, Some(0));
        assert_eq!(shared, home.lines_of_estafettes_doctor("local"));
        assert!(shared.contains("cards\tpass\tcards valid: 2\n"), "{shared}");
        assert_eq!(
            home.keepers_doctor_in_two(),
            (status, shared, of_the_keeper)
        );
    }

    #[test]
    fn doctor_fails_each_file_at_fault_in_the_words_of_the_doctor_of_estafette() {
        let ways_to_spoil = [
            |home: &Home| open_to_all(home.network_file("local")),
            |home: &Home| open_to_all(home.card_or_key("anna.key")),
            |home: &Home| fs::remove_file(home.card_or_key("anna.key")).unwrap(),
            |home: &Home| fs::write(home.card_or_key("anna.key"), "no key").unwrap(),
            |home: &Home| fs::write(home.card_or_key("anna.yaml"), "no card").unwrap(),
            |home: &Home| {
                fs::copy(home.card_or_key("ben.key"), home.card_or_key("anna.key")).unwrap();
            },
        ];
        std::thread::scope(|scope| {
            for spoil in ways_to_spoil {
                scope.spawn(move || assert_one_check_fails_in_the_same_words(spoil));
            }
        });
    }

    /// Requires that one check of the doctor fails once the home is spoiled so, and that every line is the one of the doctor of estafette.
    fn assert_one_check_fails_in_the_same_words(spoil: fn(&Home)) {
        let home = Home::empty("doctor-fault").with_members(&["anna", "ben"]);
        spoil(&home);

        let (status, shared, of_the_keeper) = home.keepers_doctor_in_two();

        assert_eq!(status, Some(A_CHECK_FAILED), "{shared}");
        assert_eq!(
            shared,
            home.lines_of_estafettes_doctor("local").replace(
                "estafette create-card local anna",
                "estafette-keeper create anna"
            )
        );
        assert_eq!(shared.matches("\tfail\t").count(), 1, "{shared}");
        assert!(
            of_the_keeper.iter().all(|line| line.contains("\tpass\t")),
            "{of_the_keeper:?}"
        );
    }

    #[test]
    fn doctor_fails_a_networks_file_that_holds_no_network_in_the_words_of_show_invitation() {
        let edits: [fn(&str) -> String; 4] = [
            |_text| LINE_WITH_A_SECRET.to_owned(),
            |_text| String::new(),
            |text| text.replace("secret = \"", "secret = "),
            |text| text.replace("secret = \"", "secret = \"00"),
        ];
        for edit in edits {
            let home = Home::empty("doctor-no-network").with_members(&["anna"]);
            let file = home.network_file("local");
            let kept = fs::read_to_string(&file).unwrap();
            fs::write(&file, edit(&kept)).unwrap();
            let said = told(&home.keeper(&["network", "show-invitation", "local"]));

            let (status, shared, _of_the_keeper) = home.keepers_doctor_in_two();
            assert_eq!(status, Some(A_CHECK_FAILED), "{shared}");
            assert_eq!(
                shared,
                format!("config\tfail\t{said}{}", cards_beside_their_keys(1))
            );

            open_to_all(file.clone());
            let (_status, shared, _of_the_keeper) = home.keepers_doctor_in_two();
            assert!(
                shared.starts_with(&format!(
                    "config\tfail\t{file} has permissions 0644, so others can read it: run `chmod 600 '{file}'`; {said}",
                    file = file.display()
                )),
                "{shared}"
            );
        }
    }

    #[test]
    fn doctor_passes_over_a_file_among_the_cards_that_is_no_networks_directory() {
        let home = Home::empty("doctor-no-directory").with_members(&["anna"]);
        let cards = home.root.join(CARDS_OF_LOCAL_FROM_HOME);
        fs::write(cards.with_file_name("notes"), "bread and milk").unwrap();

        let (status, _shared, of_the_keeper) = home.keepers_doctor_in_two();

        assert_eq!(status, Some(0), "{of_the_keeper:?}");
        assert_eq!(of_the_keeper.last().unwrap(), NO_OTHER_NETWORK);
    }

    #[test]
    fn doctor_fails_a_key_without_its_card_and_names_the_command_that_completes_it() {
        let home = Home::empty("doctor-lone-key").with_members(&["anna", "ben"]);
        fs::remove_file(home.card_or_key("anna.yaml")).unwrap();
        fs::copy(home.card_or_key("ben.key"), home.card_or_key("clara.key")).unwrap();
        open_to_all(home.card_or_key("clara.key"));
        let anna = home.card_or_key("anna.key").display().to_string();
        let clara = home.card_or_key("clara.key").display().to_string();

        let (status, lines) = home.keepers_doctor();

        assert_eq!(status, Some(A_CHECK_FAILED));
        assert_eq!(
            lines.lines().nth(LINES_OF_FILES).unwrap(),
            format!(
                "lone-keys\tfail\tthe key file {anna} stands without its card: `estafette-keeper create anna` completes it; cannot use the key file {clara}, which stands without its card: the card's key file has permissions 0644; only 0600 is accepted: run `chmod 600 '{clara}'`"
            )
        );
        assert_eq!(lines.matches("\tfail\t").count(), 1, "{lines}");
        printed(&home.keeper(&["create", "anna"]));
        fs::remove_file(clara).unwrap();
        assert_eq!(home.keepers_doctor().0, Some(0));
    }

    #[test]
    fn doctor_names_a_command_that_reaches_the_same_network_and_the_same_cards() {
        let home = Home::empty("doctor-elsewhere").with_networks(&["local", "office"]);
        let cards = home.root.join("cards of anna").display().to_string();
        let home = home
            .with_variable(NETWORK_VARIABLE, "office")
            .and_variable(CARDS_VARIABLE, &cards);
        printed(&home.keeper(&["create", "anna"]));
        fs::remove_file(home.root.join("cards of anna/office/anna.key")).unwrap();

        let (status, lines) = home.keepers_doctor();

        assert_eq!(status, Some(A_CHECK_FAILED));
        assert!(
            lines.contains(&format!(
                "`ESTAFETTE_NETWORK=office ESTAFETTE_CARDS_DIR='{cards}' estafette-keeper create anna`"
            )),
            "{lines}"
        );
    }

    /// The lines of the keeper alone where it keeps nothing of them.
    const NOTHING_OF_THE_KEEPER_ALONE: [&str; LINES_OF_THE_KEEPER_ALONE] =
        [NO_KEY_ALONE, NO_OWNER_KEY, NO_MEMBER_MET, NO_OTHER_NETWORK];
    const NO_OWNER_KEY: &str = "owner-key\tpass\tno owner key of `local` is kept here: the machine that made the network keeps it";
    const OWNER_KEY_KEPT: &str =
        "owner-key\tpass\t<home>/.config/estafette/networks/local.owner.key has permissions 0600";
    const NO_MEMBER_MET: &str = "met-members\tpass\tno member met on `local` is kept here";
    const MEMBERS_MET_KEPT: &str =
        "met-members\tpass\t<home>/.local/share/estafette/met/local.jsonl has permissions 0600";
    const NO_OTHER_NETWORK: &str = "others\tpass\tother networks with files here: 0";
    const NO_NETWORK_YET: &str =
        "config\tpass\tno network is here yet: the first session that joins makes `local`\n";
    /// A line of a member met, as a program hands it to be kept.
    const LINE_OF_A_MEMBER_MET: &str = concat!(
        r#"{"key":"0000000000000000000000000000000000000000000000000000000000000001","#,
        r#""heard_at":1}"#
    );

    /// The two lines of so many cards, each beside its key.
    fn cards_beside_their_keys(count: usize) -> String {
        format!("cards\tpass\tcards valid: {count}\nsidecars\tpass\tkey files matching: {count}\n")
    }

    #[test]
    fn doctor_tells_of_a_network_that_is_not_here_and_makes_nothing() {
        let nothing_here = Home::empty("doctor-nothing");
        assert_eq!(
            nothing_here.keepers_doctor_in_two(),
            (
                Some(0),
                NO_NETWORK_YET.to_owned() + &cards_beside_their_keys(0),
                NOTHING_OF_THE_KEEPER_ALONE.map(str::to_owned).to_vec()
            )
        );
        assert_eq!(nothing_here.paths_with_modes(), []);

        let home = Home::empty("doctor-absent")
            .with_networks(&["local"])
            .with_variable(NETWORK_VARIABLE, "office");
        let before = home.paths_with_modes();
        let (status, shared, of_the_keeper) = home.keepers_doctor_in_two();
        assert_eq!(status, Some(A_CHECK_FAILED));
        assert_eq!(
            shared,
            home.lines_of_estafettes_doctor("office")
                .replace("estafette network", "estafette-keeper network")
                .replace("networks here: local\n", "networks here: local; until it is here every other verb is refused, `create` too where a line below names it\n")
        );
        assert_eq!(
            of_the_keeper.last().unwrap(),
            "others\tpass\tother networks with files here: local; set ESTAFETTE_NETWORK to the name of one to check it"
        );
        assert_eq!(home.paths_with_modes(), before);
    }

    #[test]
    fn doctor_tells_of_every_file_that_the_commands_of_the_keeper_leave() {
        let office = Office::made_elsewhere();
        let made = |tag: &str, commands: &[&[&str]]| {
            let home = Home::empty(tag);
            for command in commands {
                assert!(home.keeper(command).status.success(), "{command:?}");
            }
            home
        };
        let config = |network: &str| {
            format!(
                "config\tpass\t<home>/.config/estafette/networks/{network}.toml has permissions 0600\n"
            )
        };
        let two_members = &[&["create", "anna"][..], &["new-key", "ben"]];
        let states = [
            (
                made("left-members", two_members),
                config("local") + &cards_beside_their_keys(2),
                [NO_KEY_ALONE, OWNER_KEY_KEPT, NO_MEMBER_MET, NO_OTHER_NETWORK]
                    .map(str::to_owned)
                    .to_vec(),
            ),
            (
                made("left-members-alone", two_members).without_the_network("local"),
                NO_NETWORK_YET.to_owned() + &cards_beside_their_keys(2),
                NOTHING_OF_THE_KEEPER_ALONE.map(str::to_owned).to_vec(),
            ),
            (
                made("left-network", &[&["network"]]),
                config("local") + &cards_beside_their_keys(0),
                [NO_KEY_ALONE, OWNER_KEY_KEPT, NO_MEMBER_MET, NO_OTHER_NETWORK]
                    .map(str::to_owned)
                    .to_vec(),
            ),
            (
                made(
                    "left-prepared",
                    &[
                        &["network", "create", "local"],
                        &["network", "prepare-host", "local", DOMAIN],
                        &["create", "anna"],
                    ],
                ),
                config("local") + &cards_beside_their_keys(1),
                [NO_KEY_ALONE, OWNER_KEY_KEPT, NO_MEMBER_MET, NO_OTHER_NETWORK]
                    .map(str::to_owned)
                    .to_vec(),
            ),
            (
                made(
                    "left-joined",
                    &[&["create", "anna"], &["network", "join", &office.invitation]],
                ),
                config("local") + &cards_beside_their_keys(1),
                vec![
                    NO_KEY_ALONE.to_owned(),
                    OWNER_KEY_KEPT.to_owned(),
                    NO_MEMBER_MET.to_owned(),
                    "others\tpass\tother networks with files here: office; set ESTAFETTE_NETWORK to the name of one to check it".to_owned(),
                ],
            ),
        ];
        for (home, shared, of_the_keeper) in states {
            let told = home.keepers_doctor_in_two();
            assert_eq!(
                (told.0, home.without_its_path(&told.1), told.2),
                (Some(0), shared, of_the_keeper)
            );
        }
    }

    #[test]
    fn doctor_tells_of_the_members_met_whether_or_not_a_networks_file_stands() {
        let home = Home::empty("doctor-met");
        home.keep_a_member_met();

        let (status, shared, of_the_keeper) = home.keepers_doctor_in_two();
        assert_eq!(status, Some(0), "{of_the_keeper:?}");
        assert!(shared.starts_with(NO_NETWORK_YET), "{shared}");
        assert!(
            of_the_keeper.contains(&MEMBERS_MET_KEPT.to_owned()),
            "{of_the_keeper:?}"
        );

        let kept = home.root.join(".local/share/estafette/met/local.jsonl");
        open_to_all(kept);
        let (status, _shared, of_the_keeper) = home.keepers_doctor_in_two();
        assert_eq!(status, Some(A_CHECK_FAILED));
        assert!(
            of_the_keeper.contains(&"met-members\tfail\t<home>/.local/share/estafette/met/local.jsonl has permissions 0644, so others can read it: run `chmod 600 '<home>/.local/share/estafette/met/local.jsonl'`".to_owned()),
            "{of_the_keeper:?}"
        );
    }

    #[test]
    fn doctor_fails_the_files_at_fault_of_members_whose_network_has_no_file() {
        let home = Home::empty("doctor-faults");
        for name in ["anna", "ben", "clara", "dora"] {
            printed(&home.keeper(&["create", name]));
        }
        let home = home.without_the_network("local");
        open_to_all(home.card_or_key("anna.key"));
        fs::remove_file(home.card_or_key("ben.yaml")).unwrap();
        fs::remove_file(home.card_or_key("clara.key")).unwrap();
        fs::write(home.card_or_key("dora.yaml"), "no card").unwrap();

        let (status, shared, of_the_keeper) = home.keepers_doctor_in_two();

        assert_eq!(status, Some(A_CHECK_FAILED));
        let [_config, cards, sidecars] = shared.lines().collect::<Vec<_>>()[..] else {
            panic!("{shared}");
        };
        for (line, check, files) in [
            (cards, "cards\tfail\t", &["dora.yaml"][..]),
            (sidecars, "sidecars\tfail\t", &["anna.key", "clara.key"]),
            (&of_the_keeper[0], "lone-keys\tfail\t", &["ben.key"]),
        ] {
            assert!(line.starts_with(check), "{line}");
            assert!(files.iter().all(|file| line.contains(file)), "{line}");
        }
    }

    #[test]
    fn doctor_tells_of_the_owner_key_and_fails_one_at_fault() {
        let faults: [(Spoiling, &str); 3] = [
            (
                |home| open_to_all(home.owner_key_file("local")),
                "<file> has permissions 0644, so others can read it: run `chmod 600 '<file>'`",
            ),
            (
                |home| fs::write(home.owner_key_file("local"), "no key").unwrap(),
                "<file>: the owner key is not usable: a key is exactly 64 hexadecimal characters, found 6",
            ),
            (
                |home| {
                    let another = Home::empty("doctor-other-owner").with_networks(&["local"]);
                    fs::copy(
                        another.owner_key_file("local"),
                        home.owner_key_file("local"),
                    )
                    .unwrap();
                },
                "<file> is not the owner key of the network `local` here, so no session accepts a host that it certifies: move it to another place and keep it, since its own network gets no host without it",
            ),
        ];
        for (spoil, told) in faults {
            let home = Home::empty("doctor-owner").with_networks(&["local"]);
            spoil(&home);
            let (status, _shared, of_the_keeper) = home.keepers_doctor_in_two();
            assert_eq!(status, Some(A_CHECK_FAILED));
            assert_eq!(
                of_the_keeper[1],
                format!(
                    "owner-key\tfail\t{}",
                    told.replace(
                        "<file>",
                        "<home>/.config/estafette/networks/local.owner.key"
                    )
                )
            );
        }

        let alone = Home::empty("doctor-owner-alone").with_networks(&["local"]);
        fs::remove_file(alone.network_file("local")).unwrap();
        let (status, shared, of_the_keeper) = alone.keepers_doctor_in_two();
        assert_eq!(status, Some(0));
        assert!(shared.starts_with(NO_NETWORK_YET), "{shared}");
        assert_eq!(of_the_keeper[1], OWNER_KEY_KEPT);
    }

    #[test]
    fn create_refuses_a_broken_key_that_another_program_holds_and_names_no_command_of_estafette() {
        let home = Home::empty("create-held").with_members(&["anna"]);
        fs::remove_file(home.card_or_key("anna.yaml")).unwrap();
        fs::write(home.card_or_key("anna.key"), "no key").unwrap();
        let held = fs::File::open(home.card_or_key("anna.key")).unwrap();
        held.lock().unwrap();

        let ended = home.keeper(&["create", "anna"]);

        assert_eq!(
            (ended.status.code(), String::from_utf8(ended.stderr).unwrap()),
            (
                Some(HELD_BY_A_LIVING_SESSION),
                "No member named anna was made, since another running session holds its key. Try again shortly.\n".to_owned()
            )
        );
    }

    /// The sources of every sentence that the keeper prints: its own, the library's and those of the packages beneath it.
    const SOURCES_OF_THE_SENTENCES: [&str; 4] = [
        SOURCES_OF_THE_KEEPER,
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../core/src"),
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../core/trace/src"),
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../core/private-entry/src"),
    ];
    const SOURCES_OF_THE_KEEPER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    /// How a string spells a command of whatever name with the name of one program.
    const ANY_COMMAND_OF_ONE_PROGRAM: [&str; 2] = ["estafette {", "estafette-keeper "];
    /// How a source says that estafette is the one who tells, but for the arm of a match on who tells.
    const ESTAFETTE_TELLS: &str = "Program::Estafette";
    const ARM_OF_WHO_TELLS: &str = "Program::Estafette =>";
    /// Where estafette alone tells a sentence, and how often: a new place is one that the keeper never prints, or takes the program from its caller.
    const TOLD_BY_ESTAFETTE_ALONE: [(&str, usize); 17] = [
        ("bridges/keeper/src/main.rs", 1),
        ("bridges/keeper/src/run.rs", 3),
        ("core/src/cli/cards.rs", 1),
        ("core/src/cli/doctor.rs", 4),
        ("core/src/cli/host_setup.rs", 2),
        ("core/src/cli/infra.rs", 5),
        ("core/src/cli/keeper.rs", 1),
        ("core/src/cli/network.rs", 2),
        ("core/src/cli/network/handed_invitation.rs", 1),
        ("core/src/cli/observer.rs", 7),
        ("core/src/cli/placement.rs", 3),
        ("core/src/errors.rs", 1),
        ("core/src/event/gossip.rs", 1),
        ("core/src/main.rs", 7),
        ("core/src/session_keys.rs", 1),
        ("core/src/trace/mod.rs", 1),
        ("core/trace/src/run.rs", 1),
    ];

    /// The lines of the source that are shipped: neither its comments nor its own tests, which stand at its end.
    fn shipped_lines_of(source: &str) -> impl Iterator<Item = &str> {
        source
            .lines()
            .take_while(|line| !line.ends_with("mod tests {"))
            .filter(|line| !line.trim_start().starts_with("//"))
    }

    /// The path and the text of every source beneath the directory.
    fn sources_beneath(directory: &str) -> Vec<(PathBuf, String)> {
        let sources: Vec<(PathBuf, String)> = rust_sources_beneath(Path::new(directory))
            .unwrap()
            .into_iter()
            .map(|path| {
                let source = fs::read_to_string(&path).unwrap();
                (path, source)
            })
            .collect();
        assert!(!sources.is_empty(), "{directory} holds no source");
        sources
    }

    #[test]
    fn a_command_is_spelled_by_the_program_that_tells_it_in_every_source_of_the_keepers_sentences()
    {
        let taken = commands_taken();
        let of_estafette: Vec<String> = taken
            .estafette
            .iter()
            .map(|command| format!("estafette {command}"))
            .chain(ANY_COMMAND_OF_ONE_PROGRAM.map(str::to_owned))
            .collect();
        let strange_to_the_keeper: Vec<String> = taken
            .estafette
            .iter()
            .filter(|command| command.contains('-') && !taken.keeper.contains(command))
            .cloned()
            .collect();
        for directory in SOURCES_OF_THE_SENTENCES {
            let mut refused = of_estafette.clone();
            if directory == SOURCES_OF_THE_KEEPER {
                refused.extend(strange_to_the_keeper.iter().cloned());
            }
            for (path, source) in sources_beneath(directory) {
                for line in shipped_lines_of(&source) {
                    let spelled = refused.iter().find(|command| line.contains(*command));
                    assert_eq!(spelled, None, "{}: {line}", path.display());
                }
            }
        }
    }

    #[test]
    fn estafette_alone_is_named_as_the_teller_only_where_the_keeper_tells_nothing() {
        let repository = fs::canonicalize(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).unwrap();
        let mut places: Vec<(String, usize)> = SOURCES_OF_THE_SENTENCES
            .iter()
            .flat_map(|directory| sources_beneath(directory))
            .map(|(path, source)| {
                let told = shipped_lines_of(&source)
                    .filter(|line| !line.contains(ARM_OF_WHO_TELLS))
                    .map(|line| line.matches(ESTAFETTE_TELLS).count())
                    .sum();
                let path = fs::canonicalize(path).unwrap();
                let from_the_root = path.strip_prefix(&repository).unwrap();
                (from_the_root.display().to_string(), told)
            })
            .filter(|(_path, told)| *told > 0)
            .collect();
        places.sort();

        assert_eq!(
            places,
            TOLD_BY_ESTAFETTE_ALONE.map(|(path, told)| (path.to_owned(), told))
        );
    }

    #[test]
    fn the_help_tells_what_a_person_types_from_what_a_program_asks_for() {
        let home = Home::empty("typed-help");
        let help = printed(&home.keeper(&["--help"]));
        let help_of_network = printed(&home.keeper(&["network", "--help"]));

        for told in [
            "A person types `list`, `create`, `doctor`, `run`, and `network` with a command; the rest is what a program asks for",
            "Print the network's name in a first line and then the text of its file, making the network `local` where none is here and none is named; with a command: create or join a network",
            "or write it as `local` where no network is here and none is named",
            "Merge the text that `network` prints, read from the standard input with or without its first line, with the file kept here",
            "A command after `network` works on the network that its argument names, and ends with 0, with 1 where it is refused, and with 2 where an argument or a variable holds what does not belong there",
            "then, where a network is here, handed over or named in `ESTAFETTE_NETWORK`, the relays and the other members as `run doctor` does",
            "`doctor` ends with 3 where a check fails, which its line on standard output tells",
        ] {
            assert!(help.contains(told), "{help}");
        }
        assert!(
            help_of_network.contains("Without a command it prints a line `name = \"<network>\"`, which stands in no file, and then the text of the network's file, for a program that asks: that text holds the network's secret. Every command is for a person, who names the network as its argument."),
            "{help_of_network}"
        );
        for command in ["list", "create", "doctor"] {
            printed(&home.keeper(&[command, "--help"]));
        }
        assert_eq!(home.paths_with_modes(), []);
    }
}
