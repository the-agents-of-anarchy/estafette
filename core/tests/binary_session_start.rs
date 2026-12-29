#[cfg(test)]
#[path = "common/bounded_command.rs"]
mod bounded_command;
#[cfg(test)]
#[path = "common/fresh_directory.rs"]
mod fresh_directory;
#[cfg(test)]
#[path = "common/full_card.rs"]
mod full_card;
#[cfg(test)]
#[path = "common/port_for_one_test.rs"]
mod port_for_one_test;
#[cfg(test)]
#[path = "common/remove_scratch.rs"]
mod remove_scratch;
#[path = "common/this_process_directory.rs"]
mod this_process_directory;
#[cfg(test)]
#[path = "common/usual_line.rs"]
mod usual_line;

/// The start of a session that names no network, decisions 8 and 9 of spec/network-on-one-machine.md, through the shipped binary.
#[cfg(test)]
mod a_session_that_names_no_network {
    use std::fs::{self, File, Permissions};
    use std::io::{BufRead, BufReader, Write};
    use std::net::{Ipv4Addr, UdpSocket};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, Command, Output, Stdio};
    use std::sync::mpsc::{self, Receiver};
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};

    use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound, reaped_within};
    use super::full_card;
    use super::port_for_one_test::port_for_one_test;
    use super::remove_scratch::remove_scratch;
    use super::this_process_directory::fresh_directory_of_this_process_in;
    use super::usual_line::told_beside_the_usual_line;
    use estafette::config::NetworkConfig;
    use estafette::invite::render_host_line;
    use estafette::keys::{parse_secret_key, render_public_key};
    use estafette::wire::{HostAddr, Version, WirePublicKey, WireRelayUrl};
    use iroh::{PublicKey, SecretKey};

    const BINARY: &str = env!("CARGO_BIN_EXE_estafette");
    /// The parent of a scratch home, short enough for an inbox socket's path beneath it to fit a socket address.
    const SHORT_SCRATCH_PARENT: &str = "/tmp";
    const SCRATCH_PREFIX: &str = "es";
    const ANSWERS_WITHIN: Duration = Duration::from_secs(20);
    /// The longest two sessions of one machine take to list each other, or a delivered message to stand in its receiver's inbox.
    const MEETS_WITHIN: Duration = Duration::from_secs(20);
    const DEBUG: &str = "--debug";
    const NO_DEBUG: &str = "--no-debug";
    /// How many times two sessions start together on an empty home: chosen, not measured, so that their starts interleave in many ways.
    const STARTS_TOGETHER: usize = 60;
    const FAILURE_CODE: i32 = 1;
    const USAGE_ERROR_CODE: i32 = 2;
    const LOCAL: &str = "local";
    /// An address of the documentation range, which nothing answers at.
    const ANNOUNCED_ADDRESS: &str = "203.0.113.7:4242";
    /// The mode of a directory its owner can write in but not list.
    const UNLISTABLE_MODE: u32 = 0o300;
    const PRIVATE_DIRECTORY_MODE: u32 = 0o700;
    const UNWRITABLE_DIRECTORY_MODE: u32 = 0o500;
    /// The hexadecimal text of 32 bytes that are no Ed25519 public key.
    const NO_PUBLIC_KEY: &str = "0200000000000000000000000000000000000000000000000000000000000000";
    /// The mode of a directory whose owner may neither list it nor reach anything in it, as nobody may in another user's.
    const CLOSED_DIRECTORY_MODE: u32 = 0o000;
    const LOOSE_DIRECTORY_MODE: u32 = 0o755;
    /// The mode of a file its owner may not read.
    const CLOSED_FILE_MODE: u32 = 0o000;
    const LOCAL_CREATED: &str = "created network local: sessions here can join it now. For sessions elsewhere, set up a host first; then it has an invitation\n";

    mod given_its_card_at_the_start;
    mod given_its_name_at_the_start;
    mod handed_an_invitation;
    mod handed_its_key;
    mod handed_its_key_and_its_card;
    mod on_a_disk_that_cannot_be_written;

    /// The option that gives a session its name.
    const NAME_OPTION: &str = "--name";

    /// What a session is told of a name that no card here has and none here is near to.
    fn no_card_has(name: &str) -> String {
        format!(
            "No card here has the name `{name}`. If {name} was a member before, tell your user, and do not join as {name}. If the name is new, call `join` again with `new: true`."
        )
    }

    /// The relay of a host that no process runs.
    const SILENT_RELAY: &str = "https://relay.estafette.invalid/";

    /// How every refusal of a port or an address to announce begins.
    const SERVES_OTHER_MACHINES: &str = "--udp-port and --announce serve members of other machines";
    const HOST_LINE_PLACEHOLDER: &str = "'<host address line>'";

    /// What a session says when it is given a port or an address to announce on a machine that has no network yet.
    fn flags_refused_without_a_network() -> String {
        format!(
            "{SERVES_OTHER_MACHINES}, and no network `{LOCAL}` is here yet: leave them out, or make it with a host first: `estafette network create {LOCAL}`, then set up a host as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host shows, and add it with `estafette network add-host {LOCAL} {HOST_LINE_PLACEHOLDER}`\n"
        )
    }

    /// What a session says when it is given a port or an address to announce in a network that names no host.
    fn flags_refused_without_a_host(network: &str) -> String {
        format!(
            "{SERVES_OTHER_MACHINES}, and the network {network} names no host, so nobody elsewhere can meet its sessions: leave them out, or give the network a host first: set one up as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host shows, and add it with `estafette network add-host {network} {HOST_LINE_PLACEHOLDER}`\n"
        )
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
    }

    impl Drop for Home {
        fn drop(&mut self) {
            for directory in &self.unwritable {
                drop(fs::set_permissions(
                    directory,
                    Permissions::from_mode(PRIVATE_DIRECTORY_MODE),
                ));
            }
            let removed = remove_scratch(&self.root);
            assert!(removed.is_ok() || std::thread::panicking(), "{removed:?}");
        }
    }

    impl Home {
        /// A home that holds nothing.
        fn empty(tag: &str) -> Self {
            let root = fresh_directory_of_this_process_in(
                Path::new(SHORT_SCRATCH_PARENT),
                &format!("{SCRATCH_PREFIX}-{tag}"),
            )
            .unwrap();
            Self {
                root,
                variables: Vec::new(),
                unwritable: Vec::new(),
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

        /// The binary with this home and its variables as its whole environment.
        fn command(&self, arguments: &[&str]) -> Command {
            let mut command = Command::new(BINARY);
            command
                .args(arguments)
                .env_clear()
                .env("HOME", &self.root)
                .env("XDG_RUNTIME_DIR", &self.root)
                .envs(self.variables.iter().map(|(name, value)| (name, value)));
            command
        }

        /// The output of the binary run to its end.
        fn run(&self, arguments: &[&str]) -> Output {
            self.command(arguments)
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
            for arguments in [
                &["network", "create", network][..],
                &["create-card", network, network],
            ] {
                let made = self.run(arguments);
                assert!(made.status.success(), "{made:?}");
            }
        }

        /// Adds to the network a host that no process runs.
        fn add_host_nobody_runs(&self, network: &str) {
            let added = self.run(&[
                "network",
                "add-host",
                network,
                &line_of_a_host_nobody_runs(),
            ]);
            assert!(added.status.success(), "{added:?}");
        }

        /// Makes the base directories, as every command does before its own work.
        fn make_base_directories(&self) {
            self.run(&["list-cards", LOCAL]);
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
            self.root.join(".config/estafette/networks")
        }

        /// The file of the network.
        fn network_file(&self, network: &str) -> PathBuf {
            self.networks_directory().join(format!("{network}.toml"))
        }

        /// The owner key file of the network.
        fn owner_key_file(&self, network: &str) -> PathBuf {
            self.networks_directory()
                .join(format!("{network}.owner.key"))
        }

        /// Requires the network's file to name the owner whose key stands beside it.
        fn assert_owner_key_belongs_to(&self, network: &str) {
            let key = parse_secret_key(&fs::read_to_string(self.owner_key_file(network)).unwrap())
                .unwrap();
            let config = NetworkConfig::load(&self.network_file(network)).unwrap();
            assert_eq!(config.owner, render_public_key(&key.public()));
        }

        /// The names of the network files, in order.
        fn network_file_names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(self.networks_directory())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }

        /// Starts a session with the arguments, its standard error kept in a file under the label.
        fn start_session(&self, label: &str, arguments: &[&str]) -> Session {
            let standard_error = self.root.join(format!("{label}.stderr"));
            let mut child = self
                .command(&["mcp", NO_DEBUG])
                .args(arguments)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(File::create(&standard_error).unwrap())
                .spawn()
                .unwrap();
            let output = BufReader::new(child.stdout.take().unwrap());
            let (forward, answers) = mpsc::channel();
            std::thread::spawn(move || {
                for line in output.lines().map_while(Result::ok) {
                    if forward.send(line).is_err() {
                        return;
                    }
                }
            });
            Session {
                requests: child.stdin.take(),
                child: Some(child),
                answers,
                next_id: 0,
                standard_error,
            }
        }
    }

    /// A running session of a harness, killed and reaped when dropped.
    struct Session {
        child: Option<Child>,
        requests: Option<ChildStdin>,
        answers: Receiver<String>,
        next_id: u64,
        standard_error: PathBuf,
    }

    /// Whether the tool's answer is none of a failure, which alone holds a code.
    fn call_succeeded(answer: &Value) -> bool {
        answer.get("code").is_none()
    }

    impl Drop for Session {
        fn drop(&mut self) {
            if let Some(child) = &mut self.child {
                drop(child.kill());
                drop(child.wait());
            }
        }
    }

    impl Session {
        /// Writes one JSON-RPC message, a session that ended telling why at the wait for its answer.
        fn write(&mut self, message: &Value) {
            if let Some(requests) = &mut self.requests {
                drop(writeln!(requests, "{message}"));
            }
        }

        /// The result the request is answered with within the bound, failing with the session's standard error.
        fn request(&mut self, method: &str, params: &Value) -> Value {
            self.next_id = self.next_id.checked_add(1).unwrap();
            self.write(
                &json!({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params}),
            );
            let answer = self
                .answers
                .recv_timeout(ANSWERS_WITHIN)
                .unwrap_or_else(|failure| {
                    panic!(
                        "no answer to {method} within {ANSWERS_WITHIN:?}: {failure}; standard error: {}",
                        self.standard_error()
                    )
                });
            serde_json::from_str::<Value>(&answer).unwrap()["result"].clone()
        }

        /// Completes the MCP handshake.
        fn shake_hands(&mut self) {
            self.request(
                "initialize",
                &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "probe", "version": "0"}}),
            );
            self.write(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        }

        /// The JSON the tool's answer holds as its one text.
        fn call(&mut self, tool: &str, arguments: &Value) -> Value {
            let result = self.request("tools/call", &json!({"name": tool, "arguments": arguments}));
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
        }

        /// Completes the MCP handshake and joins under the handle, whose card it makes.
        fn take_part_as(&mut self, handle: &str) {
            self.shake_hands();
            self.take_a_new_card_as(handle);
        }

        /// Joins under the handle, whose card it makes.
        fn take_a_new_card_as(&mut self, handle: &str) {
            let joined = self.call("join", &json!({"name": handle, "new": true}));
            assert_eq!(joined["joined"], json!(handle), "{joined}");
        }

        /// Joins under the name, whose card stands in the network the session serves.
        fn join_as(&mut self, name: &str) {
            let joined = self.call("join", &json!({"name": name}));
            assert_eq!(joined["joined"], json!(name), "{joined}");
        }

        /// Asks the tool until its answer meets the condition, failing with the last answer when the bound runs out.
        fn call_until(&mut self, tool: &str, awaited: &str, condition: impl Fn(&Value) -> bool) {
            let asked_first = Instant::now();
            loop {
                let answer = self.call(tool, &json!({}));
                if condition(&answer) {
                    return;
                }
                assert!(
                    asked_first.elapsed() < MEETS_WITHIN,
                    "no {awaited} within {MEETS_WITHIN:?}: {answer}"
                );
            }
        }

        /// Waits until the session tells that the handle is here.
        fn wait_until_here(&mut self, handle: &str) {
            self.call_until("peers", &format!("{handle} here"), |listed| {
                listed["here"]
                    .as_array()
                    .is_some_and(|here| here.iter().any(|peer| peer["name"] == json!(handle)))
            });
        }

        /// Sends the other session, which holds the handle, a message that must be delivered and stand in its inbox.
        fn delivers_to(&mut self, other: &mut Self, handle: &str) {
            let body = format!("a first message to {handle}");
            let sent = self.call("send", &json!({"to": handle, "message": body}));
            assert_eq!(sent["delivered"], json!(true), "{sent}");
            other.wait_until_received(&body);
        }

        /// Waits until the body stands in the session's inbox.
        fn wait_until_received(&mut self, body: &str) {
            self.call_until("inbox", &format!("{body:?} in the inbox"), |read| {
                read["messages"].as_array().is_some_and(|messages| {
                    messages
                        .iter()
                        .any(|message| message["message"] == json!(body))
                })
            });
        }

        /// What the session wrote to standard error so far.
        fn standard_error(&self) -> String {
            fs::read_to_string(&self.standard_error).unwrap()
        }

        /// The session's process, until a wait for its end takes it.
        fn child(&mut self) -> &mut Child {
            self.child.as_mut().unwrap()
        }

        /// Closes the session's standard input and waits, within the bound, until the session has ended well.
        fn end_its_input_and_wait(&mut self) {
            self.requests = None;
            let exit = reaped_within(self.child.take().unwrap(), ANSWERS_WITHIN).unwrap();
            assert!(
                exit.is_some_and(|status| status.success()),
                "no good end within {ANSWERS_WITHIN:?}: {exit:?}: {}",
                self.standard_error()
            );
        }
    }

    #[test]
    fn on_a_machine_with_no_network_gets_a_new_local_one_and_is_told_so_in_one_line_decision_8() {
        let home = Home::empty("none");
        let mut session = home.start_session("session", &[]);

        session.shake_hands();
        let refused = session.call("join", &json!({"name": "ana"}));

        assert_eq!(refused["code"], json!("name_unknown"), "{refused}");
        assert_eq!(session.standard_error(), LOCAL_CREATED);
        assert_eq!(home.network_file_names(), ["local.owner.key", "local.toml"]);
        home.assert_owner_key_belongs_to(LOCAL);
    }
    #[test]
    fn on_a_machine_with_one_network_of_another_name_serves_that_one_and_makes_none_decision_8() {
        let home = Home::empty("only");
        home.create_network_told_by_its_card("garden");
        for no_network in ["work.txt", "local.toml.0.tmp", "work"] {
            fs::write(home.networks_directory().join(no_network), "").unwrap();
        }
        let files_before = home.network_file_names();
        let mut session = home.start_session("session", &[]);

        session.shake_hands();

        session.join_as("garden");
        assert_eq!(told_beside_the_usual_line(&session.standard_error()), "");
        assert_eq!(home.network_file_names(), files_before);
    }
    #[test]
    fn on_a_machine_with_several_networks_serves_the_one_named_local_decision_8() {
        let home = Home::empty("local-among");
        for network in ["garden", LOCAL, "work"] {
            home.create_network_told_by_its_card(network);
        }
        let mut session = home.start_session("session", &[]);

        session.shake_hands();

        session.join_as(LOCAL);
        assert_eq!(told_beside_the_usual_line(&session.standard_error()), "");
    }
    #[test]
    fn on_a_machine_with_several_networks_and_no_local_ends_as_a_usage_error_that_lists_them_and_shows_the_command_decision_8()
     {
        let home = Home::empty("several");
        for network in ["work", "garden", "society"] {
            home.create_network_told_by_its_card(network);
        }
        let files_before = home.network_file_names();

        let refused = home.run(&["mcp", NO_DEBUG]);

        assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{refused:?}");
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            "there are several networks here and none is named local: garden, society, work; name one, as in `estafette mcp garden`. A session started without a name serves `local` once you make it with `estafette network create local`; https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#use-more-than-one-network shows how to have it serve another\n"
        );
        assert_eq!(home.network_file_names(), files_before);
    }
    #[test]
    fn on_a_machine_with_several_networks_and_no_local_shows_the_setting_that_serves_the_first_with_an_invitation()
     {
        let home = Home::empty("several-hosted");
        for network in ["damaged", "garden", "society", "work"] {
            home.create_network_told_by_its_card(network);
        }
        for network in ["society", "work"] {
            home.add_host_nobody_runs(network);
        }
        fs::write(home.network_file("damaged"), "hosts =").unwrap();

        let refused = home.run(&["mcp", NO_DEBUG]);

        assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{refused:?}");
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            "there are several networks here and none is named local: damaged, garden, society, work; name one, as in `estafette mcp damaged`. Where the environment of a session started without a name holds the invitation, it serves society: `export ESTAFETTE_INVITATION=\"$(estafette network show-invitation society)\"` puts it there for a session started from the same shell; https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#use-more-than-one-network shows how to set that\n"
        );
    }
    #[test]
    fn on_a_machine_with_several_networks_and_no_local_shows_a_setting_that_serves_the_network() {
        let home = Home::empty("several-served");
        for network in ["garden", "work"] {
            home.create_network_told_by_its_card(network);
            home.add_host_nobody_runs(network);
        }
        let garden = fs::read_to_string(home.network_file("garden")).unwrap();
        let mut config_of_garden: toml::Table = garden.parse().unwrap();
        config_of_garden["hosts"][0]["id"] = NO_PUBLIC_KEY.into();
        fs::write(home.network_file("garden"), config_of_garden.to_string()).unwrap();

        let refused = first_line_told(&home.run(&["mcp", NO_DEBUG]));
        let then_a_program = refused.replace("\"`", &format!("\"\n{BINARY} doctor {NO_DEBUG}`"));
        let served = run_as_pasted(&home, &then_a_program, "export ESTAFETTE_INVITATION=");

        let told = String::from_utf8(served.stdout).unwrap();
        assert!(
            told.starts_with(&format!(
                "config\tpass\t{} ",
                home.network_file("work").display()
            )),
            "{refused}\n{told}"
        );
    }
    /// The exit code of a doctor that found a failed check.
    const FAILED_CHECK_CODE: i32 = 3;

    impl Home {
        /// What the doctor printed when run with the arguments, with its exit code.
        fn diagnosed(&self, arguments: &[&str]) -> (Option<i32>, String) {
            let diagnosed = self.run(&[&["doctor", NO_DEBUG], arguments].concat());
            assert_eq!(
                String::from_utf8(diagnosed.stderr).unwrap(),
                "",
                "{arguments:?}"
            );
            (
                diagnosed.status.code(),
                String::from_utf8(diagnosed.stdout).unwrap(),
            )
        }

        /// How the doctor's first line begins when it checked the network's file and passed it.
        fn passed_configuration_of(&self, network: &str) -> String {
            format!(
                "config\tpass\t{}/{network}.toml has permissions 0600\n",
                self.networks_directory().display()
            )
        }
    }

    #[test]
    fn the_doctor_passes_and_says_that_no_network_is_here_yet_before_the_first_session_decision_16()
    {
        let home = Home::empty("doctor-first");

        for arguments in [&[LOCAL][..], &[]] {
            assert_eq!(
                home.diagnosed(arguments),
                (
                    Some(0),
                    String::from(
                        "config\tpass\tno network is here yet: the first session that joins makes `local`\n"
                    )
                ),
                "{arguments:?}"
            );
        }
        assert!(!home.networks_directory().exists());
    }

    #[test]
    fn the_doctor_fails_a_name_that_does_not_stand_and_names_the_networks_that_do_decision_16() {
        let home = Home::empty("doctor-missing");
        let missing = |network: &str| {
            format!(
                "config\tfail\tthere is no network {network} here: `estafette network create {network}` makes it, `estafette network join '<invitation>'` joins one"
            )
        };

        let (code_of_none, of_none) = home.diagnosed(&["garden"]);
        for network in ["work", "society"] {
            home.create_network_told_by_its_card(network);
        }
        let (code_beside_two, beside_two) = home.diagnosed(&[LOCAL]);

        assert_eq!(
            (code_of_none, of_none.lines().next()),
            (Some(FAILED_CHECK_CODE), Some(missing("garden").as_str()))
        );
        assert_eq!(
            (code_beside_two, beside_two.lines().next()),
            (
                Some(FAILED_CHECK_CODE),
                Some(format!("{}; networks here: society, work", missing(LOCAL)).as_str())
            )
        );
    }

    #[test]
    fn the_doctor_fails_where_it_cannot_tell_whether_a_network_is_here_decision_16() {
        let home = Home::empty("doctor-unlistable");
        home.create_network_told_by_its_card("garden");
        let networks = home.networks_directory();
        fs::set_permissions(&networks, fs::Permissions::from_mode(UNLISTABLE_MODE)).unwrap();

        let named = home.run(&["doctor", LOCAL, NO_DEBUG]);
        let unnamed = home.run(&["doctor", NO_DEBUG]);

        fs::set_permissions(
            &networks,
            fs::Permissions::from_mode(PRIVATE_DIRECTORY_MODE),
        )
        .unwrap();
        let unlistable = format!("{}: Permission denied (os error 13)", networks.display());
        assert_eq!(named.status.code(), Some(FAILED_CHECK_CODE), "{named:?}");
        assert_eq!(
            String::from_utf8(named.stdout).unwrap().lines().next(),
            Some(
                format!(
                    "config\tfail\tthere is no network {LOCAL} here: `estafette network create {LOCAL}` makes it, `estafette network join '<invitation>'` joins one; {unlistable}"
                )
                .as_str()
            )
        );
        assert_eq!(unnamed.status.code(), Some(FAILURE_CODE), "{unnamed:?}");
        assert_eq!(
            String::from_utf8(unnamed.stderr).unwrap(),
            format!("{unlistable}\n")
        );
    }

    #[test]
    fn the_doctor_without_a_name_checks_the_network_a_session_without_one_serves_decision_16() {
        let home = Home::empty("doctor-unnamed");

        home.create_network_told_by_its_card("garden");
        let (_, beside_none) = home.diagnosed(&[]);
        home.create_network_told_by_its_card("work");
        let of_several = home.run(&["doctor", NO_DEBUG]);
        home.create_network_told_by_its_card(LOCAL);
        let (_, beside_local) = home.diagnosed(&[]);

        assert!(
            beside_none.starts_with(&home.passed_configuration_of("garden")),
            "{beside_none}"
        );
        assert_eq!(
            (
                of_several.status.code(),
                String::from_utf8(of_several.stderr).unwrap().as_str(),
                of_several.stdout.as_slice()
            ),
            (
                Some(USAGE_ERROR_CODE),
                "there are several networks here and none is named local: garden, work; name one, as in `estafette doctor garden`\n",
                &[][..]
            )
        );
        assert!(
            beside_local.starts_with(&home.passed_configuration_of(LOCAL)),
            "{beside_local}"
        );
    }

    #[test]
    fn on_a_machine_whose_networks_cannot_be_listed_fails_naming_their_directory_and_makes_none_decision_8()
     {
        let home = Home::empty("unlistable");
        home.create_network_told_by_its_card("garden");
        let networks = home.networks_directory();
        fs::set_permissions(&networks, fs::Permissions::from_mode(UNLISTABLE_MODE)).unwrap();

        let refused = home.run(&["mcp", NO_DEBUG]);

        fs::set_permissions(
            &networks,
            fs::Permissions::from_mode(PRIVATE_DIRECTORY_MODE),
        )
        .unwrap();
        assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            format!("{}: Permission denied (os error 13)\n", networks.display())
        );
        assert!(!home.network_file(LOCAL).exists());
    }

    #[test]
    fn whose_command_names_a_missing_network_makes_nothing_whatever_the_machine_has_decision_8() {
        let networks_of_each_home: [&[&str]; 3] = [&[], &["society"], &["society", "work"]];
        for (index, networks) in networks_of_each_home.into_iter().enumerate() {
            let home = Home::empty(&format!("mistyped-{index}"));
            for network in networks {
                home.create_network_told_by_its_card(network);
            }
            for (missing, told) in [
                (
                    "societty",
                    "there is no network societty here: `estafette network create societty` makes it, `estafette network join '<invitation>'` joins one\n",
                ),
                (
                    LOCAL,
                    "there is no network local here: `estafette network create local` makes it, `estafette network join '<invitation>'` joins one\n",
                ),
            ] {
                let refused = home.run(&["mcp", NO_DEBUG, missing]);

                let message = String::from_utf8(refused.stderr).unwrap();
                assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{message}");
                assert_eq!(message, told);
                assert!(!home.network_file(missing).exists());
                assert!(!home.owner_key_file(missing).exists());
            }
        }
    }

    #[test]
    fn whose_network_names_an_owner_that_is_no_key_is_refused_with_the_field_at_fault() {
        let home = Home::empty("owner-no-key");
        home.create_network_told_by_its_card(LOCAL);
        let mut config: toml::Table = fs::read_to_string(home.network_file(LOCAL))
            .unwrap()
            .parse()
            .unwrap();
        config["owner"] = NO_PUBLIC_KEY.into();
        fs::write(home.network_file(LOCAL), config.to_string()).unwrap();

        let refused = home.run(&["mcp", NO_DEBUG]);

        assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            "the network configuration's owner is refused: the 32 bytes are not an Ed25519 public key\n"
        );
    }

    #[test]
    fn reads_in_the_help_of_mcp_which_network_it_gets_decision_8() {
        let home = Home::empty("help");

        let help = home.run(&["mcp", "--help"]);

        let words: Vec<String> = String::from_utf8(help.stdout)
            .unwrap()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let help = words.join(" ");
        assert!(
            help.contains("Usage: estafette mcp [OPTIONS] [NETWORK]"),
            "{help}"
        );
        for told in [
            "Serve one network to an agent over MCP, on standard input and output",
            "The network to serve, which must exist. Without a name: `local`, else the only network here, else a new network `local`. With several and none named `local`, name one",
        ] {
            assert!(help.contains(told), "{told}: {help}");
        }
    }

    #[test]
    fn leaves_the_help_of_the_doctor_and_show_peers_to_say_which_network_they_look_into() {
        let home = Home::empty("help-of-lookers");

        for (command, told) in [
            (
                "doctor",
                "The network to check, which must exist. Without a name: `local`, else the only network here. With several and none named `local`, name one. Where no network is here yet, `local` or no name passes and says so",
            ),
            (
                "show-peers",
                "The network to look into, which must exist. Without a name: `local`, else the only network here. With several and none named `local`, name one",
            ),
        ] {
            let help = String::from_utf8(home.run(&[command, "--help"]).stdout).unwrap();

            let words: Vec<&str> = help.split_whitespace().collect();
            assert!(words.join(" ").contains(told), "{command}: {help}");
        }
    }

    #[test]
    fn that_starts_together_with_another_on_a_machine_with_no_network_shares_one_network_with_it_decision_9()
     {
        for round in 0..STARTS_TOGETHER {
            let home = Home::empty(&format!("together-{round}"));
            let mut sessions = ["first", "second"].map(|label| home.start_session(label, &[]));

            let files_each_session_met = sessions.each_mut().map(|session| {
                session.shake_hands();
                fs::read(home.network_file(LOCAL)).unwrap()
            });

            let [first, second] = &files_each_session_met;
            assert!(
                first == second,
                "round {round}: the network's file changed after a session had read it"
            );
            let told = sessions.each_ref().map(Session::standard_error);
            assert!(
                told == [LOCAL_CREATED, ""] || told == ["", LOCAL_CREATED],
                "round {round}: exactly one session makes the network: {told:?}"
            );
            assert_eq!(
                home.network_file_names(),
                ["local.owner.key", "local.toml"],
                "round {round}"
            );
            home.assert_owner_key_belongs_to(LOCAL);
        }
    }
    #[test]
    fn after_a_start_that_ended_between_the_owner_key_and_the_file_completes_that_network_decision_9()
     {
        let home = Home::empty("left-owner-key");
        home.create_network_told_by_its_card(LOCAL);
        remove_scratch(&home.network_file(LOCAL)).unwrap();
        let left_key = fs::read(home.owner_key_file(LOCAL)).unwrap();
        let mut session = home.start_session("session", &[]);

        session.shake_hands();

        assert_eq!(session.standard_error(), LOCAL_CREATED);
        assert!(
            fs::read(home.owner_key_file(LOCAL)).unwrap() == left_key,
            "the owner key left behind was replaced"
        );
        home.assert_owner_key_belongs_to(LOCAL);
    }
    #[test]
    fn after_a_start_that_left_an_owner_key_its_user_cannot_read_is_refused_and_makes_no_network_decision_9()
     {
        let home = Home::empty("left-owner-key-closed");
        home.create_network_told_by_its_card(LOCAL);
        remove_scratch(&home.network_file(LOCAL)).unwrap();
        let owner_key = home.owner_key_file(LOCAL);
        fs::set_permissions(&owner_key, Permissions::from_mode(CLOSED_FILE_MODE)).unwrap();

        let refused = home.run(&["mcp", NO_DEBUG]);

        assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            format!("{}: Permission denied (os error 13)\n", owner_key.display())
        );
        assert!(!home.network_file(LOCAL).exists());
    }

    #[test]
    fn joins_with_new_under_a_name_whose_card_the_command_then_lists_five_tools_decision_8() {
        let home = Home::empty("join-new");
        let mut session = home.start_session("session", &[]);

        session.take_part_as("ana");

        let listed = String::from_utf8(home.run(&["list-cards", LOCAL]).stdout).unwrap();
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
        let mut ben = home.start_session("ben", &[]);
        ben.take_part_as("ben");
        let made = home.run(&["create-card", LOCAL, "ana"]);
        assert!(made.status.success(), "{made:?}");
        let card_file = home
            .root
            .join(".local/share/estafette/cards/local/ana.yaml");
        let own = fs::read_to_string(&card_file).unwrap();
        fs::write(&card_file, format!("{own}public:\n")).unwrap();

        let mut ana = home.start_session("ana", &[]);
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
        let mut first = home.start_session("first", &[]);
        first.take_part_as("ana");
        let mut second = home.start_session("second", &[]);
        second.shake_hands();

        let anew = second.call("join", &json!({"name": "ana", "new": true}));
        let held = second.call("join", &json!({"name": "ana"}));

        assert_eq!(
            anew,
            json!({
                "code": "card_not_created",
                "message": "ana has a card here already. If that is not you, choose another name; if it is, call join without new."
            })
        );
        assert_eq!(held["code"], json!("name_in_use"), "{held}");
    }

    #[test]
    fn is_refused_a_name_outside_the_grammar_in_the_words_of_the_command_five_tools_decision_8() {
        let home = Home::empty("refused-name");
        let mut session = home.start_session("session", &[]);
        session.shake_hands();

        for name in ["Mine", "../up", ""] {
            let refused = session.call("join", &json!({"name": name, "new": true}));

            let told = first_line_told(&home.run(&["create-card", LOCAL, name]))
                .replace("error: ", "")
                .replace("<NAME>", "name");
            assert_eq!(refused, json!({"code": "bad_request", "message": told}));
        }
    }

    #[test]
    fn is_refused_a_new_name_in_the_words_of_the_command_and_told_what_to_do_when_its_directory_cannot_be_made_decision_10()
     {
        let home = Home::empty("blocked-card");
        let mut session = home.start_session("session", &[]);
        session.shake_hands();
        let cards = home.root.join(".local/share/estafette/cards");
        fs::write(&cards, "a file where the cards directory belongs").unwrap();

        let refused = session.call("join", &json!({"name": "ana", "new": true}));

        let told = first_line_told(&home.run(&["create-card", LOCAL, "ana"]));
        assert!(told.starts_with("cannot create "), "{told}");
        assert_eq!(
            refused,
            json!({
                "code": "card_not_created",
                "message": format!("{told}; make that directory if it is missing, and open it to the user of this session alone; or give the cards another directory through ESTAFETTE_CARDS_DIR")
            })
        );
    }
    #[test]
    fn joins_with_new_by_a_card_that_a_kill_left_as_a_key_alone_session_handed_decision_19() {
        let home = Home::empty("half-made-card");
        home.create_network_told_by_its_card(LOCAL);
        let cards = home.root.join(".local/share/estafette/cards").join(LOCAL);
        let key = cards.join("ana.key");
        fs::rename(cards.join("local.key"), &key).unwrap();
        let left = fs::read(&key).unwrap();
        let mut session = home.start_session("session", &[]);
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
        let mut ana = home.start_session("ana", &[]);
        let mut ben = home.start_session("ben", &[]);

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
        let mut ana = home.start_session("ana", &[]);
        ana.take_part_as("ana");
        let left = home.run(&["create-card", LOCAL, "ben"]);
        assert!(left.status.success(), "{left:?}");
        let cards = home.root.join(".local/share/estafette/cards").join(LOCAL);
        for card in ["ana.yaml", "ben.yaml"] {
            fs::remove_file(cards.join(card)).unwrap();
        }
        let key_left = fs::read(cards.join("ben.key")).unwrap();
        let mut ben = home.start_session("ben", &[]);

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
        let mut session = home.start_session(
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
                "This session did not join the network garden: another process holds UDP port {port}. If your own session on it just ended, call `join` again, without `new`, in 10 seconds. Else do not end that process yourself: tell your user, who can end it or start this server with another `--udp-port`."
            ))
        );
    }

    /// Runs in a shell, over this binary, the one command of estafette the text quotes that starts with the words.
    fn run_as_pasted(home: &Home, text: &str, words: &str) -> Output {
        let quoted = text
            .split('`')
            .find(|quoted| quoted.starts_with(words))
            .unwrap_or_else(|| panic!("no command {words} in: {text}"));
        let mut shell = Command::new("/bin/sh");
        shell
            .args(["-c", &quoted.replacen("estafette", BINARY, 1)])
            .env_clear()
            .env("HOME", &home.root)
            .env("XDG_RUNTIME_DIR", &home.root);
        shell.output_within(COMMAND_ENDS_WITHIN).unwrap()
    }

    #[test]
    fn given_a_cards_directory_of_its_own_names_the_doctor_run_that_finds_the_damaged_file() {
        let home = Home::empty("own-cards");
        let cards = home.root.join("ana's cards");
        let mut session = home.start_session("session", &["--cards-dir", cards.to_str().unwrap()]);
        session.shake_hands();
        home.run(&[
            "create-card",
            LOCAL,
            "ben",
            "--cards-dir",
            cards.to_str().unwrap(),
        ]);
        let key_file = cards.join("local/ben.key");
        let card_file = cards.join("local/ben.yaml");
        fs::rename(&key_file, home.root.join("ben.key")).unwrap();

        let mut checks_named_by_the_refusal = |code: &str| {
            let refused = session.call("join", &json!({"name": "ben"}));
            assert_eq!(refused["code"], json!(code), "{refused}");
            let message = refused["message"].as_str().unwrap();
            let found = run_as_pasted(&home, message, "estafette doctor local --cards-dir ");
            String::from_utf8(found.stdout).unwrap()
        };

        let keyless = checks_named_by_the_refusal("sidecar_invalid");
        fs::write(&card_file, "handle: [unclosed").unwrap();
        let damaged = checks_named_by_the_refusal("card_invalid");

        assert!(
            keyless.contains(&format!("sidecars\tfail\t{}: ", key_file.display())),
            "{keyless}"
        );
        assert!(
            damaged.contains(&format!("cards\tfail\t{} is ", card_file.display())),
            "{damaged}"
        );
    }

    /// Runs in a shell the one `chmod` the text quotes, which must succeed.
    #[track_caller]
    fn run_the_chmod_in(text: &str) {
        let chmod = text
            .split('`')
            .find(|quoted| quoted.starts_with("chmod "))
            .unwrap_or_else(|| panic!("no chmod in: {text}"));
        let changed = Command::new("/bin/sh")
            .args(["-c", chmod])
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert!(changed.status.success(), "{changed:?}");
    }

    #[test]
    fn the_doctor_fails_a_network_s_file_that_others_can_read_with_the_command_after_which_it_passes()
     {
        let home = Home::empty("ana's file");
        home.create_network_told_by_its_card(LOCAL);
        fs::set_permissions(home.network_file(LOCAL), Permissions::from_mode(0o644)).unwrap();

        let (_, failed) = home.diagnosed(&[]);
        assert!(failed.starts_with("config\tfail\t"), "{failed}");
        run_the_chmod_in(failed.lines().next().unwrap());

        let (_, mended) = home.diagnosed(&[]);
        assert!(
            mended.starts_with(&home.passed_configuration_of(LOCAL)),
            "{mended}"
        );
    }

    /// How a session is given a cards directory of its own.
    #[derive(Clone, Copy, Debug)]
    enum CardsGiven {
        ByFlag,
        ByVariable,
    }

    impl CardsGiven {
        const EVERY_WAY: [Self; 2] = [Self::ByFlag, Self::ByVariable];

        /// Starts a session of the home that is given this way a cards directory whose name a shell takes only in quotes.
        fn start_session(self, home: &mut Home) -> Session {
            let cards = home.root.join("ana's cards").to_str().unwrap().to_owned();
            let mut session = match self {
                Self::ByFlag => home.start_session("session", &["--cards-dir", &cards]),
                Self::ByVariable => {
                    home.variables.push(("ESTAFETTE_CARDS_DIR", cards));
                    home.start_session("session", &[])
                }
            };
            session.shake_hands();
            session
        }
    }

    /// Makes a card of the name in the home's own cards directory and gives its public key.
    #[track_caller]
    fn make_card_among_ones_own(home: &Home, name: &str) -> PublicKey {
        let cards = home.root.join("ana's cards");
        let cards = cards.to_str().unwrap();
        let made = home.run(&["create-card", LOCAL, name, "--cards-dir", cards]);
        let printed = String::from_utf8(made.stdout).unwrap();
        printed.trim_end().parse().unwrap()
    }

    #[test]
    fn given_a_cards_directory_of_its_own_and_a_host_it_cannot_use_names_the_doctor_run_that_tells_why_and_finds_its_card()
     {
        for given in CardsGiven::EVERY_WAY {
            let mut home = Home::empty("own-cards-unopened");
            home.run(&["network", "create", LOCAL]);
            let network_file = home.network_file(LOCAL);
            let without_a_host = fs::read_to_string(&network_file).unwrap();
            let with_an_unusable_host = without_a_host.replace(
                "hosts = []",
                &format!("[[hosts]]\nid = \"{NO_PUBLIC_KEY}\"\nrelay = \"{SILENT_RELAY}\""),
            );
            fs::write(&network_file, with_an_unusable_host).unwrap();
            let mut session = given.start_session(&mut home);
            make_card_among_ones_own(&home, "ben");

            let refused = session.call("join", &json!({"name": "ben"}));

            assert_eq!(refused["code"], json!("unreachable"), "{refused}");
            let message = refused["message"].as_str().unwrap();
            let found = run_as_pasted(&home, message, "estafette doctor ");
            let checks = String::from_utf8(found.stdout).unwrap();
            assert!(
                checks.contains("cards\tpass\tcards valid: 1\n"),
                "{given:?}: {checks}"
            );
            assert!(
                checks.contains(&format!("relays\tfail\tknown host {NO_PUBLIC_KEY} ")),
                "{given:?}: {checks}"
            );
        }
    }

    #[test]
    fn whose_host_does_not_answer_names_on_standard_error_the_doctor_run_that_finds_its_card_and_that_host_told_at_a_refusal_decision_5()
     {
        let mut home = Home::empty("own-cards-rebind");
        home.run(&["network", "create", LOCAL]);
        home.add_host_nobody_runs(LOCAL);
        let mut session = CardsGiven::ByFlag.start_session(&mut home);
        session.take_a_new_card_as("ben");
        let standard_error = session.standard_error.clone();
        let told = || fs::read_to_string(&standard_error).unwrap();
        session.call_until("peers", "line of a rebind", |_listed| {
            told().contains("connecting anew: ")
        });

        let found = run_as_pasted(&home, &told(), "estafette doctor ");

        let checks = String::from_utf8(found.stdout).unwrap();
        assert!(checks.contains("cards\tpass\tcards valid: 1\n"), "{checks}");
        assert!(
            checks.contains(&format!("relays\tfail\t{SILENT_RELAY} does not answer")),
            "{checks}"
        );
    }

    #[test]
    fn has_the_doctor_say_in_a_sentence_what_is_wrong_with_each_card() {
        let home = Home::empty("card-faults");
        home.run(&["network", "create", LOCAL]);
        home.run(&["create-card", LOCAL, "sound"]);
        let cards = home.root.join(".local/share/estafette/cards/local");
        let file_of = |name: &str| cards.join(name);
        for name in ["Bad.yaml", "closed.yaml", "damaged.yaml"] {
            fs::write(file_of(name), "[]").unwrap();
        }
        fs::set_permissions(file_of("closed.yaml"), Permissions::from_mode(0o000)).unwrap();
        let of_garden = fs::read_to_string(file_of("sound.yaml")).unwrap() + "network: garden\n";
        fs::write(file_of("garden.yaml"), of_garden).unwrap();

        let diagnosed = home.run(&["doctor", LOCAL, NO_DEBUG]);

        let shown = |name: &str| file_of(name).display().to_string();
        let faults = [
            format!(
                "{} is not a valid card name: a name starts with a lowercase letter and holds only lowercase letters, digits and hyphens, at most 32 characters",
                shown("Bad.yaml")
            ),
            format!(
                "cannot read {}: Permission denied (os error 13)",
                shown("closed.yaml")
            ),
            format!(
                "{} is not a valid card: card must be exactly one YAML document holding a mapping",
                shown("damaged.yaml")
            ),
            format!(
                "{} is not usable here: names network garden, not this one",
                shown("garden.yaml")
            ),
        ];
        let told = String::from_utf8(diagnosed.stdout).unwrap();
        assert_eq!(
            told.lines().nth(1).unwrap(),
            format!("cards\tfail\t{}", faults.join("; "))
        );
    }

    #[test]
    fn given_a_relative_cards_directory_names_a_command_that_works_from_elsewhere() {
        let home = Home::empty("relative-cards");
        home.run(&["network", "create", LOCAL]);
        let cards = home.root.join("cards");
        fs::create_dir(&cards).unwrap();
        let cards = cards.canonicalize().unwrap();
        let from_the_home = |arguments: &[&str]| {
            home.command(arguments)
                .current_dir(&home.root)
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap()
        };
        from_the_home(&["create-card", LOCAL, "operator", "--cards-dir", "cards"]);
        let key_file = cards.join("local/operator.key");
        fs::rename(&key_file, home.root.join("operator.key")).unwrap();

        let refused = first_line_told(&from_the_home(&[
            "test-send",
            LOCAL,
            "ben",
            "hi",
            "--cards-dir",
            "cards",
            NO_DEBUG,
        ]));

        assert!(
            refused.contains(&format!(" --cards-dir '{}'`", cards.display())),
            "{refused}"
        );
        fs::rename(
            cards.join("local/operator.yaml"),
            home.root.join("operator.yaml"),
        )
        .unwrap();
        let made = run_as_pasted(&home, &refused, "estafette create-card ");
        assert!(made.status.success(), "{made:?}");
        assert!(key_file.exists());
    }

    #[test]
    fn a_test_send_without_the_operator_s_key_file_goes_on_after_the_act_it_names() {
        let home = Home::empty("operator-key");
        home.run(&["network", "create", LOCAL]);
        home.run(&["create-card", LOCAL, "operator"]);
        let cards = home.root.join(".local/share/estafette/cards/local");
        fs::remove_file(cards.join("operator.key")).unwrap();
        let test_send = ["test-send", LOCAL, "ben", "hi", NO_DEBUG];

        let refused = first_line_told(&home.run(&test_send));
        fs::rename(cards.join("operator.yaml"), home.root.join("operator.yaml")).unwrap();
        let made = run_as_pasted(&home, &refused, "estafette create-card ");
        let sent = first_line_told(&home.run(&test_send));

        assert_eq!(
            refused,
            format!(
                "{}: the card's key file is missing: restore it from your backup, or move `{}` to another place and make the card anew with `estafette create-card local operator`, which the others then see as a new member",
                cards.join("operator.key").display(),
                cards.join("operator.yaml").display()
            )
        );
        assert!(made.status.success(), "{made:?}");
        assert!(
            sent.starts_with("the message was not delivered: No present member has that name"),
            "{sent}"
        );
    }

    #[test]
    fn a_test_send_names_the_operator_s_key_file_once_whatever_is_wrong_with_it() {
        let home = Home::empty("operator-key-damaged");
        home.run(&["network", "create", LOCAL]);
        home.run(&["create-card", LOCAL, "operator"]);
        let key_file = home
            .root
            .join(".local/share/estafette/cards/local/operator.key");
        let key = fs::read_to_string(&key_file).unwrap();
        fs::write(&key_file, format!("{key}zz")).unwrap();

        let refused = first_line_told(&home.run(&["test-send", LOCAL, "ben", "hi", NO_DEBUG]));

        assert_eq!(
            refused,
            format!(
                "{}: the card's key file holds 64 or more hexadecimal characters, but not a key's 64 alone: leave in it the 64 characters of its key and nothing else, with at most one newline after them",
                key_file.display()
            )
        );
    }

    #[test]
    fn given_a_port_or_an_address_to_announce_without_a_host_ends_as_a_usage_error_before_it_makes_anything_decision_6()
     {
        for (tag, networks, refusal) in [
            ("flags-none", &[][..], flags_refused_without_a_network()),
            (
                "flags-only",
                &["garden"],
                flags_refused_without_a_host("garden"),
            ),
            (
                "flags-local",
                &["garden", LOCAL],
                flags_refused_without_a_host(LOCAL),
            ),
        ] {
            let home = Home::empty(tag);
            for network in networks {
                home.create_network_told_by_its_card(network);
            }
            home.make_base_directories();
            let paths_before = home.paths();
            for flags in [
                &["--udp-port", "4242"][..],
                &["--announce", ANNOUNCED_ADDRESS],
                &["--udp-port", "4242", "--announce", ANNOUNCED_ADDRESS],
            ] {
                let refused = home.run(&[&["mcp", NO_DEBUG], flags].concat());

                assert_eq!(
                    (
                        refused.status.code(),
                        String::from_utf8(refused.stderr).unwrap()
                    ),
                    (Some(USAGE_ERROR_CODE), refusal.clone()),
                    "{tag} {flags:?}"
                );
                assert_eq!(home.paths(), paths_before, "{tag} {flags:?}");
            }
        }
    }

    #[test]
    fn refused_a_port_on_an_empty_home_starts_with_it_once_the_commands_of_the_refusal_are_typed_decision_6()
     {
        let home = Home::empty("flags-advice");
        let port = port_for_one_test().to_string();
        let refused = home.run(&["mcp", NO_DEBUG, "--udp-port", &port]);
        let refusal = String::from_utf8(refused.stderr).unwrap();
        let commands: Vec<&str> = refusal
            .split('`')
            .filter_map(|quoted| quoted.strip_prefix("estafette "))
            .collect();
        let host_line = line_of_a_host_nobody_runs();

        for command in &commands {
            let (words, is_given_a_host) = command
                .strip_suffix(HOST_LINE_PLACEHOLDER)
                .map_or((*command, false), |words| (words, true));
            let typed: Vec<&str> = words
                .split_whitespace()
                .chain(is_given_a_host.then_some(host_line.as_str()))
                .collect();
            let ran = home.run(&typed);
            assert!(ran.status.success(), "{command}: {ran:?}");
        }

        assert_eq!(commands.len(), 2, "{refusal}");
        let mut session = home.start_session("session", &["--udp-port", &port]);
        session.shake_hands();
    }

    #[test]
    fn joins_with_new_by_a_card_whose_key_no_other_machine_has_decision_10() {
        let public_keys = ["first-key", "second-key"].map(|tag| {
            let home = Home::empty(tag);
            let mut session = home.start_session("session", &[]);
            session.take_part_as("ana");
            home.run(&["list-cards", LOCAL]).stdout
        });

        let [first, second] = public_keys;
        assert_ne!(first, second);
    }

    #[test]
    fn makes_a_network_whose_secret_no_other_machine_has_decision_8() {
        let [first, second] = ["first-secret", "second-secret"].map(|tag| {
            let home = Home::empty(tag);
            let mut session = home.start_session("session", &[]);
            session.shake_hands();
            NetworkConfig::load(&home.network_file(LOCAL))
                .unwrap()
                .secret
        });

        assert!(first != second, "two machines made the same secret");
    }
}
