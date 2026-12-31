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
#[path = "../../../core/tests/common/fresh_root_for_a_socket.rs"]
mod fresh_root_for_a_socket;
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
#[path = "../../../core/tests/common/runtime_directory.rs"]
mod runtime_directory;
#[cfg(test)]
#[path = "../../../core/tests/common/rust_sources.rs"]
mod rust_sources;
#[cfg(test)]
#[path = "../../../core/tests/common/started_program.rs"]
mod started_program;
#[cfg(test)]
#[path = "../../../core/tests/common/this_process_directory.rs"]
mod this_process_directory;
#[cfg(test)]
#[path = "support/words.rs"]
mod words;

/// What a person or a script types to the keeper, points 8 and 10 of spec/the-program-keeps-no-identity-file.md, through the shipped program.
#[cfg(test)]
mod typed_to_the_keeper {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt::Write;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::process::Output;

    use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound, wait_with_output_within};
    use super::files_of_a_home::{CARDS_OF_LOCAL_FROM_HOME, NETWORKS_FROM_HOME};
    use super::home::{
        A_CHECK_FAILED, CARDS_VARIABLE, DOMAIN, HELD_BY_A_LIVING_SESSION, Home,
        INVITATION_VARIABLE, KEEPER, LENGTH_OF_A_CARELESS_COPY, LINE_WITH_A_SECRET,
        NETWORK_VARIABLE, PRIVATE_DIRECTORY_MODE, PRIVATE_FILE_MODE, STARTED_AGAIN, Unshown,
        assert_names_commands_of_the_keeper_alone, commands_taken, host_line, of_another_version,
    };
    use super::rust_sources::rust_sources_beneath;
    use super::started_program::StartedProgram;
    use super::words::{NAME_RULE, OWNER_KEY_OF_ANOTHER, no_network_here, several_networks};
    use estafette::crypto::KEY_LEN;
    use estafette_trace::INVITATION_PREFIX;

    mod network_commands;

    use network_commands::{Office, line_printed};

    const REFUSED: i32 = 3;
    /// How a command after `network` ends where an argument or a variable holds what does not belong there.
    const MISUSED: i32 = 2;
    /// The mode of what not even its owner reads.
    const CLOSED_TO_ALL: u32 = 0o000;
    /// The mode of a file that everybody reads and its owner alone writes.
    const OPEN_TO_EVERY_READER: u32 = 0o644;
    /// How many lines of the doctor tell of the network's file, the cards and the keys beside them.
    const LINES_OF_FILES: usize = 3;
    /// How many lines of the doctor follow of the keys alone, the owner key, the hosts taken out, the members met and the other networks.
    const LINES_OF_THE_KEEPER_ALONE: usize = 5;
    const NO_KEY_ALONE: &str = "lone-keys\tpass\tkey files without a card: 0";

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
    fn list_prints_the_name_and_the_public_key_of_each_member_by_name_on_a_line_of_its_own() {
        let home = Home::empty("list").with_networks(&["local", "office"]);
        let [ben, anna] = ["ben", "anna"].map(|member| printed(&home.keeper(&["create", member])));

        assert_eq!(
            printed(&home.keeper(&["list"])),
            format!("anna\t{anna}ben\t{ben}")
        );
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
        let several = several_networks("attic, office") + "\n";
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
    const WAYS_TO_SPOIL_A_CARD: [(Spoiling, &str, Option<&str>); 6] = [
        (
            |home| {
                let target = home.root.join("a card that is gone.yaml");
                fs::remove_file(home.among_the_cards("anna.yaml")).unwrap();
                symlink(target, home.among_the_cards("anna.yaml")).unwrap();
            },
            "<card> is a link to a file that is not there: put that file back, or move the link to another place",
            None,
        ),
        (
            |home| {
                let closed = fs::Permissions::from_mode(CLOSED_TO_ALL);
                fs::set_permissions(home.among_the_cards("anna.yaml"), closed).unwrap();
            },
            "cannot read <card>: Permission denied (os error 13)",
            Some("open it to your user, or"),
        ),
        (
            |home| fs::write(home.among_the_cards("anna.yaml"), "no card").unwrap(),
            "<card> is not a valid card: card must be exactly one YAML document holding a mapping",
            Some("mend it, or"),
        ),
        (
            |home| fs::write(home.among_the_cards("anna.yaml"), "name: [\nkey: }\n").unwrap(),
            "<card> is not a valid card: card is not valid YAML: ",
            Some("mend it, or"),
        ),
        (
            |home| home.append_to_the_card_of_anna("network: office\n"),
            "<card> is not usable here: ",
            Some("mend it, or"),
        ),
        (
            |home| home.append_to_the_card_of_anna("public: none\n"),
            "<card> is not a valid card: card `public` must be a mapping",
            Some("mend it, or"),
        ),
    ];

    #[test]
    fn list_passes_over_a_card_that_cannot_be_used_and_says_what_is_wrong_and_what_to_do() {
        for (spoil, fault, act) in WAYS_TO_SPOIL_A_CARD {
            let home = Home::empty("list-spoiled").with_members(&["anna", "ben", "clara"]);
            let kept = printed(&home.keeper(&["list"]));
            spoil(&home);
            let card = home.among_the_cards("anna.yaml").display().to_string();

            let listed = home.keeper(&["list"]);

            assert_eq!(listed.status.code(), Some(0));
            let others: String = kept.split_inclusive('\n').skip(1).collect();
            assert_eq!(String::from_utf8(listed.stdout.clone()).unwrap(), others);
            let told = told(&listed);
            assert_eq!(told.lines().count(), 1, "{told}");
            let fault = fault.replace("<card>", &card);
            assert!(told.starts_with(&format!("not listed: {fault}")), "{told}");
            let end = act.map_or_else(
                || format!("not listed: {fault}\n"),
                |act| {
                    format!(
                        ": {act} move it to another place and run `estafette-keeper create anna`, which gives the key kept beside it a new card\n"
                    )
                },
            );
            assert!(told.ends_with(&end), "{told}");

            let (status, lines) = home.keepers_doctor();
            assert_eq!(status, Some(A_CHECK_FAILED), "{lines}");
            assert_eq!(lines.matches("\tfail\t").count(), 1, "{lines}");
            assert!(lines.contains(&format!("cards\tfail\t{fault}")), "{lines}");

            fs::rename(card, home.root.join("the card moved away")).unwrap();
            printed(&home.keeper(&["create", "anna"]));
            assert_eq!(printed(&home.keeper(&["list"])), kept);
        }
    }

    #[test]
    fn list_tells_of_a_card_without_a_members_name_and_of_one_without_its_key() {
        let home = Home::empty("list-misnamed").with_members(&["anna", "ben"]);
        let misnamed = home.among_the_cards("Ann A.yaml");
        fs::rename(home.among_the_cards("anna.yaml"), &misnamed).unwrap();
        fs::write(home.among_the_cards("ben.yaml"), "no card").unwrap();
        fs::remove_file(home.among_the_cards("ben.key")).unwrap();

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
        fs::remove_file(home.among_the_cards("anna.yaml")).unwrap();
        symlink(closed.join("anna.yaml"), home.among_the_cards("anna.yaml")).unwrap();
        fs::remove_file(home.among_the_cards("ben.yaml")).unwrap();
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
                fs::Permissions::from_mode(PRIVATE_DIRECTORY_MODE),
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
        /// Adds the line to the card of anna, in place of one of its field.
        fn append_to_the_card_of_anna(&self, line: &str) {
            let card = self.among_the_cards("anna.yaml");
            let field = line.split_inclusive(':').next().unwrap();
            let mut text: String = fs::read_to_string(&card)
                .unwrap()
                .split_inclusive('\n')
                .filter(|kept| !kept.starts_with(field))
                .collect();
            text.push_str(line);
            fs::write(card, text).unwrap();
        }

        /// Puts the text before the key in the key file of anna.
        fn put_before_the_key_of_anna(&self, text: &str) {
            let file = self.among_the_cards("anna.key");
            let key = fs::read_to_string(&file).unwrap();
            fs::write(file, format!("{text}{key}")).unwrap();
        }

        /// Hands the keeper the line of a member met, to be kept.
        fn keep_a_member_met(&self) {
            let line = self.root.join("line");
            fs::write(&line, LINE_OF_A_MEMBER_MET).unwrap();
            let mut keeping = StartedProgram::spawned(
                self.command(Path::new(KEEPER), &["keep-cards"])
                    .stdin(fs::File::open(line).unwrap()),
                "the keeper",
                &self.programs,
            )
            .unwrap();
            let kept = keeping.exit_within(COMMAND_ENDS_WITHIN).unwrap();
            assert!(kept.is_some_and(|kept| kept.success()), "{kept:?}");
        }

        /// How the keeper's doctor ends, what it prints of the network's file, the cards and the keys beside them, and each line that follows, without the path of this home.
        fn keepers_doctor_in_two(&self) -> (Option<i32>, String, Vec<String>) {
            let (status, lines) = self.keepers_doctor();
            let mut shared: Vec<String> = lines.split_inclusive('\n').map(str::to_owned).collect();
            let of_the_keeper = shared.split_off(LINES_OF_FILES);
            (
                status,
                self.without_its_path(&shared.concat()),
                of_the_keeper
                    .iter()
                    .map(|line| self.without_its_path(line.trim_end()))
                    .collect(),
            )
        }
    }

    /// What puts a file of a home at fault.
    type Spoiling = fn(&Home);

    /// Opens the file to every reader, as the owner's own slip does.
    fn open_to_all(file: PathBuf) {
        fs::set_permissions(file, fs::Permissions::from_mode(OPEN_TO_EVERY_READER)).unwrap();
    }

    /// The line of the file of the network `local`, which nobody else can read.
    const CONFIG_KEPT: &str =
        "config\tpass\t<home>/.config/estafette/networks/local.toml has permissions 0600\n";

    #[test]
    fn doctor_passes_each_file_in_a_line_of_its_own_and_says_the_same_again() {
        let home = Home::empty("doctor").with_members(&["anna", "ben"]);
        line_printed(&home.keeper(&["network", "add-host", "local", &host_line(1, "cellar")]));
        let sound = (
            Some(0),
            CONFIG_KEPT.to_owned() + &cards_beside_their_keys(2),
            [
                NO_KEY_ALONE,
                OWNER_KEY_KEPT,
                NO_HOST_TAKEN_OUT,
                NO_MEMBER_MET,
                NO_OTHER_NETWORK,
            ]
            .map(str::to_owned)
            .to_vec(),
        );

        assert_eq!(home.keepers_doctor_in_two(), sound);
        assert_eq!(home.keepers_doctor_in_two(), sound);
    }

    /// The advice that ends the line of a key that is lost.
    fn restored_or_made_anew(moved: &str) -> String {
        format!(
            "restore it from your backup, or move {moved} to another place and make the card anew with `estafette-keeper create anna`, which the others then see as a new member"
        )
    }

    #[test]
    fn doctor_fails_each_file_at_fault_with_its_cause_and_its_act_in_one_line() {
        const CONFIG_OPEN: &str = "config\tfail\t<home>/.config/estafette/networks/local.toml has permissions 0644, so others can read it: run `chmod 600 '<home>/.config/estafette/networks/local.toml'`\n";
        const LEAVE_THE_KEY: &str = "leave in it the 64 characters of its key and nothing else, with at most one newline after them";
        let cards = "<home>/.local/share/estafette/cards/local";
        let both = format!("`{cards}/anna.yaml` and `{cards}/anna.key`");
        let faults: [(Spoiling, String); 9] = [
            (
                |home| open_to_all(home.network_file("local")),
                CONFIG_OPEN.to_owned() + &cards_beside_their_keys(2),
            ),
            (
                |home| fs::write(home.among_the_cards("anna.yaml"), "no card").unwrap(),
                format!(
                    "{CONFIG_KEPT}cards\tfail\t{cards}/anna.yaml is not a valid card: card must be exactly one YAML document holding a mapping\nsidecars\tpass\tkey files matching: 1\n"
                ),
            ),
            (
                |home| open_to_all(home.among_the_cards("anna.key")),
                of_annas_key(&format!(
                    "has permissions 0644; only 0600 is accepted: run `chmod 600 '{cards}/anna.key'`"
                )),
            ),
            (
                |home| fs::remove_file(home.among_the_cards("anna.key")).unwrap(),
                of_annas_key(&format!(
                    "is missing: {}",
                    restored_or_made_anew(&format!("`{cards}/anna.yaml`"))
                )),
            ),
            (
                |home| fs::write(home.among_the_cards("anna.key"), "no key").unwrap(),
                of_annas_key(&format!(
                    "holds no key, which is 64 hexadecimal characters: {}",
                    restored_or_made_anew(&both)
                )),
            ),
            (
                |home| {
                    fs::copy(
                        home.among_the_cards("ben.key"),
                        home.among_the_cards("anna.key"),
                    )
                    .unwrap();
                },
                of_annas_key(&format!(
                    "holds the key of another card: {}",
                    restored_or_made_anew(&both)
                )),
            ),
            (
                |home| home.put_before_the_key_of_anna("the key: "),
                of_annas_key(&format!(
                    "holds 64 or more hexadecimal characters, but not a key's 64 alone: {LEAVE_THE_KEY}"
                )),
            ),
            (
                |home| home.put_before_the_key_of_anna(&"\n".repeat(TOO_LONG_FOR_A_KEY)),
                of_annas_key(&format!(
                    "is 4096 bytes long or longer, too long to be a key: {LEAVE_THE_KEY}"
                )),
            ),
            (
                |home| home.append_to_the_card_of_anna("network: garden\n"),
                format!(
                    "{CONFIG_KEPT}cards\tfail\t{cards}/anna.yaml is not usable here: names network garden, not this one\nsidecars\tpass\tkey files matching: 1\n"
                ),
            ),
        ];
        for (spoil, lines) in faults {
            let home = Home::empty("doctor-fault").with_members(&["anna", "ben"]);
            spoil(&home);

            let (status, shared, of_the_keeper) = home.keepers_doctor_in_two();

            assert_eq!(shared, lines);
            assert_eq!(status, Some(A_CHECK_FAILED), "{shared}");
            assert!(
                of_the_keeper.iter().all(|line| line.contains("\tpass\t")),
                "{of_the_keeper:?}"
            );
        }
    }

    /// The lines of the doctor where the key of anna alone is at fault, beside the member ben.
    fn of_annas_key(fault: &str) -> String {
        format!(
            "{CONFIG_KEPT}cards\tpass\tcards valid: 2\nsidecars\tfail\t<home>/.local/share/estafette/cards/local/anna.key: the card's key file {fault}\n"
        )
    }

    const TOO_LONG_FOR_A_KEY: usize = 4096;

    #[test]
    fn doctor_passes_a_networks_file_once_the_command_that_it_names_is_run() {
        let home = Home::empty("doctor of ann's").with_members(&["anna"]);
        open_to_all(home.network_file("local"));
        let (_status, failed) = home.keepers_doctor();
        let command = failed.split('`').nth(1).unwrap();

        let closed = home
            .command(Path::new("/bin/sh"), &["-c", command])
            .env("PATH", "/usr/bin:/bin")
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();

        assert_eq!(
            closed.status.code(),
            Some(0),
            "{command}: {}",
            told(&closed)
        );
        let (status, shared, _of_the_keeper) = home.keepers_doctor_in_two();
        assert_eq!(
            (status, shared),
            (
                Some(0),
                CONFIG_KEPT.to_owned() + &cards_beside_their_keys(1)
            )
        );
    }

    #[test]
    fn doctor_fails_a_networks_file_that_holds_no_network_with_the_place_of_the_fault() {
        type Edited = fn(&str) -> String;
        let faults: [(Edited, &str); 4] = [
            (
                |_text| LINE_WITH_A_SECRET.to_owned(),
                "<home>/.config/estafette/networks/local.toml: not a valid network configuration at line 1, column 52: the text is not valid TOML",
            ),
            (
                |_text| String::new(),
                "<home>/.config/estafette/networks/local.toml: not a valid network configuration at line 1, column 1: the field `secret` is missing",
            ),
            (
                |text| text.replace("secret = \"", "secret = ?"),
                "<home>/.config/estafette/networks/local.toml: not a valid network configuration at line 1, column 10: the text is not valid TOML",
            ),
            (
                |text| text.replace("secret = \"", "secret = \"00"),
                "<home>/.config/estafette/networks/local.toml: secret must be 64 lowercase hexadecimal characters",
            ),
        ];
        for (edited, fault) in faults {
            let home = Home::empty("doctor-no-network").with_members(&["anna"]);
            let file = home.network_file("local");
            let kept = fs::read_to_string(&file).unwrap();
            fs::write(&file, edited(&kept)).unwrap();

            let (status, shared, _of_the_keeper) = home.keepers_doctor_in_two();
            open_to_all(file);
            let (_status, shared_once_open, _of_the_keeper) = home.keepers_doctor_in_two();

            assert_eq!(status, Some(A_CHECK_FAILED), "{shared}");
            let named = "<home>/.config/estafette/networks/local.toml";
            let beside = cards_beside_their_keys(1);
            assert_eq!(shared, format!("config\tfail\t{fault}\n{beside}"));
            assert_eq!(
                shared_once_open,
                format!(
                    "config\tfail\t{named} has permissions 0644, so others can read it: run `chmod 600 '{named}'`; {fault}\n{beside}"
                )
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
        fs::remove_file(home.among_the_cards("anna.yaml")).unwrap();
        fs::copy(
            home.among_the_cards("ben.key"),
            home.among_the_cards("clara.key"),
        )
        .unwrap();
        open_to_all(home.among_the_cards("clara.key"));
        let anna = home.among_the_cards("anna.key").display().to_string();
        let clara = home.among_the_cards("clara.key").display().to_string();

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
    const NOTHING_OF_THE_KEEPER_ALONE: [&str; LINES_OF_THE_KEEPER_ALONE] = [
        NO_KEY_ALONE,
        NO_OWNER_KEY,
        NO_HOST_TAKEN_OUT,
        NO_MEMBER_MET,
        NO_OTHER_NETWORK,
    ];
    const NO_OWNER_KEY: &str = "owner-key\tpass\tno owner key of `local` is kept here: the machine that made the network keeps it";
    const OWNER_KEY_KEPT: &str =
        "owner-key\tpass\t<home>/.config/estafette/networks/local.owner.key has permissions 0600";
    const NO_HOST_TAKEN_OUT: &str =
        "removed-hosts\tpass\tno host taken out of `local` is listed here";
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
            format!(
                "config\tfail\t{}; networks here: local; until it is here every other verb is refused, `create` too where a line below names it\n{}",
                no_network_here("office"),
                cards_beside_their_keys(0)
            )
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
                [
                    NO_KEY_ALONE,
                    OWNER_KEY_KEPT,
                    NO_HOST_TAKEN_OUT,
                    NO_MEMBER_MET,
                    NO_OTHER_NETWORK,
                ]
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
                [
                    NO_KEY_ALONE,
                    OWNER_KEY_KEPT,
                    NO_HOST_TAKEN_OUT,
                    NO_MEMBER_MET,
                    NO_OTHER_NETWORK,
                ]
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
                [
                    NO_KEY_ALONE,
                    OWNER_KEY_KEPT,
                    NO_HOST_TAKEN_OUT,
                    NO_MEMBER_MET,
                    NO_OTHER_NETWORK,
                ]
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
                    NO_HOST_TAKEN_OUT.to_owned(),
                    NO_MEMBER_MET.to_owned(),
                    "others\tpass\tother networks with files here: office; set ESTAFETTE_NETWORK to the name of one to check it".to_owned(),
                ],
            ),
        ];
        for (home, shared, of_the_keeper) in states {
            let told = home.keepers_doctor_in_two();
            assert_eq!(told, (Some(0), shared, of_the_keeper));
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
        open_to_all(home.among_the_cards("anna.key"));
        fs::remove_file(home.among_the_cards("ben.yaml")).unwrap();
        fs::remove_file(home.among_the_cards("clara.key")).unwrap();
        fs::write(home.among_the_cards("dora.yaml"), "no card").unwrap();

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
                OWNER_KEY_OF_ANOTHER,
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

    /// The file that lists the hosts taken out of the network `local`.
    fn list_of_the_removed(home: &Home) -> PathBuf {
        home.network_file("local").with_extension("removed-hosts")
    }

    #[test]
    fn doctor_tells_of_the_list_of_the_hosts_taken_out_and_fails_one_at_fault() {
        const LIST: &str = "<home>/.config/estafette/networks/local.removed-hosts";
        let states: [(Spoiling, Option<i32>, String); 4] = [
            (
                |_home| {},
                Some(0),
                format!("pass\t{LIST} has permissions 0600"),
            ),
            (
                |home| open_to_all(list_of_the_removed(home)),
                Some(A_CHECK_FAILED),
                format!(
                    "fail\t{LIST} has permissions 0644, so others can read it: run `chmod 600 '{LIST}'`"
                ),
            ),
            (
                |home| fs::write(list_of_the_removed(home), "the one in the shed\n").unwrap(),
                Some(A_CHECK_FAILED),
                format!(
                    "fail\t{LIST}: line 1 names no host that was taken out: a line holds a host's id, a space and its domain. Mend that line, or move the file to another place, after which each host in it can come back by its own word"
                ),
            ),
            (
                |home| {
                    let list = list_of_the_removed(home);
                    fs::set_permissions(list, fs::Permissions::from_mode(CLOSED_TO_ALL)).unwrap();
                },
                Some(A_CHECK_FAILED),
                format!("fail\t{LIST}: Permission denied (os error 13)"),
            ),
        ];
        for (spoil, status, told) in states {
            let home = Home::empty("doctor-removed").with_networks(&["local"]);
            for (seed, at) in [(1, "cellar"), (3, "garden")] {
                line_printed(&home.keeper(&["network", "add-host", "local", &host_line(seed, at)]));
            }
            line_printed(&home.keeper(&["network", "remove-host", "local", "cellar.example"]));
            spoil(&home);

            let (ended, _shared, of_the_keeper) = home.keepers_doctor_in_two();

            assert_eq!(ended, status, "{of_the_keeper:?}");
            assert_eq!(of_the_keeper[2], format!("removed-hosts\t{told}"));
        }
    }

    #[test]
    fn doctor_names_a_network_of_which_the_list_of_the_hosts_taken_out_alone_is_left() {
        let home = Home::empty("doctor-list-alone").with_networks(&["local"]);
        fs::write(
            home.network_file("office").with_extension("removed-hosts"),
            "",
        )
        .unwrap();

        let (_status, _shared, of_the_keeper) = home.keepers_doctor_in_two();

        assert_eq!(
            of_the_keeper.last().unwrap(),
            "others\tpass\tother networks with files here: office; set ESTAFETTE_NETWORK to the name of one to check it"
        );
    }

    #[test]
    fn create_refuses_a_broken_key_that_another_program_holds_and_names_no_command_of_estafette() {
        let home = Home::empty("create-held").with_members(&["anna"]);
        fs::remove_file(home.among_the_cards("anna.yaml")).unwrap();
        fs::write(home.among_the_cards("anna.key"), "no key").unwrap();
        let held = fs::File::open(home.among_the_cards("anna.key")).unwrap();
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

    const HELP_OF_LIST: &str = "List the members kept here, one a line: the name and the public key, separated by a tab; a card that cannot be used is passed over, and standard error tells what is wrong with it and what to do

Usage: estafette-keeper list

Options:
  -h, --help  Print help
";
    const HELP_OF_CREATE: &str = "Make a new member and print its public key alone, holding nothing; a key kept without its card gets its card

Usage: estafette-keeper create <NAME>

Arguments:
  <NAME>  The new member's name

Options:
  -h, --help  Print help
";
    const HELP_OF_DOCTOR: &str = "Check every file kept of the network, whether or not its own stands: that one, each card and each key, the owner key, the list of the hosts taken out and the members met, then, where a network is here, handed over or named in `ESTAFETTE_NETWORK`, the relays and the other members as `run doctor` does; print one line per check, and exit 3 when any check fails

Usage: estafette-keeper doctor

Options:
  -h, --help  Print help
";

    #[test]
    fn create_takes_one_name_and_where_it_is_given_more_shows_the_call_and_makes_nothing() {
        const NAME_LIKE_A_PART_OF_A_KEY: &str = "deadbeefcafe";
        for (names, call) in [
            (&["anna", "ben"][..], "create anna"),
            (&["anna", "anna"], "create anna"),
            (&["anna", "ben", "clara"], "create anna"),
            (&["anna", LINE_WITH_A_SECRET], "create anna"),
            (&[NAME_LIKE_A_PART_OF_A_KEY, "ben"], "create '<name>'"),
        ] {
            let home = Home::empty("create-two-names");

            let refused = home.keeper(&[&["create"], names].concat());

            assert_eq!(
                (refused.status.code(), refused.stdout.len(), told(&refused)),
                (
                    Some(MISUSED),
                    0,
                    format!("a member has one name, so give it once: `estafette-keeper {call}`\n")
                )
            );
            assert_eq!(home.paths_with_modes(), []);
        }
        let home = Home::empty("create-misnamed-twice");
        assert_eq!(
            refusal(&home.keeper(&["create", "An Anna", "ben"])),
            refusal(&home.keeper(&["create", "An Anna"]))
        );
        assert_eq!(home.paths_with_modes(), []);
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
        for (command, text) in [
            ("list", HELP_OF_LIST),
            ("create", HELP_OF_CREATE),
            ("doctor", HELP_OF_DOCTOR),
        ] {
            assert_eq!(printed(&home.keeper(&[command, "--help"])), text);
        }
        assert_eq!(home.paths_with_modes(), []);
    }
}
