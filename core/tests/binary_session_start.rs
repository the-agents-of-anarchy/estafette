#[cfg(test)]
#[path = "common/asking_client.rs"]
mod asking_client;
#[cfg(test)]
#[path = "common/bounded_command.rs"]
mod bounded_command;
#[cfg(test)]
#[path = "common/close_standard_input.rs"]
mod close_standard_input;
#[cfg(test)]
#[path = "common/directory_modes.rs"]
mod directory_modes;
#[cfg(test)]
#[path = "common/files_of_a_home.rs"]
mod files_of_a_home;
#[cfg(test)]
#[path = "common/fresh_directory.rs"]
mod fresh_directory;
#[cfg(test)]
#[path = "common/fresh_root_for_a_socket.rs"]
mod fresh_root_for_a_socket;
#[cfg(test)]
#[path = "common/full_card.rs"]
mod full_card;
#[cfg(test)]
#[path = "common/inbox_socket.rs"]
mod inbox_socket;
#[cfg(test)]
#[path = "common/invitation_refusals.rs"]
mod invitation_refusals;
#[cfg(test)]
#[path = "common/join_again_once_put_right.rs"]
mod join_again_once_put_right;
#[cfg(test)]
#[path = "common/judged_once_at_the_start.rs"]
mod judged_once_at_the_start;
#[cfg(test)]
#[path = "common/key_lock_file.rs"]
mod key_lock_file;
#[cfg(test)]
#[path = "common/mcp_session.rs"]
mod mcp_session;
#[cfg(test)]
#[path = "common/member_options.rs"]
mod member_options;
#[cfg(test)]
#[path = "common/name_in_use.rs"]
mod name_in_use;
#[cfg(test)]
#[path = "common/no_key_handed.rs"]
mod no_key_handed;
#[cfg(test)]
#[path = "common/over_after_what_it_started.rs"]
mod over_after_what_it_started;
#[cfg(test)]
#[path = "common/port_for_one_test.rs"]
mod port_for_one_test;
#[cfg(test)]
#[path = "common/real_keeper.rs"]
mod real_keeper;
#[cfg(test)]
#[path = "common/remove_scratch.rs"]
mod remove_scratch;
#[cfg(test)]
#[path = "common/runtime_directory.rs"]
mod runtime_directory;
#[cfg(test)]
#[path = "common/runtime_directory_without_locks.rs"]
mod runtime_directory_without_locks;
#[cfg(test)]
#[path = "common/secret_told.rs"]
mod secret_told;
#[cfg(test)]
#[path = "common/seen_environments.rs"]
mod seen_environments;
#[cfg(test)]
#[path = "common/session_meeting.rs"]
mod session_meeting;
#[cfg(test)]
#[path = "common/started_program.rs"]
mod started_program;
#[path = "common/this_process_directory.rs"]
mod this_process_directory;

#[path = "common/tools_that_need_a_name.rs"]
mod tools_that_need_a_name;
#[cfg(test)]
#[path = "common/usual_line.rs"]
mod usual_line;
#[cfg(test)]
#[path = "common/variables_read_once.rs"]
mod variables_read_once;
#[cfg(test)]
#[path = "common/variables_with_another_rule.rs"]
mod variables_with_another_rule;

/// The start of a session that names no network, decisions 8 and 9 of spec/network-on-one-machine.md, through the shipped binary.
#[cfg(test)]
mod a_session_that_names_no_network {
    use std::fs::{self, File, Permissions};
    use std::net::{Ipv4Addr, UdpSocket};
    use std::os::unix::fs::PermissionsExt;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};

    use serde_json::{Value, json};

    use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
    use super::close_standard_input::close_standard_input;
    use super::directory_modes::UNWRITABLE_DIRECTORY_MODE;
    use super::files_of_a_home::{CARDS_OF_LOCAL_FROM_HOME, NETWORKS_FROM_HOME};
    use super::fresh_root_for_a_socket::fresh_root_for_a_socket;
    use super::full_card;
    use super::mcp_session::Session;
    use super::member_options::{CARD_OPTION, NAME_OPTION};
    use super::over_after_what_it_started::{RUNS_UNTIL_KILLED, assert_over_after_what_it_started};
    use super::port_for_one_test::port_for_one_test;
    use super::real_keeper::real_keeper;
    use super::remove_scratch::remove_scratch;
    use super::started_program::programs_of_a_home::ProgramsOfAHome;
    use super::usual_line::told_beside_the_usual_line;
    use super::variables_read_once::VARIABLES_READ_ONCE;
    use estafette::invite::render_host_line;
    use estafette::keeper::KEEPER_FLAG;
    use estafette::keys::{parse_secret_key, render_public_key};
    use estafette::wire::{HostAddr, Version, WirePublicKey, WireRelayUrl};
    use iroh::SecretKey;

    const BINARY: &str = env!("CARGO_BIN_EXE_estafette");
    const SCRATCH_PREFIX: &str = "es";
    const DEBUG: &str = "--debug";
    const NO_DEBUG: &str = "--no-debug";
    const FAILURE_CODE: i32 = 1;
    const USAGE_ERROR_CODE: i32 = 2;
    const LOCAL: &str = "local";
    /// What stands in a sentence in place of a word that may hold a secret.
    const NOT_SHOWN: &str = "<an argument which may hold a secret, not shown>";
    /// The variable that names to the keeper the network it works on.
    const NETWORK_VARIABLE: &str = estafette_trace::Variable::Network.name();
    /// An address of the documentation range, which nothing answers at.
    const ANNOUNCED_ADDRESS: &str = "203.0.113.7:4242";
    const PRIVATE_DIRECTORY_MODE: u32 = 0o700;
    /// The mode of a directory whose owner may neither list it nor reach anything in it, as nobody may in another user's.
    const CLOSED_DIRECTORY_MODE: u32 = 0o000;
    const LOOSE_DIRECTORY_MODE: u32 = 0o755;
    /// The mode of a file its owner may not read.
    const CLOSED_FILE_MODE: u32 = 0o000;

    #[cfg(target_os = "linux")]
    mod at_the_limit_of_threads;
    mod given_its_card_at_the_start;
    mod given_its_name_at_the_start;
    mod handed_an_invitation;
    mod handed_its_key;
    mod handed_its_key_and_its_card;
    mod handed_its_network_alone;
    mod on_a_disk_that_cannot_be_written;
    mod telling_a_client_whose_it_is;

    /// What a session is told of a name that no member kept has and none is near to.
    fn no_member_is_kept_as(name: &str) -> String {
        format!(
            "No member named `{name}` is kept. If {name} was a member before, tell your user, and do not join as {name}. If the name is new, call `join` again with `new: true`."
        )
    }

    /// The relay of a host that no process runs.
    const SILENT_RELAY: &str = "https://relay.estafette.invalid/";

    /// What the help of a command says of the network it works on.
    const WHICH_NETWORK: &str = "the network is the one that the invitation in `ESTAFETTE_INVITATION` names, else, with `--keeper`, the keeper's, who makes `local` where it keeps none";
    /// What the help of a command says of an invitation beside a keeper.
    const REFUSED_BESIDE_ANOTHER_NETWORK: &str = "beside `ESTAFETTE_INVITATION`, which says which network and is refused where `ESTAFETTE_NETWORK` names another, it adds the hosts";
    /// What a session and every command say where nobody handed them a network.
    const NO_NETWORK_HANDED_OVER: &str = "No network was handed to estafette. Set `ESTAFETTE_INVITATION`, or start it through your harness's estafette plugin.";

    /// What `join` says before the cause that keeps it from finding or making the member of the name.
    fn before_the_cause(name: &str) -> String {
        format!("No member named {name} can be found or made until a person mends this: ")
    }

    /// What a session that joined as anna answers a `join` under another name.
    fn told_to_go_on_as_anna() -> Value {
        json!({
            "code": "bad_request",
            "message": "This server has joined as anna and keeps that name until it ends. If that is your name, go on. If you have another, you need a server started for your own session, which your user can do."
        })
    }

    /// The address line of a host that no process runs.
    fn line_of_a_host_nobody_runs() -> String {
        render_host_line(&HostAddr {
            v: Version::CURRENT,
            id: WirePublicKey::from(SecretKey::generate().public()),
            relay: WireRelayUrl::try_from(SILENT_RELAY.to_owned()).unwrap(),
        })
        .unwrap()
    }

    /// The home of a person who may never have run estafette, with the variables beside it in the environment of every command there and the directories its user may not write in, removed when dropped.
    struct Home {
        root: PathBuf,
        variables: Vec<(&'static str, String)>,
        unwritable: Vec<PathBuf>,
        /// The programs that the test started here and holds.
        programs: ProgramsOfAHome,
    }

    impl Drop for Home {
        fn drop(&mut self) {
            for directory in &self.unwritable {
                drop(fs::set_permissions(
                    directory,
                    Permissions::from_mode(PRIVATE_DIRECTORY_MODE),
                ));
            }
            let none_left = self.programs.none_left();
            let removed = remove_scratch(&self.root);
            assert!(
                none_left.is_ok() || std::thread::panicking(),
                "{none_left:?}"
            );
            assert!(removed.is_ok() || std::thread::panicking(), "{removed:?}");
        }
    }

    #[test]
    fn harness_a_session_is_over_only_once_what_it_had_started_has_ended() {
        let home = Home::empty("leaves-one");
        let session = Session::start(
            &mut home.command_of(
                Path::new("/bin/sh"),
                &["-c", &format!("{RUNS_UNTIL_KILLED} & exec cat")],
            ),
            home.root.join("leaving.stderr"),
            &home.programs,
        );

        assert_over_after_what_it_started(session.child.id(), || drop(session));
    }

    #[test]
    fn harness_a_home_that_goes_before_a_session_started_in_it_fails_naming_that_session() {
        let home = Home::empty("goes-early");
        let session = Session::start(
            &mut home.command_of(Path::new("/bin/cat"), &[]),
            home.root.join("anna.stderr"),
            &home.programs,
        );

        let dropped = catch_unwind(AssertUnwindSafe(|| drop(home)));

        let failure = dropped.unwrap_err();
        let told = failure.downcast_ref::<String>().unwrap();
        assert!(told.contains("has ended: anna"), "{told}");
        drop(session);
    }

    /// The cause that the session tells its agent at a join as `unreachable`, before the sentence that says what ends it, and nobody on standard error.
    #[track_caller]
    fn cause_told_at_the_join_of(mut session: Session, what_ends_it: &str) -> String {
        session.shake_hands();
        let told = session.call("join", &json!({"name": "anna"}));
        assert_eq!(told["code"], json!("unreachable"), "{told}");
        assert_eq!(session.standard_error(), "");
        told["message"]
            .as_str()
            .unwrap()
            .strip_prefix("This session did not join: ")
            .and_then(|told| told.strip_suffix(&format!(". {what_ends_it}")))
            .unwrap_or_else(|| panic!("no cause that this ends, {what_ends_it}: {told}"))
            .to_owned()
    }

    impl Home {
        /// A home that holds nothing.
        fn empty(tag: &str) -> Self {
            let root = fresh_root_for_a_socket(&format!("{SCRATCH_PREFIX}-{tag}")).unwrap();
            Self {
                root,
                variables: Vec::new(),
                unwritable: Vec::new(),
                programs: ProgramsOfAHome::default(),
            }
        }

        /// This home with the directory, made where it is missing, that its user may not write in.
        fn with_unwritable(self, directory: PathBuf) -> Self {
            self.with_mode(directory, UNWRITABLE_DIRECTORY_MODE)
        }

        /// This home with the directory, made where it is missing, that its user may not enter.
        fn with_closed(self, directory: PathBuf) -> Self {
            self.with_mode(directory, CLOSED_DIRECTORY_MODE)
        }

        /// This home with the directory, made where it is missing, at a mode that keeps its user from writing in it.
        fn with_mode(mut self, directory: PathBuf, mode: u32) -> Self {
            fs::create_dir_all(&directory).unwrap();
            fs::set_permissions(&directory, Permissions::from_mode(mode)).unwrap();
            self.unwritable.push(directory);
            self
        }

        /// The program with this home and its variables as its whole environment.
        fn command_of(&self, program: &Path, arguments: &[&str]) -> Command {
            let mut command = Command::new(program);
            command
                .args(arguments)
                .env_clear()
                .env("HOME", &self.root)
                .env("XDG_RUNTIME_DIR", &self.root)
                .envs(self.variables.iter().map(|(name, value)| (name, value)));
            command
        }

        /// The binary with this home and its variables as its whole environment.
        fn command(&self, arguments: &[&str]) -> Command {
            self.command_of(Path::new(BINARY), arguments)
        }

        /// The output of the keeper of this home's files, run to its end on what a person types to it.
        fn keeper(&self, words: &[&str]) -> Output {
            self.command_of(&real_keeper(), words)
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap()
        }

        /// Has the keeper of this home's files do what a person types to it, and gives what it printed.
        #[track_caller]
        fn type_to_the_keeper(&self, words: &[&str]) -> String {
            let done = self.keeper(words);
            assert!(done.status.success(), "{done:?}");
            String::from_utf8(done.stdout).unwrap()
        }

        /// Has the keeper of this home's files make the member of the network, and gives its public key.
        #[track_caller]
        fn create_member(&self, network: &str, name: &str) -> String {
            let made = self
                .command_of(&real_keeper(), &["create", name])
                .env(NETWORK_VARIABLE, network)
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap();
            assert!(made.status.success(), "{made:?}");
            String::from_utf8(made.stdout)
                .unwrap()
                .trim_end()
                .to_owned()
        }

        /// The output of the binary run to its end.
        fn run(&self, arguments: &[&str]) -> Output {
            self.command(arguments)
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap()
        }

        /// The binary's command with the words beside the keeper of this home's files.
        fn command_beside_the_keeper(&self, command: &str, words: &[&str]) -> Command {
            let mut typed = self.command(&[command, KEEPER_FLAG]);
            typed.arg(real_keeper()).args(words);
            typed
        }

        /// The output of the binary's command beside the keeper of this home's files, run to its end.
        fn run_beside_the_keeper(&self, command: &str, words: &[&str]) -> Output {
            self.command_beside_the_keeper(command, words)
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap()
        }

        /// What the help of `mcp` tells of the option, whose words start it, on one line.
        fn told_in_the_help_of_mcp(&self, option: &str) -> String {
            let help = String::from_utf8(self.run(&["mcp", "--help"]).stdout).unwrap();
            let told: Vec<&str> = help
                .lines()
                .skip_while(|line| !line.contains(option))
                .take_while(|line| !line.is_empty())
                .collect();
            told.concat()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        }

        /// Makes the network and, in it, a card that carries the network's name, so a session that lists its cards tells which network it serves.
        fn create_network_told_by_its_card(&self, network: &str) {
            self.type_to_the_keeper(&["network", "create", network]);
            self.create_member(network, network);
        }

        /// Adds to the network a host that no process runs.
        fn add_host_nobody_runs(&self, network: &str) {
            self.type_to_the_keeper(&[
                "network",
                "add-host",
                network,
                &line_of_a_host_nobody_runs(),
            ]);
        }

        /// Every path under this home, in order.
        fn paths(&self) -> Vec<PathBuf> {
            let mut unread = vec![self.root.clone()];
            let mut paths = Vec::new();
            while let Some(directory) = unread.pop() {
                for entry in fs::read_dir(directory).unwrap() {
                    let entry = entry.unwrap();
                    if entry.file_type().unwrap().is_dir() {
                        unread.push(entry.path());
                    }
                    paths.push(entry.path());
                }
            }
            paths.sort();
            paths
        }

        /// The directory of the network files.
        fn networks_directory(&self) -> PathBuf {
            self.root.join(NETWORKS_FROM_HOME)
        }

        /// Every path beneath the configuration and the data of estafette, in order.
        fn paths_of_what_is_kept(&self) -> Vec<PathBuf> {
            let mut paths = self.paths();
            paths.retain(|path| {
                [".config", ".local"]
                    .iter()
                    .any(|kept| path.starts_with(self.root.join(kept)))
            });
            paths
        }

        /// The cause that a session of the arguments tells its agent at a join as `unreachable`, before the sentence that says what ends it, and nobody on standard error.
        #[track_caller]
        fn cause_told_at_a_join(&self, arguments: &[&str], what_ends_it: &str) -> String {
            let session = self.start_session("refused", arguments);
            cause_told_at_the_join_of(session, what_ends_it)
        }

        /// The cause that a session of the arguments beside the keeper of this home's files tells its agent at a join as `unreachable`, before the sentence that says what ends it, and nobody on standard error.
        #[track_caller]
        fn cause_told_at_a_join_beside_the_keeper(
            &self,
            arguments: &[&str],
            what_ends_it: &str,
        ) -> String {
            let session = self.start_session_beside_the_keeper("refused", arguments);
            cause_told_at_the_join_of(session, what_ends_it)
        }

        /// Starts a session beside the keeper of this home's files with the arguments, its standard error kept in a file under the label.
        fn start_session_beside_the_keeper(&self, label: &str, arguments: &[&str]) -> Session {
            Session::start(
                &mut self.command_beside_the_keeper("mcp", &[&[NO_DEBUG], arguments].concat()),
                self.root.join(format!("{label}.stderr")),
                &self.programs,
            )
        }

        /// Starts a session without a keeper with the arguments, its standard error kept in a file under the label.
        fn start_session(&self, label: &str, arguments: &[&str]) -> Session {
            Session::start(
                self.command(&["mcp", NO_DEBUG]).args(arguments),
                self.root.join(format!("{label}.stderr")),
                &self.programs,
            )
        }
    }

    impl Session {
        /// Completes the MCP handshake and joins under the handle, whose card it makes.
        fn take_part_as(&mut self, handle: &str) {
            self.shake_hands();
            self.take_a_new_card_as(handle);
        }
    }

    /// Whether the tool's answer is none of a failure, which alone holds a code.
    fn call_succeeded(answer: &Value) -> bool {
        answer.get("code").is_none()
    }
    #[test]
    fn is_told_at_its_join_that_no_network_was_handed_over_though_one_is_kept_here_the_program_keeps_no_identity_file_point_2()
     {
        let home = Home::empty("nothing-handed");
        home.create_network_told_by_its_card(LOCAL);
        let kept = home.paths_of_what_is_kept();
        let mut session = home.start_session("session", &[]);
        session.shake_hands();

        let told = session.call("join", &json!({"name": LOCAL}));

        assert_eq!(
            told,
            json!({
                "code": "no_network",
                "message": format!("{NO_NETWORK_HANDED_OVER} {VARIABLES_READ_ONCE}")
            })
        );
        assert_eq!(session.standard_error(), "");
        assert_eq!(home.paths_of_what_is_kept(), kept);
    }

    #[test]
    fn ends_every_command_that_a_person_types_where_no_network_was_handed_over_though_one_is_kept_here_the_program_keeps_no_identity_file_point_2()
     {
        let home = Home::empty("typed-nothing-handed");
        home.create_network_told_by_its_card(LOCAL);
        let kept = home.paths_of_what_is_kept();

        for typed in [
            &["show-peers", NO_DEBUG][..],
            &["tail", NO_DEBUG],
            &["test-send", LOCAL, "hello", NO_DEBUG],
        ] {
            let refused = home.run(typed);

            assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
            assert_eq!(refused.stdout, b"", "{typed:?}");
            let told = String::from_utf8(refused.stderr).unwrap();
            assert!(
                told.starts_with(NO_NETWORK_HANDED_OVER),
                "{typed:?}: {told}"
            );
        }
        let (code, report) = home.diagnosed();
        assert_eq!(code, Some(FAILED_CHECK_CODE), "{report}");
        assert!(
            report.starts_with(&format!("network\tfail\t{NO_NETWORK_HANDED_OVER}")),
            "{report}"
        );
        assert_eq!(report.lines().count(), 1, "{report}");
        assert_eq!(home.paths_of_what_is_kept(), kept);
    }

    /// The exit code of a doctor that found a failed check.
    const FAILED_CHECK_CODE: i32 = 3;

    impl Home {
        /// What the doctor printed with what this home's variables hand it, with its exit code.
        fn diagnosed(&self) -> (Option<i32>, String) {
            let diagnosed = self.run(&["doctor", NO_DEBUG]);
            assert_eq!(String::from_utf8(diagnosed.stderr).unwrap(), "");
            (
                diagnosed.status.code(),
                String::from_utf8(diagnosed.stdout).unwrap(),
            )
        }

        /// What the doctor printed beside the keeper of this home's files, with its exit code.
        fn diagnosed_beside_the_keeper(&self) -> (Option<i32>, String) {
            let diagnosed = self.run_beside_the_keeper("doctor", &[NO_DEBUG]);
            assert_eq!(String::from_utf8(diagnosed.stderr).unwrap(), "");
            (
                diagnosed.status.code(),
                String::from_utf8(diagnosed.stdout).unwrap(),
            )
        }
    }

    #[test]
    fn reads_in_the_help_of_each_command_which_network_it_gets_the_program_keeps_no_identity_file_point_2()
     {
        let home = Home::empty("help");

        for (command, usage) in [
            ("mcp", "[OPTIONS]"),
            ("doctor", "[OPTIONS]"),
            ("show-peers", "[OPTIONS]"),
            ("tail", "[OPTIONS]"),
            ("test-send", "[OPTIONS] <NAME> <BODY>"),
        ] {
            let help = String::from_utf8(home.run(&[command, "--help"]).stdout).unwrap();
            let words = help.split_whitespace().collect::<Vec<_>>().join(" ");

            assert!(
                words.contains(&format!("Usage: estafette {command} {usage} Options:"))
                    || words.contains(&format!("Usage: estafette {command} {usage} Arguments:")),
                "{command}: {help}"
            );
            assert!(words.contains(WHICH_NETWORK), "{command}: {help}");
            assert!(
                words.contains(REFUSED_BESIDE_ANOTHER_NETWORK),
                "{command}: {help}"
            );
        }
    }

    #[test]
    fn joins_with_new_under_a_name_whose_card_the_command_then_lists_five_tools_decision_8() {
        let home = Home::empty("join-new");
        let mut session = home.start_session_beside_the_keeper("session", &[]);

        session.take_part_as("ana");

        let listed = home.type_to_the_keeper(&["list"]);
        let fields: Vec<_> = listed.trim_end().split('\t').collect();
        assert_eq!(
            (fields.first(), fields.len()),
            (Some(&"ana"), 2),
            "{listed}"
        );
        assert_eq!(listed.lines().count(), 1, "{listed}");
    }

    #[test]
    fn whose_card_file_has_a_public_part_that_holds_nothing_is_seen_by_another_member_spec_3_5() {
        let home = Home::empty("public-nothing");
        let mut ben = home.start_session_beside_the_keeper("ben", &[]);
        ben.take_part_as("ben");
        home.create_member(LOCAL, "ana");
        let card_file = home.root.join(CARDS_OF_LOCAL_FROM_HOME).join("ana.yaml");
        let own = fs::read_to_string(&card_file).unwrap();
        fs::write(&card_file, format!("{own}public:\n")).unwrap();

        let mut ana = home.start_session_beside_the_keeper("ana", &[]);
        ana.shake_hands();
        ana.join_as("ana");

        ben.wait_until_here("ana");
    }

    /// The one line the command that failed wrote to standard error first, with no line end.
    fn first_line_told(refused: &Output) -> String {
        assert!(!refused.status.success(), "{refused:?}");
        String::from_utf8_lossy(&refused.stderr)
            .lines()
            .next()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn is_refused_a_name_whose_card_stands_with_new_and_one_in_use_without_it_five_tools_decision_8()
     {
        let home = Home::empty("refused-card");
        let mut first = home.start_session_beside_the_keeper("first", &[]);
        first.take_part_as("ana");
        let mut second = home.start_session_beside_the_keeper("second", &[]);
        second.shake_hands();

        let anew = second.call("join", &json!({"name": "ana", "new": true}));
        let held = second.call("join", &json!({"name": "ana"}));

        assert_eq!(
            anew,
            json!({
                "code": "card_not_created",
                "message": "A member named ana is kept already. If that is you, call `join` without `new`; if not, choose another name."
            })
        );
        assert_eq!(held["code"], json!("name_in_use"), "{held}");
    }

    #[test]
    fn is_refused_a_name_outside_the_grammar_in_the_words_of_the_command_five_tools_decision_8() {
        let home = Home::empty("refused-name");
        let mut session = home.start_session_beside_the_keeper("session", &[]);
        session.shake_hands();

        for name in ["Mine", "../up", ""] {
            let refused = session.call("join", &json!({"name": name, "new": true}));

            let told = first_line_told(&home.keeper(&["create", name]))
                .replace("error: ", "")
                .replace("<NAME>", "name");
            assert_eq!(refused, json!({"code": "bad_request", "message": told}));
        }
    }

    #[test]
    fn is_refused_a_new_name_in_the_words_of_the_command_and_told_what_to_do_when_its_directory_cannot_be_made_decision_10()
     {
        let mut home = Home::empty("blocked-card");
        let mut session = home.start_session_beside_the_keeper("session", &[]);
        session.shake_hands();
        let cards = home.root.join(".local/share/estafette/cards");
        fs::write(&cards, "a file where the cards directory belongs").unwrap();

        let refused = session.call("join", &json!({"name": "ana", "new": true}));

        let told = first_line_told(&home.keeper(&["create", "ana"]));
        assert_eq!(
            told,
            format!(
                "{}cannot create {}: File exists (os error 17); give the cards another directory through ESTAFETTE_CARDS_DIR. A server that is running already has to be started again for it.",
                before_the_cause("ana"),
                cards.join(LOCAL).display()
            )
        );
        assert_eq!(
            refused,
            json!({"code": "card_not_created", "message": told})
        );
        let elsewhere = home.root.join("elsewhere").to_str().unwrap().to_owned();
        home.variables.push(("ESTAFETTE_CARDS_DIR", elsewhere));
        home.start_session_beside_the_keeper("after", &[])
            .take_part_as("ana");
    }
    #[test]
    fn joins_with_new_by_a_card_that_a_kill_left_as_a_key_alone_session_handed_decision_19() {
        let home = Home::empty("half-made-card");
        home.create_network_told_by_its_card(LOCAL);
        let cards = home.root.join(CARDS_OF_LOCAL_FROM_HOME);
        let key = cards.join("ana.key");
        fs::rename(cards.join("local.key"), &key).unwrap();
        let left = fs::read(&key).unwrap();
        let mut session = home.start_session_beside_the_keeper("session", &[]);
        session.shake_hands();
        let sent_to_make_one = session.call("join", &json!({"name": "ana"}));
        assert_eq!(sent_to_make_one["code"], json!("name_unknown"));

        session.take_a_new_card_as("ana");

        assert!(fs::read(&key).unwrap() == left, "the key was replaced");
    }

    #[test]
    fn that_starts_together_with_another_on_an_empty_home_meets_it_and_each_delivers_the_other_a_message_network_on_one_machine_decisions_3_and_10()
     {
        let home = Home::empty("first-minute");
        let mut ana = home.start_session_beside_the_keeper("ana", &[]);
        let mut ben = home.start_session_beside_the_keeper("ben", &[]);

        std::thread::scope(|together| {
            for (session, handle) in [(&mut ana, "ana"), (&mut ben, "ben")] {
                together.spawn(move || session.take_part_as(handle));
            }
        });

        ana.wait_until_here("ben");
        ben.wait_until_here("ana");
        ana.delivers_to(&mut ben, "ben");
        ben.delivers_to(&mut ana, "ana");
    }

    #[test]
    fn whose_card_was_left_as_a_key_alone_is_found_by_a_running_one_the_registry_no_longer_lists_network_on_one_machine_decision_3_beside_session_handed_decision_19()
     {
        let home = Home::empty("unlisted-runner");
        let mut ana = home.start_session_beside_the_keeper("ana", &[]);
        ana.take_part_as("ana");
        home.create_member(LOCAL, "ben");
        let cards = home.root.join(CARDS_OF_LOCAL_FROM_HOME);
        for card in ["ana.yaml", "ben.yaml"] {
            fs::remove_file(cards.join(card)).unwrap();
        }
        let key_left = fs::read(cards.join("ben.key")).unwrap();
        let mut ben = home.start_session_beside_the_keeper("ben", &[]);

        ben.take_part_as("ben");

        assert!(!cards.join("ana.yaml").exists());
        ana.wait_until_here("ben");
        ben.wait_until_here("ana");
        ana.delivers_to(&mut ben, "ben");
        ben.delivers_to(&mut ana, "ana");
        assert!(
            fs::read(cards.join("ben.key")).unwrap() == key_left,
            "the key was replaced"
        );
    }

    #[test]
    fn given_a_port_and_an_address_to_announce_in_a_network_with_a_host_answers_and_binds_that_port_member_wishes_decisions_6_and_9()
     {
        let home = Home::empty("chosen-port");
        home.create_network_told_by_its_card("garden");
        home.add_host_nobody_runs("garden");
        let port = port_for_one_test();
        let _held_by_this_process = UdpSocket::bind((Ipv4Addr::LOCALHOST, port.get())).unwrap();
        let mut session = home.start_session_beside_the_keeper(
            "session",
            &[
                "--udp-port",
                &port.to_string(),
                "--announce",
                ANNOUNCED_ADDRESS,
            ],
        );
        session.shake_hands();

        let refused = session.call("join", &json!({"name": "garden"}));

        assert_eq!(
            refused["message"],
            json!(format!(
                "This session did not join its network: another process holds UDP port {port}. If your own session on it just ended, call `join` again, without `new`, in 10 seconds. Else do not end that process yourself: tell your user, who can end it or start this server with another `--udp-port`."
            ))
        );
    }

    #[test]
    fn given_a_port_in_a_network_without_a_host_joins_in_the_same_server_once_the_network_has_one_network_on_one_machine_decision_6()
     {
        let home = Home::empty("port-then-host");
        home.create_network_told_by_its_card(LOCAL);
        let mut session = home.start_session_beside_the_keeper(
            "session",
            &["--udp-port", &port_for_one_test().to_string()],
        );
        session.shake_hands();

        let refused = session.call("join", &json!({"name": LOCAL}));
        home.add_host_nobody_runs(LOCAL);

        assert_eq!(refused["code"], json!("unreachable"), "{refused}");
        session.join_as(LOCAL);
    }

    #[test]
    fn joins_with_new_by_a_card_whose_key_no_other_machine_has_decision_10() {
        let public_keys = ["first-key", "second-key"].map(|tag| {
            let home = Home::empty(tag);
            let mut session = home.start_session_beside_the_keeper("session", &[]);
            session.take_part_as("ana");
            home.type_to_the_keeper(&["list"])
        });

        let [first, second] = public_keys;
        assert_ne!(first, second);
    }

    /// How many numbers a message counts up to so that its line takes several reads of standard input, of 8192 bytes at the most.
    const NUMBERS_OF_A_LONG_MESSAGE: u32 = 5_000;

    #[test]
    fn spec_3_10_sends_a_message_whole_whose_line_is_longer_than_one_read_of_standard_input() {
        let home = Home::empty("long-line");
        let mut anna = home.start_session_beside_the_keeper("anna", &[]);
        let mut ben = home.start_session_beside_the_keeper("ben", &[]);
        anna.take_part_as("anna");
        ben.take_part_as("ben");
        anna.wait_until_here("ben");
        let numbers: Vec<String> = (0..NUMBERS_OF_A_LONG_MESSAGE)
            .map(|number| number.to_string())
            .collect();
        let counted = numbers.join(" ");

        let sent = anna.call("send", &json!({"to": "ben", "message": counted}));

        assert_eq!(sent["delivered"], json!(true), "{sent}");
        ben.wait_until_received(&counted);
    }
}
