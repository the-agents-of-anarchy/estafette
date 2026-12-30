#[cfg(test)]
#[path = "common/bounded_command.rs"]
mod bounded_command;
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
mod arguments_of_the_command_line {
    use std::path::PathBuf;
    use std::process::{Command, Output};

    use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
    use super::files_under_a_root::{
        beside_the_keeper, binary, create_network, type_to_the_keeper,
    };

    const NETWORK: &str = "home-lab";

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
    }

    #[cfg(feature = "relay")]
    fn stdout_of(output: &Output) -> String {
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        String::from_utf8(output.stdout.clone()).unwrap()
    }

    const SETUP_LINE_PREFIX: &str = "estafette-host-setup-1:";
    const PREPARED_DOMAIN: &str = "relay.example";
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
}
