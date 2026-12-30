#[cfg(test)]
#[path = "common/bounded_command.rs"]
mod bounded_command;
#[cfg(test)]
#[path = "common/clock_moved_by_pauses.rs"]
mod clock_moved_by_pauses;
#[cfg(test)]
#[path = "common/files_under_a_root.rs"]
mod files_under_a_root;
#[cfg(test)]
#[path = "common/fresh_directory.rs"]
mod fresh_directory;
#[cfg(test)]
#[path = "common/real_keeper.rs"]
mod real_keeper;
#[path = "common/this_process_directory.rs"]
mod this_process_directory;
#[cfg(test)]
use estafette::clock::BlockingClock;

#[cfg(test)]
mod network_commands {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::fs;
    use std::io::{self, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::rc::Rc;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant, UNIX_EPOCH};

    use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};

    use super::clock_moved_by_pauses::{ClockMovedByPauses, SPEC_COMMAND_WAIT};
    use super::files_under_a_root::{
        beside_the_keeper, binary, create_network, type_to_the_keeper,
    };
    use clap::Parser;
    use data_encoding::HEXLOWER;
    use estafette::cli::cards::CardRegistryReader;
    use estafette::cli::network::{
        MachineAtHand, NetworkCommand, NetworkCommandError, NetworkFilesystem,
        create_network_unless_another_session_does, directories_of_typed, network_of_this_machine,
        run_typed,
    };
    use estafette::clock::BlockingClock;
    use estafette::config::{
        COMMAND_LOCK_WAIT, Host, HostOrigin, NetworkConfig, OwnNetworkText, StandingNetworkFiles,
        UnixMillis,
    };
    use estafette::crypto::{KEY_LEN, NetworkSecret};
    use estafette::dirs::FileTextReader;
    use estafette::dirs::{
        CardsDirectoryOverride, Directories, DirectoryFilesystem, OperatingSystemFilesystem,
    };
    use estafette::invite::{parse_invitation, render_host_line, render_invitation};
    use estafette::keys::{parse_secret_key, render_public_key};
    use estafette::program::{Program, ToldByAProgram};
    use estafette::wire::{self, HostAddr, Invitation, Version, WireRelayUrl};
    use estafette_private_entry::write_new_file_atomically;
    use estafette_trace::Variable;
    use iroh::SecretKey;

    const OWNER_ONLY_FILE_MODE: u32 = 0o600;
    const NETWORK: &str = "home-lab";
    /// The byte that the random source of a machine gives.
    const RANDOM_BYTE: u8 = 5;
    /// What the clock of a machine reads.
    const CLOCK_READS_SECONDS: u64 = 1_700_000_000;

    struct Machine {
        root: PathBuf,
    }

    impl Machine {
        fn fresh(test_name: &str) -> Self {
            let root = crate::this_process_directory::fresh_directory_of_this_process_in(
                &std::env::temp_dir(),
                &format!("estafette-cli-network-{test_name}"),
            )
            .unwrap();
            Self { root }
        }

        /// The binary with the arguments and this machine's environment alone.
        fn command(&self, arguments: &[&str]) -> Command {
            let mut command = binary(&self.root);
            command.args(arguments).env("HOME", &self.root);
            command
        }

        fn run(&self, arguments: &[&str]) -> Output {
            self.command(arguments)
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap()
        }

        /// Has the keeper of this machine's files do what a person types to it, requiring success, and returns what it printed.
        #[track_caller]
        fn type_to_the_keeper(&self, words: &[&str]) -> String {
            type_to_the_keeper(&self.root, words)
        }

        fn networks_directory(&self) -> PathBuf {
            self.root.join("config/estafette/networks")
        }

        fn config_file(&self, network: &str) -> PathBuf {
            self.networks_directory().join(format!("{network}.toml"))
        }

        fn owner_key_file(&self, network: &str) -> PathBuf {
            self.networks_directory()
                .join(format!("{network}.owner.key"))
        }
    }

    fn host_address(seed: u8, relay: &str) -> HostAddr {
        HostAddr {
            v: Version::CURRENT,
            id: wire::WirePublicKey::from(SecretKey::from_bytes(&[seed; 32]).public()),
            relay: WireRelayUrl::try_from(relay.to_owned()).unwrap(),
        }
    }

    fn host_line(host: &HostAddr) -> String {
        render_host_line(host).unwrap()
    }

    #[cfg(feature = "relay")]
    fn stdout_of(output: &Output) -> String {
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        String::from_utf8(output.stdout.clone()).unwrap()
    }

    const SETUP_LINE_PREFIX: &str = "estafette-host-setup-1:";
    const PREPARED_DOMAIN: &str = "relay.example";
    const PREPARED_RELAY: &str = "https://relay.example/";

    const ARGUMENT_NOT_SHOWN: &str = "<an argument which may hold a secret, not shown>";
    const LINE_PART_SEARCHED_FOR: usize = 12;

    struct PreparedLine {
        machine: Machine,
        line: String,
        invitation: String,
    }

    impl PreparedLine {
        fn on_a_fresh_machine(test_name: &str) -> Self {
            let machine = Machine::fresh(test_name);
            create_network(&machine.root, NETWORK);
            let printed =
                machine.type_to_the_keeper(&["network", "prepare-host", NETWORK, PREPARED_DOMAIN]);
            let invitation = machine.type_to_the_keeper(&["network", "show-invitation", NETWORK]);
            Self {
                machine,
                line: printed.trim_end().to_owned(),
                invitation: invitation.trim_end().to_owned(),
            }
        }

        fn hexadecimal(&self) -> &str {
            self.line.strip_prefix(SETUP_LINE_PREFIX).unwrap()
        }

        fn standard_error_of_the_refusal(&self, arguments: &[&str]) -> String {
            let refused = self.machine.run(arguments);
            assert_eq!(refused.status.code(), Some(2), "{arguments:?}");
            assert_eq!(String::from_utf8(refused.stdout).unwrap(), "");
            let standard_error = String::from_utf8(refused.stderr).unwrap();
            let invited = self.invitation.strip_prefix("estafette-invite-1:").unwrap();
            for secret in [self.hexadecimal(), invited] {
                assert!(
                    secret
                        .as_bytes()
                        .windows(LINE_PART_SEARCHED_FOR)
                        .all(|part| !standard_error.contains(std::str::from_utf8(part).unwrap())),
                    "{arguments:?}: {standard_error}"
                );
            }
            assert!(
                standard_error.contains(ARGUMENT_NOT_SHOWN),
                "{arguments:?}: {standard_error}"
            );
            standard_error
        }
    }

    #[test]
    fn host_from_one_line_decision_3_the_line_given_to_run_prepared_host_as_an_argument_is_not_printed()
     {
        let prepared = PreparedLine::on_a_fresh_machine("line-to-run-prepared-host");

        prepared.standard_error_of_the_refusal(&["run-prepared-host", &prepared.line]);
    }

    #[test]
    fn host_from_one_line_decision_3_the_line_given_to_mcp_as_an_argument_is_not_printed() {
        let prepared = PreparedLine::on_a_fresh_machine("line-to-mcp");

        prepared.standard_error_of_the_refusal(&["mcp", &prepared.line]);
    }

    #[test]
    fn host_from_one_line_decision_3_an_argument_is_hidden_from_twelve_hexadecimal_digits_in_a_row_on()
     {
        let machine = Machine::fresh("twelve-digits");
        for (digits, is_hidden) in [("0123456789a", false), ("0123456789ab", true)] {
            let refused = machine.run(&["mcp", &format!("no name {digits}")]);

            assert_eq!(refused.status.code(), Some(2), "{refused:?}");
            let told = String::from_utf8(refused.stderr).unwrap();
            assert_eq!(told.contains(ARGUMENT_NOT_SHOWN), is_hidden, "{told}");
            assert_eq!(told.contains(digits), !is_hidden, "{told}");
        }
    }

    #[test]
    fn host_from_one_line_decision_3_a_command_that_is_right_is_not_refused_for_a_word_in_it() {
        let prepared = PreparedLine::on_a_fresh_machine("line-in-a-body");

        let typed = beside_the_keeper("test-send", &["nobody", &prepared.line]);
        let sent = prepared
            .machine
            .run(&typed.iter().map(String::as_str).collect::<Vec<_>>());

        assert_eq!(sent.status.code(), Some(1), "{sent:?}");
    }

    #[derive(clap::Parser)]
    struct ParsedNetworkCommand {
        #[command(subcommand)]
        command: NetworkCommand,
    }

    struct Unwritable;

    impl io::Write for Unwritable {
        fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
            Err(io::Error::other(RESULT_REFUSAL))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct ReplacesOnce {
        filesystem: OperatingSystemFilesystem,
        replaced: Cell<bool>,
    }

    impl DirectoryFilesystem for ReplacesOnce {
        fn create_private_directory(&self, path: &Path) -> io::Result<()> {
            self.filesystem.create_private_directory(path)
        }

        fn user_id(&self) -> u32 {
            self.filesystem.user_id()
        }

        fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
            self.filesystem.whole_path(path)
        }
    }

    impl FileTextReader for ReplacesOnce {
        fn read_text(&self, path: &Path) -> io::Result<String> {
            self.filesystem.read_text(path)
        }

        fn path_exists(&self, path: &Path) -> io::Result<bool> {
            self.filesystem.path_exists(path)
        }
    }

    impl StandingNetworkFiles for ReplacesOnce {
        type Lock = fs::File;

        fn lock_clock(&self) -> &dyn BlockingClock {
            self.filesystem.lock_clock()
        }

        fn try_lock_network_file(&self, config_file: &Path) -> io::Result<Option<fs::File>> {
            self.filesystem.try_lock_network_file(config_file)
        }

        fn replace_file(
            &self,
            path: &Path,
            replacement: &OwnNetworkText,
            locked: &fs::File,
        ) -> io::Result<bool> {
            if self.replaced.replace(true) {
                return Err(io::Error::other(REPLACE_REFUSAL));
            }
            self.filesystem.replace_file(path, replacement, locked)
        }
    }

    impl NetworkFilesystem for ReplacesOnce {
        fn create_new_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()> {
            self.filesystem.create_new_owner_only_file(path, contents)
        }

        fn remove_file(&self, path: &Path) -> io::Result<()> {
            self.filesystem.remove_file(path)
        }
    }

    const RESULT_REFUSAL: &str = "the result is refused";
    const REPLACE_REFUSAL: &str = "the second replace is refused";

    #[test]
    fn host_from_one_line_decision_1_a_host_that_cannot_be_taken_out_again_is_named_with_the_file_that_keeps_it()
     {
        let machine = Machine::fresh("prepare-host-stranded");
        create_network(&machine.root, NETWORK);
        let filesystem = ReplacesOnce {
            filesystem: OperatingSystemFilesystem::of_this_process().unwrap(),
            replaced: Cell::new(false),
        };
        let command = ParsedNetworkCommand::try_parse_from([
            "network",
            "prepare-host",
            NETWORK,
            PREPARED_DOMAIN,
        ])
        .unwrap()
        .command;

        let refusal = run_in(
            &machine,
            &command,
            &filesystem,
            RANDOM_BYTE,
            CLOCK_READS_SECONDS,
            &mut Unwritable,
        )
        .unwrap_err();

        let config_file = machine.config_file(NETWORK);
        assert_eq!(
            refusal.told_by(Program::Estafette).to_string(),
            format!(
                "cannot write the setup line: {RESULT_REFUSAL}; the host with the relay {PREPARED_RELAY} still stands in {}, its key lost, because the file could not be rewritten: {}: {REPLACE_REFUSAL}; remove its entry from the file",
                config_file.display(),
                config_file.display()
            )
        );
    }

    const TEMPORARY_REMOVAL_REFUSAL: &str = "the removal was refused by the test";

    struct OwnerKeyNameTakenAndTemporaryUnremovable {
        filesystem: OperatingSystemFilesystem,
    }

    impl DirectoryFilesystem for OwnerKeyNameTakenAndTemporaryUnremovable {
        fn create_private_directory(&self, path: &Path) -> io::Result<()> {
            self.filesystem.create_private_directory(path)
        }

        fn user_id(&self) -> u32 {
            self.filesystem.user_id()
        }

        fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
            self.filesystem.whole_path(path)
        }
    }

    impl FileTextReader for OwnerKeyNameTakenAndTemporaryUnremovable {
        fn read_text(&self, path: &Path) -> io::Result<String> {
            self.filesystem.read_text(path)
        }

        fn path_exists(&self, path: &Path) -> io::Result<bool> {
            self.filesystem.path_exists(path)
        }
    }

    impl StandingNetworkFiles for OwnerKeyNameTakenAndTemporaryUnremovable {
        type Lock = fs::File;

        fn lock_clock(&self) -> &dyn BlockingClock {
            self.filesystem.lock_clock()
        }

        fn try_lock_network_file(&self, config_file: &Path) -> io::Result<Option<fs::File>> {
            self.filesystem.try_lock_network_file(config_file)
        }

        fn replace_file(
            &self,
            path: &Path,
            replacement: &OwnNetworkText,
            locked: &fs::File,
        ) -> io::Result<bool> {
            self.filesystem.replace_file(path, replacement, locked)
        }
    }

    impl NetworkFilesystem for OwnerKeyNameTakenAndTemporaryUnremovable {
        fn create_new_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()> {
            fs::write(path, "")?;
            write_new_file_atomically(path, contents, OWNER_ONLY_FILE_MODE, |_temporary| {
                Err(io::Error::other(TEMPORARY_REMOVAL_REFUSAL))
            })
        }

        fn remove_file(&self, path: &Path) -> io::Result<()> {
            self.filesystem.remove_file(path)
        }
    }

    const FIRST_TEMPORARY_FILE_EXTENSION: &str = "0.tmp";

    /// What a command that would make or join a network says when one of that name is on the machine.
    fn existing_network_refusal(machine: &Machine, network: &str) -> String {
        format!(
            "network {network} is here already and was left unchanged. Use it, or end its sessions, and its host if one runs here, and move {network}.toml, and {network}.owner.key if it is there, out of `{}`. Keep the owner key: without it that network never gets another host",
            machine.networks_directory().display()
        )
    }

    /// What a create says when only the owner key of a network of that name is on the machine.
    fn lone_owner_key_refusal(machine: &Machine, network: &str) -> String {
        format!(
            "network {network} has no file here, only its owner key, which was left unchanged. Put {network}.toml back beside it in `{}`, or move {network}.owner.key out of there and run this again. Keep the key: without it that network never gets another host",
            machine.networks_directory().display()
        )
    }

    /// Spec 3.13: a create whose owner key name is taken and whose temporary file cannot be removed refuses as an existing network and names the temporary file left behind.
    #[test]
    fn spec_3_13_create_network_names_the_temporary_file_it_left_behind_when_the_owner_key_name_is_taken()
     {
        let machine = Machine::fresh("create-owner-key-taken");
        let filesystem = OwnerKeyNameTakenAndTemporaryUnremovable {
            filesystem: OperatingSystemFilesystem::of_this_process().unwrap(),
        };
        let temporary = machine
            .owner_key_file(NETWORK)
            .with_added_extension(FIRST_TEMPORARY_FILE_EXTENSION);

        let refusal = run_in(
            &machine,
            &NetworkCommand::Create {
                network: NETWORK.parse().unwrap(),
            },
            &filesystem,
            RANDOM_BYTE,
            CLOCK_READS_SECONDS,
            &mut Vec::new(),
        )
        .unwrap_err();

        assert_eq!(
            refusal.told_by(Program::Estafette).to_string(),
            format!(
                "{}; {} was left behind: {TEMPORARY_REMOVAL_REFUSAL}",
                lone_owner_key_refusal(&machine, NETWORK),
                temporary.display()
            )
        );
    }

    struct ConfigWriteBlockedAfterOwnerKey {
        config_file: PathBuf,
        filesystem: OperatingSystemFilesystem,
    }

    impl DirectoryFilesystem for ConfigWriteBlockedAfterOwnerKey {
        fn create_private_directory(&self, path: &Path) -> io::Result<()> {
            self.filesystem.create_private_directory(path)
        }

        fn user_id(&self) -> u32 {
            self.filesystem.user_id()
        }

        fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
            self.filesystem.whole_path(path)
        }
    }

    impl FileTextReader for ConfigWriteBlockedAfterOwnerKey {
        fn read_text(&self, path: &Path) -> io::Result<String> {
            self.filesystem.read_text(path)
        }

        fn path_exists(&self, path: &Path) -> io::Result<bool> {
            self.filesystem.path_exists(path)
        }
    }

    impl StandingNetworkFiles for ConfigWriteBlockedAfterOwnerKey {
        type Lock = fs::File;

        fn lock_clock(&self) -> &dyn BlockingClock {
            self.filesystem.lock_clock()
        }

        fn try_lock_network_file(&self, config_file: &Path) -> io::Result<Option<fs::File>> {
            self.filesystem.try_lock_network_file(config_file)
        }

        fn replace_file(
            &self,
            path: &Path,
            replacement: &OwnNetworkText,
            locked: &fs::File,
        ) -> io::Result<bool> {
            self.filesystem.replace_file(path, replacement, locked)
        }
    }

    impl NetworkFilesystem for ConfigWriteBlockedAfterOwnerKey {
        fn create_new_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()> {
            self.filesystem.create_new_owner_only_file(path, contents)?;
            fs::create_dir(&self.config_file)
        }

        fn remove_file(&self, path: &Path) -> io::Result<()> {
            self.filesystem.remove_file(path)
        }
    }

    /// The environment that names the directories of the machine.
    fn environment_of(machine: &Machine) -> impl Fn(Variable) -> Option<OsString> {
        let root = machine.root.clone();
        move |variable| match variable.name() {
            "XDG_CONFIG_HOME" => Some(root.join("config").into_os_string()),
            "XDG_DATA_HOME" => Some(root.join("data").into_os_string()),
            "XDG_RUNTIME_DIR" => Some(root.join("runtime").into_os_string()),
            _ => None,
        }
    }

    /// Runs the command as it is typed to estafette on the machine, whose random source gives the one byte and whose clock reads so many seconds.
    fn run_in(
        machine: &Machine,
        command: &NetworkCommand,
        filesystem: &impl NetworkFilesystem,
        random_byte: u8,
        clock_reads_seconds: u64,
        result: &mut impl Write,
    ) -> Result<(), NetworkCommandError> {
        run_typed(
            command,
            Program::Estafette,
            environment_of(machine),
            MachineAtHand {
                directories: &directories_of_typed(environment_of(machine), filesystem)?,
                filesystem,
                fill_from_secure_source: |bytes: &mut [u8; KEY_LEN]| bytes.fill(random_byte),
                now: UNIX_EPOCH
                    .checked_add(Duration::from_secs(clock_reads_seconds))
                    .unwrap(),
            },
            result,
            &mut Vec::new(),
        )
    }

    fn directories_of(machine: &Machine) -> Directories {
        Directories::establish(
            environment_of(machine),
            &OperatingSystemFilesystem::of_this_process().unwrap(),
            CardsDirectoryOverride::Offered(None),
        )
        .unwrap()
    }

    fn create_network_through(machine: &Machine, filesystem: &impl NetworkFilesystem) -> bool {
        run_in(
            machine,
            &NetworkCommand::Create {
                network: NETWORK.parse().unwrap(),
            },
            filesystem,
            RANDOM_BYTE,
            CLOCK_READS_SECONDS,
            &mut Vec::new(),
        )
        .is_ok()
    }

    struct ExistenceTestMissesTheFile {
        filesystem: OperatingSystemFilesystem,
    }

    impl DirectoryFilesystem for ExistenceTestMissesTheFile {
        fn create_private_directory(&self, path: &Path) -> io::Result<()> {
            self.filesystem.create_private_directory(path)
        }

        fn user_id(&self) -> u32 {
            self.filesystem.user_id()
        }

        fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
            self.filesystem.whole_path(path)
        }
    }

    impl FileTextReader for ExistenceTestMissesTheFile {
        fn read_text(&self, path: &Path) -> io::Result<String> {
            self.filesystem.read_text(path)
        }

        fn path_exists(&self, _path: &Path) -> io::Result<bool> {
            Ok(false)
        }
    }

    impl StandingNetworkFiles for ExistenceTestMissesTheFile {
        type Lock = fs::File;

        fn lock_clock(&self) -> &dyn BlockingClock {
            self.filesystem.lock_clock()
        }

        fn try_lock_network_file(&self, config_file: &Path) -> io::Result<Option<fs::File>> {
            self.filesystem.try_lock_network_file(config_file)
        }

        fn replace_file(
            &self,
            path: &Path,
            replacement: &OwnNetworkText,
            locked: &fs::File,
        ) -> io::Result<bool> {
            self.filesystem.replace_file(path, replacement, locked)
        }
    }

    impl NetworkFilesystem for ExistenceTestMissesTheFile {
        fn create_new_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()> {
            self.filesystem.create_new_owner_only_file(path, contents)
        }

        fn remove_file(&self, path: &Path) -> io::Result<()> {
            self.filesystem.remove_file(path)
        }
    }

    /// Spec 3.13: join refuses a network already configured here, also when the configuration appears between its existence test and its write.
    #[test]
    fn spec_3_13_a_join_whose_configuration_appeared_after_the_existence_test_keeps_that_configuration()
     {
        let invitation = invitation_to(NETWORK, "join-race-owner");
        let member_machine = Machine::fresh("join-race-member");
        create_network(&member_machine.root, NETWORK);
        let config_before = fs::read_to_string(member_machine.config_file(NETWORK)).unwrap();

        let joined = run_in(
            &member_machine,
            &NetworkCommand::Join {
                invitation: parse_invitation(&invitation).unwrap(),
            },
            &ExistenceTestMissesTheFile {
                filesystem: OperatingSystemFilesystem::of_this_process().unwrap(),
            },
            RANDOM_BYTE,
            CLOCK_READS_SECONDS,
            &mut Vec::new(),
        );

        assert!(joined.is_err());
        assert_eq!(
            fs::read_to_string(member_machine.config_file(NETWORK)).unwrap(),
            config_before
        );
    }

    const OLD_RELAY: &str = "https://old-relay.example/";
    const NEW_RELAY: &str = "https://new-relay.example/";
    const MOVED_HOST_SEED: u8 = 7;
    const OTHER_HOST_SEED: u8 = 8;
    const HEARD_TS_SECONDS: u64 = 1_700_000_000;
    const HEARD_AT_MILLIS: u64 = 1_700_000_000_000;
    const ADDED_AT_SECONDS: u64 = 1_700_000_100;

    /// A machine whose network file holds the configured host at the old relay, last heard with the `ts`.
    fn machine_holding_the_host_at_the_old_relay(test_name: &str, ts: Option<u64>) -> Machine {
        machine_holding_the_host(test_name, OLD_RELAY, ts, HostOrigin::Configured)
    }

    /// A machine whose network file holds the moved host as given.
    fn machine_holding_the_host(
        test_name: &str,
        relay: &str,
        ts: Option<u64>,
        origin: HostOrigin,
    ) -> Machine {
        let machine = Machine::fresh(test_name);
        assert!(create_network_through(
            &machine,
            &OperatingSystemFilesystem::of_this_process().unwrap()
        ));
        let config_file = machine.config_file(NETWORK);
        let mut config = NetworkConfig::load(&config_file).unwrap();
        config.hosts.push(Host {
            id: host_address(MOVED_HOST_SEED, OLD_RELAY).id,
            relay: relay.to_owned(),
            ts,
            origin,
        });
        config
            .rewrite(
                &OperatingSystemFilesystem::of_this_process().unwrap(),
                &config_file,
                HEARD_TS_SECONDS,
                COMMAND_LOCK_WAIT,
            )
            .unwrap();
        machine
    }

    /// A `ts` a host with a fast clock announced, ahead of the clock the host is added at.
    const TS_AHEAD_OF_THE_ADD_SECONDS: u64 = ADDED_AT_SECONDS + 200;

    #[test]
    fn host_behind_a_proxy_decision_8_a_session_holding_the_ts_the_file_held_does_not_write_the_old_relay_back()
     {
        for (case, heard, stamped) in [
            ("never-heard", None, ADDED_AT_SECONDS),
            ("heard-before", Some(HEARD_TS_SECONDS), ADDED_AT_SECONDS),
            (
                "heard-ahead",
                Some(TS_AHEAD_OF_THE_ADD_SECONDS),
                TS_AHEAD_OF_THE_ADD_SECONDS + 1,
            ),
        ] {
            let machine = machine_holding_the_host_at_the_old_relay(case, heard);
            let config_file = machine.config_file(NETWORK);
            let held_by_a_session = NetworkConfig::load(&config_file).unwrap();

            run_in(
                &machine,
                &NetworkCommand::AddHost {
                    network: NETWORK.parse().unwrap(),
                    host_line: host_address(MOVED_HOST_SEED, NEW_RELAY),
                },
                &OperatingSystemFilesystem::of_this_process().unwrap(),
                RANDOM_BYTE,
                ADDED_AT_SECONDS,
                &mut Vec::new(),
            )
            .unwrap();
            held_by_a_session
                .rewrite(
                    &OperatingSystemFilesystem::of_this_process().unwrap(),
                    &config_file,
                    ADDED_AT_SECONDS,
                    COMMAND_LOCK_WAIT,
                )
                .unwrap();

            let hosts = NetworkConfig::load(&config_file).unwrap().hosts;
            assert_eq!(hosts[0].relay, NEW_RELAY, "{case}");
            assert_eq!(hosts[0].ts, Some(stamped), "{case}");
        }
    }

    #[test]
    fn host_behind_a_proxy_decision_8_add_host_moves_a_host_learned_from_its_records_and_makes_it_configured()
     {
        let machine = machine_holding_the_host(
            "add-host-learned",
            OLD_RELAY,
            Some(HEARD_TS_SECONDS),
            HostOrigin::Learned {
                heard: UnixMillis(HEARD_AT_MILLIS),
            },
        );

        run_in(
            &machine,
            &NetworkCommand::AddHost {
                network: NETWORK.parse().unwrap(),
                host_line: host_address(MOVED_HOST_SEED, NEW_RELAY),
            },
            &OperatingSystemFilesystem::of_this_process().unwrap(),
            RANDOM_BYTE,
            ADDED_AT_SECONDS,
            &mut Vec::new(),
        )
        .unwrap();

        let hosts = NetworkConfig::load(&machine.config_file(NETWORK))
            .unwrap()
            .hosts;
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].relay, NEW_RELAY);
        assert_eq!(hosts[0].ts, Some(ADDED_AT_SECONDS));
        assert_eq!(hosts[0].origin, HostOrigin::Configured);
    }

    #[cfg(feature = "relay")]
    #[test]
    fn host_behind_a_proxy_decision_10_the_help_of_run_infrastructure_names_the_certify_command_as_typed()
     {
        let machine = Machine::fresh("run-infrastructure-help");

        let output = machine.run(&["run-infrastructure", "--help"]);

        let help = stdout_of(&output);
        assert!(
            help.contains("`estafette-keeper network certify <network> '<host address line>'`"),
            "{help}"
        );
    }

    #[test]
    fn spec_3_13_a_create_network_whose_configuration_cannot_be_written_leaves_no_owner_key() {
        let machine = Machine::fresh("create-config-unwritable");
        let blocked = ConfigWriteBlockedAfterOwnerKey {
            config_file: machine.config_file(NETWORK),
            filesystem: OperatingSystemFilesystem::of_this_process().unwrap(),
        };

        let created = create_network_through(&machine, &blocked);

        assert!(!created);
        fs::remove_dir(machine.config_file(NETWORK)).unwrap();
        assert!(!machine.owner_key_file(NETWORK).exists());
        assert!(create_network_through(
            &machine,
            &OperatingSystemFilesystem::of_this_process().unwrap()
        ));
    }

    fn invitation_to(network: &str, test_name: &str) -> String {
        let machine = Machine::fresh(test_name);
        let host = host_address(7, "https://relay-one.example/");
        create_network(&machine.root, network);
        machine.type_to_the_keeper(&["network", "add-host", network, &host_line(&host)]);
        machine
            .type_to_the_keeper(&["network", "show-invitation", network])
            .trim_end()
            .to_owned()
    }

    /// The network a session makes on a machine that has none.
    const LOCAL: &str = "local";

    /// The filesystem of a create beside which a session starts the moment its owner key is written.
    struct SessionStartsOnceTheOwnerKeyIsWritten<'machine> {
        machine: &'machine Machine,
        filesystem: OperatingSystemFilesystem,
    }

    impl DirectoryFilesystem for SessionStartsOnceTheOwnerKeyIsWritten<'_> {
        fn create_private_directory(&self, path: &Path) -> io::Result<()> {
            self.filesystem.create_private_directory(path)
        }

        fn user_id(&self) -> u32 {
            self.filesystem.user_id()
        }

        fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
            self.filesystem.whole_path(path)
        }
    }

    impl FileTextReader for SessionStartsOnceTheOwnerKeyIsWritten<'_> {
        fn read_text(&self, path: &Path) -> io::Result<String> {
            self.filesystem.read_text(path)
        }

        fn path_exists(&self, path: &Path) -> io::Result<bool> {
            self.filesystem.path_exists(path)
        }
    }

    impl StandingNetworkFiles for SessionStartsOnceTheOwnerKeyIsWritten<'_> {
        type Lock = fs::File;

        fn lock_clock(&self) -> &dyn BlockingClock {
            self.filesystem.lock_clock()
        }

        fn try_lock_network_file(&self, config_file: &Path) -> io::Result<Option<fs::File>> {
            self.filesystem.try_lock_network_file(config_file)
        }

        fn replace_file(
            &self,
            path: &Path,
            replacement: &OwnNetworkText,
            locked: &fs::File,
        ) -> io::Result<bool> {
            self.filesystem.replace_file(path, replacement, locked)
        }
    }

    impl NetworkFilesystem for SessionStartsOnceTheOwnerKeyIsWritten<'_> {
        fn create_new_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()> {
            self.filesystem.create_new_owner_only_file(path, contents)?;
            if path == self.machine.owner_key_file(LOCAL) {
                let directories = directories_of(self.machine);
                network_made_by_a_session(&directories, &self.filesystem)
                    .map_err(io::Error::other)?;
            }
            Ok(())
        }

        fn remove_file(&self, path: &Path) -> io::Result<()> {
            self.filesystem.remove_file(path)
        }
    }

    #[test]
    fn network_on_one_machine_decision_9_a_create_whose_network_a_session_made_meanwhile_leaves_its_secret_and_its_owner_key()
     {
        let machine = Machine::fresh("create-beside-session");
        let filesystem = SessionStartsOnceTheOwnerKeyIsWritten {
            machine: &machine,
            filesystem: OperatingSystemFilesystem::of_this_process().unwrap(),
        };

        let refusal = run_in(
            &machine,
            &NetworkCommand::Create {
                network: LOCAL.parse().unwrap(),
            },
            &filesystem,
            RANDOM_BYTE,
            CLOCK_READS_SECONDS,
            &mut Vec::new(),
        )
        .unwrap_err();

        assert_eq!(
            refusal.told_by(Program::Estafette).to_string(),
            existing_network_refusal(&machine, LOCAL)
        );
        let config = NetworkConfig::load(&machine.config_file(LOCAL)).unwrap();
        assert!(
            config.secret == HEXLOWER.encode(&[SESSION_FILL; 32]),
            "the network's secret is not the one the session made"
        );
        let owner_key =
            parse_secret_key(&fs::read_to_string(machine.owner_key_file(LOCAL)).unwrap()).unwrap();
        assert_eq!(config.owner, render_public_key(&owner_key.public()));
    }

    /// How long an actor may take from one file step to the next.
    const NEXT_STEP_WITHIN: Duration = Duration::from_secs(10);
    /// How the line of a network's file that names its owner begins.
    const OWNER_LINE_START: &str = "owner = \"";
    /// The byte the session's keys and secrets are filled with.
    const SESSION_FILL: u8 = 9;
    /// The byte the create's keys and secrets are filled with.
    const CREATE_FILL: u8 = 5;

    /// The byte of the seed of the owner who invites.
    const INVITER_SEED: u8 = 3;

    /// The files of a machine, held in memory.
    #[derive(Default)]
    struct Files(Mutex<BTreeMap<PathBuf, String>>);

    impl Files {
        /// The text of the file, none when there is no file.
        fn text(&self, path: &Path) -> Option<String> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(path)
                .cloned()
        }

        /// Writes the file whole, over whatever is there.
        fn put(&self, path: &Path, contents: &str) {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(path.to_owned(), contents.to_owned());
        }
    }

    /// Where an actor stands: before its next file step, or at its end.
    #[derive(Clone, Copy)]
    enum Standing {
        BeforeAStep,
        Ended,
    }

    /// One actor's view of the files, taking each step on a file only when told to.
    struct TurnTaking<'files> {
        files: &'files Files,
        unwritable: Option<PathBuf>,
        standing: Sender<Standing>,
        turn: Mutex<Receiver<()>>,
    }

    impl TurnTaking<'_> {
        /// Says that a step is next and waits to be told to take it.
        fn wait_for_the_turn(&self) {
            self.standing.send(Standing::BeforeAStep).unwrap();
            self.turn
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .recv_timeout(NEXT_STEP_WITHIN)
                .expect("no turn was given");
        }
    }

    impl DirectoryFilesystem for TurnTaking<'_> {
        fn create_private_directory(&self, _path: &Path) -> io::Result<()> {
            Ok(())
        }

        fn user_id(&self) -> u32 {
            0
        }

        fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
            Ok(path.to_path_buf())
        }
    }

    impl FileTextReader for TurnTaking<'_> {
        fn read_text(&self, path: &Path) -> io::Result<String> {
            self.wait_for_the_turn();
            self.files
                .text(path)
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }

        fn path_exists(&self, path: &Path) -> io::Result<bool> {
            self.wait_for_the_turn();
            Ok(self.files.text(path).is_some())
        }
    }

    impl CardRegistryReader for TurnTaking<'_> {
        fn read_directory(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
            self.wait_for_the_turn();
            let files = self.files.0.lock().unwrap_or_else(PoisonError::into_inner);
            Ok(files
                .keys()
                .filter(|file| file.parent() == Some(path))
                .cloned()
                .collect())
        }
    }

    impl StandingNetworkFiles for TurnTaking<'_> {
        type Lock = ();

        fn lock_clock(&self) -> &dyn BlockingClock {
            &NoWait
        }

        fn try_lock_network_file(&self, _config_file: &Path) -> io::Result<Option<()>> {
            Ok(Some(()))
        }

        fn replace_file(
            &self,
            path: &Path,
            replacement: &OwnNetworkText,
            _locked: &(),
        ) -> io::Result<bool> {
            self.wait_for_the_turn();
            self.files.put(path, replacement.as_str());
            Ok(true)
        }
    }

    impl NetworkFilesystem for TurnTaking<'_> {
        fn create_new_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()> {
            self.wait_for_the_turn();
            if self.unwritable.as_deref() == Some(path) {
                return Err(io::ErrorKind::StorageFull.into());
            }
            if self.files.text(path).is_some() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            self.files.put(path, contents);
            Ok(())
        }

        fn remove_file(&self, path: &Path) -> io::Result<()> {
            self.wait_for_the_turn();
            self.files
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(path)
                .map(drop)
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }
    }

    /// What one of the two actors does with its view of the files.
    type Act<'act> = &'act (dyn Fn(&TurnTaking<'_>) + Sync);

    /// Which actor took a step, and whether the other one could have.
    #[derive(Clone, Copy)]
    struct Choice {
        actor: usize,
        other_could: bool,
    }

    /// Runs the two actors on the files, giving the turns the script names and then the first actor that can take one.
    fn play(
        files: &Files,
        actors: [(Act<'_>, Option<PathBuf>); 2],
        script: &[usize],
    ) -> Vec<Choice> {
        std::thread::scope(|scope| {
            let mut stages = actors.map(|(act, unwritable)| {
                let (standing, stands) = channel();
                let (give_turn, turn) = channel();
                scope.spawn(move || {
                    let view = TurnTaking {
                        files,
                        unwritable,
                        standing,
                        turn: Mutex::new(turn),
                    };
                    act(&view);
                    view.standing.send(Standing::Ended).unwrap();
                });
                let first = stands
                    .recv_timeout(NEXT_STEP_WITHIN)
                    .expect("no first step");
                (give_turn, stands, first)
            });
            let mut choices = Vec::new();
            loop {
                let can = stages
                    .each_ref()
                    .map(|(_, _, standing)| matches!(standing, Standing::BeforeAStep));
                let actor = match (can, script.get(choices.len())) {
                    ([false, false], _) => return choices,
                    (_, Some(&scripted)) => scripted,
                    ([first, _], None) => usize::from(!first),
                };
                choices.push(Choice {
                    actor,
                    other_could: can == [true, true],
                });
                let (give_turn, stands, standing) = &mut stages[actor];
                give_turn.send(()).unwrap();
                *standing = stands.recv_timeout(NEXT_STEP_WITHIN).expect("no next step");
            }
        })
    }

    /// Plays every order of the two actors' file steps, each on files made anew, and hands what each order leaves to the check.
    fn in_every_order(
        fresh_files: impl Fn() -> Files,
        actors: &[(Act<'_>, Option<PathBuf>); 2],
        check: impl Fn(&Files, &[usize]),
    ) {
        let mut script = Vec::new();
        loop {
            let files = fresh_files();
            let choices = play(&files, actors.clone(), &script);
            let order: Vec<usize> = choices.iter().map(|choice| choice.actor).collect();
            check(&files, &order);
            let Some(last_open) = choices
                .iter()
                .rposition(|choice| choice.actor == 0 && choice.other_could)
            else {
                return;
            };
            script = order[..last_open].to_vec();
            script.push(1);
        }
    }

    /// The public key, as a network's file names an owner, of the owner key file's text.
    fn owner_named_by(owner_key_text: &str) -> String {
        render_public_key(&parse_secret_key(owner_key_text).unwrap().public())
    }

    /// The owner the network's file among the files names, none when there is no file.
    fn owner_in_the_file(files: &Files, path: &Path) -> Option<String> {
        let text = files.text(path)?;
        let owner = text
            .lines()
            .find_map(|line| line.strip_prefix(OWNER_LINE_START))
            .and_then(|rest| rest.strip_suffix('"'));
        Some(owner.unwrap_or_default().to_owned())
    }

    /// Makes the network of a session that names none where the machine has none, giving the words it is refused in.
    fn network_made_by_a_session(
        directories: &Directories,
        filesystem: &(impl NetworkFilesystem + CardRegistryReader),
    ) -> Result<(), String> {
        let standing = network_of_this_machine(directories, filesystem)
            .map_err(|refusal| refusal.told_by(Program::Estafette).to_string())?;
        if standing.is_some() {
            return Ok(());
        }
        create_network_unless_another_session_does(
            &estafette::handle::Handle::local_network(),
            directories,
            filesystem,
            |bytes| bytes.fill(SESSION_FILL),
        )
        .map_err(|refusal| refusal.told_by(Program::Estafette).to_string())
    }

    /// Has a session that names no network start, whatever comes of it.
    fn start_session_on(directories: &Directories, filesystem: &TurnTaking<'_>) {
        drop(network_made_by_a_session(directories, filesystem));
    }

    #[test]
    fn network_on_one_machine_decision_9_a_session_that_cannot_write_the_networks_file_is_refused_and_leaves_the_owner_key_to_the_next()
     {
        let machine = Machine::fresh("session-config-unwritable");
        let directories = directories_of(&machine);
        let network: estafette::handle::Handle = LOCAL.parse().unwrap();
        let config_file = directories.network_config_file(&network);
        let files = Files::default();
        let made = Mutex::new(Ok(()));

        play(
            &files,
            [
                (
                    &|filesystem| {
                        *made.lock().unwrap() = network_made_by_a_session(&directories, filesystem);
                    },
                    Some(config_file.clone()),
                ),
                (&|_filesystem| {}, None),
            ],
            &[],
        );

        assert_eq!(
            made.into_inner().unwrap(),
            Err(format!(
                "{}: {}",
                config_file.display(),
                io::Error::from(io::ErrorKind::StorageFull)
            ))
        );
        assert_eq!(files.text(&config_file), None);
        assert!(files.text(&directories.owner_key_file(&network)).is_some());
    }

    #[test]
    fn spec_3_13_a_network_command_is_refused_on_a_clock_before_the_unix_epoch_and_writes_nothing()
    {
        let machine = Machine::fresh("clock-before-the-epoch");
        let environment = |variable: Variable| {
            matches!(variable.name(), "HOME" | "XDG_RUNTIME_DIR")
                .then(|| machine.root.clone().into())
        };

        let filesystem = &OperatingSystemFilesystem::of_this_process().unwrap();
        let refusal = run_typed(
            &NetworkCommand::Create {
                network: NETWORK.parse().unwrap(),
            },
            Program::Estafette,
            environment,
            MachineAtHand {
                directories: &directories_of_typed(environment, filesystem).unwrap(),
                filesystem,
                fill_from_secure_source: |bytes: &mut [u8; KEY_LEN]| bytes.fill(RANDOM_BYTE),
                now: UNIX_EPOCH - Duration::from_secs(1),
            },
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .unwrap_err();

        assert!(
            refusal
                .told_by(Program::Estafette)
                .to_string()
                .starts_with("the system clock reads")
        );
        assert_eq!(u8::from(refusal.exit_status()), 1);
        assert!(!machine.root.join(".config/estafette/networks").exists());
    }

    /// Runs one network command as a person does.
    fn run_on(command: &NetworkCommand, machine: &Machine, filesystem: &TurnTaking<'_>) {
        drop(run_in(
            machine,
            command,
            filesystem,
            CREATE_FILL,
            CLOCK_READS_SECONDS,
            &mut Vec::new(),
        ));
    }

    #[test]
    fn network_on_one_machine_decision_8_no_order_of_a_failing_create_and_a_starting_session_parts_the_network_file_from_its_owner_key()
     {
        let machine = Machine::fresh("failing-create-orders");
        let directories = directories_of(&machine);
        let network: estafette::handle::Handle = LOCAL.parse().unwrap();
        let config_file = directories.network_config_file(&network);
        let owner_key_file = directories.owner_key_file(&network);
        let create = NetworkCommand::Create { network };

        in_every_order(
            Files::default,
            &[
                (
                    &|filesystem| run_on(&create, &machine, filesystem),
                    Some(config_file.clone()),
                ),
                (
                    &|filesystem| start_session_on(&directories, filesystem),
                    None,
                ),
            ],
            |files, order| {
                let named = owner_in_the_file(files, &config_file);
                let held = files
                    .text(&owner_key_file)
                    .map(|text| owner_named_by(&text));
                assert_eq!(held, named, "steps in the order {order:?}");
            },
        );
    }

    /// The command that joins the network `local` of another owner.
    fn join_local_of_another() -> NetworkCommand {
        let owner = SecretKey::from_bytes(&[INVITER_SEED; 32]).public();
        let text = render_invitation(&Invitation {
            v: Version::CURRENT,
            network: LOCAL.to_owned(),
            secret: NetworkSecret::from_bytes([INVITER_SEED; 32]),
            owner: owner.into(),
            hosts: vec![host_address(7, "https://relay-one.example/")],
        })
        .unwrap();
        NetworkCommand::Join {
            invitation: parse_invitation(&text).unwrap(),
        }
    }

    #[test]
    fn network_on_one_machine_decision_8_a_session_beside_a_join_of_local_leaves_an_owner_key_only_for_its_own_network()
     {
        let machine = Machine::fresh("join-orders");
        let directories = directories_of(&machine);
        let network: estafette::handle::Handle = LOCAL.parse().unwrap();
        let config_file = directories.network_config_file(&network);
        let owner_key_file = directories.owner_key_file(&network);
        let join = join_local_of_another();
        let inviter = render_public_key(&SecretKey::from_bytes(&[INVITER_SEED; 32]).public());

        in_every_order(
            Files::default,
            &[
                (&|filesystem| run_on(&join, &machine, filesystem), None),
                (
                    &|filesystem| start_session_on(&directories, filesystem),
                    None,
                ),
            ],
            |files, order| {
                let named = owner_in_the_file(files, &config_file).unwrap();
                let held = files
                    .text(&owner_key_file)
                    .map(|text| owner_named_by(&text));
                let own = Some(named).filter(|owner| *owner != inviter);
                assert_eq!(held, own, "steps in the order {order:?}");
            },
        );
    }

    #[test]
    fn network_on_one_machine_decision_8_a_session_beside_a_join_of_local_never_removes_an_owner_key_it_found()
     {
        let machine = Machine::fresh("join-orders-left-key");
        let directories = directories_of(&machine);
        let network: estafette::handle::Handle = LOCAL.parse().unwrap();
        let owner_key_file = directories.owner_key_file(&network);
        let left_key = format!("{}\n", HEXLOWER.encode(&[CREATE_FILL; 32]));
        let join = join_local_of_another();

        in_every_order(
            || {
                let files = Files::default();
                files.put(&owner_key_file, &left_key);
                files
            },
            &[
                (&|filesystem| run_on(&join, &machine, filesystem), None),
                (
                    &|filesystem| start_session_on(&directories, filesystem),
                    None,
                ),
            ],
            |files, order| {
                assert!(
                    files.text(&owner_key_file).as_ref() == Some(&left_key),
                    "steps in the order {order:?}"
                );
            },
        );
    }

    /// The clock of a disk whose files nobody holds, so that nothing waits on it.
    struct NoWait;

    impl BlockingClock for NoWait {
        fn now(&self) -> Instant {
            Instant::now()
        }

        fn pause(&self, _span: Duration) {
            panic!("a wait for a file that nobody holds");
        }
    }

    /// The real disk, which lets the test act as the lock of a network's file is taken and before such a file is replaced, may stand by on the test's clock, and notes of each write over such a file whether its lock was held.
    struct WatchedDisk<'a> {
        filesystem: OperatingSystemFilesystem,
        lock: Rc<()>,
        as_the_lock_is_taken: &'a dyn Fn(&Path),
        before_each_replace: &'a dyn Fn(&Path),
        clock: Option<&'a dyn BlockingClock>,
        writes_under_lock: RefCell<Vec<bool>>,
    }

    impl<'a> WatchedDisk<'a> {
        /// The disk that does the given act each time the lock of a network's file is taken.
        fn acting(as_the_lock_is_taken: &'a dyn Fn(&Path)) -> Self {
            Self {
                filesystem: OperatingSystemFilesystem::of_this_process().unwrap(),
                lock: Rc::new(()),
                as_the_lock_is_taken,
                before_each_replace: &|_config_file| {},
                clock: None,
                writes_under_lock: RefCell::default(),
            }
        }
    }

    impl DirectoryFilesystem for WatchedDisk<'_> {
        fn create_private_directory(&self, path: &Path) -> io::Result<()> {
            self.filesystem.create_private_directory(path)
        }

        fn user_id(&self) -> u32 {
            self.filesystem.user_id()
        }

        fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
            self.filesystem.whole_path(path)
        }
    }

    impl FileTextReader for WatchedDisk<'_> {
        fn read_text(&self, path: &Path) -> io::Result<String> {
            self.filesystem.read_text(path)
        }

        fn path_exists(&self, path: &Path) -> io::Result<bool> {
            self.filesystem.path_exists(path)
        }
    }

    impl CardRegistryReader for WatchedDisk<'_> {
        fn read_directory(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
            self.filesystem.read_directory(path)
        }
    }

    impl StandingNetworkFiles for WatchedDisk<'_> {
        type Lock = (Rc<()>, fs::File);

        fn lock_clock(&self) -> &dyn BlockingClock {
            self.clock.unwrap_or_else(|| self.filesystem.lock_clock())
        }

        fn try_lock_network_file(
            &self,
            config_file: &Path,
        ) -> io::Result<Option<(Rc<()>, fs::File)>> {
            (self.as_the_lock_is_taken)(config_file);
            let locked = self.filesystem.try_lock_network_file(config_file)?;
            Ok(locked.map(|locked| (Rc::clone(&self.lock), locked)))
        }

        fn replace_file(
            &self,
            path: &Path,
            replacement: &OwnNetworkText,
            (_, locked): &(Rc<()>, fs::File),
        ) -> io::Result<bool> {
            self.writes_under_lock
                .borrow_mut()
                .push(Rc::strong_count(&self.lock) > 1);
            (self.before_each_replace)(path);
            self.filesystem.replace_file(path, replacement, locked)
        }
    }

    impl NetworkFilesystem for WatchedDisk<'_> {
        fn create_new_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()> {
            self.filesystem.create_new_owner_only_file(path, contents)
        }

        fn remove_file(&self, path: &Path) -> io::Result<()> {
            self.filesystem.remove_file(path)
        }
    }

    /// Runs one network command on the machine through the disk, returning what it printed, or why it failed.
    fn run_typed_through(
        machine: &Machine,
        disk: &impl NetworkFilesystem,
        arguments: &[&str],
        result: &mut impl io::Write,
    ) -> Result<(), String> {
        let command = ParsedNetworkCommand::try_parse_from([&["network"], arguments].concat())
            .map_err(|refusal| refusal.to_string())?
            .command;
        run_in(machine, &command, disk, 5, ADDED_AT_SECONDS, result)
            .map_err(|refusal| refusal.told_by(Program::Estafette).to_string())
    }

    /// The line a command printed on the machine through the disk.
    #[track_caller]
    fn line_of(machine: &Machine, disk: &impl NetworkFilesystem, arguments: &[&str]) -> String {
        let mut printed = Vec::new();
        run_typed_through(machine, disk, arguments, &mut printed).unwrap();
        String::from_utf8(printed).unwrap().trim_end().to_owned()
    }

    #[test]
    fn spec_3_3_every_write_over_a_networks_file_is_made_under_its_lock_and_no_making_of_one_asks_for_it()
     {
        let disk = WatchedDisk::acting(&|config_file| {
            assert!(
                config_file.exists(),
                "a lock was asked for a file yet to be made"
            );
        });
        let made = Machine::fresh("locked-made");
        let moved_host = host_line(&host_address(MOVED_HOST_SEED, OLD_RELAY));
        line_of(&made, &disk, &["create", NETWORK]);
        line_of(&made, &disk, &["add-host", NETWORK, &moved_host]);
        line_of(&made, &disk, &["prepare-host", NETWORK, PREPARED_DOMAIN]);
        run_typed_through(
            &made,
            &disk,
            &["prepare-host", NETWORK, "another.example"],
            &mut Unwritable,
        )
        .unwrap_err();

        assert_eq!(
            *disk.writes_under_lock.borrow(),
            [true; 4],
            "add-host, prepare-host, and a prepare-host taken back"
        );
    }

    #[test]
    fn spec_3_3_a_network_that_takes_the_files_place_before_the_write_is_left_as_it_stands() {
        let machine = Machine::fresh("replaced-before-the-write");
        create_network(&machine.root, NETWORK);
        let config_file = machine.config_file(NETWORK);
        let mut other = NetworkConfig::load(&config_file).unwrap();
        let own = other.validated_text(&config_file).unwrap();
        other.secret = "7".repeat(other.secret.len());
        let of_the_other = other.validated_text(&config_file).unwrap();
        let replace = |path: &Path| fs::write(path, &of_the_other).unwrap();
        let disk = WatchedDisk::acting(&replace);
        let refused = format!(
            "{}: the file is of another network now",
            config_file.display()
        );

        for arguments in [
            vec![
                "add-host".to_owned(),
                NETWORK.to_owned(),
                host_line(&host_address(MOVED_HOST_SEED, OLD_RELAY)),
            ],
            vec![
                "prepare-host".to_owned(),
                NETWORK.to_owned(),
                PREPARED_DOMAIN.to_owned(),
            ],
        ] {
            fs::write(&config_file, &own).unwrap();
            let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();

            let refusal =
                run_typed_through(&machine, &disk, &arguments, &mut Vec::new()).unwrap_err();

            assert_eq!(refusal, refused, "{arguments:?}");
            assert!(
                fs::read_to_string(&config_file).unwrap() == of_the_other,
                "{arguments:?}"
            );
        }
    }

    /// The text of the machine's network file, and the same text naming the host too.
    fn own_text_and_with_host(machine: &Machine, host: &HostAddr) -> (String, String) {
        let config_file = machine.config_file(NETWORK);
        let mut config = NetworkConfig::load(&config_file).unwrap();
        let own = config.validated_text(&config_file).unwrap();
        config.hosts.push(Host {
            id: host.id,
            relay: host.relay.as_str().to_owned(),
            ts: None,
            origin: HostOrigin::Configured,
        });
        (own, config.validated_text(&config_file).unwrap())
    }

    /// Writes the text to a new file that takes the path, as a writer that renames does.
    fn put_a_new_file(path: &Path, text: &str) {
        let beside = path.with_extension("new");
        fs::write(&beside, text).unwrap();
        fs::rename(beside, path).unwrap();
    }

    #[test]
    fn spec_3_3_a_file_that_takes_the_place_right_before_the_rename_is_left_and_the_command_begins_anew()
     {
        let machine = Machine::fresh("replaced-before-the-rename");
        create_network(&machine.root, NETWORK);
        let config_file = machine.config_file(NETWORK);
        let added = host_line(&host_address(MOVED_HOST_SEED, OLD_RELAY));
        let (own, with_another_host) =
            own_text_and_with_host(&machine, &host_address(OTHER_HOST_SEED, NEW_RELAY));
        let secret = NetworkConfig::load(&config_file).unwrap().secret;
        let of_another_network = own.replace(&secret, &"7".repeat(secret.len()));

        for (arriving, hosts_after) in [(&of_another_network, 0), (&with_another_host, 2)] {
            fs::write(&config_file, &own).unwrap();
            let has_arrived = Cell::new(false);
            let replace_once = |path: &Path| {
                if !has_arrived.replace(true) {
                    put_a_new_file(path, arriving);
                }
            };
            let disk = WatchedDisk {
                before_each_replace: &replace_once,
                ..WatchedDisk::acting(&|_config_file| {})
            };

            let outcome = run_typed_through(
                &machine,
                &disk,
                &["add-host", NETWORK, &added],
                &mut Vec::new(),
            );

            let standing = NetworkConfig::load(&config_file).unwrap();
            assert_eq!(standing.hosts.len(), hosts_after, "{outcome:?}");
            assert_eq!(outcome.is_ok(), hosts_after > 0, "{outcome:?}");
        }
    }

    #[test]
    fn spec_3_3_a_command_gives_up_a_held_or_ever_replaced_file_after_1000_ms_in_all() {
        let machine = Machine::fresh("given-up");
        create_network(&machine.root, NETWORK);
        let config_file = machine.config_file(NETWORK);
        let added = host_line(&host_address(MOVED_HOST_SEED, OLD_RELAY));
        let standing = fs::read_to_string(&config_file).unwrap();

        for is_held in [true, false] {
            let holder = RefCell::new(is_held.then(|| fs::File::open(&config_file).unwrap()));
            if let Some(held) = holder.borrow().as_ref() {
                held.lock().unwrap();
            }
            let replace_and_hold_anew = || {
                if is_held {
                    put_a_new_file(&config_file, &standing);
                    let held = fs::File::open(&config_file).unwrap();
                    held.lock().unwrap();
                    holder.replace(Some(held));
                }
            };
            let replace_at_every_look = |path: &Path| put_a_new_file(path, &standing);
            let clock = ClockMovedByPauses::doing(&replace_and_hold_anew);
            let disk = WatchedDisk {
                before_each_replace: &replace_at_every_look,
                clock: Some(&clock),
                ..WatchedDisk::acting(&|_config_file| {})
            };

            let refusal = run_typed_through(
                &machine,
                &disk,
                &["add-host", NETWORK, &added],
                &mut Vec::new(),
            )
            .unwrap_err();

            assert_eq!(
                refusal,
                format!("{}: another program holds the file", config_file.display()),
                "held: {is_held}"
            );
            assert_eq!(clock.paused.get(), SPEC_COMMAND_WAIT, "held: {is_held}");
            assert_eq!(fs::read_to_string(&config_file).unwrap(), standing);
        }
    }

    /// A result that is refused, the network's file having been moved away first, as an operator may while a command runs.
    struct UnwritableAsTheFileIsMoved {
        config_file: PathBuf,
        moved_to: PathBuf,
    }

    impl io::Write for UnwritableAsTheFileIsMoved {
        fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
            if self.config_file.exists() {
                fs::rename(&self.config_file, &self.moved_to)?;
            }
            Err(io::Error::other(RESULT_REFUSAL))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn spec_3_13_a_setup_line_unwritten_beside_a_file_moved_away_says_that_file_still_names_the_host()
     {
        let machine = Machine::fresh("prepare-host-moved-away");
        create_network(&machine.root, NETWORK);
        let config_file = machine.config_file(NETWORK);
        let moved_to = machine.root.join("moved-away.toml");
        let disk = OperatingSystemFilesystem::of_this_process().unwrap();
        let mut result = UnwritableAsTheFileIsMoved {
            config_file: config_file.clone(),
            moved_to: moved_to.clone(),
        };

        let refusal = run_typed_through(
            &machine,
            &disk,
            &["prepare-host", NETWORK, PREPARED_DOMAIN],
            &mut result,
        )
        .unwrap_err();

        assert_eq!(
            refusal,
            format!(
                "cannot write the setup line: {RESULT_REFUSAL}; {}: the file is gone, so nothing was changed there; a file moved away still names the host with the relay {PREPARED_RELAY}: remove that entry before you put the file back",
                config_file.display()
            )
        );
        assert!(!config_file.exists());
        assert!(
            fs::read_to_string(&moved_to)
                .unwrap()
                .contains(PREPARED_RELAY)
        );
    }

    /// A result that is refused, another program having taken the lock of the network's file first.
    struct UnwritableAsTheFileIsHeld {
        config_file: PathBuf,
        holder: Option<fs::File>,
    }

    impl io::Write for UnwritableAsTheFileIsHeld {
        fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
            let holder = fs::File::open(&self.config_file)?;
            holder.try_lock()?;
            self.holder = Some(holder);
            Err(io::Error::other(RESULT_REFUSAL))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn spec_3_13_a_setup_line_unwritten_beside_a_held_file_says_that_the_host_still_stands_in_it() {
        let machine = Machine::fresh("prepare-host-held");
        create_network(&machine.root, NETWORK);
        let config_file = machine.config_file(NETWORK);
        let disk = OperatingSystemFilesystem::of_this_process().unwrap();
        let mut result = UnwritableAsTheFileIsHeld {
            config_file: config_file.clone(),
            holder: None,
        };

        let refusal = run_typed_through(
            &machine,
            &disk,
            &["prepare-host", NETWORK, PREPARED_DOMAIN],
            &mut result,
        )
        .unwrap_err();

        assert_eq!(
            refusal,
            format!(
                "cannot write the setup line: {RESULT_REFUSAL}; the host with the relay {PREPARED_RELAY} still stands in {}, its key lost, because the file could not be rewritten: {}: another program holds the file; remove its entry from the file",
                config_file.display(),
                config_file.display()
            )
        );
    }
}
