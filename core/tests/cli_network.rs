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
#[path = "common/invitation_refusals.rs"]
mod invitation_refusals;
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
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};
    use std::rc::Rc;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::{Duration, Instant, UNIX_EPOCH};

    use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound, wait_with_output_within};

    use super::clock_moved_by_pauses::{ClockMovedByPauses, SPEC_COMMAND_WAIT};
    use super::files_under_a_root::{
        beside_the_keeper, binary, create_network, type_to_the_keeper,
    };
    use super::invitation_refusals::{
        invitation_from_a_file, refusal_of_an_invitation_to_another_network,
    };
    use clap::Parser;
    use data_encoding::HEXLOWER;
    use estafette::cli::cards::CardRegistryReader;
    use estafette::cli::host_setup::{prepared_host_in, write_host_files};
    use estafette::cli::network::{
        HandedInvitation, MachineAtHand, NetworkAsked, NetworkCommand, NetworkCommandError,
        NetworkFilesystem, ServingCommand, directories_of_typed, network_to_serve, run_typed,
    };
    use estafette::clock::BlockingClock;
    use estafette::config::{
        COMMAND_LOCK_WAIT, Host, HostOrigin, NetworkConfig, OwnNetworkText, StandingNetworkFiles,
        UnixMillis,
    };
    use estafette::crypto::{KEY_LEN, NetworkSecret, verify_host_certificate};
    use estafette::dirs::FileTextReader;
    use estafette::dirs::{
        CardsDirectoryOverride, Directories, DirectoryFilesystem, OperatingSystemFilesystem,
    };
    use estafette::event::RunRecord;
    use estafette::invite::{parse_invitation, render_host_line, render_invitation};
    use estafette::keys::{parse_public_key, parse_secret_key, render_public_key};
    use estafette::program::{Program, ToldByAProgram};
    use estafette::wire::{self, HostAddr, Invitation, Version, WireRelayUrl};
    use estafette_private_entry::write_new_file_atomically;
    use estafette_trace::Variable;
    use iroh::{PublicKey, SecretKey, Signature};

    /// How each refusal that wants the owner key ends: with the line that hands it over.
    macro_rules! owner_key_from_a_file {
        () => {
            ". `ESTAFETTE_OWNER_KEY=\"$(cat <file>)\"` before the command puts it there from a file that only you can read; https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#prepare-a-host-on-another-machine shows how to bring one here"
        };
    }

    const OWNER_ONLY_FILE_MODE: u32 = 0o600;
    const PERMISSION_BITS_MASK: u32 = 0o777;
    const NETWORK: &str = "home-lab";
    /// The byte that the random source of a machine gives.
    const RANDOM_BYTE: u8 = 5;
    /// What the clock of a machine reads.
    const CLOCK_READS_SECONDS: u64 = 1_700_000_000;
    const SECRET_KEY_FILE_LENGTH: usize = 65;
    const CERTIFICATE_TEXT_LENGTH: usize = 129;
    const NOT_A_PUBLIC_KEY: wire::WirePublicKey = wire::WirePublicKey::from_bytes({
        let mut bytes = [0; 32];
        bytes[0] = 2;
        bytes
    });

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

        fn run_with_standard_output_closed(&self, arguments: &[&str]) -> Output {
            let (closed_reader, standard_output) = io::pipe().unwrap();
            drop(closed_reader);
            let child = self
                .command(arguments)
                .stdin(Stdio::null())
                .stdout(standard_output)
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            wait_with_output_within(child, COMMAND_ENDS_WITHIN).unwrap()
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

    fn mode_of(path: &PathBuf) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & PERMISSION_BITS_MASK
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

    fn stdout_of(output: &Output) -> String {
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        String::from_utf8(output.stdout.clone()).unwrap()
    }

    const SETUP_LINE_PREFIX: &str = "estafette-host-setup-1:";
    const HOST_CERTIFICATE_PREFIX: &[u8] = b"estafette-host-cert-v1";
    const PREPARED_DOMAIN: &str = "relay.example";
    const PREPARED_RELAY: &str = "https://relay.example/";
    const BYTES_AFTER_THE_HOST_KEY: usize = 64;

    fn length_prefixed(text: &str) -> Vec<u8> {
        let mut bytes = vec![u8::try_from(text.len()).unwrap()];
        bytes.extend_from_slice(text.as_bytes());
        bytes
    }

    #[test]
    fn host_from_one_line_decisions_1_and_2_prepare_host_prints_one_line_that_is_byte_for_byte_the_hosts_setup()
     {
        let machine = Machine::fresh("prepare-host");
        stdout_of(&machine.run(&["network", "create", NETWORK]));
        let other = host_address(7, "https://other.example/");
        stdout_of(&machine.run(&["network", "add-host", NETWORK, &host_line(&other)]));
        let before = NetworkConfig::load(&machine.config_file(NETWORK)).unwrap();
        let owner = parse_secret_key(&fs::read_to_string(machine.owner_key_file(NETWORK)).unwrap())
            .unwrap();

        let printed =
            stdout_of(&machine.run(&["network", "prepare-host", NETWORK, PREPARED_DOMAIN]));

        let line = printed.strip_suffix('\n').unwrap();
        let hexadecimal = line.strip_prefix(SETUP_LINE_PREFIX).unwrap();
        let bytes = HEXLOWER.decode(hexadecimal.as_bytes()).unwrap();
        let key_end = bytes.len() - BYTES_AFTER_THE_HOST_KEY;
        let key: [u8; 32] = bytes[key_end - 32..key_end].try_into().unwrap();
        let host = SecretKey::from_bytes(&key).public();
        let certificate = owner.sign(&[HOST_CERTIFICATE_PREFIX, host.as_bytes()].concat());
        let expected: Vec<u8> = [
            vec![1],
            length_prefixed(NETWORK),
            HEXLOWER.decode(before.secret.as_bytes()).unwrap(),
            owner.public().as_bytes().to_vec(),
            vec![1, 1],
            other.id.as_bytes().to_vec(),
            length_prefixed(other.relay.as_str()),
            length_prefixed(PREPARED_DOMAIN),
            key.to_vec(),
            certificate.to_bytes().to_vec(),
        ]
        .concat();
        assert_eq!(bytes, expected);
        let added = NetworkConfig::load(&machine.config_file(NETWORK))
            .unwrap()
            .hosts
            .into_iter()
            .find(|configured| configured.id == wire::WirePublicKey::from(host))
            .unwrap();
        assert_eq!(added.relay, PREPARED_RELAY);
        assert_eq!(added.origin, HostOrigin::Configured);
        let invitation = stdout_of(&machine.run(&["network", "show-invitation", NETWORK]));
        let invited = parse_invitation(invitation.trim_end()).unwrap();
        assert!(invited.hosts.contains(&HostAddr {
            v: Version::CURRENT,
            id: wire::WirePublicKey::from(host),
            relay: WireRelayUrl::try_from(PREPARED_RELAY.to_owned()).unwrap(),
        }));
        assert!(!machine.root.join("data/estafette/infra").exists());
    }

    const SETUP_LINE_WARNING: &str = "prepared a host of network home-lab at https://relay.example/. The line on standard output is shown once: put it in ESTAFETTE_HOST_SETUP wherever `estafette run-prepared-host <bind IP>` is to run, and keep a copy where you keep passwords, since whoever reads it is that host and holds the network's secret. For network home-lab, this is its first host, so every running session of the network must be started again to reach it. What is left to do once it serves: https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#add-a-second-machine\n";

    #[test]
    fn host_from_one_line_decision_3_prepare_host_says_on_standard_error_what_the_line_is_and_where_it_goes()
     {
        let machine = Machine::fresh("prepare-host-warning");
        stdout_of(&machine.run(&["network", "create", NETWORK]));

        let prepared = machine.run(&["network", "prepare-host", NETWORK, PREPARED_DOMAIN]);

        assert_eq!(
            String::from_utf8(prepared.stderr).unwrap(),
            SETUP_LINE_WARNING
        );
    }

    #[test]
    fn host_from_one_line_decision_3_the_help_of_prepare_host_says_what_the_line_is_and_where_it_goes()
     {
        let machine = Machine::fresh("prepare-host-help");

        let help = stdout_of(&machine.run(&["network", "prepare-host", "--help"]));

        for statement in [
            "Whoever reads the line is the host and holds the network's secret",
            "It is shown once",
            "ESTAFETTE_HOST_SETUP",
            "estafette run-prepared-host <bind IP>",
            "owner key file",
            "keep a copy where you keep passwords. Once the host has run, it also starts from its own files, with run-infrastructure. Where the network's file names the host, a lost line cannot be made again, and without those files the host needs another domain; where prepare-host ran without that file, the same command prints another line, and a second line for one domain makes a second host that takes the first one's members",
            "Refuses:",
            "a domain whose relay the network's file already names",
            "A domain must be a lowercase host name",
        ] {
            assert!(help.contains(statement), "{statement}: {help}");
        }
    }

    #[test]
    fn host_from_one_line_decision_4_a_domain_whose_relay_the_network_already_names_is_refused_with_nothing_written()
     {
        let machine = Machine::fresh("prepare-host-twice");
        stdout_of(&machine.run(&["network", "create", NETWORK]));
        let named = host_address(7, "https://Relay.Example");
        stdout_of(&machine.run(&["network", "add-host", NETWORK, &host_line(&named)]));
        let before = fs::read(machine.config_file(NETWORK)).unwrap();

        let refused = machine.run(&["network", "prepare-host", NETWORK, PREPARED_DOMAIN]);

        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
        assert_eq!(String::from_utf8(refused.stdout).unwrap(), "");
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            "network home-lab already names a host with the relay https://relay.example/, and two hosts of one domain would take each other's members. That host starts from its setup line or, where it has run, from its own files: `estafette run-infrastructure home-lab <bind IP> relay.example`, with `--behind-proxy <port>` if it had that. With neither line nor files, prepare a host of another domain\n"
        );
        assert_eq!(fs::read(machine.config_file(NETWORK)).unwrap(), before);
    }

    #[test]
    fn host_from_one_line_decision_1_an_owner_key_of_another_network_is_refused_with_nothing_written()
     {
        let machine = Machine::fresh("prepare-host-other-owner");
        stdout_of(&machine.run(&["network", "create", NETWORK]));
        stdout_of(&machine.run(&["network", "create", "other"]));
        fs::copy(
            machine.owner_key_file("other"),
            machine.owner_key_file(NETWORK),
        )
        .unwrap();
        let before = fs::read(machine.config_file(NETWORK)).unwrap();

        let refused = machine.run(&["network", "prepare-host", NETWORK, PREPARED_DOMAIN]);

        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
        assert_eq!(String::from_utf8(refused.stdout).unwrap(), "");
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            format!(
                "{}: this owner key is not the one network home-lab names, so no session would accept a host it certifies, and nothing was written: prepare the host where the network was made\n",
                machine.owner_key_file(NETWORK).display()
            )
        );
        assert_eq!(fs::read(machine.config_file(NETWORK)).unwrap(), before);
    }

    const ARGUMENT_NOT_SHOWN: &str = "<an argument which may hold a secret, not shown>";
    const LINE_PART_SEARCHED_FOR: usize = 12;
    const CUTS_APART: usize = 7;
    const TERMINAL_WIDTHS: [usize; 4] = [20, 40, 60, 80];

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
    fn host_from_one_line_decision_3_the_line_given_to_network_join_as_an_argument_is_not_printed()
    {
        let prepared = PreparedLine::on_a_fresh_machine("line-to-network-join");

        let standard_error =
            prepared.standard_error_of_the_refusal(&["network", "join", &prepared.line]);

        assert_eq!(
            standard_error,
            format!(
                "error: invalid value '{ARGUMENT_NOT_SHOWN}' for '<INVITATION>': the text must start with `estafette-invite-1:`\n\nFor more information, try '--help'.\n"
            )
        );
    }

    #[test]
    fn host_from_one_line_decision_3_no_argument_that_holds_a_secret_is_repeated_wherever_the_secret_stands_in_it()
     {
        let prepared = PreparedLine::on_a_fresh_machine("line-in-an-argument");
        let line = prepared.line.as_str();
        let hexadecimal = prepared.hexadecimal();
        let (first_half, second_half) = line.split_at(line.len() / 2);
        let behind_the_variable = format!("ESTAFETTE_HOST_SETUP={line}");
        let behind_an_option = format!("--behind-proxy={line}");
        let an_unknown_option = format!("--{hexadecimal}");
        let cut = line.split_at(line.len() / 3).0;
        let in_quotes = format!("'{line}'");
        let behind_an_escape = format!("\u{1b}[0m{hexadecimal}");
        let in_upper_case = line.to_uppercase();
        let network_file = fs::read_to_string(prepared.machine.config_file(NETWORK)).unwrap();
        let network_secret = network_file.split('"').nth(1).unwrap();
        create_network(&prepared.machine.root, "other");
        let owner_line =
            prepared
                .machine
                .type_to_the_keeper(&["network", "show-owner-key", "other"]);
        let owner_line = owner_line.trim_end();
        let owner_line_in_upper_case = owner_line.to_uppercase();
        let cases: [&[&str]; 14] = [
            &["run-prepared-host", "127.0.0.1", &behind_the_variable],
            &["run-prepared-host", "127.0.0.1", &behind_an_option],
            &["run-prepared-host", hexadecimal],
            &["network", "join", cut],
            &["network", "join", first_half, second_half],
            &["mcp", "acme", &in_quotes],
            &["mcp", &an_unknown_option],
            &[line],
            &["network", "create", &prepared.invitation],
            &["network", "join", &behind_an_escape],
            &["network", "join", network_secret],
            &["network", "join", &in_upper_case],
            &["network", "join", owner_line],
            &["mcp", &owner_line_in_upper_case],
        ];

        for arguments in cases {
            prepared.standard_error_of_the_refusal(arguments);
        }
    }

    #[test]
    fn host_from_one_line_decision_3_no_secret_line_cut_or_wrapped_on_its_way_is_repeated_in_part()
    {
        let prepared = PreparedLine::on_a_fresh_machine("lines-in-parts");
        let owner_line =
            prepared
                .machine
                .type_to_the_keeper(&["network", "show-owner-key", NETWORK]);
        let lines = [
            prepared.line.as_str(),
            prepared.invitation.as_str(),
            owner_line.trim_end(),
        ];
        let repeats_a_part_of = |line: &str, told: &str| {
            let (_prefix, digits) = line.split_once(':').unwrap();
            digits
                .as_bytes()
                .windows(LINE_PART_SEARCHED_FOR)
                .any(|part| told.contains(std::str::from_utf8(part).unwrap()))
        };

        for line in lines {
            let (prefix, _digits) = line.split_once(':').unwrap();
            let cuts = (prefix.len() + 1..line.len())
                .step_by(CUTS_APART)
                .map(|end| vec![line.split_at(end).0]);
            let wrapped = TERMINAL_WIDTHS.map(|width| {
                line.as_bytes()
                    .chunks(width)
                    .map(|part| std::str::from_utf8(part).unwrap())
                    .collect()
            });
            for typed in cuts.chain(wrapped) {
                for command in [&["network", "join"][..], &["mcp"], &["run-prepared-host"]] {
                    let refused = prepared.machine.run(&[command, typed.as_slice()].concat());

                    assert_eq!(refused.status.code(), Some(2), "{command:?}");
                    let told = String::from_utf8(refused.stderr).unwrap();
                    assert!(
                        !repeats_a_part_of(line, &told),
                        "{command:?} repeated a part of a line of {} characters",
                        line.len()
                    );
                }
            }
        }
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

    const OWNER_LINE_PREFIX: &str = "estafette-owner-1:";
    const OWNER_KEY_VARIABLE: &str = "ESTAFETTE_OWNER_KEY";
    const INVITATION_VARIABLE: &str = Variable::Invitation.name();
    const HANDED_DOMAIN: &str = "second.example";
    const OWNER_LINE_NOTE: &str = "the line on standard output is the owner key of network home-lab: whoever reads it can add a relay to the network, so keep it where you keep passwords\n";

    struct Owner {
        machine: Machine,
        key_line: String,
        invitation: String,
    }

    impl Owner {
        fn with_one_host(test_name: &str) -> Self {
            let machine = Machine::fresh(test_name);
            create_network(&machine.root, NETWORK);
            let other = host_address(7, "https://other.example/");
            machine.type_to_the_keeper(&["network", "add-host", NETWORK, &host_line(&other)]);
            let key_line = machine.type_to_the_keeper(&["network", "show-owner-key", NETWORK]);
            let invitation = machine.type_to_the_keeper(&["network", "show-invitation", NETWORK]);
            Self {
                machine,
                key_line: key_line.trim_end().to_owned(),
                invitation: invitation.trim_end().to_owned(),
            }
        }

        fn handed_variables(&self) -> [(&'static str, &str); 2] {
            [
                (OWNER_KEY_VARIABLE, &self.key_line),
                (INVITATION_VARIABLE, &self.invitation),
            ]
        }

        fn require_no_secret_in(&self, text: &str, further: &[&str]) {
            let network = NetworkConfig::load(&self.machine.config_file(NETWORK)).unwrap();
            let digits = self.key_line.strip_prefix(OWNER_LINE_PREFIX).unwrap();
            let invited = self.invitation.strip_prefix("estafette-invite-1:").unwrap();
            let text = text.to_lowercase();
            for secret in [digits, invited, network.secret.as_str()]
                .into_iter()
                .chain(further.iter().copied())
            {
                assert!(
                    secret
                        .to_lowercase()
                        .as_bytes()
                        .windows(LINE_PART_SEARCHED_FOR)
                        .all(|part| !text.contains(std::str::from_utf8(part).unwrap())),
                    "{text}"
                );
            }
        }
    }

    /// The status of a command that failed.
    const FAILURE: i32 = 1;
    /// The status of a command that was told something it cannot take.
    const USAGE_ERROR: i32 = 2;

    fn prepared_on(machine: &Machine, variables: &[(&str, &str)], domain: &str) -> Output {
        machine
            .command(&["network", "prepare-host", NETWORK, domain])
            .envs(variables.iter().copied())
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap()
    }

    fn require_refused(output: &Output, message: &str) {
        require_refused_with(FAILURE, output, message);
    }

    fn require_refused_with(status: i32, output: &Output, message: &str) {
        assert_eq!(output.status.code(), Some(status), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            format!("{message}\n")
        );
    }

    #[test]
    fn host_from_one_line_decision_13_show_owner_key_prints_the_line_alone_and_says_what_it_is() {
        let machine = Machine::fresh("show-owner-key");
        stdout_of(&machine.run(&["network", "create", NETWORK]));

        let shown = machine.run(&["network", "show-owner-key", NETWORK]);

        let stored = fs::read_to_string(machine.owner_key_file(NETWORK)).unwrap();
        assert_eq!(stdout_of(&shown), format!("{OWNER_LINE_PREFIX}{stored}"));
        assert_eq!(String::from_utf8(shown.stderr).unwrap(), OWNER_LINE_NOTE);
    }

    #[test]
    fn host_from_one_line_decision_13_show_owner_key_without_the_file_says_which_machine_has_it() {
        let machine = Machine::fresh("show-owner-key-nowhere");

        let line = host_line(&host_address(7, "https://other.example/"));

        let shown = machine.run(&["network", "show-owner-key", NETWORK]);
        let certified = machine.run(&["network", "certify", NETWORK, &line]);

        for refused in [shown, certified] {
            require_refused(
                &refused,
                "network home-lab has no owner key here: run this where the network was made, or where a backup of home-lab.owner.key stands beside the network's file. To make a new host without that file, `estafette network prepare-host home-lab '<domain>'` also takes the owner key from ESTAFETTE_OWNER_KEY, and the network from its invitation in ESTAFETTE_INVITATION",
            );
        }
    }

    #[test]
    fn prepare_host_leaves_nothing_to_do_for_a_second_host_which_running_members_learn_of() {
        let owner = Owner::with_one_host("prepare-second-host");

        let prepared = prepared_on(&owner.machine, &[], HANDED_DOMAIN);

        assert!(prepared.status.success(), "{prepared:?}");
        assert_eq!(
            String::from_utf8(prepared.stderr).unwrap(),
            "prepared a host of network home-lab at https://second.example/. The line on standard output is shown once: put it in ESTAFETTE_HOST_SETUP wherever `estafette run-prepared-host <bind IP>` is to run, and keep a copy where you keep passwords, since whoever reads it is that host and holds the network's secret\n"
        );
    }

    #[test]
    fn host_from_one_line_decision_14_two_variables_prepare_a_host_on_a_machine_that_keeps_nothing()
    {
        let owner = Owner::with_one_host("handed");
        let elsewhere = Machine::fresh("handed-elsewhere");

        let prepared = prepared_on(&elsewhere, &owner.handed_variables(), HANDED_DOMAIN);

        let line = stdout_of(&prepared);
        assert_eq!(files_beneath(&elsewhere.root), Vec::<PathBuf>::new());
        let standard_error = String::from_utf8(prepared.stderr).unwrap();
        assert_eq!(
            standard_error,
            "prepared a host of network home-lab at https://second.example/. The line on standard output is shown once: put it in ESTAFETTE_HOST_SETUP wherever `estafette run-prepared-host <bind IP>` is to run, and keep a copy where you keep passwords, since whoever reads it is that host and holds the network's secret. Nothing here records this host, so the same command prints another line, and a second line for one domain makes a second host that takes the first one's members. Once it serves, run `estafette network add-host home-lab '<host address line>'` where the network was made, with the line that this host prints at its start, and then print the invitation there, since the one from before does not name this host\n"
        );
        owner.require_no_secret_in(&standard_error, &[]);
        let bytes = HEXLOWER
            .decode(
                line.trim_end()
                    .strip_prefix(SETUP_LINE_PREFIX)
                    .unwrap()
                    .as_bytes(),
            )
            .unwrap();
        let setup: wire::HostSetup = wire::decode(&bytes).unwrap();
        let invited = parse_invitation(&owner.invitation).unwrap();
        assert_eq!(setup.secret.as_bytes(), invited.secret.as_bytes());
        assert_eq!(setup.owner, invited.owner);
        assert_eq!(setup.hosts, invited.hosts);
        assert_eq!(setup.domain, HANDED_DOMAIN);
        verify_host_certificate(
            &PublicKey::from_bytes(setup.owner.as_bytes()).unwrap(),
            &SecretKey::from_bytes(setup.key.as_bytes()).public(),
            &Signature::from_bytes(&setup.certificate.0),
        )
        .unwrap();
    }

    #[test]
    fn host_from_one_line_decision_14_blanks_around_the_invitation_count_for_nothing() {
        let owner = Owner::with_one_host("handed-blanks");
        let elsewhere = Machine::fresh("handed-blanks-elsewhere");
        let between_blanks = format!(" \t{}\r\n", owner.invitation);

        let prepared = prepared_on(
            &elsewhere,
            &[
                (OWNER_KEY_VARIABLE, &owner.key_line),
                (INVITATION_VARIABLE, &between_blanks),
            ],
            HANDED_DOMAIN,
        );
        let handed_blanks_alone = prepared_on(
            &elsewhere,
            &[
                (OWNER_KEY_VARIABLE, &owner.key_line),
                (INVITATION_VARIABLE, " \n"),
            ],
            HANDED_DOMAIN,
        );

        assert!(stdout_of(&prepared).starts_with(SETUP_LINE_PREFIX));
        require_refused(
            &handed_blanks_alone,
            concat!(
                "network home-lab has no configuration file here: put in ESTAFETTE_INVITATION the invitation that `estafette network show-invitation home-lab` prints where the network is, or join it here with `estafette network join '<invitation>'`, or make a new one with `estafette network create home-lab`",
                invitation_from_a_file!()
            ),
        );
    }

    #[test]
    fn a_key_is_handed_in_decision_4_blanks_around_the_invitation_given_to_join_count_for_nothing()
    {
        let owner = Owner::with_one_host("joined-blanks");
        for (case, around) in [("", "\n"), (" \t", "\r\n")].into_iter().enumerate() {
            let elsewhere = Machine::fresh(&format!("joined-blanks-elsewhere-{case}"));
            let (before, after) = around;

            let joined = elsewhere.run(&[
                "network",
                "join",
                &format!("{before}{}{after}", owner.invitation),
            ]);

            assert_eq!(joined.status.code(), Some(0), "case {case}");
            assert!(elsewhere.config_file(NETWORK).exists(), "case {case}");
        }
    }

    #[test]
    fn spec_3_13_blanks_around_the_host_line_given_to_add_host_or_certify_count_for_nothing() {
        let host = host_address(7, "https://relay-one.example/");
        let line = host_line(&host);
        for (case, pasted) in [format!("{line}\n"), format!(" \t{line}\r\n")]
            .iter()
            .enumerate()
        {
            let machine = Machine::fresh(&format!("pasted-host-line-{case}"));
            stdout_of(&machine.run(&["network", "create", NETWORK]));

            let certified = machine.run(&["network", "certify", NETWORK, pasted]);
            let added = machine.run(&["network", "add-host", NETWORK, pasted]);

            assert_eq!(
                stdout_of(&certified),
                stdout_of(&machine.run(&["network", "certify", NETWORK, &line])),
                "case {case}"
            );
            assert_eq!(stdout_of(&added), "", "case {case}");
            let config = NetworkConfig::load(&machine.config_file(NETWORK)).unwrap();
            assert_eq!(config.hosts.len(), 1, "case {case}");
            assert_eq!(config.hosts[0].id, host.id, "case {case}");
        }
    }

    #[test]
    fn host_from_one_line_decision_14_blanks_around_the_owner_key_count_for_nothing() {
        let owner = Owner::with_one_host("handed-key-blanks");
        let elsewhere = Machine::fresh("handed-key-blanks-elsewhere");
        let between_blanks = format!(" \t{}\r\n", owner.key_line);

        let prepared = prepared_on(
            &elsewhere,
            &[
                (OWNER_KEY_VARIABLE, &between_blanks),
                (INVITATION_VARIABLE, &owner.invitation),
            ],
            HANDED_DOMAIN,
        );
        let handed_blanks_alone = prepared_on(
            &elsewhere,
            &[
                (OWNER_KEY_VARIABLE, " \n"),
                (INVITATION_VARIABLE, &owner.invitation),
            ],
            HANDED_DOMAIN,
        );

        assert!(stdout_of(&prepared).starts_with(SETUP_LINE_PREFIX));
        require_refused(
            &handed_blanks_alone,
            concat!(
                "network home-lab has no owner key file here: put in ESTAFETTE_OWNER_KEY the line that `estafette network show-owner-key home-lab` prints where the network was made, or wherever else that file is kept",
                owner_key_from_a_file!()
            ),
        );
    }

    #[test]
    fn host_from_one_line_decision_14_variables_that_say_what_the_files_say_change_nothing() {
        let owner = Owner::with_one_host("handed-beside-files");

        let prepared = prepared_on(&owner.machine, &owner.handed_variables(), HANDED_DOMAIN);

        stdout_of(&prepared);
        let network = NetworkConfig::load(&owner.machine.config_file(NETWORK)).unwrap();
        assert_eq!(network.hosts.len(), 2);
    }

    #[test]
    fn host_from_one_line_decision_14_a_member_handed_the_owner_key_adds_a_host_to_its_file() {
        let owner = Owner::with_one_host("handed-member");
        let member = Machine::fresh("handed-member-joined");
        stdout_of(&member.run(&["network", "join", &owner.invitation]));

        let prepared = prepared_on(
            &member,
            &[(OWNER_KEY_VARIABLE, &owner.key_line)],
            HANDED_DOMAIN,
        );

        assert!(stdout_of(&prepared).starts_with(SETUP_LINE_PREFIX));
        let network = NetworkConfig::load(&member.config_file(NETWORK)).unwrap();
        assert!(
            network
                .hosts
                .iter()
                .any(|host| host.relay == format!("https://{HANDED_DOMAIN}/")),
            "{:?}",
            network.hosts
        );
        assert!(!member.owner_key_file(NETWORK).exists());
    }

    #[test]
    fn host_from_one_line_decision_14_a_variable_that_differs_from_the_file_is_refused_naming_both()
    {
        let owner = Owner::with_one_host("handed-differs");
        let stranger = Owner::with_one_host("handed-differs-stranger");
        let config_file = owner.machine.config_file(NETWORK);
        let before = fs::read(&config_file).unwrap();
        let invited = parse_invitation(&owner.invitation).unwrap();
        let other = parse_invitation(&stranger.invitation).unwrap();
        let mut of_another_name = invited.clone();
        "other".clone_into(&mut of_another_name.network);
        let mut of_another_secret = invited.clone();
        of_another_secret.secret = other.secret.clone();
        let mut of_another_owner = invited;
        of_another_owner.owner = other.owner;
        let differing_invitation = format!(
            "network home-lab already stands here with another secret or owner than the invitation in ESTAFETTE_INVITATION, so nothing was written. To use it as it is, unset ESTAFETTE_INVITATION and give the command the name home-lab. To put the invited one in its place, end its sessions, and its host if one runs here, and move home-lab.toml, and home-lab.owner.key if it is there, out of `{}`. Keep the owner key: without it that network never gets another host",
            config_file.parent().unwrap().display()
        );
        let differing_name = refusal_of_an_invitation_to_another_network(NETWORK, "other");
        let differing_owner_key = format!(
            "ESTAFETTE_OWNER_KEY holds another key than {}: unset ESTAFETTE_OWNER_KEY, since the file wins; nothing was written",
            owner.machine.owner_key_file(NETWORK).display()
        );
        let cases = [
            (
                OWNER_KEY_VARIABLE,
                stranger.key_line,
                FAILURE,
                &differing_owner_key,
            ),
            (
                INVITATION_VARIABLE,
                render_invitation(&of_another_name).unwrap(),
                USAGE_ERROR,
                &differing_name,
            ),
            (
                INVITATION_VARIABLE,
                render_invitation(&of_another_secret).unwrap(),
                FAILURE,
                &differing_invitation,
            ),
            (
                INVITATION_VARIABLE,
                render_invitation(&of_another_owner).unwrap(),
                FAILURE,
                &differing_invitation,
            ),
        ];

        for (variable, value, status, message) in cases {
            let refused = prepared_on(&owner.machine, &[(variable, &value)], HANDED_DOMAIN);

            require_refused_with(status, &refused, message);
            assert_eq!(fs::read(&config_file).unwrap(), before);
        }
    }

    #[test]
    fn host_from_one_line_decision_14_an_unusable_variable_is_refused_unrepeated_with_nothing_kept()
    {
        let owner = Owner::with_one_host("handed-unusable");
        let stranger = Owner::with_one_host("handed-unusable-stranger");
        let elsewhere = Machine::fresh("handed-unusable-elsewhere");
        let no_owner_key = concat!(
            "ESTAFETTE_OWNER_KEY holds no owner key: copy the whole line again that `estafette network show-owner-key home-lab` prints, `estafette-owner-1:` and 64 lowercase hexadecimal characters",
            owner_key_from_a_file!()
        );
        let foreign_owner_key = "ESTAFETTE_OWNER_KEY: this owner key is not the one network home-lab names, so no session would accept a host it certifies, and nothing was written: prepare the host where the network was made";
        let no_invitation = concat!(
            "ESTAFETTE_INVITATION holds no invitation: the text must start with `estafette-invite-1:`; put the whole line there that `estafette network show-invitation <network>` prints where the network was made",
            invitation_from_a_file!()
        );
        let cut_invitation = concat!(
            "ESTAFETTE_INVITATION holds no invitation: the text is cut short or damaged; put the whole line there that `estafette network show-invitation <network>` prints where the network was made",
            invitation_from_a_file!()
        );
        let digits = owner.key_line.strip_prefix(OWNER_LINE_PREFIX).unwrap();
        let cut_owner_line = owner.key_line.split_at(owner.key_line.len() - 1).0;
        let upper_digits = format!("{OWNER_LINE_PREFIX}{}", digits.to_uppercase());
        let mut cut_invitation_text = owner.invitation.clone();
        cut_invitation_text.pop();
        let upper_invitation = owner.invitation.to_uppercase();
        let invitation_of_version_2 =
            owner
                .invitation
                .replacen("estafette-invite-1:01", "estafette-invite-1:02", 1);
        let another_version = concat!(
            "ESTAFETTE_INVITATION holds an invitation of another version of estafette: use the version that printed it, or an invitation that this one prints",
            invitation_from_a_file!()
        );
        let cases = [
            (OWNER_KEY_VARIABLE, digits, USAGE_ERROR, no_owner_key),
            (
                OWNER_KEY_VARIABLE,
                cut_owner_line,
                USAGE_ERROR,
                no_owner_key,
            ),
            (
                OWNER_KEY_VARIABLE,
                upper_digits.as_str(),
                USAGE_ERROR,
                no_owner_key,
            ),
            (
                OWNER_KEY_VARIABLE,
                stranger.key_line.as_str(),
                FAILURE,
                foreign_owner_key,
            ),
            (
                INVITATION_VARIABLE,
                owner.key_line.as_str(),
                USAGE_ERROR,
                no_invitation,
            ),
            (
                INVITATION_VARIABLE,
                cut_invitation_text.as_str(),
                USAGE_ERROR,
                cut_invitation,
            ),
            (
                INVITATION_VARIABLE,
                invitation_of_version_2.as_str(),
                USAGE_ERROR,
                another_version,
            ),
            (
                INVITATION_VARIABLE,
                upper_invitation.as_str(),
                USAGE_ERROR,
                no_invitation,
            ),
        ];

        for (variable, value, status, message) in cases {
            let mut variables = owner.handed_variables();
            for handed in &mut variables {
                if handed.0 == variable {
                    handed.1 = value;
                }
            }

            let refused = prepared_on(&elsewhere, &variables, HANDED_DOMAIN);

            require_refused_with(status, &refused, message);
            owner.require_no_secret_in(
                &String::from_utf8(refused.stderr).unwrap(),
                &[stranger.key_line.strip_prefix(OWNER_LINE_PREFIX).unwrap()],
            );
            assert_eq!(files_beneath(&elsewhere.root), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn host_from_one_line_decision_14_an_invitation_that_join_would_refuse_is_refused_naming_the_variable()
     {
        let owner = Owner::with_one_host("handed-unjoinable");
        let elsewhere = Machine::fresh("handed-unjoinable-elsewhere");
        let invited = parse_invitation(&owner.invitation).unwrap();
        let mut with_a_relay_that_is_no_url = invited.clone();
        with_a_relay_that_is_no_url.hosts[0].relay =
            WireRelayUrl::try_from("httqs://other.example/".to_owned()).unwrap();
        let mut with_a_host_of_no_key = invited.clone();
        with_a_host_of_no_key.hosts[0].id = NOT_A_PUBLIC_KEY;
        let mut with_an_owner_of_no_key = invited;
        with_an_owner_of_no_key.owner = NOT_A_PUBLIC_KEY;
        let cases = [
            (
                with_a_relay_that_is_no_url,
                concat!(
                    "ESTAFETTE_INVITATION: the host relay of entry 1 in hosts must be an https URL of at most 128 bytes; hand over an invitation that `estafette network show-invitation <network>` prints where the network was made",
                    invitation_from_a_file!()
                ),
            ),
            (
                with_a_host_of_no_key,
                concat!(
                    "ESTAFETTE_INVITATION: the host's node id is not an Ed25519 public key; hand over an invitation that `estafette network show-invitation <network>` prints where the network was made",
                    invitation_from_a_file!()
                ),
            ),
            (
                with_an_owner_of_no_key,
                concat!(
                    "ESTAFETTE_INVITATION: the invitation's owner is not an Ed25519 public key; hand over an invitation that `estafette network show-invitation <network>` prints where the network was made",
                    invitation_from_a_file!()
                ),
            ),
        ];

        for (invitation, message) in cases {
            let handed = render_invitation(&invitation).unwrap();

            let refused = prepared_on(
                &elsewhere,
                &[
                    (OWNER_KEY_VARIABLE, &owner.key_line),
                    (INVITATION_VARIABLE, &handed),
                ],
                HANDED_DOMAIN,
            );

            require_refused_with(USAGE_ERROR, &refused, message);
            assert_eq!(files_beneath(&elsewhere.root), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn host_from_one_line_decision_14_an_invitation_of_another_network_name_is_refused() {
        let owner = Owner::with_one_host("handed-another-name");
        let elsewhere = Machine::fresh("handed-another-name-elsewhere");
        let mut invited = parse_invitation(&owner.invitation).unwrap();
        "other".clone_into(&mut invited.network);
        let renamed = render_invitation(&invited).unwrap();

        let refused = prepared_on(
            &elsewhere,
            &[
                (OWNER_KEY_VARIABLE, &owner.key_line),
                (INVITATION_VARIABLE, &renamed),
            ],
            HANDED_DOMAIN,
        );

        require_refused_with(
            USAGE_ERROR,
            &refused,
            &refusal_of_an_invitation_to_another_network(NETWORK, "other"),
        );
    }

    #[test]
    fn host_from_one_line_decision_14_a_missing_file_with_no_variable_names_the_variable_that_stands_for_it()
     {
        let owner = Owner::with_one_host("handed-missing");
        let elsewhere = Machine::fresh("handed-missing-elsewhere");

        let without_the_key = prepared_on(
            &elsewhere,
            &[(INVITATION_VARIABLE, &owner.invitation)],
            HANDED_DOMAIN,
        );
        let without_the_network = prepared_on(
            &elsewhere,
            &[(OWNER_KEY_VARIABLE, &owner.key_line)],
            HANDED_DOMAIN,
        );

        require_refused(
            &without_the_key,
            concat!(
                "network home-lab has no owner key file here: put in ESTAFETTE_OWNER_KEY the line that `estafette network show-owner-key home-lab` prints where the network was made, or wherever else that file is kept",
                owner_key_from_a_file!()
            ),
        );
        require_refused(
            &without_the_network,
            concat!(
                "network home-lab has no configuration file here: put in ESTAFETTE_INVITATION the invitation that `estafette network show-invitation home-lab` prints where the network is, or join it here with `estafette network join '<invitation>'`, or make a new one with `estafette network create home-lab`",
                invitation_from_a_file!()
            ),
        );
    }

    #[test]
    fn host_from_one_line_decision_14_a_relay_the_handed_invitation_names_is_refused() {
        let owner = Owner::with_one_host("handed-named");
        let elsewhere = Machine::fresh("handed-named-elsewhere");

        let refused = prepared_on(&elsewhere, &owner.handed_variables(), "other.example");

        require_refused(
            &refused,
            "network home-lab already names a host with the relay https://other.example/, and two hosts of one domain would take each other's members. That host starts from its setup line or, where it has run, from its own files: `estafette run-infrastructure home-lab <bind IP> other.example`, with `--behind-proxy <port>` if it had that. With neither line nor files, prepare a host of another domain",
        );
    }

    #[test]
    fn host_from_one_line_decision_14_an_unwritten_line_leaves_a_machine_that_keeps_nothing_as_it_was()
     {
        let owner = Owner::with_one_host("handed-unprinted");
        let elsewhere = Machine::fresh("handed-unprinted-elsewhere");
        let (closed_reader, standard_output) = io::pipe().unwrap();
        drop(closed_reader);

        let unprinted = elsewhere
            .command(&["network", "prepare-host", NETWORK, HANDED_DOMAIN])
            .envs(owner.handed_variables())
            .stdout(standard_output)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let unprinted = wait_with_output_within(unprinted, COMMAND_ENDS_WITHIN).unwrap();

        assert_eq!(unprinted.status.code(), Some(1), "{unprinted:?}");
        assert_eq!(
            String::from_utf8(unprinted.stderr).unwrap(),
            "cannot write the setup line: Broken pipe (os error 32); the host was not kept in the network's file, so run this again once its output can be written\n"
        );
        assert_eq!(files_beneath(&elsewhere.root), Vec::<PathBuf>::new());
    }

    fn files_beneath(directory: &Path) -> Vec<PathBuf> {
        fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .flat_map(|path| {
                if path.is_dir() {
                    files_beneath(&path)
                } else {
                    vec![path]
                }
            })
            .collect()
    }

    fn holds(contents: &[u8], sought: &[u8]) -> bool {
        contents.windows(sought.len()).any(|part| part == sought)
    }

    #[test]
    fn host_from_one_line_decision_1_prepare_host_writes_the_host_key_nowhere_on_the_owners_machine()
     {
        let machine = Machine::fresh("prepare-host-key");
        stdout_of(&machine.run(&["network", "create", NETWORK]));

        let printed =
            stdout_of(&machine.run(&["network", "prepare-host", NETWORK, PREPARED_DOMAIN]));

        let hexadecimal = printed.trim_end().strip_prefix(SETUP_LINE_PREFIX).unwrap();
        let bytes = HEXLOWER.decode(hexadecimal.as_bytes()).unwrap();
        let key_end = bytes.len() - BYTES_AFTER_THE_HOST_KEY;
        let key = &bytes[key_end - 32..key_end];
        let lower = HEXLOWER.encode(key);
        let forms = [
            key.to_vec(),
            lower.to_uppercase().into_bytes(),
            lower.into_bytes(),
        ];
        for path in files_beneath(&machine.root) {
            let contents = fs::read(&path).unwrap();
            assert!(
                !forms.iter().any(|form| holds(&contents, form)),
                "{}",
                path.display()
            );
        }
    }

    #[test]
    fn host_from_one_line_decision_1_a_line_that_could_not_be_written_leaves_no_host_in_the_networks_file()
     {
        let machine = Machine::fresh("prepare-host-unprinted");
        stdout_of(&machine.run(&["network", "create", NETWORK]));
        let other = host_address(7, "https://other.example/");
        stdout_of(&machine.run(&["network", "add-host", NETWORK, &host_line(&other)]));
        let before = fs::read(machine.config_file(NETWORK)).unwrap();

        let unprinted = machine.run_with_standard_output_closed(&[
            "network",
            "prepare-host",
            NETWORK,
            PREPARED_DOMAIN,
        ]);

        assert_eq!(unprinted.status.code(), Some(1), "{unprinted:?}");
        assert_eq!(
            String::from_utf8(unprinted.stderr).unwrap(),
            "cannot write the setup line: Broken pipe (os error 32); the host was not kept in the network's file, so run this again once its output can be written\n"
        );
        assert_eq!(fs::read(machine.config_file(NETWORK)).unwrap(), before);
        stdout_of(&machine.run(&["network", "prepare-host", NETWORK, PREPARED_DOMAIN]));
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

    #[test]
    fn host_from_one_line_decision_4_a_domain_that_ends_in_a_dot_is_a_usage_error() {
        let machine = Machine::fresh("prepare-host-dot");
        stdout_of(&machine.run(&["network", "create", NETWORK]));
        let before = fs::read(machine.config_file(NETWORK)).unwrap();

        let refused = machine.run(&["network", "prepare-host", NETWORK, "relay.example."]);

        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert_eq!(String::from_utf8(refused.stdout).unwrap(), "");
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap().lines().next(),
            Some(
                "error: invalid value 'relay.example.' for '<DOMAIN>': must not end in a dot: the name with and without it is one host"
            )
        );
        assert_eq!(fs::read(machine.config_file(NETWORK)).unwrap(), before);
    }

    #[test]
    fn host_from_one_line_decision_2_the_line_carries_the_hosts_of_the_file_as_it_was_saved() {
        let machine = Machine::fresh("prepare-host-expired");
        stdout_of(&machine.run(&["network", "create", NETWORK]));
        let config_file = machine.config_file(NETWORK);
        let expired = wire::WirePublicKey::from(SecretKey::from_bytes(&[9; 32]).public());
        let mut config = NetworkConfig::load(&config_file).unwrap();
        config.hosts.push(Host {
            id: expired,
            relay: "https://long-gone.example/".to_owned(),
            ts: None,
            origin: HostOrigin::Learned {
                heard: UnixMillis(1),
            },
        });
        fs::write(&config_file, config.validated_text(&config_file).unwrap()).unwrap();

        let printed =
            stdout_of(&machine.run(&["network", "prepare-host", NETWORK, PREPARED_DOMAIN]));

        assert!(!printed.contains(&HEXLOWER.encode(expired.as_bytes())));
    }

    #[test]
    fn spec_3_13_create_network_writes_owner_only_config_and_owner_key_that_agree() {
        let machine = Machine::fresh("create");

        let output = machine.run(&["network", "create", NETWORK]);

        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let config_file = machine.config_file(NETWORK);
        let owner_key_file = machine.owner_key_file(NETWORK);
        assert_eq!(mode_of(&config_file), OWNER_ONLY_FILE_MODE);
        assert_eq!(mode_of(&owner_key_file), OWNER_ONLY_FILE_MODE);
        let owner_key_text = fs::read_to_string(&owner_key_file).unwrap();
        assert_eq!(owner_key_text.len(), SECRET_KEY_FILE_LENGTH);
        let owner_public_key = parse_secret_key(&owner_key_text).unwrap().public();
        let config = NetworkConfig::load(&config_file).unwrap();
        assert_eq!(config.owner, render_public_key(&owner_public_key));
        assert_eq!(config.hosts.len(), 0);
    }

    #[test]
    fn spec_3_13_create_network_refuses_an_existing_network_and_keeps_its_owner_key() {
        let machine = Machine::fresh("create-twice");
        machine.run(&["network", "create", NETWORK]);
        let owner_key_before = fs::read_to_string(machine.owner_key_file(NETWORK)).unwrap();

        let output = machine.run(&["network", "create", NETWORK]);

        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(output.stdout.len(), 0);
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            format!("{}\n", existing_network_refusal(&machine, NETWORK))
        );
        assert_eq!(
            fs::read_to_string(machine.owner_key_file(NETWORK)).unwrap(),
            owner_key_before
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
    const RELAY_MOVED_LINE: &str = "network home-lab: the host now has relay https://new-relay.example/. End the network's running sessions, and any other host of it that runs here, run this again until it prints nothing, then start them: one that runs can write the old relay back\n";

    /// The old relay as a person may write it by hand, without the closing slash.
    const OLD_RELAY_WITHOUT_ITS_SLASH: &str = "https://old-relay.example";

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

    /// Runs add-host for the moved host with the relay in its line.
    fn add_host_of(machine: &Machine, relay: &str) -> Output {
        let line = host_line(&host_address(MOVED_HOST_SEED, relay));
        machine.run(&["network", "add-host", NETWORK, &line])
    }

    #[test]
    fn host_behind_a_proxy_decision_8_add_host_replaces_the_relay_of_a_named_host_that_was_heard_and_says_to_end_every_session()
     {
        let machine =
            machine_holding_the_host_at_the_old_relay("add-host-moved", Some(HEARD_TS_SECONDS));

        let output = add_host_of(&machine, NEW_RELAY);

        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
        assert_eq!(String::from_utf8(output.stderr).unwrap(), RELAY_MOVED_LINE);
        let hosts = NetworkConfig::load(&machine.config_file(NETWORK))
            .unwrap()
            .hosts;
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].relay, NEW_RELAY);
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
    fn host_behind_a_proxy_decision_8_add_host_of_the_line_the_file_already_holds_changes_nothing_and_says_nothing()
     {
        for (case, spelled) in [
            ("add-host-equal", OLD_RELAY),
            ("add-host-equal-no-slash", OLD_RELAY_WITHOUT_ITS_SLASH),
        ] {
            let machine = machine_holding_the_host(
                case,
                spelled,
                Some(HEARD_TS_SECONDS),
                HostOrigin::Configured,
            );
            let config_file = machine.config_file(NETWORK);
            let before = fs::read_to_string(&config_file).unwrap();

            let output = add_host_of(&machine, OLD_RELAY);

            assert_eq!(output.status.code(), Some(0), "{case}: {output:?}");
            assert_eq!(String::from_utf8(output.stdout).unwrap(), "", "{case}");
            assert_eq!(String::from_utf8(output.stderr).unwrap(), "", "{case}");
            assert_eq!(fs::read_to_string(&config_file).unwrap(), before, "{case}");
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
            help.contains("`estafette network certify <network> '<host address line>'`"),
            "{help}"
        );
    }

    /// The invitations of the duplicate-host test, each drawn from its index.
    const DUPLICATE_HOST_INVITATIONS: u8 = 8;
    /// The distinct hosts each invitation of the duplicate-host test names.
    const HOSTS_PER_INVITATION: u8 = 3;
    /// The gap between the key seeds of one invitation's hosts, odd so that both parities of seed occur among them.
    const HOST_SEED_GAP: u8 = 17;

    fn rendered_id_of(host: &HostAddr) -> String {
        render_public_key(&PublicKey::from_bytes(host.id.as_bytes()).unwrap())
    }

    /// Spec 3.13: joining an invitation that names one host id twice writes one entry for it, the later relay, with the hosts sorted by id, whichever hosts the invitation repeats and in whatever order it first names them, the repeats following.
    #[test]
    fn spec_3_13_joining_an_invitation_that_names_a_host_twice_writes_one_entry_for_it_sorted_by_id()
     {
        for case in 0..DUPLICATE_HOST_INVITATIONS {
            let machine = Machine::fresh(&format!("join-duplicate-host-{case}"));
            let owner = wire::WirePublicKey::from(SecretKey::from_bytes(&[3; 32]).public());
            let mut seeds: Vec<u8> = (0..HOSTS_PER_INVITATION)
                .map(|position| 3 + case + position * HOST_SEED_GAP)
                .collect();
            seeds.rotate_left(usize::from(case) % usize::from(HOSTS_PER_INVITATION));
            let firsts = seeds
                .iter()
                .map(|seed| (*seed, format!("https://relay-first-{seed}.example/")));
            let repeats = seeds
                .iter()
                .filter(|seed| (**seed + case) % 2 == 0)
                .map(|seed| (*seed, format!("https://relay-later-{seed}.example/")));
            let named: Vec<(u8, String)> = firsts.chain(repeats).collect();
            let hosts: Vec<HostAddr> = named
                .iter()
                .map(|(seed, relay)| host_address(*seed, relay))
                .collect();
            let expected: BTreeMap<String, String> = hosts
                .iter()
                .zip(&named)
                .map(|(host, (_seed, relay))| (rendered_id_of(host), relay.clone()))
                .collect();
            let text = invitation_text(owner, hosts);

            let output = machine.run(&["network", "join", &text]);

            assert_eq!(output.status.code(), Some(0), "case {case}: {output:?}");
            let written: Vec<(String, String)> = NetworkConfig::load(&machine.config_file(NETWORK))
                .unwrap()
                .hosts
                .into_iter()
                .map(|host| {
                    (
                        render_public_key(&PublicKey::from_bytes(host.id.as_bytes()).unwrap()),
                        host.relay,
                    )
                })
                .collect();
            assert_eq!(
                written,
                expected.into_iter().collect::<Vec<_>>(),
                "case {case}"
            );
        }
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

    #[test]
    fn spec_3_13_added_hosts_are_configured_and_the_invitation_names_every_one() {
        let machine = Machine::fresh("add-host-invitation");
        machine.run(&["network", "create", NETWORK]);
        let first = host_address(7, "https://relay-one.example/");
        let second = host_address(9, "https://relay-two.example.net/");

        let first_output = machine.run(&["network", "add-host", NETWORK, &host_line(&first)]);
        let second_output = machine.run(&["network", "add-host", NETWORK, &host_line(&second)]);
        let invitation_output = machine.run(&["network", "show-invitation", NETWORK]);

        assert_eq!(stdout_of(&first_output).len(), 0);
        assert_eq!(stdout_of(&second_output).len(), 0);
        let config = NetworkConfig::load(&machine.config_file(NETWORK)).unwrap();
        assert_eq!(config.hosts.len(), 2);
        assert!(
            config
                .hosts
                .iter()
                .all(|host| host.origin == HostOrigin::Configured && host.ts.is_none())
        );
        let invitation_text = stdout_of(&invitation_output);
        let invitation = parse_invitation(invitation_text.trim_end()).unwrap();
        assert!(invitation_text.ends_with('\n'));
        assert_eq!(invitation.network, NETWORK);
        assert_eq!(HEXLOWER.encode(invitation.secret.as_bytes()), config.secret);
        assert_eq!(HEXLOWER.encode(invitation.owner.as_bytes()), config.owner);
        let mut expected_hosts = vec![first, second];
        expected_hosts.sort_by_key(|host| HEXLOWER.encode(host.id.as_bytes()));
        assert_eq!(invitation.hosts, expected_hosts);
    }

    #[test]
    fn network_on_one_machine_decision_14_the_first_host_alone_makes_add_host_say_that_running_sessions_must_be_started_again()
     {
        const FIRST_HOST_LINE: &str = "network home-lab: this is its first host, so every running session of the network must be started again to reach it\n";
        let machine = Machine::fresh("add-host-first");
        machine.run(&["network", "create", NETWORK]);
        let said_when_added = |seed: u8, relay: &str| {
            let line = host_line(&host_address(seed, relay));
            let output = machine.run(&["network", "add-host", NETWORK, &line]);
            assert_eq!(stdout_of(&output), "");
            String::from_utf8(output.stderr).unwrap()
        };

        let of_the_first = said_when_added(7, "https://relay-one.example/");
        let of_the_second = said_when_added(9, "https://relay-two.example.net/");

        assert_eq!(
            (of_the_first.as_str(), of_the_second.as_str()),
            (FIRST_HOST_LINE, "")
        );
    }

    #[test]
    fn spec_3_13_certify_host_without_the_owner_key_file_fails_with_exit_1() {
        let machine = Machine::fresh("certify-without-key");
        let host = host_address(7, "https://relay-one.example/");

        let output = machine.run(&["network", "certify", NETWORK, &host_line(&host)]);

        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(output.stdout.len(), 0);
        let message = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            message,
            "network home-lab has no owner key here: run this where the network was made, or where a backup of home-lab.owner.key stands beside the network's file. To make a new host without that file, `estafette network prepare-host home-lab '<domain>'` also takes the owner key from ESTAFETTE_OWNER_KEY, and the network from its invitation in ESTAFETTE_INVITATION\n"
        );
    }

    #[test]
    fn spec_3_4_certify_host_prints_the_owner_signature_over_the_host_node_id() {
        let machine = Machine::fresh("certify");
        machine.run(&["network", "create", NETWORK]);
        let host = host_address(7, "https://relay-one.example/");

        let output = machine.run(&["network", "certify", NETWORK, &host_line(&host)]);

        let certificate_text = stdout_of(&output);
        assert_eq!(certificate_text.len(), CERTIFICATE_TEXT_LENGTH);
        assert!(certificate_text.ends_with('\n'));
        let certificate_hex = certificate_text.trim_end();
        assert_eq!(certificate_hex, certificate_hex.to_ascii_lowercase());
        let certificate_bytes: [u8; 64] = HEXLOWER
            .decode(certificate_hex.as_bytes())
            .unwrap()
            .try_into()
            .unwrap();
        let config = NetworkConfig::load(&machine.config_file(NETWORK)).unwrap();
        let owner = parse_public_key(&config.owner).unwrap();
        let host_id = PublicKey::from_bytes(host.id.as_bytes()).unwrap();
        assert_eq!(
            verify_host_certificate(&owner, &host_id, &Signature::from_bytes(&certificate_bytes)),
            Ok(())
        );
    }

    #[test]
    fn spec_3_13_joining_an_invitation_reproduces_the_network_without_the_owner_key() {
        let owner_machine = Machine::fresh("join-owner");
        let member_machine = Machine::fresh("join-member");
        owner_machine.run(&["network", "create", NETWORK]);
        let host = host_address(7, "https://relay-one.example/");
        owner_machine.run(&["network", "add-host", NETWORK, &host_line(&host)]);
        let invitation_text =
            stdout_of(&owner_machine.run(&["network", "show-invitation", NETWORK]));

        let join_output = member_machine.run(&["network", "join", invitation_text.trim_end()]);

        assert_eq!(stdout_of(&join_output).len(), 0);
        assert_eq!(
            mode_of(&member_machine.config_file(NETWORK)),
            OWNER_ONLY_FILE_MODE
        );
        assert!(!member_machine.owner_key_file(NETWORK).exists());
        let member_invitation =
            stdout_of(&member_machine.run(&["network", "show-invitation", NETWORK]));
        assert_eq!(member_invitation, invitation_text);
        let owner_config = NetworkConfig::load(&owner_machine.config_file(NETWORK)).unwrap();
        let member_config = NetworkConfig::load(&member_machine.config_file(NETWORK)).unwrap();
        assert_eq!(member_config, owner_config);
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

    #[test]
    fn joining_beside_local_says_that_a_session_without_a_name_serves_local_and_how_to_serve_the_joined_one()
     {
        let machine = Machine::fresh("join-beside-local");
        stdout_of(&machine.run(&["network", "create", LOCAL]));

        let joined = machine.run(&[
            "network",
            "join",
            &invitation_to(NETWORK, "join-beside-local-owner"),
        ]);
        let judged_without_a_name = machine.run(&["doctor"]);

        assert_eq!(joined.status.code(), Some(0), "{joined:?}");
        assert_eq!(String::from_utf8(joined.stdout).unwrap(), "");
        assert_eq!(
            String::from_utf8(joined.stderr).unwrap(),
            "joined network home-lab, but a session started without a name serves network local, which is here too. Where the environment of a session started without a name holds the invitation, it serves home-lab: `export ESTAFETTE_INVITATION=\"$(estafette network show-invitation home-lab)\"` puts it there for a session started from the same shell; https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#use-more-than-one-network shows how to set that. Where you start the server yourself, name it, as in `estafette mcp home-lab`\n"
        );
        assert!(
            String::from_utf8(judged_without_a_name.stdout)
                .unwrap()
                .contains(machine.config_file(LOCAL).to_str().unwrap())
        );
    }

    #[test]
    fn a_program_started_with_the_setting_join_shows_serves_the_joined_network() {
        let machine = Machine::fresh("join-then-serve");
        stdout_of(&machine.run(&["network", "create", LOCAL]));
        let joined = machine.run(&[
            "network",
            "join",
            &invitation_to(NETWORK, "join-then-serve-owner"),
        ]);
        let told = String::from_utf8(joined.stderr).unwrap();
        let setting = told
            .split('`')
            .find(|quoted| quoted.contains("ESTAFETTE_INVITATION="))
            .unwrap();
        let start = format!("{setting}\nestafette doctor");
        let mut shell = machine.command(&[]);
        let environment: Vec<_> = shell
            .get_envs()
            .filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned())))
            .collect();
        shell = Command::new("/bin/sh");
        shell
            .args(["-c", &start])
            .env_clear()
            .envs(environment)
            .env(
                "PATH",
                Path::new(env!("CARGO_BIN_EXE_estafette")).parent().unwrap(),
            );

        let started = shell.output_within(COMMAND_ENDS_WITHIN).unwrap();

        assert!(
            String::from_utf8(started.stdout)
                .unwrap()
                .contains(machine.config_file(NETWORK).to_str().unwrap()),
            "{:?}",
            String::from_utf8(started.stderr)
        );
    }

    #[test]
    fn joining_where_an_invitation_is_handed_over_says_nothing_of_a_session_without_a_name() {
        let machine = Machine::fresh("join-handed");
        stdout_of(&machine.run(&["network", "create", LOCAL]));
        let invitation = invitation_to(NETWORK, "join-handed-owner");

        let joined = machine
            .command(&["network", "join", &invitation])
            .env(INVITATION_VARIABLE, &invitation)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();

        assert_eq!(joined.status.code(), Some(0), "{joined:?}");
        assert_eq!(String::from_utf8(joined.stderr).unwrap(), "");
    }

    #[test]
    fn joining_the_network_that_a_session_without_a_name_serves_says_nothing_of_it() {
        for (test_name, standing, joined) in [
            ("join-alone", None, NETWORK),
            ("join-local-alone", None, LOCAL),
            ("join-local-beside", Some(NETWORK), LOCAL),
        ] {
            let machine = Machine::fresh(test_name);
            if let Some(standing) = standing {
                stdout_of(&machine.run(&["network", "create", standing]));
            }

            let output = machine.run(&[
                "network",
                "join",
                &invitation_to(joined, &format!("{test_name}-owner")),
            ]);

            assert_eq!(output.status.code(), Some(0), "{output:?}");
            assert_eq!(String::from_utf8(output.stdout).unwrap(), "", "{test_name}");
            assert_eq!(String::from_utf8(output.stderr).unwrap(), "", "{test_name}");
        }
    }

    #[test]
    fn spec_3_13_joining_an_invitation_refuses_a_network_already_configured_here() {
        let machine = Machine::fresh("join-twice");
        machine.run(&["network", "create", NETWORK]);
        let host = host_address(7, "https://relay-one.example/");
        machine.run(&["network", "add-host", NETWORK, &host_line(&host)]);
        let invitation_text = stdout_of(&machine.run(&["network", "show-invitation", NETWORK]));
        let config_before = fs::read_to_string(machine.config_file(NETWORK)).unwrap();

        let output = machine.run(&["network", "join", invitation_text.trim_end()]);

        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(output.stdout.len(), 0);
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            format!("{}\n", existing_network_refusal(&machine, NETWORK))
        );
        assert_eq!(
            fs::read_to_string(machine.config_file(NETWORK)).unwrap(),
            config_before
        );
    }

    #[test]
    fn an_invitation_pasted_with_its_end_missing_or_doubled_says_to_copy_the_whole_line_again() {
        const HEX_OF_ONE_BYTE: usize = 2;
        let machine = Machine::fresh("join-damaged");
        machine.run(&["network", "create", NETWORK]);
        let host = host_address(7, "https://relay-one.example/");
        machine.run(&["network", "add-host", NETWORK, &host_line(&host)]);
        let invitation = stdout_of(&machine.run(&["network", "show-invitation", NETWORK]));
        let whole = invitation.trim_end();
        let (cut_short, last_byte) = whole.split_at(whole.len() - HEX_OF_ONE_BYTE);
        let end_doubled = format!("{whole}{last_byte}");

        for damaged in [cut_short, &end_doubled] {
            let refused = machine.run(&["network", "join", damaged]);

            assert_eq!(refused.status.code(), Some(2), "{refused:?}");
            let message = String::from_utf8(refused.stderr).unwrap();
            assert_eq!(
                message.lines().next(),
                Some(
                    format!(
                        "error: invalid value '{ARGUMENT_NOT_SHOWN}' for '<INVITATION>': the text is cut short or damaged: copy the whole line again"
                    )
                    .as_str()
                )
            );
        }
    }

    #[test]
    fn an_invitation_of_another_version_given_to_join_says_which_version_or_invitation_to_use() {
        let owner = Owner::with_one_host("join-other-version");
        let machine = Machine::fresh("join-other-version-elsewhere");
        let of_version_2 =
            owner
                .invitation
                .replacen("estafette-invite-1:01", "estafette-invite-1:02", 1);

        let refused = machine.run(&["network", "join", &of_version_2]);

        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        let message = String::from_utf8(refused.stderr).unwrap();
        assert_eq!(
            message.lines().next(),
            Some(
                format!(
                    "error: invalid value '{ARGUMENT_NOT_SHOWN}' for '<INVITATION>': the text is of another version of estafette: use the version that printed it, or an invitation that this one prints"
                )
                .as_str()
            )
        );
        assert_eq!(files_beneath(&machine.root), Vec::<PathBuf>::new());
    }

    #[test]
    fn spec_3_13_show_invitation_refuses_a_network_that_names_no_host() {
        let machine = Machine::fresh("invitation-without-host");
        machine.run(&["network", "create", NETWORK]);

        let output = machine.run(&["network", "show-invitation", NETWORK]);

        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(output.stdout.len(), 0);
        let message = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            message,
            "network home-lab names no host here, so it has no invitation. If a host of this same network runs already, add it with `estafette network add-host home-lab '<host address line>'`, the line that host printed at its start. If your host belongs to another network of this name, as one made on another machine does, join that one with `estafette network join '<invitation>'`. Else set one up: it begins with `estafette network prepare-host home-lab '<domain>'`, as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host shows\n"
        );
    }

    #[test]
    fn spec_3_13_commands_on_a_network_not_configured_here_fail_with_exit_1() {
        let machine = Machine::fresh("not-configured");
        let host = host_address(7, "https://relay-one.example/");

        let invitation = machine.run(&["network", "show-invitation", NETWORK]);
        let add_host = machine.run(&["network", "add-host", NETWORK, &host_line(&host)]);

        for output in [invitation, add_host] {
            assert_eq!(output.status.code(), Some(1), "{output:?}");
            assert_eq!(output.stdout.len(), 0);
            assert_eq!(
                String::from_utf8(output.stderr).unwrap(),
                "there is no network home-lab here: `estafette network create home-lab` makes it, `estafette network join '<invitation>'` joins one\n"
            );
        }
    }

    #[test]
    fn spec_3_13_create_network_records_on_stderr_who_can_join_it_now_and_what_others_need() {
        let machine = Machine::fresh("create-record");

        let output = machine.run(&["network", "create", NETWORK]);

        assert_eq!(stdout_of(&output).len(), 0);
        let record = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            record,
            "created network home-lab: sessions here can join it now. For sessions elsewhere, set up a host first; then it has an invitation\n"
        );
    }

    #[test]
    fn spec_3_13_a_malformed_command_line_is_a_usage_error_with_exit_2() {
        let machine = Machine::fresh("usage");
        let host = host_address(7, "https://relay-one.example/");
        let malformed_command_lines: [Vec<&str>; 5] = [
            vec!["network", "create", "Bad_Name"],
            vec!["network", "create"],
            vec!["network", "join", "estafette-invite-1:zz"],
            vec!["network", "certify", NETWORK, "estafette-invite-1:00"],
            vec!["network", "frobnicate"],
        ];

        for arguments in &malformed_command_lines {
            let output = machine.run(arguments);
            assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
            assert_eq!(output.stdout.len(), 0);
        }
        let valid_line_with_bad_network =
            machine.run(&["network", "add-host", "9lives", &host_line(&host)]);
        assert_eq!(valid_line_with_bad_network.status.code(), Some(2));
    }

    #[test]
    fn network_on_one_machine_decision_14_the_help_of_add_host_tells_of_the_line_the_first_host_makes()
     {
        let machine = Machine::fresh("help-of-add-host");

        let help = stdout_of(&machine.run(&["network", "add-host", "--help"]));

        assert!(
            help.contains("on stderr, for such a host and for the network's first, what the running sessions of the network need"),
            "{help}"
        );
    }

    #[test]
    fn spec_3_13_help_states_what_each_command_reads_produces_and_refuses() {
        let machine = Machine::fresh("help");

        let statements_of_each_command: [(&str, [&str; 3]); 5] = [
            (
                "create",
                [
                    "Reads: whether a configuration file of that name exists.",
                    "Produces: the network configuration file and the owner key file",
                    "Refuses: a network name that breaks this rule",
                ],
            ),
            (
                "join",
                [
                    "Reads: the invitation argument.",
                    "Produces: the network configuration file, readable by you alone, with the hosts the invitation names; on stderr how to serve the network, where a session started without a name serves another.",
                    "Refuses: text that does not start with `estafette-invite-1:`",
                ],
            ),
            (
                "add-host",
                [
                    "Reads: the network configuration file and the host address line argument.",
                    "Produces: the configuration file rewritten with the host added",
                    "Refuses: a line that does not start with `estafette-host-1:`",
                ],
            ),
            (
                "show-invitation",
                [
                    "Reads: the network configuration file.",
                    "Produces: one invitation string on stdout.",
                    "Refuses: a network with no configuration file here",
                ],
            ),
            (
                "certify",
                [
                    "Reads: the owner key file of the network and the host address line argument.",
                    "Produces: the host certificate, 128 lowercase hexadecimal characters, on stdout.",
                    "Refuses: a network with no owner key file on this machine",
                ],
            ),
        ];

        for (subcommand, statements) in statements_of_each_command {
            let output = machine.run(&["network", subcommand, "--help"]);
            let help = stdout_of(&output);
            for statement in statements {
                assert!(
                    help.contains(statement),
                    "{subcommand} lacks {statement:?}: {help}"
                );
            }
        }
    }

    #[test]
    fn spec_3_13_create_network_refuses_a_name_already_joined_here_and_writes_no_owner_key() {
        let owner_machine = Machine::fresh("create-over-join-owner");
        let member_machine = Machine::fresh("create-over-join-member");
        owner_machine.run(&["network", "create", NETWORK]);
        let host = host_address(7, "https://relay-one.example/");
        owner_machine.run(&["network", "add-host", NETWORK, &host_line(&host)]);
        let invitation_text =
            stdout_of(&owner_machine.run(&["network", "show-invitation", NETWORK]));
        member_machine.run(&["network", "join", invitation_text.trim_end()]);

        let output = member_machine.run(&["network", "create", NETWORK]);

        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(!member_machine.owner_key_file(NETWORK).exists());
    }

    #[test]
    fn spec_3_13_create_network_refuses_a_name_whose_owner_key_remains_and_keeps_that_key() {
        let machine = Machine::fresh("create-over-owner-key");
        machine.run(&["network", "create", NETWORK]);
        let owner_key_before = fs::read_to_string(machine.owner_key_file(NETWORK)).unwrap();
        fs::remove_file(machine.config_file(NETWORK)).unwrap();

        let output = machine.run(&["network", "create", NETWORK]);

        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            format!("{}\n", lone_owner_key_refusal(&machine, NETWORK))
        );
        assert!(!machine.config_file(NETWORK).exists());
        assert_eq!(
            fs::read_to_string(machine.owner_key_file(NETWORK)).unwrap(),
            owner_key_before
        );
    }

    fn assert_refused_with_one_line(output: &Output, message_start: &str) {
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(output.stdout.len(), 0);
        let message = String::from_utf8(output.stderr.clone()).unwrap();
        assert!(message.starts_with(message_start), "{message}");
        assert_eq!(message.lines().count(), 1, "{message}");
    }

    fn host_with_node_id_that_is_not_a_key() -> HostAddr {
        HostAddr {
            id: NOT_A_PUBLIC_KEY,
            ..host_address(7, "https://relay-one.example/")
        }
    }

    fn invitation_text(owner: wire::WirePublicKey, hosts: Vec<HostAddr>) -> String {
        render_invitation(&Invitation {
            v: Version::CURRENT,
            network: NETWORK.to_owned(),
            secret: NetworkSecret::from_bytes([5; 32]),
            owner,
            hosts,
        })
        .unwrap()
    }

    #[test]
    fn spec_3_13_add_host_refuses_a_node_id_that_is_not_a_key_and_keeps_the_config() {
        let machine = Machine::fresh("add-host-bad-id");
        machine.run(&["network", "create", NETWORK]);
        let config_before = fs::read_to_string(machine.config_file(NETWORK)).unwrap();
        let line = host_line(&host_with_node_id_that_is_not_a_key());

        let output = machine.run(&["network", "add-host", NETWORK, &line]);

        assert_refused_with_one_line(&output, "the host's node id is not an Ed25519 public key");
        assert_eq!(
            fs::read_to_string(machine.config_file(NETWORK)).unwrap(),
            config_before
        );
    }

    #[test]
    fn spec_3_13_join_refuses_an_owner_that_is_not_a_key_and_writes_no_config() {
        let machine = Machine::fresh("join-bad-owner");
        let host = host_address(7, "https://relay-one.example/");
        let text = invitation_text(NOT_A_PUBLIC_KEY, vec![host]);

        let output = machine.run(&["network", "join", &text]);

        assert_refused_with_one_line(
            &output,
            "the invitation's owner is not an Ed25519 public key",
        );
        assert!(!machine.config_file(NETWORK).exists());
    }

    #[test]
    fn spec_3_13_join_refuses_a_host_node_id_that_is_not_a_key_and_writes_no_config() {
        let machine = Machine::fresh("join-bad-host");
        let owner = wire::WirePublicKey::from(SecretKey::from_bytes(&[3; 32]).public());
        let text = invitation_text(owner, vec![host_with_node_id_that_is_not_a_key()]);

        let output = machine.run(&["network", "join", &text]);

        assert_refused_with_one_line(&output, "the host's node id is not an Ed25519 public key");
        assert!(!machine.config_file(NETWORK).exists());
    }

    #[test]
    fn spec_3_4_certify_host_refuses_a_node_id_that_is_not_a_key() {
        let machine = Machine::fresh("certify-bad-id");
        machine.run(&["network", "create", NETWORK]);
        let line = host_line(&host_with_node_id_that_is_not_a_key());

        let output = machine.run(&["network", "certify", NETWORK, &line]);

        assert_refused_with_one_line(&output, "the host's node id is not an Ed25519 public key");
    }

    #[test]
    fn spec_3_13_certify_host_refuses_an_owner_key_file_that_is_not_a_key() {
        let machine = Machine::fresh("certify-bad-owner-key");
        machine.run(&["network", "create", NETWORK]);
        fs::write(machine.owner_key_file(NETWORK), "nothex\n").unwrap();
        let host = host_address(7, "https://relay-one.example/");

        let output = machine.run(&["network", "certify", NETWORK, &host_line(&host)]);

        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains("the owner key is not usable"), "{message}");
        assert!(message.contains("home-lab.owner.key"), "{message}");
        assert_eq!(message.lines().count(), 1);
    }

    #[test]
    fn spec_3_13_show_invitation_refuses_a_stored_host_id_that_is_not_a_key() {
        let machine = Machine::fresh("invitation-bad-stored-host");
        machine.run(&["network", "create", NETWORK]);
        let host = host_address(7, "https://relay-one.example/");
        machine.run(&["network", "add-host", NETWORK, &host_line(&host)]);
        let config_text = fs::read_to_string(machine.config_file(NETWORK)).unwrap();
        let stored_id = HEXLOWER.encode(host.id.as_bytes());
        let damaged =
            config_text.replace(&stored_id, &HEXLOWER.encode(NOT_A_PUBLIC_KEY.as_bytes()));
        fs::write(machine.config_file(NETWORK), damaged).unwrap();

        let output = machine.run(&["network", "show-invitation", NETWORK]);

        assert_refused_with_one_line(
            &output,
            "the configuration's host id is not usable: the 32 bytes are not an Ed25519 public key",
        );
    }

    #[test]
    fn spec_3_13_show_invitation_refuses_a_stored_owner_that_is_not_a_key() {
        let machine = Machine::fresh("invitation-bad-stored-owner");
        machine.run(&["network", "create", NETWORK]);
        let host = host_address(7, "https://relay-one.example/");
        machine.run(&["network", "add-host", NETWORK, &host_line(&host)]);
        let config = NetworkConfig::load(&machine.config_file(NETWORK)).unwrap();
        let config_text = fs::read_to_string(machine.config_file(NETWORK)).unwrap();
        let damaged =
            config_text.replace(&config.owner, &HEXLOWER.encode(NOT_A_PUBLIC_KEY.as_bytes()));
        fs::write(machine.config_file(NETWORK), damaged).unwrap();

        let output = machine.run(&["network", "show-invitation", NETWORK]);

        assert_refused_with_one_line(
            &output,
            "the configuration's owner is not usable: the 32 bytes are not an Ed25519 public key",
        );
    }

    #[test]
    fn spec_3_1_join_refuses_an_invitation_whose_network_name_breaks_the_handle_grammar() {
        let machine = Machine::fresh("join-bad-network-name");
        let owner = wire::WirePublicKey::from(SecretKey::from_bytes(&[3; 32]).public());
        let host = host_address(7, "https://relay-one.example/");
        let text = render_invitation(&Invitation {
            v: Version::CURRENT,
            network: "Bad_Name".to_owned(),
            secret: NetworkSecret::from_bytes([5; 32]),
            owner,
            hosts: vec![host],
        })
        .unwrap();

        let output = machine.run(&["network", "join", &text]);

        assert_refused_with_one_line(&output, "the invitation's network name is not usable");
        assert!(!machine.networks_directory().exists());
    }

    #[test]
    fn spec_3_13_a_result_that_cannot_be_written_is_a_refusal_naming_the_result() {
        let machine = Machine::fresh("result-unwritable");
        machine.run(&["network", "create", NETWORK]);
        let host = host_address(7, "https://relay-one.example/");
        machine.run(&["network", "add-host", NETWORK, &host_line(&host)]);

        let output =
            machine.run_with_standard_output_closed(&["network", "show-invitation", NETWORK]);

        assert_refused_with_one_line(&output, "cannot write the result");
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
                network_to_serve(
                    told_nothing(),
                    &directories,
                    &self.filesystem,
                    &|_created| {},
                )
                .and_then(|settled| {
                    settled.made_where_new(
                        &directories,
                        &self.filesystem,
                        |bytes| bytes.fill(9),
                        &|_created| {},
                    )
                })
                .map_err(|refusal| {
                    io::Error::other(refusal.told_by(Program::Estafette).to_string())
                })?;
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
            config.secret == HEXLOWER.encode(&[9; 32]),
            "the network's secret is not the one the session made"
        );
        let owner_key =
            parse_secret_key(&fs::read_to_string(machine.owner_key_file(LOCAL)).unwrap()).unwrap();
        assert_eq!(config.owner, render_public_key(&owner_key.public()));
    }

    /// What a session is told that names no network and is handed no invitation.
    const fn told_nothing() -> NetworkAsked {
        NetworkAsked {
            command: ServingCommand::Mcp,
            named: None,
            handed: None,
        }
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

    /// Settles the network of a session that names none, and makes it where the machine has none, giving the words it is refused in.
    fn network_made_by_a_session(
        directories: &Directories,
        filesystem: &TurnTaking<'_>,
    ) -> Result<(), String> {
        network_to_serve(told_nothing(), directories, filesystem, &|_created| {})
            .and_then(|settled| {
                settled.made_where_new(
                    directories,
                    filesystem,
                    |bytes| bytes.fill(SESSION_FILL),
                    &|_created| {},
                )
            })
            .map(drop)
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

    /// The run record of a host whose files take every write.
    fn nothing_to_tell() -> RunRecord {
        Arc::new(|_event| panic!("a host whose files took every write told of something"))
    }

    #[test]
    fn spec_3_14_a_prepared_host_is_refused_beside_a_held_network_file_and_goes_on_past_one_that_takes_no_write()
     {
        let owner = Machine::fresh("prepared-beside-a-file");
        let host = Machine::fresh("prepared-host-beside-a-file");
        let on_the_owners_disk = OperatingSystemFilesystem::of_this_process().unwrap();
        let another_host = host_line(&host_address(MOVED_HOST_SEED, OLD_RELAY));
        line_of(&owner, &on_the_owners_disk, &["create", NETWORK]);
        line_of(
            &owner,
            &on_the_owners_disk,
            &["add-host", NETWORK, &another_host],
        );
        let invitation = line_of(&owner, &on_the_owners_disk, &["show-invitation", NETWORK]);
        line_of(&host, &on_the_owners_disk, &["join", &invitation]);
        let setup_line = line_of(
            &owner,
            &on_the_owners_disk,
            &["prepare-host", NETWORK, PREPARED_DOMAIN],
        );
        let prepared = prepared_host_in(Some(&setup_line)).ok().unwrap();
        let config_file = host.config_file(NETWORK);
        let standing = fs::read_to_string(&config_file).unwrap();
        let clock = ClockMovedByPauses::doing(&|| {});
        let disk = WatchedDisk {
            clock: Some(&clock),
            ..WatchedDisk::acting(&|_config_file| {})
        };
        let networks = config_file.parent().unwrap();

        let holder = fs::File::open(&config_file).unwrap();
        holder.lock().unwrap();
        let beside_a_held_file = write_host_files(
            &prepared,
            &directories_of(&host),
            &disk,
            ADDED_AT_SECONDS,
            &nothing_to_tell(),
        );
        drop(holder);
        let told = Arc::new(Mutex::new(Vec::new()));
        let telling: RunRecord = {
            let told = Arc::clone(&told);
            Arc::new(move |event| told.lock().unwrap().extend(event.run_record_line()))
        };
        fs::set_permissions(networks, fs::Permissions::from_mode(0o500)).unwrap();
        let beside_an_unwritable_file = write_host_files(
            &prepared,
            &directories_of(&host),
            &disk,
            ADDED_AT_SECONDS,
            &telling,
        );
        fs::set_permissions(networks, fs::Permissions::from_mode(0o700)).unwrap();

        assert_eq!(
            beside_a_held_file
                .unwrap_err()
                .told_by(Program::Estafette)
                .to_string(),
            format!("{}: another program holds the file", config_file.display())
        );
        assert_eq!(clock.paused.get(), SPEC_COMMAND_WAIT);
        beside_an_unwritable_file.unwrap();
        assert_eq!(
            *told.lock().unwrap(),
            [format!(
                "cannot write this host into {}: Permission denied (os error 13); the host goes on",
                config_file.display()
            )]
        );
        assert_eq!(fs::read_to_string(&config_file).unwrap(), standing);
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
        let joined = Machine::fresh("locked-joined");
        let hosting = Machine::fresh("locked-hosting");
        let moved_host = host_line(&host_address(MOVED_HOST_SEED, OLD_RELAY));
        line_of(&made, &disk, &["create", NETWORK]);
        line_of(&made, &disk, &["add-host", NETWORK, &moved_host]);
        let invitation = line_of(&made, &disk, &["show-invitation", NETWORK]);
        line_of(&joined, &disk, &["join", &invitation]);
        let setup_line = line_of(&made, &disk, &["prepare-host", NETWORK, PREPARED_DOMAIN]);
        run_typed_through(
            &made,
            &disk,
            &["prepare-host", NETWORK, "another.example"],
            &mut Unwritable,
        )
        .unwrap_err();
        let prepared = prepared_host_in(Some(&setup_line)).ok().unwrap();
        for host in [&hosting, &joined] {
            write_host_files(
                &prepared,
                &directories_of(host),
                &disk,
                ADDED_AT_SECONDS,
                &nothing_to_tell(),
            )
            .unwrap();
        }

        assert_eq!(
            *disk.writes_under_lock.borrow(),
            [true; 5],
            "add-host, prepare-host, a prepare-host taken back, and the standing file of a host"
        );
    }

    #[test]
    fn spec_3_3_a_network_that_takes_the_files_place_before_the_write_is_left_as_it_stands() {
        let machine = Machine::fresh("replaced-before-the-write");
        create_network(&machine.root, NETWORK);
        let config_file = machine.config_file(NETWORK);
        let mut other = NetworkConfig::load(&config_file).unwrap();
        let invited = Invitation {
            v: Version::CURRENT,
            network: NETWORK.to_owned(),
            secret: NetworkSecret::from_bytes(
                HEXLOWER
                    .decode(other.secret.as_bytes())
                    .unwrap()
                    .try_into()
                    .unwrap(),
            ),
            owner: wire::WirePublicKey::from(parse_public_key(&other.owner).unwrap()),
            hosts: vec![host_address(MOVED_HOST_SEED, OLD_RELAY)],
        };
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

        fs::write(&config_file, &own).unwrap();
        let text = render_invitation(&invited).unwrap();
        let refusal = network_to_serve(
            NetworkAsked {
                command: ServingCommand::Mcp,
                named: None,
                handed: HandedInvitation::in_environment(|variable| {
                    (variable.name() == "ESTAFETTE_INVITATION").then(|| text.clone().into())
                }),
            },
            &directories_of(&machine),
            &disk,
            &|_event| {},
        )
        .unwrap_err();
        assert_eq!(refusal.told_by(Program::Estafette).to_string(), refused);
        assert!(
            fs::read_to_string(&config_file).unwrap() == of_the_other,
            "the handed invitation wrote over the other network"
        );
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

    #[test]
    fn spec_3_3_a_command_refuses_a_network_file_that_another_program_holds() {
        let machine = Machine::fresh("held-by-another");
        stdout_of(&machine.run(&["network", "create", NETWORK]));
        let config_file = machine.config_file(NETWORK);
        let standing = fs::read(&config_file).unwrap();
        let holder = fs::File::open(&config_file).unwrap();
        holder.lock().unwrap();

        let refused = machine.run(&[
            "network",
            "add-host",
            NETWORK,
            &host_line(&host_address(MOVED_HOST_SEED, OLD_RELAY)),
        ]);

        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            format!(
                "{}: another program holds the file\n",
                config_file.display()
            )
        );
        assert!(
            fs::read(&config_file).unwrap() == standing,
            "the held file was written over"
        );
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
