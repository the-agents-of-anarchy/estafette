#[cfg(test)]
#[path = "../../../core/tests/common/bounded_command.rs"]
mod bounded_command;
#[cfg(test)]
#[path = "../../../core/tests/common/directory_modes.rs"]
mod directory_modes;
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
#[path = "../../../core/tests/common/key_lock_file.rs"]
mod key_lock_file;
#[cfg(test)]
#[path = "../../../core/tests/common/mcp_session.rs"]
mod mcp_session;
#[cfg(test)]
#[path = "../../../core/tests/common/name_in_use.rs"]
mod name_in_use;
#[cfg(test)]
#[path = "../../../core/tests/common/network_in_file.rs"]
mod network_in_file;
#[cfg(test)]
#[path = "../../../core/tests/common/printed_core_limit.rs"]
mod printed_core_limit;
#[cfg(test)]
#[path = "../../../core/tests/common/process_limits.rs"]
mod process_limits;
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
#[path = "../../../core/tests/common/this_process_directory.rs"]
mod this_process_directory;
#[cfg(test)]
#[path = "../../../core/tests/common/words_near_a_secret.rs"]
mod words_near_a_secret;

/// The verbs of the keeper, points 4 to 7 of spec/the-program-keeps-no-identity-file.md and section 3 of spec/what-estafette-is-handed.md, through the shipped program, and served to the real estafette.
#[cfg(test)]
mod the_keeper {
    mod commands_run_by_it;

    use std::fs::{self, DirBuilder, File, Permissions};
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::ops::RangeInclusive;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::os::unix::process::ExitStatusExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound, wait_with_output_within};
    use super::directory_modes::UNWRITABLE_DIRECTORY_MODE;
    use super::files_of_a_home::{CARDS_OF_LOCAL_FROM_HOME, NETWORKS_FROM_HOME};
    use super::home::{
        CARDS_VARIABLE, HELD_BY_A_LIVING_SESSION, Home, INVITATION_VARIABLE, KEEPER,
        LINE_WITH_A_SECRET, NETWORK_VARIABLE, Unshown, estafette_program,
    };
    use super::mcp_session::Session;
    use super::name_in_use::NAME_IN_USE;
    use super::words_near_a_secret::{NOT_SHOWN, WORDS_NEAR_A_SECRET};
    use estafette::argument_shown::{may_hold_a_secret, shown_in_a_refusal};
    use estafette::config::{Host, HostOrigin, NetworkConfig, UnixMillis};
    use estafette::crypto::KEY_LEN;
    use estafette::keeper::KEEPER_FLAG;
    use estafette::keys::parse_secret_key;
    use estafette::session_keys::HandedKey;
    use estafette::wire::WirePublicKey;
    use estafette_private_entry::process_user_id;
    use iroh::SecretKey;
    use serde_json::{Value, json};

    mod kept_on_a_disk;
    mod place;
    mod refusals;

    /// The directory that all the data stands under, from the home.
    const DATA_FROM_HOME: &str = ".local";
    /// The directory of what a network is configured by, from the home.
    const CONFIGURATION_FROM_HOME: &str = ".config";
    /// The directory of the lines kept of the members met, from the home.
    const MET_FROM_HOME: &str = ".local/share/estafette/met";
    const LONGEST_LINE_BYTES: usize = 8192;
    /// A moment of these days in milliseconds since 1970, the start of 28 December 2026.
    const THESE_DAYS: u64 = 1_798_416_000_000;
    /// A time with a digit less than one of these days and a greater first digit, in September 2001.
    const LONG_BEFORE: u64 = 999_999_999_999;
    /// The step and the count of keys by which the member heard at a turn has a key that neither rises nor falls with the turn: chosen by a search, so that where a line must go, dropping the smallest or the largest key keeps other lines than dropping the longest silent.
    const KEY_STEP: u64 = 232;
    const KEYS: u64 = 307;
    /// Runs the keeper of the first argument with a bound on the size of a file, at which the system kills it in the middle of a write.
    const KEEPS_CARDS_UNTIL_KILLED_AT_ITS_FIRST_BLOCKS: &str =
        "ulimit -c 0; ulimit -f 1; exec \"$0\" keep-cards";
    /// The signal by which the system ends a process that writes past that bound.
    const FILE_SIZE_SIGNAL: i32 = 25;
    const WORDS_OF_A_CARD: &str = "mends the roof of the old mill";
    const REFUSED: i32 = 3;
    const NO_VERB_ASKED: i32 = 2;
    const STREAM_BROKEN: i32 = 1;
    const PRIVATE_DIRECTORY_MODE: u32 = 0o700;
    /// The mode of a directory that others than its owner may read.
    const OPEN_DIRECTORY_MODE: u32 = 0o755;
    const PRIVATE_FILE_MODE: u32 = 0o600;
    /// The mode of a file its owner cannot read.
    const UNREADABLE_FILE_MODE: u32 = 0o000;
    /// The mode of a directory its owner cannot write in.
    const MILLISECONDS_PER_DAY: u64 = 86_400_000;
    /// How long a keeper may take to answer: chosen, not measured, far above any answer of its.
    const ANSWERS_WITHIN: Duration = Duration::from_secs(20);
    /// How many times keepers start together, and how many of them: chosen, not measured, so that their starts interleave in many ways.
    const STARTS_TOGETHER: usize = 20;
    const KEEPERS_TOGETHER: usize = 4;

    impl Home {
        /// The output of the real estafette run to its end, its standard input closed.
        fn estafette(&self, arguments: &[&str]) -> Output {
            self.command(&estafette_program(), arguments)
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap()
        }

        /// The outputs of keepers that were asked the same at the same moment, their standard input closed.
        fn keepers_together(&self, arguments: &[&str]) -> [Output; KEEPERS_TOGETHER] {
            [(); KEEPERS_TOGETHER]
                .map(|()| {
                    self.command(Path::new(KEEPER), arguments)
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .spawn()
                        .unwrap()
                })
                .map(|keeper| wait_with_output_within(keeper, COMMAND_ENDS_WITHIN).unwrap())
        }

        /// The keeper started on the arguments, its three streams in this test's hands.
        fn started_keeper(&self, arguments: &[&str]) -> Child {
            self.command(&self.keeper, arguments)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        }

        /// The keeper started on the verb, which has been handed the text whole unless it ended before it read that.
        fn keeper_handed(&self, verb: &str, text: &[u8]) -> Child {
            let mut keeper = self.started_keeper(&[verb]);
            drop(keeper.stdin.take().unwrap().write_all(text));
            keeper
        }

        /// The keeper started to keep the text of a network.
        fn keeping_keeper(&self, text: &[u8]) -> Child {
            self.keeper_handed("keep-network", text)
        }

        /// The output of the keeper that was handed the lines of cards to keep.
        fn keep_cards(&self, lines: &[u8]) -> Output {
            wait_with_output_within(self.keeper_handed("keep-cards", lines), COMMAND_ENDS_WITHIN)
                .unwrap()
        }

        /// The lines of the cards kept, each of which could be read.
        fn cards(&self) -> String {
            printed_by(&self.keeper(&["cards"])).0
        }

        /// The output of the keeper that was handed the text to keep.
        fn keep_network(&self, text: &[u8]) -> Output {
            wait_with_output_within(self.keeping_keeper(text), COMMAND_ENDS_WITHIN).unwrap()
        }

        /// The output of the keeper whose standard input is a directory, which nobody can read as a text.
        fn keeper_with_an_unreadable_input(&self, arguments: &[&str]) -> Output {
            let keeper = self
                .command(Path::new(KEEPER), arguments)
                .stdin(File::open(&self.root).unwrap())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            wait_with_output_within(keeper, COMMAND_ENDS_WITHIN).unwrap()
        }

        /// The lock that a keeper takes on the directory where it writes, held by this test, which makes the directory where it is missing.
        fn held_directory(&self, from_home: &str) -> File {
            let mut private = DirBuilder::new();
            private.mode(PRIVATE_DIRECTORY_MODE).recursive(true);
            private.create(self.root.join(from_home)).unwrap();
            let directory = File::open(self.root.join(from_home)).unwrap();
            directory.lock().unwrap();
            directory
        }

        /// The network `local` as its file here has it.
        fn local_network(&self) -> NetworkConfig {
            crate::network_in_file::network_in_file(&self.network_file("local"))
        }

        /// Puts a mistake into the file of the network `local`, in the line of its secret.
        fn break_the_local_network(&self) {
            let broken = self
                .network_text("local")
                .0
                .replace("secret = \"", "secret = ?");
            fs::write(self.network_file("local"), broken).unwrap();
        }

        /// The keeper asked for a key, once it printed its first line within the bound.
        fn holding_keeper(&self, arguments: &[&str]) -> HoldingKeeper {
            let mut child = self.started_keeper(arguments);
            let input = child.stdin.take();
            let mut output = BufReader::new(child.stdout.take().unwrap());
            let (forward, printed) = mpsc::channel();
            std::thread::spawn(move || {
                let mut line = String::new();
                let read = output.read_line(&mut line);
                drop(forward.send(read.map(|_bytes| (line, output))));
            });
            let (line, output) = printed
                .recv_timeout(ANSWERS_WITHIN)
                .expect("the keeper prints a line within the bound")
                .unwrap();
            HoldingKeeper {
                child: Some(child),
                input,
                output,
                printed: Unshown(line),
            }
        }

        /// A session of the network of this home that asks the keeper for its member and has shaken hands, without one yet.
        fn session_beside_the_keeper(&self) -> Session {
            let mut session = Session::start(
                &mut self.command(
                    &estafette_program(),
                    &["mcp", "--no-debug", KEEPER_FLAG, KEEPER],
                ),
                self.root.join("session.stderr"),
            );
            session.shake_hands();
            session
        }

        /// The files under this home that hold the text.
        fn files_that_hold(&self, text: &str) -> Vec<PathBuf> {
            self.paths_with_modes()
                .into_iter()
                .map(|(path, _mode)| path)
                .filter(|path| {
                    fs::read(self.root.join(path))
                        .is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(text))
                })
                .collect()
        }

        /// The text of the key file of the member of the network `local`.
        fn key_text(&self, member: &str) -> Unshown {
            let file = self
                .root
                .join(CARDS_OF_LOCAL_FROM_HOME)
                .join(format!("{member}.key"));
            Unshown(fs::read_to_string(file).unwrap())
        }

        /// What the keeper prints of the key of the member of the network `local`.
        fn printed_key(&self, member: &str) -> Unshown {
            printed_key_in(&self.key_text(member))
        }

        /// Every path in the directory of the networks, none where it is not there.
        fn paths_of_networks(&self) -> Vec<PathBuf> {
            fs::read_dir(self.root.join(NETWORKS_FROM_HOME))
                .into_iter()
                .flatten()
                .map(|entry| entry.unwrap().path())
                .collect()
        }

        /// What the keeper tells of the network: a line with its name before the text of its file.
        fn told_network(&self, network: &str) -> Unshown {
            Unshown(naming(network, &self.network_text(network).0))
        }

        /// The text of the network's file.
        fn network_text(&self, network: &str) -> Unshown {
            Unshown(fs::read_to_string(self.network_file(network)).unwrap())
        }
    }

    /// What the keeper prints of the key that the text of a key file holds.
    fn printed_key_in(key_file: &Unshown) -> Unshown {
        let key = parse_secret_key(&key_file.0).unwrap();
        Unshown(HandedKey::of(key).text() + "\n")
    }

    /// A keeper that printed a key and holds the lock on it, killed and reaped when dropped.
    struct HoldingKeeper {
        child: Option<Child>,
        input: Option<ChildStdin>,
        output: BufReader<ChildStdout>,
        printed: Unshown,
    }

    impl Drop for HoldingKeeper {
        fn drop(&mut self) {
            if let Some(child) = &mut self.child {
                drop(child.kill());
                drop(child.wait());
            }
        }
    }

    impl HoldingKeeper {
        /// Closes the keeper's standard input, after which it ends well and has printed nothing more.
        fn let_go(mut self) {
            drop(self.input.take());
            let ended = wait_with_output_within(self.child.take().unwrap(), COMMAND_ENDS_WITHIN);
            assert_eq!(printed_by(&ended.unwrap()), Unshown(String::new()));
            assert_eq!(self.output.read_to_end(&mut Vec::new()).unwrap(), 0);
        }
    }

    impl Session {
        /// What `join` answers to the arguments.
        fn join(&mut self, arguments: &Value) -> Value {
            self.call("join", arguments)
        }

        /// The sentence by which `join` refuses the arguments.
        fn refusal_of_join(&mut self, arguments: &Value) -> String {
            let answer = self.join(arguments);
            answer["message"].as_str().unwrap().to_owned()
        }
    }

    /// Waits until the running keeper has the directory open, as it does while it waits for the lock on it, and fails when the keeper ends first.
    fn wait_until_it_waits_for_the_lock(keeper: &mut Child, from_home: &str) {
        let asked_first = Instant::now();
        loop {
            assert!(
                keeper.try_wait().unwrap().is_none(),
                "the keeper ended while another held the lock on {from_home}"
            );
            let open = Command::new("lsof")
                .args(["-F", "n", "-p", &keeper.id().to_string()])
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap();
            if String::from_utf8_lossy(&open.stdout)
                .lines()
                .any(|line| line.ends_with(from_home))
            {
                return;
            }
            assert!(
                asked_first.elapsed() < ANSWERS_WITHIN,
                "the keeper did not open {from_home} within {ANSWERS_WITHIN:?}"
            );
        }
    }

    /// The line of the member of the number, last heard at the time in milliseconds since 1970, as estafette writes one.
    fn card_line_at(member: u64, heard_at: u64) -> String {
        format!("{{\"key\":\"{member:064x}\",\"handle\":\"anna\",\"heard_at\":{heard_at}}}\n")
    }

    /// The line of the member of the number, last heard so many milliseconds into these days.
    fn card_line(member: u64, into_these_days: u64) -> String {
        card_line_at(member, THESE_DAYS.checked_add(into_these_days).unwrap())
    }

    /// The number of the member that is heard at the turn.
    fn member_of_turn(turn: u64) -> u64 {
        turn.checked_mul(KEY_STEP).unwrap() % KEYS
    }

    /// The lines of the members heard at the turns, the one heard last first.
    fn lines_of_turns(turns: RangeInclusive<u64>) -> Vec<String> {
        turns
            .rev()
            .map(|turn| card_line(member_of_turn(turn), turn))
            .collect()
    }

    /// The same lines in the order of their keys, in which none tells how late it was heard.
    fn handed_by_key(mut lines: Vec<String>) -> String {
        lines.sort();
        lines.concat()
    }

    /// The line of the member of the number that a text, most of its letters of two bytes, makes so many bytes long, without its line end.
    fn card_line_of_bytes(member: u64, bytes: usize) -> String {
        let line = card_line(member, 2);
        let padding = bytes.checked_sub(line.trim_end().len()).unwrap();
        let text = ["ї".repeat(padding / 2), "n".repeat(padding % 2)].concat();
        line.trim_end().replace("anna", &format!("anna{text}"))
    }

    /// What is told where so many lines were passed over.
    fn passed_over(lines: usize) -> String {
        format!(
            "Lines passed over: {lines}. A line is kept where it is a JSON object of at most 8192 bytes with a `key` of 64 hexadecimal digits and a whole number `heard_at`.\n"
        )
    }

    /// What a run that succeeded printed, its standard error being empty.
    fn printed_by(ended: &Output) -> Unshown {
        assert_eq!(
            (ended.status.code(), shown_in_a_refusal(&told_by(ended))),
            (Some(0), "")
        );
        Unshown(String::from_utf8(ended.stdout.clone()).unwrap())
    }

    /// The host of the seed at the relay, whose newest record has the counter.
    fn host(seed: u8, relay: &str, counter: u64) -> Host {
        Host {
            id: WirePublicKey::from(SecretKey::from_bytes(&[seed; KEY_LEN]).public()),
            relay: format!("https://{relay}.example/"),
            ts: Some(counter),
            origin: HostOrigin::Configured,
        }
    }

    /// The host of the seed that a session learned and last heard so many days ago.
    fn host_heard_days_ago(seed: u8, days: u64) -> Host {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let now = u64::try_from(now.as_millis()).unwrap();
        let ago = days.checked_mul(MILLISECONDS_PER_DAY).unwrap();
        Host {
            origin: HostOrigin::Learned {
                heard: UnixMillis(now.checked_sub(ago).unwrap()),
            },
            ..host(seed, "learned", 1)
        }
    }

    /// The network with these hosts, as the text of its file.
    fn text_with_hosts(network: &NetworkConfig, hosts: &[Host]) -> String {
        NetworkConfig {
            hosts: hosts.to_vec(),
            ..network.clone()
        }
        .validated_text(Path::new("a test's network"))
        .unwrap()
    }

    /// The text after a line that names the network.
    fn naming(network: &str, text: &str) -> String {
        format!("name = \"{network}\"\n{text}")
    }

    /// The one line a refused run wrote to standard error, its standard output being empty.
    fn refusal_of(ended: &Output) -> String {
        line_told_at(REFUSED, ended)
    }

    /// The one line that a run ended by the status wrote to standard error, its standard output being empty.
    fn line_told_at(status: i32, ended: &Output) -> String {
        let told = told_by(ended);
        assert_eq!(
            (ended.status.code(), ended.stdout.len()),
            (Some(status), 0),
            "{}",
            shown_in_a_refusal(&told)
        );
        assert_no_long_digits_in(&told);
        assert_eq!(told.matches('\n').count(), 1, "{told}");
        told
    }

    /// What the run wrote to standard error.
    fn told_by(ended: &Output) -> String {
        String::from_utf8(ended.stderr.clone()).unwrap()
    }

    /// Requires that the text shows no part of a key or a secret, which are hexadecimal.
    fn assert_no_long_digits_in(text: &str) {
        assert!(
            !may_hold_a_secret(text),
            "a text of {} bytes holds as many digits as a part of a secret",
            text.len()
        );
    }

    #[test]
    fn prints_the_network_it_made_on_an_empty_disk_for_its_owner_alone_and_the_same_one_after() {
        let home = Home::empty("network-made");
        let another = Home::empty("network-made-elsewhere");
        another.keeper(&["network"]);

        let first = printed_by(&home.keeper(&["network"]));
        let second = printed_by(&home.keeper(&["network"]));

        assert_eq!(first, home.told_network("local"));
        assert_eq!(second, first);
        assert!(
            home.local_network().secret != another.local_network().secret,
            "two machines made networks of one secret"
        );
        let runtime = format!("estafette-{}", fs::metadata(&home.root).unwrap().uid());
        let owner_key = format!("{NETWORKS_FROM_HOME}/local.owner.key");
        let file = format!("{NETWORKS_FROM_HOME}/local.toml");
        let mut closed_to_others = home.paths_with_modes();
        closed_to_others.retain(|(path, _mode)| {
            ![CONFIGURATION_FROM_HOME, DATA_FROM_HOME, ".local/share"]
                .contains(&path.to_str().unwrap())
        });
        assert_eq!(
            closed_to_others,
            [
                (".config/estafette", PRIVATE_DIRECTORY_MODE),
                (NETWORKS_FROM_HOME, PRIVATE_DIRECTORY_MODE),
                (&owner_key, PRIVATE_FILE_MODE),
                (&file, PRIVATE_FILE_MODE),
                (".local/share/estafette", PRIVATE_DIRECTORY_MODE),
                (&runtime, PRIVATE_DIRECTORY_MODE),
            ]
            .map(|(path, mode)| (PathBuf::from(path), mode))
        );
    }

    #[test]
    fn prints_one_network_to_all_who_ask_at_the_same_moment_on_an_empty_disk() {
        for round in 0..STARTS_TOGETHER {
            let home = Home::empty("network-together");

            let printed = home
                .keepers_together(&["network"])
                .map(|ended| printed_by(&ended));

            let kept = home.told_network("local");
            assert_eq!(
                printed,
                [(); KEEPERS_TOGETHER].map(|()| kept.clone()),
                "round {round}"
            );
        }
    }

    #[test]
    fn prints_the_network_the_variable_names_else_local_else_the_only_one() {
        for (networks, named, printed) in [
            (&["local", "office"][..], "office", "office"),
            (&["local", "office"], "", "local"),
            (&["attic", "local", "office"], "local", "local"),
            (&["office"], "", "office"),
        ] {
            let home = Home::empty("network-which")
                .with_networks(networks)
                .with_variable(NETWORK_VARIABLE, named);

            assert_eq!(
                printed_by(&home.keeper(&["network"])),
                home.told_network(printed),
                "{networks:?}, named {named:?}"
            );
        }
    }

    #[test]
    fn prints_a_network_whole_with_its_hosts_and_a_line_typed_by_hand() {
        let home = Home::empty("network-whole").with_networks(&["local"]);
        let hosts = [host(1, "typed-in", 7), host_heard_days_ago(2, 1)];
        let text = format!(
            "# the relay in the cellar\n{}",
            text_with_hosts(&home.local_network(), &hosts)
        );
        fs::write(home.network_file("local"), &text).unwrap();

        assert_eq!(
            printed_by(&home.keeper(&["network"])),
            Unshown(naming("local", &text))
        );
    }

    /// The refusal of a member's key, which an agent reads, where a person has to end the cause.
    fn told_of_no_member(member: &str, cause_and_act: &str) -> String {
        let cause_and_act = cause_and_act.strip_suffix('.').unwrap_or(cause_and_act);
        format!(
            "No member named {member} can be found or made until a person mends this: {cause_and_act}.\n"
        )
    }

    /// Requires that a session which asks for a member's key in the home is told what it cannot have and, with nothing after it, what a person mends, and that nothing there changes.
    fn assert_a_session_is_told_of_what_a_person_mends(home: &Home, cause_and_act: &str) {
        let before = home.paths_with_modes();
        for verb in ["key", "new-key"] {
            assert_eq!(
                refusal_of(&home.keeper(&[verb, "anna"])),
                told_of_no_member("anna", cause_and_act)
            );
        }
        assert_eq!(home.paths_with_modes(), before);
    }

    /// Requires that the keeper hands out the key of a new member, nothing being left for a person to mend.
    fn assert_mended(home: &Home) {
        assert_eq!(
            printed_by(&home.keeper(&["new-key", "anna"])),
            home.printed_key("anna")
        );
    }

    /// Has the shell run the command that a refusal names last, between backticks.
    fn run_the_command_named_last(refusal: &str) {
        let command = refusal.rsplit('`').nth(1).unwrap();
        let ended = Command::new("/bin/sh")
            .args(["-c", command])
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert!(ended.status.success(), "{command}");
    }

    /// Requires that every verb but those for a member's key refuses to work in the home, with a sentence that starts so, and that nothing there changes.
    fn assert_every_verb_of_no_member_refuses(home: &Home, handed: &[u8], told: &str) {
        let before = home.paths_with_modes();
        for ended in [
            home.keeper(&["network"]),
            home.keeper(&["members"]),
            home.keep_network(handed),
            home.keeper(&["cards"]),
            home.keep_cards(card_line(1, 1).as_bytes()),
        ] {
            let refusal = refusal_of(&ended);
            assert!(refusal.starts_with(told), "{refusal}");
        }
        assert_eq!(home.paths_with_modes(), before);
    }

    #[test]
    fn refuses_every_verb_where_several_networks_stand_and_tells_how_to_name_one() {
        const SEVERAL: &str = "There are several networks here and none is named `local`: attic, office. Set ESTAFETTE_NETWORK to the name of the one to work on. A server that is running already has to be started again for it.";
        let home = Home::empty("network-several").with_networks(&["attic", "office"]);

        assert_every_verb_of_no_member_refuses(
            &home,
            home.network_text("office").0.as_bytes(),
            &format!("{SEVERAL}\n"),
        );
        assert_a_session_is_told_of_what_a_person_mends(&home, SEVERAL);
    }

    #[test]
    fn refuses_every_verb_for_a_named_network_that_is_not_here_and_names_the_commands_that_make_it()
    {
        let other = Home::empty("network-elsewhere").with_networks(&["office"]);
        let handed = other.network_text("office");
        for standing in [&["office"][..], &[]] {
            for (named, told) in [
                (
                    "attic",
                    "there is no network attic here: `estafette-keeper network create attic` makes it, `estafette-keeper network join '<invitation>'` joins one",
                ),
                (
                    "local",
                    "there is no network local here: `estafette-keeper network create local` makes it, `estafette-keeper network join '<invitation>'` joins one",
                ),
            ] {
                let home = Home::empty("network-absent")
                    .with_networks(standing)
                    .with_variable(NETWORK_VARIABLE, named);

                assert_every_verb_of_no_member_refuses(
                    &home,
                    handed.0.as_bytes(),
                    &format!("{told}\n"),
                );
                assert_a_session_is_told_of_what_a_person_mends(&home, told);
            }
        }
    }

    #[test]
    fn refuses_a_word_that_is_none_before_it_makes_anything_and_shows_no_secret() {
        for (variable, value, told) in [
            (
                NETWORK_VARIABLE,
                "An Office",
                "invalid value 'An Office' for 'ESTAFETTE_NETWORK': a name starts with a lowercase letter and holds only lowercase letters, digits and hyphens, at most 32 characters. A server that is running already has to be started again for it.",
            ),
            (
                NETWORK_VARIABLE,
                LINE_WITH_A_SECRET,
                "invalid value '<an argument which may hold a secret, not shown>' for 'ESTAFETTE_NETWORK': a name starts with a lowercase letter and holds only lowercase letters, digits and hyphens, at most 32 characters. A server that is running already has to be started again for it.",
            ),
            (
                CARDS_VARIABLE,
                LINE_WITH_A_SECRET,
                "ESTAFETTE_CARDS_DIR holds an invitation where a path belongs, so it is not shown and nothing was done; take it out, and hand it over through ESTAFETTE_INVITATION. A server that is running already has to be started again for it.",
            ),
        ] {
            let home = Home::empty("words-of-the-variables").with_variable(variable, value);

            assert_every_verb_of_no_member_refuses(&home, b"", told);
            assert_a_session_is_told_of_what_a_person_mends(&home, told);
            assert_eq!(home.paths_with_modes(), []);
            assert_mended(&home.with_variable(variable, ""));
        }
        let home = Home::empty("words-of-the-verbs");
        for ended in [
            home.keeper(&["key", "An Anna"]),
            home.keeper(&["new-key", "An Anna"]),
            home.keep_network(b"no network"),
            home.keeper_with_an_unreadable_input(&["keep-network"]),
        ] {
            refusal_of(&ended);
            assert_eq!(home.paths_with_modes(), []);
        }
    }

    #[test]
    fn tells_a_session_of_the_command_that_closes_a_directory_and_whoever_types_one_the_same_words_alone()
     {
        for open_to_others in [
            ".config/estafette".to_owned(),
            ".local/share/estafette".to_owned(),
            format!("estafette-{}", process_user_id().unwrap()),
        ] {
            let home = Home::empty("base-open").with_members(&["ben"]);
            let directory = home.root.join(open_to_others);
            fs::set_permissions(&directory, Permissions::from_mode(OPEN_DIRECTORY_MODE)).unwrap();
            let told = format!(
                "cannot create {directory}: {directory} already exists and is mode 0755, which grants access to group or other; it must be a directory of yours with no access for group or other: run `chmod 700 '{directory}'`",
                directory = directory.display()
            );

            let typed = refusal_of(&home.keeper(&["members"]));

            assert_eq!(typed, format!("{told}\n"));
            assert_a_session_is_told_of_what_a_person_mends(&home, &told);
            run_the_command_named_last(&told);
            assert_mended(&home);
        }
    }

    #[test]
    fn hands_a_session_its_key_once_a_person_set_the_home_that_the_refusal_asks_for() {
        let home = Home::empty("no-home");

        let refused = home
            .command(Path::new(KEEPER), &["new-key", "anna"])
            .env_remove("HOME")
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();

        assert_eq!(
            refusal_of(&refused),
            told_of_no_member(
                "anna",
                "XDG_CONFIG_HOME and HOME are both unset or empty: set one of them. A server that is running already has to be started again for it."
            )
        );
        assert_mended(&home);
    }

    #[test]
    fn hands_a_session_its_key_once_a_person_gave_the_cards_a_path_from_the_root() {
        const IN_A_DIRECTORY_THAT_IS_GONE: &str = "rmdir \"$PWD\" && exec \"$0\" new-key anna";
        let home = Home::empty("cards-nowhere").with_variable(CARDS_VARIABLE, "cards");
        let gone = home.root.join("gone");
        fs::create_dir(&gone).unwrap();

        let refused = home
            .command(
                Path::new("/bin/sh"),
                &["-c", IN_A_DIRECTORY_THAT_IS_GONE, KEEPER],
            )
            .current_dir(&gone)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        let cards = home.root.join("cards");
        let home = home.with_variable(CARDS_VARIABLE, cards.to_str().unwrap());

        assert_eq!(
            refusal_of(&refused),
            told_of_no_member(
                "anna",
                "cannot tell where the cards directory cards is: No such file or directory (os error 2); give its path from the root. A server that is running already has to be started again for it."
            )
        );
        printed_by(&home.keeper(&["new-key", "anna"]));
    }

    #[test]
    fn hands_a_session_the_key_that_stood_alone_once_a_person_mended_its_file_as_told() {
        const LEAVE_THE_KEY: &str = "leave in it the 64 characters of its key and nothing else, with at most one newline after them";
        const TOO_LONG_FOR_A_KEY: usize = 4096;
        for (written_before, mode, fault) in [
            (
                String::new(),
                0o644,
                "the card's key file has permissions 0644; only 0600 is accepted: run `chmod 600 '<file>'`".to_owned(),
            ),
            (
                "the key: ".to_owned(),
                PRIVATE_FILE_MODE,
                format!("the card's key file holds 64 or more hexadecimal characters, but not a key's 64 alone: {LEAVE_THE_KEY}"),
            ),
            (
                "\n".repeat(TOO_LONG_FOR_A_KEY),
                PRIVATE_FILE_MODE,
                format!("the card's key file is 4096 bytes long or longer, too long to be a key: {LEAVE_THE_KEY}"),
            ),
        ] {
            let home = Home::empty("key-alone").with_members(&["anna"]);
            let kept = home.key_text("anna");
            let cards = home.root.join(CARDS_OF_LOCAL_FROM_HOME);
            let file = cards.join("anna.key");
            fs::remove_file(cards.join("anna.yaml")).unwrap();
            fs::write(&file, written_before.clone() + &kept.0).unwrap();
            fs::set_permissions(&file, Permissions::from_mode(mode)).unwrap();
            let told = told_of_no_member("anna", &format!(
                "cannot use the key file {0}, which stands without its card: {1}",
                file.display(),
                fault.replace("<file>", file.to_str().unwrap())
            ));

            let refused = home.keeper(&["new-key", "anna"]);
            if written_before.is_empty() {
                run_the_command_named_last(&told);
            } else {
                fs::write(&file, &kept.0).unwrap();
            }

            assert_eq!(refusal_of(&refused), told);
            assert_eq!(
                printed_by(&home.keeper(&["new-key", "anna"])),
                printed_key_in(&kept)
            );
        }
    }

    #[test]
    fn refuses_a_file_that_is_no_network_without_a_word_of_its_text_and_leaves_it() {
        let home = Home::empty("network-broken").with_networks(&["local"]);
        let invitation = home.invitation_to("local");
        home.break_the_local_network();
        let broken = home.files();
        let told = format!(
            "{}: not a valid network configuration at line 1, column 10: the text is not valid TOML\n",
            home.network_file("local").display()
        );

        assert_eq!(refusal_of(&home.keeper(&["network"])), told);
        let invited = home.with_variable(INVITATION_VARIABLE, &invitation);
        assert_eq!(refusal_of(&invited.keeper(&["network"])), told);

        assert_eq!(invited.files(), broken);
    }

    #[test]
    fn hands_out_the_members_whose_network_has_a_broken_file() {
        let home = Home::empty("members-of-broken").with_members(&["anna"]);
        home.break_the_local_network();

        assert_eq!(
            printed_by(&home.keeper(&["key", "anna"])),
            home.printed_key("anna")
        );
        assert_eq!(
            printed_by(&home.keeper(&["new-key", "ben"])),
            home.printed_key("ben")
        );
        assert_eq!(printed_by(&home.keeper(&["members"])).0.lines().count(), 2);
        printed_by(&home.keep_cards(card_line(1, 1).as_bytes()));
        assert_eq!(home.cards(), card_line(1, 1));
    }

    #[test]
    fn makes_nothing_on_an_empty_disk_for_who_asks_of_members_that_are_not_there() {
        let home = Home::empty("members-of-nothing");

        let refusal = refusal_of(&home.keeper(&["key", "anna"]));

        assert!(refusal.contains("anna"), "{refusal}");
        assert_eq!(
            printed_by(&home.keeper(&["members"])),
            Unshown(String::new())
        );
        assert_eq!(home.cards(), "");
        assert_eq!(home.paths_with_modes(), []);
    }

    #[test]
    fn ends_with_a_status_of_its_own_where_a_stream_breaks_so_that_no_refusal_follows_a_key() {
        let home = Home::empty("key-streams").with_members(&["anna"]);
        let (reader, unread) = io::pipe().unwrap();
        drop(reader);

        let input_lost = home.keeper_with_an_unreadable_input(&["key", "anna"]);
        let output_lost = home
            .command(Path::new(KEEPER), &["key", "anna"])
            .stdin(Stdio::null())
            .stdout(unread)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let output_lost = wait_with_output_within(output_lost, COMMAND_ENDS_WITHIN).unwrap();

        assert_eq!(
            Unshown(String::from_utf8(input_lost.stdout).unwrap()),
            home.printed_key("anna")
        );
        let told = String::from_utf8(input_lost.stderr).unwrap();
        assert_no_long_digits_in(&told);
        assert_eq!(input_lost.status.code(), Some(STREAM_BROKEN));
        assert!(
            told.starts_with("cannot read the standard input, so the key is held no more: "),
            "{told}"
        );
        assert_eq!(told.lines().count(), 1, "{told}");
        assert!(line_told_at(STREAM_BROKEN, &output_lost).starts_with("cannot write the answer: "));
    }

    #[test]
    fn prints_a_members_key_and_holds_it_from_every_other_until_its_input_closes() {
        let home = Home::empty("key-held").with_members(&["anna"]);
        let mut session = home.session_beside_the_keeper();

        let holding = home.holding_keeper(&["key", "anna"]);
        let held = home.keeper(&["key", "anna"]);
        let refused_by_join = session.refusal_of_join(&json!({"name": "anna"}));

        assert_eq!(holding.printed, home.printed_key("anna"));
        assert_eq!(
            line_told_at(HELD_BY_A_LIVING_SESSION, &held),
            format!("{NAME_IN_USE}\n")
        );
        assert_eq!(refused_by_join, NAME_IN_USE);
        holding.let_go();
        assert_eq!(
            session.join(&json!({"name": "anna"}))["joined"],
            json!("anna")
        );
    }

    #[test]
    fn refuses_the_key_that_a_session_of_estafette_holds_until_that_session_ends() {
        let home = Home::empty("key-of-session").with_members(&["anna"]);
        let mut session = home.session_beside_the_keeper();
        assert_eq!(
            session.join(&json!({"name": "anna"}))["joined"],
            json!("anna")
        );

        let held = home.keeper(&["key", "anna"]);

        assert_eq!(
            line_told_at(HELD_BY_A_LIVING_SESSION, &held),
            format!("{NAME_IN_USE}\n")
        );
        drop(session);
        assert_eq!(
            printed_by(&home.keeper(&["key", "anna"])),
            home.printed_key("anna")
        );
    }

    #[test]
    fn lets_a_killed_keepers_key_go_at_once() {
        let home = Home::empty("key-killed").with_members(&["anna"]);
        let mut session = home.session_beside_the_keeper();

        drop(home.holding_keeper(&["key", "anna"]));

        assert_eq!(
            session.join(&json!({"name": "anna"}))["joined"],
            json!("anna")
        );
    }

    /// How a name that no member can have is refused, by what is shown of it.
    fn no_name_of_a_member(shown: &str) -> String {
        format!(
            "invalid value '{shown}' for 'name': a name starts with a lowercase letter and holds only lowercase letters, digits and hyphens, at most 32 characters"
        )
    }

    #[test]
    fn refuses_a_key_it_cannot_hand_out_in_words_that_join_passes_on_and_names_its_own_doctor() {
        let home = Home::empty("key-refused").with_members(&["anna", "ben", "dora", "hanna"]);
        let cards = home.root.join(CARDS_OF_LOCAL_FROM_HOME);
        fs::write(cards.join("ben.yaml"), "no card").unwrap();
        fs::write(cards.join("dora.key"), "no key").unwrap();
        let mut session = home.session_beside_the_keeper();
        let cannot_be_used = "What is kept under that name cannot be used. Tell your user: `estafette-keeper doctor` names the fault.";

        for (name, told) in [
            (
                "anne",
                "No member named `anne` is kept. Near it is: anna. If anne was a member before, tell your user, and do not join as anne. If the name is new, call `join` again with `new: true`.",
            ),
            (
                "clara",
                "No member named `clara` is kept. If clara was a member before, tell your user, and do not join as clara. If the name is new, call `join` again with `new: true`.",
            ),
            ("ben", cannot_be_used),
            ("dora", cannot_be_used),
            ("An Anna", &no_name_of_a_member("An Anna")),
            (LINE_WITH_A_SECRET, &no_name_of_a_member(NOT_SHOWN)),
        ] {
            assert_eq!(
                refusal_of(&home.keeper(&["key", name])),
                format!("{told}\n")
            );
            assert_eq!(session.refusal_of_join(&json!({"name": name})), told);
        }
    }

    #[test]
    fn repeats_no_word_of_its_command_line_that_may_be_a_secret_whoever_answers_the_line() {
        let home = Home::empty("words-near-a-secret");
        let first_line_told = |typed: &[&str]| -> String {
            let ended = home
                .command(Path::new(KEEPER), typed)
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap();
            told_by(&ended).lines().take(1).collect()
        };
        let mut told = Vec::new();
        let mut expected = Vec::new();
        for word in WORDS_NEAR_A_SECRET {
            told.extend([
                first_line_told(&["network", word.typed]),
                first_line_told(&["run", word.typed]),
                first_line_told(&["create", word.typed]),
            ]);
            let shown = word.told_or(NOT_SHOWN);
            expected.extend([
                format!("error: unrecognized subcommand '{shown}'"),
                format!("error: '{shown}' is no command that takes `--keeper`, so nothing was started; those that do: mcp, doctor, show-peers, test-send, tail, run-infrastructure"),
                no_name_of_a_member(shown),
            ]);
        }

        assert_eq!(told, expected);
        assert_eq!(home.files().len(), 0);
    }

    #[test]
    fn makes_a_new_member_whose_key_stands_in_its_own_file_alone_and_holds_it() {
        let home = Home::empty("new-key");

        let holding = home.holding_keeper(&["new-key", "anna"]);
        let held = home.keeper(&["key", "anna"]);

        assert_eq!(holding.printed, home.printed_key("anna"));
        line_told_at(HELD_BY_A_LIVING_SESSION, &held);
        assert_eq!(
            home.files_that_hold(home.key_text("anna").0.trim_end()),
            [Path::new(CARDS_OF_LOCAL_FROM_HOME).join("anna.key")]
        );
        holding.let_go();
        assert_eq!(
            home.session_beside_the_keeper()
                .join(&json!({"name": "anna"}))["joined"],
            json!("anna")
        );
    }

    #[test]
    fn refuses_a_new_member_in_words_that_join_passes_on_and_leaves_the_one_kept() {
        let home = Home::empty("new-key-refused").with_members(&["anna"]);
        let kept = home.files();
        let mut session = home.session_beside_the_keeper();

        for (name, told) in [
            (
                "anna",
                "A member named anna is kept already. If that is you, call `join` without `new`; if not, choose another name.",
            ),
            ("An Anna", &no_name_of_a_member("An Anna")),
            (LINE_WITH_A_SECRET, &no_name_of_a_member(NOT_SHOWN)),
        ] {
            assert_eq!(
                refusal_of(&home.keeper(&["new-key", name])),
                format!("{told}\n")
            );
            assert_eq!(
                session.refusal_of_join(&json!({"name": name, "new": true})),
                told
            );
        }
        for (file, text) in kept {
            assert_eq!(home.files().get(&file), Some(&text), "{}", file.display());
        }
    }

    #[test]
    fn makes_one_member_for_all_who_ask_for_one_new_name_at_the_same_moment() {
        for round in 0..STARTS_TOGETHER {
            let home = Home::empty("new-key-together").with_networks(&["local"]);

            let (made, refused): (Vec<_>, Vec<_>) = home
                .keepers_together(&["new-key", "anna"])
                .into_iter()
                .partition(|ended| ended.status.success());

            let made: Vec<_> = made.iter().map(printed_by).collect();
            assert_eq!(made, [home.printed_key("anna")], "round {round}");
            for ended in refused {
                let told = refusal_of(&ended);
                assert!(
                    told.starts_with("A member named anna is kept already."),
                    "{told}"
                );
            }
        }
    }

    #[test]
    fn keeps_each_host_by_its_newest_record_and_every_host_the_text_does_not_know() {
        let home = Home::empty("keep-merges").with_networks(&["local"]);
        let network = home.local_network();
        let file = home.network_file("local");
        let kept = [
            host(1, "moved-from", 5),
            host(2, "newest-in-the-file", 9),
            host(3, "in-the-file-alone", 1),
        ];
        fs::write(&file, text_with_hosts(&network, &kept)).unwrap();
        let before = home.paths_with_modes();

        let ended = home.keep_network(
            text_with_hosts(
                &network,
                &[
                    host(1, "moved-to", 6),
                    host(2, "older-in-the-text", 8),
                    host(4, "in-the-text-alone", 1),
                ],
            )
            .as_bytes(),
        );

        assert_eq!(printed_by(&ended), Unshown(String::new()));
        let merged = [
            host(1, "moved-to", 6),
            host(2, "newest-in-the-file", 9),
            host(3, "in-the-file-alone", 1),
            host(4, "in-the-text-alone", 1),
        ];
        assert_eq!(
            home.network_text("local"),
            Unshown(text_with_hosts(&network, &merged))
        );
        assert_eq!(home.paths_with_modes(), before);
    }

    #[test]
    fn keeps_what_all_who_learned_a_host_at_the_same_moment_hand_it() {
        for round in 0..STARTS_TOGETHER {
            let home = Home::empty("keep-together").with_networks(&["local"]);
            let network = home.local_network();
            let learned = [1, 2, 3, 4].map(|seed| host(seed, &format!("relay-{seed}"), 1));

            for ended in learned
                .clone()
                .map(|host| home.keeping_keeper(text_with_hosts(&network, &[host]).as_bytes()))
                .map(|keeper| wait_with_output_within(keeper, COMMAND_ENDS_WITHIN).unwrap())
            {
                printed_by(&ended);
            }

            assert_eq!(
                home.network_text("local"),
                Unshown(text_with_hosts(&network, &learned)),
                "round {round}: {:?}",
                home.local_network().hosts
            );
        }
    }

    #[test]
    fn keeps_a_learned_host_heard_a_day_ago_and_lets_one_go_that_is_unheard_for_31_days() {
        let home = Home::empty("keep-learned").with_networks(&["local"]);
        let network = home.local_network();
        let [added, heard, unheard] = [
            host(1, "added", 1),
            host_heard_days_ago(2, 1),
            host_heard_days_ago(3, 31),
        ];
        let kept = text_with_hosts(&network, &[added.clone(), heard.clone(), unheard]);
        fs::write(home.network_file("local"), kept).unwrap();

        printed_by(&home.keep_network(text_with_hosts(&network, &[]).as_bytes()));

        assert_eq!(
            home.network_text("local"),
            Unshown(text_with_hosts(&network, &[added, heard]))
        );
        let help = printed_by(&home.keeper(&["keep-network", "--help"])).0;
        assert!(
            help.contains("a host that a person added stays, and one that a session learned goes once nobody has heard it for 30 days; a text of another network is refused"),
            "{help}"
        );
    }

    #[test]
    fn makes_no_network_beside_one_that_came_while_it_waited_for_the_lock() {
        let elsewhere = Home::empty("lock-elsewhere").with_networks(&["local"]);
        let network = elsewhere.local_network();
        let [came, handed] = [1, 2].map(|seed| host(seed, "relay", 1));
        let text = text_with_hosts(&network, std::slice::from_ref(&came));

        let home = Home::empty("lock-of-network");
        let lock = home.held_directory(NETWORKS_FROM_HOME);
        let mut printing = home.started_keeper(&["network"]);
        wait_until_it_waits_for_the_lock(&mut printing, NETWORKS_FROM_HOME);
        fs::write(home.network_file("office"), &text).unwrap();
        drop(lock);
        let printed = wait_with_output_within(printing, COMMAND_ENDS_WITHIN).unwrap();
        assert_eq!(printed_by(&printed), Unshown(naming("office", &text)));
        assert_eq!(home.paths_of_networks(), [home.network_file("office")]);

        let home = Home::empty("lock-of-keep");
        let lock = home.held_directory(NETWORKS_FROM_HOME);
        let mut keeping = home
            .keeping_keeper(text_with_hosts(&network, std::slice::from_ref(&handed)).as_bytes());
        wait_until_it_waits_for_the_lock(&mut keeping, NETWORKS_FROM_HOME);
        fs::write(home.network_file("office"), &text).unwrap();
        drop(lock);
        printed_by(&wait_with_output_within(keeping, COMMAND_ENDS_WITHIN).unwrap());
        assert_eq!(
            home.network_text("office"),
            Unshown(text_with_hosts(&network, &[came, handed]))
        );
        assert_eq!(home.paths_of_networks(), [home.network_file("office")]);

        let home = Home::empty("lock-of-named-keep");
        let lock = home.held_directory(NETWORKS_FROM_HOME);
        let mut keeping = home.keeping_keeper(naming("local", &text).as_bytes());
        wait_until_it_waits_for_the_lock(&mut keeping, NETWORKS_FROM_HOME);
        fs::write(home.network_file("office"), &text).unwrap();
        drop(lock);
        let refused = wait_with_output_within(keeping, COMMAND_ENDS_WITHIN).unwrap();
        assert!(refusal_of(&refused).contains("of another network than `office` here"));
        assert_eq!(home.network_text("office"), Unshown(text));
        assert_eq!(home.paths_of_networks(), [home.network_file("office")]);
    }

    #[test]
    fn tells_which_directory_it_could_not_make_for_the_networks() {
        let home = Home::empty("networks-unmade");
        let config = home.root.join(".config/estafette");
        fs::create_dir_all(&config).unwrap();
        fs::set_permissions(&config, Permissions::from_mode(UNWRITABLE_DIRECTORY_MODE)).unwrap();

        let refusal = refusal_of(&home.keeper(&["network"]));

        fs::set_permissions(&config, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();
        assert_eq!(
            refusal,
            format!(
                "cannot create {}: Permission denied (os error 13)\n",
                home.root.join(NETWORKS_FROM_HOME).display()
            )
        );
    }

    #[test]
    fn keeps_a_handed_network_whose_file_is_gone() {
        let home = Home::empty("keep-gone").with_networks(&["local"]);
        let text = text_with_hosts(&home.local_network(), &[host(1, "relay", 1)]);
        fs::remove_file(home.network_file("local")).unwrap();

        printed_by(&home.keep_network(text.as_bytes()));

        assert_eq!(home.network_text("local"), Unshown(text));
    }

    #[test]
    fn keeps_a_text_that_names_its_network_in_the_same_file_as_one_that_does_not() {
        const TYPED_BY_AN_EDITOR: &str = "\u{feff}# the relay in the cellar\n";
        let standing = Home::empty("keep-named").with_networks(&["local"]);
        let without_a_network = standing.twin().without_the_network("local");
        let text = text_with_hosts(&standing.local_network(), &[host(1, "relay", 1)]);

        for home in [&standing, &without_a_network] {
            let [unnamed, named, edited] = [(); 3].map(|()| home.twin());
            printed_by(&unnamed.keep_network(text.as_bytes()));
            printed_by(&named.keep_network(naming("local", &text).as_bytes()));
            let edited_text = format!("{TYPED_BY_AN_EDITOR}{text}");
            printed_by(&edited.keep_network(naming("local", &edited_text).as_bytes()));

            assert_eq!(unnamed.network_text("local"), Unshown(text.clone()));
            for home in [named, edited] {
                assert_eq!(home.network_text("local"), Unshown(text.clone()));
                assert_eq!(home.paths_with_modes(), unnamed.paths_with_modes());
            }
        }
    }

    #[test]
    fn refuses_a_text_with_a_name_that_is_none_or_stands_elsewhere_than_in_the_first_line() {
        let home = Home::empty("keep-no-name").with_networks(&["local"]);
        let kept = home.network_text("local");
        let not_valid = "the text on the standard input: not a valid network configuration";
        let no_name = "a value of the wrong type or range; expected a network's name: a name starts with a lowercase letter and holds only lowercase letters, digits and hyphens, at most 32 characters\n";

        for (text, told) in [
            (naming("Local", &kept.0), format!("{not_valid}: {no_name}")),
            (naming("", &kept.0), format!("{not_valid}: {no_name}")),
            (
                naming("local", &naming("local", &kept.0)),
                format!("{not_valid} at line 2, column 1: "),
            ),
            (
                format!("{}name = \"local\"\n", kept.0),
                format!("{not_valid} at line 4, column 1: "),
            ),
            (
                format!("name = 1\n{}", kept.0),
                format!("{not_valid} at line 1, column 1: "),
            ),
        ] {
            let refusal = refusal_of(&home.keep_network(text.as_bytes()));

            assert!(refusal.starts_with(&told), "{refusal}");
            assert_eq!(home.network_text("local"), kept);
        }
    }

    #[test]
    fn refuses_a_file_with_the_line_that_names_the_network_which_no_older_program_reads() {
        let home = Home::empty("named-file").with_networks(&["local"]);
        let named = home.told_network("local").0;
        fs::write(home.network_file("local"), named).unwrap();

        let refusal = refusal_of(&home.keeper(&["network"]));

        assert!(
            refusal.contains("at line 1, column 1: a key it does not know"),
            "{refusal}"
        );
    }

    #[test]
    fn refuses_a_text_that_is_none_of_the_network_and_leaves_the_disk_as_it_was() {
        let home = Home::empty("keep-refused").with_networks(&["local"]);
        let other = Home::empty("keep-other").with_networks(&["local"]);
        fs::remove_dir_all(home.root.join(".local")).unwrap();
        let kept = home.network_text("local");
        let stood = home.paths_with_modes();
        let of_another_owner = NetworkConfig {
            owner: other.local_network().owner,
            ..home.local_network()
        };
        let with_an_unknown_key = format!("{}more = 1\n", kept.0);
        let broken = kept.0.replace("secret = \"", "secret = ");
        let another = "The text on the standard input is of another network than `local` here, so it was not kept.\n";
        let not_valid = "the text on the standard input: not a valid network configuration";

        for (text, told) in [
            (other.network_text("local").0.as_bytes(), another),
            (text_with_hosts(&of_another_owner, &[]).as_bytes(), another),
            (b"", not_valid),
            (b"no network", not_valid),
            (broken.as_bytes(), not_valid),
            (with_an_unknown_key.as_bytes(), not_valid),
            (b"\xff", "the text on the standard input: "),
        ] {
            let refusal = refusal_of(&home.keep_network(text));

            assert!(refusal.starts_with(told), "{refusal}");
            assert_no_long_digits_in(&refusal);
            assert_eq!(home.network_text("local"), kept);
            assert_eq!(home.paths_with_modes(), stood);
        }
    }

    #[test]
    fn prints_the_public_key_of_each_member_that_a_card_tells_of() {
        let home = Home::empty("members").with_members(&["anna", "ben"]);
        let cards = home.root.join(CARDS_OF_LOCAL_FROM_HOME);
        fs::write(cards.join("notes.txt"), "no card").unwrap();
        fs::copy(cards.join("ben.key"), cards.join("clara.key")).unwrap();

        let printed = printed_by(&home.keeper(&["members"])).0;

        let mut listed_keys: Vec<_> = home
            .members_by_their_files("local")
            .into_iter()
            .map(|(_name, key)| key)
            .collect();
        let mut printed_keys: Vec<_> = printed.lines().collect();
        listed_keys.sort_unstable();
        printed_keys.sort_unstable();
        assert_eq!(listed_keys.len(), 2);
        assert!(printed.ends_with('\n'));
        assert_eq!(printed_keys, listed_keys);
    }

    #[test]
    fn prints_the_other_members_where_a_card_cannot_be_used_and_nothing_where_none_is_kept() {
        let home = Home::empty("members-broken").with_members(&["anna"]);
        let listed = printed_by(&home.keeper(&["members"]));
        fs::write(
            home.root.join(CARDS_OF_LOCAL_FROM_HOME).join("ben.yaml"),
            "no card",
        )
        .unwrap();

        assert_eq!(printed_by(&home.keeper(&["members"])), listed);
        assert_eq!(
            printed_by(&Home::empty("members-none").keeper(&["members"])),
            Unshown(String::new())
        );
    }

    #[test]
    fn gives_each_line_of_a_card_back_as_it_came_from_a_private_file_of_the_network() {
        let home = Home::empty("cards-as-they-came").with_networks(&["local"]);
        let before = home.paths_with_modes();
        let spaced_otherwise = format!(
            " {{ \"more\" : [1e999, {{}}], \"heard_at\":7,\t\"card\":\"a\\u0041\\n\u{2028}é\", \"key\": \"{:064X}\"}} \r\n",
            0xabc
        );
        let lines = [card_line(1, 9), spaced_otherwise].concat();

        assert_eq!(home.cards(), "");
        assert_eq!(home.paths_with_modes(), before);
        printed_by(&home.keep_cards(lines.as_bytes()));

        assert_eq!(home.cards(), lines);
        let made: Vec<_> = home
            .paths_with_modes()
            .into_iter()
            .filter(|path| !before.contains(path))
            .collect();
        assert_eq!(
            made,
            [
                (PathBuf::from(MET_FROM_HOME), PRIVATE_DIRECTORY_MODE),
                (
                    Path::new(MET_FROM_HOME).join("local.jsonl"),
                    PRIVATE_FILE_MODE
                ),
            ]
        );
    }

    #[test]
    fn keeps_the_line_of_each_key_that_was_heard_later_and_changes_nothing_for_one_as_late() {
        let home = Home::empty("cards-later").with_networks(&["local"]);
        let [anna, ben, clara, dora] = [0xa, 0xb, 0xc, 0xd];
        let like_annas_but_for_the_first_digit = card_line(anna, 40).replace("\"0", "\"f");
        let kept = [
            card_line(anna, 30),
            card_line(ben, 20),
            card_line_at(clara, LONG_BEFORE),
        ];
        printed_by(&home.keep_cards(kept.concat().as_bytes()));
        let of_other_words = |line: String| line.replace("anna", "another");
        let anna_in_capitals = card_line(anna, 31).replace("0a\"", "0A\"");
        let handed = [
            anna_in_capitals.clone(),
            of_other_words(card_line(ben, 20)),
            card_line(clara, 12),
            card_line(clara, 11),
            card_line(dora, 9),
            card_line(dora, 10),
            of_other_words(card_line(dora, 10)),
            like_annas_but_for_the_first_digit.clone(),
            card_line(ben, 19),
        ];

        printed_by(&home.keep_cards(handed.concat().as_bytes()));

        assert_eq!(
            home.cards(),
            [
                like_annas_but_for_the_first_digit,
                anna_in_capitals,
                card_line(ben, 20),
                card_line(clara, 12),
                card_line(dora, 10),
            ]
            .concat()
        );
    }

    #[test]
    fn keeps_two_hundred_lines_and_past_them_lets_the_longest_silent_go_whether_kept_or_handed() {
        let home = Home::empty("cards-bound").with_networks(&["local"]);

        for (handed, kept) in [
            (1..=201, 2..=201),
            (1..=1, 2..=201),
            (202..=202, 3..=202),
            (100..=300, 101..=300),
        ] {
            printed_by(&home.keep_cards(handed_by_key(lines_of_turns(handed)).as_bytes()));
            assert_eq!(home.cards(), lines_of_turns(kept).concat());
        }

        let kept_and_heard_again = card_line(member_of_turn(200), 301);
        printed_by(&home.keep_cards(kept_and_heard_again.as_bytes()));
        assert_eq!(
            home.cards(),
            [
                kept_and_heard_again,
                lines_of_turns(201..=300).concat(),
                lines_of_turns(101..=199).concat(),
            ]
            .concat()
        );
    }

    #[test]
    fn passes_over_and_counts_each_line_that_is_none_of_a_card_and_keeps_the_rest() {
        let home = Home::empty("cards-passed-over").with_networks(&["local"]);
        let key = |digits: &str| format!("{{\"key\":\"{digits}\",\"heard_at\":{THESE_DAYS}}}");
        let heard_at = |time: &str| format!("{{\"key\":\"{:064x}\",\"heard_at\":{time}}}", 9);
        let whole = heard_at("1");
        let without_its_close = whole.trim_end_matches('}');
        let none_of_a_card = [
            "anna".to_owned(),
            " ".to_owned(),
            "\r".to_owned(),
            format!("[\"{:064x}\",1]", 9),
            format!("{whole}{whole}"),
            without_its_close.to_owned(),
            format!("{without_its_close},\"card\":\"a\tb\"}}"),
            format!("{without_its_close},\"key\":\"{:064x}\"}}", 8),
            format!("{without_its_close},\"heard_at\":2}}"),
            "{\"heard_at\":1}".to_owned(),
            key(&"a".repeat(63)),
            key(&"a".repeat(65)),
            key(&"g".repeat(64)),
            format!("{{\"key\":\"{:064x}\"}}", 9),
            heard_at("1.5"),
            heard_at("1.0"),
            heard_at("1e3"),
            heard_at("-1"),
            heard_at("\"1\""),
            card_line_of_bytes(9, LONGEST_LINE_BYTES + 1),
            format!("{}\r", card_line_of_bytes(9, LONGEST_LINE_BYTES)),
        ];
        let longest = card_line_of_bytes(1, LONGEST_LINE_BYTES);
        let without_a_line_end = card_line_at(2, 0);
        let handed = [
            b"\n\n{\"key\":\"\xff\n".as_slice(),
            none_of_a_card.join("\n").as_bytes(),
            b"\n",
            longest.as_bytes(),
            b"\n",
            without_a_line_end.trim_end().as_bytes(),
        ]
        .concat();

        let ended = home.keep_cards(&handed);

        assert_eq!((ended.status.code(), ended.stdout.len()), (Some(0), 0));
        assert_eq!(told_by(&ended), passed_over(22));
        assert_eq!(home.cards(), format!("{longest}\n{without_a_line_end}"));
    }

    #[test]
    fn keeps_the_cards_of_two_keepers_that_were_handed_them_at_the_same_moment() {
        let home = Home::empty("cards-together");
        let lock = home.held_directory(MET_FROM_HOME);
        let [anna, ben] = [card_line(1, 2), card_line(2, 1)];

        let keepers = [&anna, &ben].map(|line| {
            let mut keeper = home.keeper_handed("keep-cards", line.as_bytes());
            wait_until_it_waits_for_the_lock(&mut keeper, MET_FROM_HOME);
            keeper
        });
        drop(lock);
        for keeper in keepers {
            printed_by(&wait_with_output_within(keeper, COMMAND_ENDS_WITHIN).unwrap());
        }

        assert_eq!(home.cards(), [anna, ben].concat());
        assert_eq!(home.paths_of_networks(), Vec::<PathBuf>::new());
    }

    #[test]
    fn leaves_the_cards_whole_for_a_reader_and_where_a_keeper_is_killed_while_it_writes() {
        let home = Home::empty("cards-whole").with_networks(&["local"]);
        let kept = lines_of_turns(1..=1).concat();
        printed_by(&home.keep_cards(kept.as_bytes()));
        let file = home.root.join(MET_FROM_HOME).join("local.jsonl");
        let mut read_before = File::open(&file).unwrap();
        let many = lines_of_turns(2..=100).concat();

        let mut killed = home
            .command(
                Path::new("/bin/sh"),
                &["-c", KEEPS_CARDS_UNTIL_KILLED_AT_ITS_FIRST_BLOCKS, KEEPER],
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        killed
            .stdin
            .take()
            .unwrap()
            .write_all(many.as_bytes())
            .unwrap();
        let killed = wait_with_output_within(killed, COMMAND_ENDS_WITHIN).unwrap();
        assert_eq!(killed.status.signal(), Some(FILE_SIZE_SIGNAL));
        assert_eq!(home.cards(), kept);

        printed_by(&home.keep_cards(many.as_bytes()));
        assert_eq!(home.cards(), [many, kept.clone()].concat());
        let mut text_before = String::new();
        read_before.read_to_string(&mut text_before).unwrap();
        assert_eq!(text_before, kept);
    }

    #[test]
    fn passes_over_a_broken_line_of_the_file_until_the_next_cards_are_kept() {
        let home = Home::empty("cards-broken").with_networks(&["local"]);
        printed_by(&home.keep_cards(card_line(1, 2).as_bytes()));
        let file = home.root.join(MET_FROM_HOME).join("local.jsonl");
        let broken = [b"{\"key\":\"\xff\nanna\n", card_line(1, 2).as_bytes()].concat();
        fs::write(&file, broken).unwrap();

        let ended = home.keeper(&["cards"]);

        assert_eq!(ended.status.code(), Some(0));
        assert_eq!(
            String::from_utf8(ended.stdout.clone()).unwrap(),
            card_line(1, 2)
        );
        assert_eq!(told_by(&ended), passed_over(2));
        printed_by(&home.keep_cards(card_line(2, 1).as_bytes()));
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            [card_line(1, 2), card_line(2, 1)].concat()
        );
    }

    #[test]
    fn writes_the_words_of_a_card_to_its_file_alone_and_makes_no_second_line_of_them() {
        let home = Home::empty("cards-words").with_networks(&["local"]);
        let words = |member: u64, more: &str| {
            card_line(member, 1).replace("anna", &format!("{WORDS_OF_A_CARD}{more}"))
        };
        let escaped = words(1, "\\n\\r\\u0000\\u001b[2J\u{7f}\u{85}\u{2028}");
        let raw_control_character = words(2, "\u{1b}");

        let ended = home.keep_cards([escaped.clone(), raw_control_character].concat().as_bytes());

        assert_eq!((ended.status.code(), ended.stdout.len()), (Some(0), 0));
        assert_eq!(told_by(&ended), passed_over(1));
        let printed = home.cards();
        assert_eq!(printed, escaped);
        assert_eq!(printed.matches('\n').count(), 1);
        assert_eq!(
            home.files_that_hold(WORDS_OF_A_CARD),
            [Path::new(MET_FROM_HOME).join("local.jsonl")]
        );
    }

    #[test]
    fn tells_which_file_of_cards_it_could_not_use_and_that_an_input_that_broke_kept_none() {
        let home = Home::empty("cards-refused").with_networks(&["local"]);
        printed_by(&home.keep_cards(card_line(1, 1).as_bytes()));
        let met = home.root.join(MET_FROM_HOME);
        let file = met.join("local.jsonl");

        assert!(
            refusal_of(&home.keeper_with_an_unreadable_input(&["keep-cards"]))
                .starts_with("cannot read the standard input, so no card was kept: ")
        );

        fs::set_permissions(&met, Permissions::from_mode(UNWRITABLE_DIRECTORY_MODE)).unwrap();
        let unwritten = home.keep_cards(card_line(2, 2).as_bytes());
        fs::set_permissions(&met, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();
        assert_eq!(
            refusal_of(&unwritten),
            format!(
                "cannot write {}: Permission denied (os error 13)\n",
                file.display()
            )
        );
        assert_eq!(home.cards(), card_line(1, 1));

        fs::set_permissions(&file, Permissions::from_mode(UNREADABLE_FILE_MODE)).unwrap();
        for unread in [
            home.keeper(&["cards"]),
            home.keep_cards(card_line(2, 2).as_bytes()),
        ] {
            assert_eq!(
                refusal_of(&unread),
                format!(
                    "cannot read {}: Permission denied (os error 13)\n",
                    file.display()
                )
            );
        }
        fs::set_permissions(&file, Permissions::from_mode(PRIVATE_FILE_MODE)).unwrap();
        assert_eq!(home.cards(), card_line(1, 1));
    }

    #[test]
    fn refuses_to_keep_cards_where_the_data_directory_takes_none_wherever_the_cards_directory_is() {
        let home = Home::empty("cards-elsewhere").with_networks(&["local"]);
        let data = home.root.join(MET_FROM_HOME).parent().unwrap().to_owned();
        let elsewhere = home.root.join("cards-of-anna").display().to_string();
        let home = home.with_variable(CARDS_VARIABLE, &elsewhere);

        fs::set_permissions(&data, Permissions::from_mode(UNWRITABLE_DIRECTORY_MODE)).unwrap();
        let unmade = home.keep_cards(card_line(1, 1).as_bytes());
        fs::set_permissions(&data, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();

        assert_eq!(
            refusal_of(&unmade),
            format!(
                "cannot create {}: Permission denied (os error 13)\n",
                home.root.join(MET_FROM_HOME).display()
            )
        );
    }

    #[test]
    fn refuses_a_command_line_that_names_no_verb_without_showing_a_secret_in_it() {
        let home = Home::empty("command-line");

        for arguments in [
            &[LINE_WITH_A_SECRET][..],
            &["key", "anna", LINE_WITH_A_SECRET],
            &["keys"],
            &[],
        ] {
            let ended = home.keeper(arguments);

            assert_eq!(
                (ended.status.code(), ended.stdout.len()),
                (Some(NO_VERB_ASKED), 0)
            );
            assert!(told_by(&ended).contains("estafette-keeper"));
            assert_no_long_digits_in(&told_by(&ended));
        }
        assert_eq!(home.paths_with_modes(), []);
    }

    #[test]
    fn prints_the_version_it_shares_with_estafette() {
        const VERSION: &str = env!("CARGO_PKG_VERSION");
        let home = Home::empty("version");

        for (asked, name) in [
            (home.keeper(&["--version"]), "estafette-keeper"),
            (home.estafette(&["--version"]), "estafette"),
        ] {
            assert_eq!(printed_by(&asked).0, format!("{name} {VERSION}\n"));
        }
    }

    #[test]
    fn works_on_the_members_and_the_network_that_the_variable_names() {
        let home = Home::empty("verbs-which")
            .with_networks(&["local", "office"])
            .with_variable(NETWORK_VARIABLE, "office");
        let office = home.network_text("office");

        let made = printed_by(&home.keeper(&["new-key", "anna"]));

        assert_eq!(printed_by(&home.keeper(&["key", "anna"])), made);
        assert_eq!(printed_by(&home.keeper(&["members"])).0.lines().count(), 1);
        printed_by(&home.keep_network(office.0.as_bytes()));
        printed_by(&home.keep_cards(card_line(1, 1).as_bytes()));
        assert_eq!(home.cards(), card_line(1, 1));
        let home = home.with_variable(NETWORK_VARIABLE, "local");
        assert_eq!(home.cards(), "");
        refusal_of(&home.keeper(&["key", "anna"]));
        assert_eq!(
            printed_by(&home.keeper(&["members"])),
            Unshown(String::new())
        );
        refusal_of(&home.keep_network(office.0.as_bytes()));
    }

    #[test]
    fn tells_in_its_help_which_network_it_works_on_and_how_it_ends() {
        let help = printed_by(&Home::empty("help").keeper(&["--help"])).0;

        for told in [
            "Every verb works on the network that ESTAFETTE_NETWORK or the invitation in ESTAFETTE_INVITATION names, else on `local`, else on the only one here. Where none is here and none is named, `network`, `create` and `new-key` make `local`, `keep-network` writes it from its text, and the others work on what is kept of `local`.",
            "A network that ESTAFETTE_NETWORK alone names must be here: `doctor` tells where it is not, and every other verb is refused. One that an invitation names need be here for `network` and `keep-network` alone, and no verb makes it.",
            "Refused with nothing written: an invitation that cannot be read, one to another network than ESTAFETTE_NETWORK names, one to a network that has the name of another one here, and several networks here of which none is named.",
            "Ends with 0 and the answer on standard output, with 4 where a living session holds the key, with 3 where the verb is refused for another cause, as where `keep-network` or `keep-cards` cannot read its text, and with 1 where the answer cannot be written or the input breaks while a key is held; each but the first tells why in one sentence on standard error",
            "Ends with 2 where the command line names no verb as it should",
        ] {
            assert!(help.contains(told), "{help}");
        }
    }

    #[test]
    fn tells_in_the_help_of_keep_cards_which_lines_stay_and_which_it_passes_over() {
        let help = printed_by(&Home::empty("help-of-cards").keeper(&["keep-cards", "--help"])).0;

        for told in [
            "of two lines with one `key` the one with the later `heard_at` stays",
            "at the most 200 lines, those with the latest `heard_at`",
            "a line that is not a JSON object of at most 8192 bytes with a `key` of 64 hexadecimal digits and a whole number `heard_at` is passed over, and counted on standard error",
        ] {
            assert!(help.contains(told), "{help}");
        }
    }
}
