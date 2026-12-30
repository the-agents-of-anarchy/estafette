#[cfg(test)]
#[path = "common/bounded_command.rs"]
mod bounded_command;
#[cfg(test)]
#[path = "support/driven_runtime.rs"]
mod driven_runtime;
#[cfg(test)]
#[path = "common/files_of_a_home.rs"]
mod files_of_a_home;
#[cfg(test)]
#[path = "common/fresh_directory.rs"]
mod fresh_directory;
#[cfg(test)]
#[path = "support/gated_endpoint.rs"]
mod gated_endpoint;
#[cfg(test)]
#[path = "common/inbox_socket.rs"]
mod inbox_socket;
#[cfg(test)]
#[path = "common/left_message.rs"]
mod left_message;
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
#[path = "common/port_for_one_test.rs"]
mod port_for_one_test;
#[cfg(test)]
#[path = "common/real_keeper.rs"]
mod real_keeper;
#[cfg(test)]
#[path = "common/remove_scratch.rs"]
mod remove_scratch;
#[cfg(test)]
#[path = "common/runtime_directory_without_locks.rs"]
mod runtime_directory_without_locks;
#[cfg(test)]
#[path = "common/rust_sources.rs"]
mod rust_sources;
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
#[path = "common/this_process_directory.rs"]
mod this_process_directory;

#[path = "common/tools_that_need_a_name.rs"]
mod tools_that_need_a_name;
#[cfg(test)]
#[path = "common/usual_line.rs"]
mod usual_line;
#[cfg(test)]
#[path = "common/wall_clock.rs"]
mod wall_clock;

/// A session that asks its keeper for its network and its key, sections 1, 2, 3 and 7 of spec/what-estafette-is-handed.md, through the shipped binary.
#[cfg(test)]
mod a_session_that_asks_its_keeper {
    use std::collections::HashMap;
    use std::fs::{self, Permissions};
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::time::{Duration, Instant};

    use estafette::config::NetworkConfig;
    use estafette::crypto::NetworkSecret;
    use estafette::handle::LOCAL_NETWORK;
    use estafette::invite::render_invitation;
    use estafette::keys::{
        parse_network_secret, parse_public_key, render_network_secret, render_public_key,
        render_secret_key,
    };
    use estafette::session_keys::HandedKey;
    use estafette::wire::{HostAddr, Invitation, Version, WirePublicKey, WireRelayUrl};
    use estafette_trace::Variable;
    use iroh::SecretKey;
    use nix::errno::Errno;
    use nix::sys::signal::{Signal, kill, killpg};
    use nix::unistd::Pid;
    use serde_json::{Value, json};

    use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
    use super::files_of_a_home::{CARDS_OF_LOCAL_FROM_HOME, NETWORKS_FROM_HOME};
    use super::mcp_session::Session;
    use super::member_options::{CARD_OPTION, NAME_OPTION};
    use super::name_in_use::NAME_IN_USE;
    use super::real_keeper::real_keeper;
    use super::remove_scratch::remove_scratch;
    use super::rust_sources::rust_sources_beneath;
    use super::this_process_directory::fresh_directory_of_this_process_in;
    use super::usual_line::told_beside_the_usual_line;

    #[cfg(feature = "relay")]
    mod a_host_beside_a_keeper;
    mod asked_once_for_each_thing;
    mod asking_as_it_joins;
    mod commands_beside_a_session;
    mod ended_by_a_signal;
    mod holding_its_member;
    mod keeping_the_hosts;
    mod meeting_by_the_kept_keys;
    mod refused_by_the_real_keeper;
    mod refused_or_failed;
    mod remembering_whom_it_met;
    mod showing_its_card;
    mod staying_in_its_network;
    mod telling_no_secret;

    const ESTAFETTE: &str = env!("CARGO_BIN_EXE_estafette");
    /// A keeper that names its home on its own command line, writes down how it was run, then does in a process beneath it what the test put into the file of the verb, else what the real keeper does in a home of its own.
    const STAND_IN: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/a_session_that_asks_its_keeper/stand-in-keeper"
    );
    /// Where each run of the stand-in writes itself down by its process id, which is that of its process group.
    const STAND_IN_RUNS: &str = "runs";
    /// Where those runs are moved to be ended, so that a run that starts from then on cannot write itself down and stops.
    const STAND_IN_RUNS_TO_END: &str = "runs-to-end";
    /// The parent of a scratch home, short enough for an inbox socket's path beneath it to fit a socket address.
    const SHORT_SCRATCH_PARENT: &str = "/tmp";
    const KEEPER_OPTION: &str = "--keeper";
    const NO_DEBUG: &str = "--no-debug";
    const KEY_VARIABLE: &str = Variable::MemberKey.name();
    const SESSION_MARK_VARIABLE: &str = Variable::SessionMark.name();
    const INVITATION_VARIABLE: &str = Variable::Invitation.name();
    const NETWORK_VARIABLE: &str = Variable::Network.name();
    /// The network that the tests' invitation names.
    const INVITED_NETWORK: &str = "invited";
    /// The relay of a host that nobody runs.
    const RELAY_NOBODY_RUNS: &str = "https://relay.estafette.invalid/";
    const CARDS_FROM_HOME: &str = ".local/share/estafette/cards";
    /// The program that lists the processes of this machine.
    const PROCESS_STATUS_PROGRAM: &str = "ps";
    /// The states in which `ps` shows a process that has ended: waiting to be reaped, or exiting.
    const ENDED_STATES: [char; 2] = ['Z', 'E'];
    const PRIVATE_DIRECTORY_MODE: u32 = 0o700;
    const CLOSED_DIRECTORY_MODE: u32 = 0o000;
    const HELD_BY_A_LIVING_SESSION: i32 = 4;
    /// The verb that a session in a network without a host goes on asking its keeper.
    const MEMBERS: &str = "members";
    /// The verb by which a session asks at its join for the members met.
    const CARDS: &str = "cards";
    /// The verb by which a session hands over the members met.
    const KEEP_CARDS: &str = "keep-cards";
    /// How soon a name is free once its session is gone.
    const FREE_WITHIN: Duration = Duration::from_secs(1);
    /// How long what another process does may take to be seen: chosen, not measured, far above any of it.
    const SEEN_WITHIN: Duration = Duration::from_secs(20);
    /// How long the ending of a session takes that no keeper holds up: 5 seconds to depart, with room for all that stands around them and less than a keeper has for an answer after them.
    const ENDS_WITHIN: Duration = Duration::from_secs(8);
    /// What a session writes where its keeper gives no key of a member and none was read before.
    const NO_MEMBER_READ: &str = "the members kept here could not be read, and none were read before, so no session of this machine is looked for: ";
    /// The refusal of a network's name typed beside a keeper.
    const NAME_BESIDE_THE_KEEPER: &str = "error: beside a keeper the network is the one that the invitation in ESTAFETTE_INVITATION names, else the keeper's, so its name is left out of the call";
    /// The refusal of a cards directory beside a keeper.
    const CARDS_DIRECTORY_BESIDE_THE_KEEPER: &str =
        "error: the argument '--keeper <PATH>' cannot be used with '--cards-dir <CARDS_DIR>'";
    /// What a keeper does that gives the key written beside it, and holds it as long as it is asked to.
    const GIVES_THE_KEY_WRITTEN_THERE: &str = "cat \"$STAND_IN/key.text\"\nexec cat > /dev/null";

    /// Asks until there is an answer, failing with what was awaited when the bound runs out.
    fn found_in_time<Found>(awaited: &str, look: impl Fn() -> Option<Found>) -> Found {
        found_within(SEEN_WITHIN, awaited, look)
    }

    /// Asks until there is an answer, failing with what was awaited when the given bound runs out.
    fn found_within<Found>(
        within: Duration,
        awaited: &str,
        look: impl Fn() -> Option<Found>,
    ) -> Found {
        let asked_first = Instant::now();
        loop {
            if let Some(found) = look() {
                return found;
            }
            assert!(
                asked_first.elapsed() < within,
                "no {awaited} within {within:?}"
            );
            std::thread::yield_now();
        }
    }

    /// Sends the signal to the process that the test started.
    fn send_signal(process_id: u32, signal: Signal) {
        kill(Pid::from_raw(i32::try_from(process_id).unwrap()), signal).unwrap();
    }

    /// Sends the signal to the group that the process leads, as a terminal does to the command in front.
    fn send_signal_to_its_group(process_id: u32, signal: Signal) {
        killpg(Pid::from_raw(i32::try_from(process_id).unwrap()), signal).unwrap();
    }

    /// The text a key is handed to a session in.
    fn handed_text_of(key: &SecretKey) -> String {
        HandedKey::of(key.clone()).text()
    }

    /// The command line of every process that has not ended, by its id, as one listing by the program tells them.
    fn running_processes(process_status_program: &str) -> io::Result<HashMap<Pid, String>> {
        let listed = Command::new(process_status_program)
            .args(["-axww", "-o", "pid=,stat=,command="])
            .output_within(COMMAND_ENDS_WITHIN)?;
        if !listed.status.success() {
            return Err(io::Error::other(format!(
                "{process_status_program} listed no processes: {}",
                listed.status
            )));
        }
        let lines = String::from_utf8_lossy(&listed.stdout);
        Ok(lines.lines().filter_map(running_process_on).collect())
    }

    /// The id and the command line, set off by spaces, of the process on a line of `ps`, none once it has ended.
    fn running_process_on(line: &str) -> Option<(Pid, String)> {
        let mut fields = line.split_whitespace();
        let process_id = Pid::from_raw(fields.next()?.parse().ok()?);
        let ended = fields.next()?.contains(ENDED_STATES);
        let command = fields.collect::<Vec<_>>().join(" ");
        (!ended).then(|| (process_id, format!(" {command} ")))
    }

    /// Kills the group until no process of it is left to signal, since a child forked while a signal is sent misses it.
    fn end_the_group(group: Pid) -> io::Result<()> {
        let killed_first = Instant::now();
        while killed_first.elapsed() < SEEN_WITHIN {
            match killpg(group, Signal::SIGKILL) {
                Ok(()) => std::thread::yield_now(),
                Err(Errno::ESRCH | Errno::EPERM) => return Ok(()),
                Err(unended) => return Err(unended.into()),
            }
        }
        Err(io::Error::other(format!(
            "no end of process group {group} within {SEEN_WITHIN:?}"
        )))
    }

    /// Whether no process of the group is left, not even one that has ended and waits to be reaped.
    fn has_no_process(group: Pid) -> bool {
        killpg(group, None) == Err(Errno::ESRCH)
    }

    /// Whether nothing that runs is left of the group, which macOS tells of ended processes not yet reaped by refusing the signal.
    fn has_nothing_that_runs(group: Pid) -> bool {
        matches!(killpg(group, None), Err(Errno::ESRCH | Errno::EPERM))
    }

    /// A key as a keeper prints it.
    fn printed_key(key: &SecretKey) -> String {
        handed_text_of(key) + "\n"
    }

    /// The home of a person on a machine of its own, with that of the keeper apart from it, removed when dropped.
    struct Home {
        root: PathBuf,
        variables: Vec<(&'static str, String)>,
        closed: Vec<PathBuf>,
        process_status_program: &'static str,
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let ended = self.end_the_runs_of_the_stand_in();
            for directory in &self.closed {
                drop(fs::set_permissions(
                    directory,
                    Permissions::from_mode(PRIVATE_DIRECTORY_MODE),
                ));
            }
            let removed = remove_scratch(&self.root);
            assert!(removed.is_ok() || std::thread::panicking(), "{removed:?}");
            assert!(ended.is_ok() || std::thread::panicking(), "{ended:?}");
        }
    }

    impl Home {
        /// A home that holds nothing beside a keeper that keeps nothing yet.
        fn empty(tag: &str) -> Self {
            let root = fresh_directory_of_this_process_in(
                Path::new(SHORT_SCRATCH_PARENT),
                &format!("sk-{tag}"),
            )
            .unwrap();
            let home = Self {
                root,
                variables: Vec::new(),
                closed: Vec::new(),
                process_status_program: PROCESS_STATUS_PROGRAM,
            };
            fs::create_dir_all(home.of_the_keeper().join(STAND_IN_RUNS)).unwrap();
            home
        }

        /// The home the keeper keeps its files in.
        fn of_the_keeper(&self) -> PathBuf {
            self.root.join("keeper")
        }

        /// Whether the group that the process led is this home's still: that process has ended, or runs as this home's stand-in.
        fn leads_no_group_of_others(&self, running: &HashMap<Pid, String>, first: Pid) -> bool {
            let of_this_home = format!(" {} ", self.of_the_keeper().display());
            running
                .get(&first)
                .is_none_or(|command| command.contains(&of_this_home))
        }

        /// Ends the process group of every run of the stand-in, with all that it started, leaving a group that is another's by now.
        fn end_the_runs_of_the_stand_in(&self) -> io::Result<()> {
            let to_end = self.of_the_keeper().join(STAND_IN_RUNS_TO_END);
            fs::rename(self.of_the_keeper().join(STAND_IN_RUNS), &to_end)?;
            let running = running_processes(self.process_status_program)?;
            for run in fs::read_dir(to_end)? {
                let group = run?.file_name().to_string_lossy().parse();
                let group = Pid::from_raw(group.map_err(io::Error::other)?);
                if self.leads_no_group_of_others(&running, group) {
                    end_the_group(group)?;
                }
            }
            Ok(())
        }

        /// This home with the variable set for every session from here on.
        fn with_variable(mut self, name: &'static str, value: &str) -> Self {
            self.variables.push((name, value.to_owned()));
            self
        }

        /// This home, whose keeper does what the shell lines say when it is asked the verb, in place of what the real one does.
        fn with_keeper_doing(self, verb: &str, lines: &str) -> Self {
            self.have_the_keeper_do(verb, lines);
            self
        }

        /// Has the keeper do what the shell lines say when it is asked the verb from here on.
        fn have_the_keeper_do(&self, verb: &str, lines: &str) {
            fs::write(self.of_the_keeper().join(verb), format!("{lines}\n")).unwrap();
        }

        /// A pipe of the name beside the keeper's files, held open so that whoever opens it waits for a line and not for the other end.
        fn pipe_to_the_keeper(&self, name: &str) -> fs::File {
            let pipe = self.of_the_keeper().join(name);
            let made = Command::new("mkfifo")
                .arg(&pipe)
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap();
            assert!(made.status.success(), "{made:?}");
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(pipe)
                .unwrap()
        }

        /// This home with the key where the lines of a stand-in find it, printed on a line of its own.
        fn with_key(self, key: &SecretKey) -> Self {
            fs::write(self.of_the_keeper().join("key.text"), printed_key(key)).unwrap();
            self
        }

        /// This home whose keeper hands out the network, which names no host.
        fn with_network(self, network: &NetworkConfig) -> Self {
            let text = network.validated_text(Path::new("the network")).unwrap();
            fs::write(self.of_the_keeper().join("network.text"), text).unwrap();
            self.with_keeper_doing("network", "cat \"$STAND_IN/network.text\"")
        }

        /// This home with the directory beneath it made and closed to its user.
        fn with_closed(mut self, directory: &str) -> Self {
            let directory = self.root.join(directory);
            fs::create_dir_all(&directory).unwrap();
            for made in directory
                .ancestors()
                .take_while(|made| **made != *self.root)
            {
                fs::set_permissions(made, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();
            }
            fs::set_permissions(&directory, Permissions::from_mode(CLOSED_DIRECTORY_MODE)).unwrap();
            self.closed.push(directory);
            self
        }

        /// The program with this home, its variables and what the stand-in needs as its whole environment.
        fn command(&self, program: &Path, arguments: &[&str]) -> Command {
            let mut command = Command::new(program);
            command
                .args(arguments)
                .env_clear()
                .env("HOME", &self.root)
                .env("XDG_RUNTIME_DIR", &self.root)
                .env("PATH", "/usr/bin:/bin")
                .env("STAND_IN", self.of_the_keeper())
                .env("REAL_KEEPER", real_keeper())
                .envs(self.variables.iter().map(|(name, value)| (name, value)));
            command
        }

        /// Has the real keeper do what a person types to it.
        fn type_to_the_keeper(&self, arguments: &[&str]) {
            let ended = self.typed_to_the_keeper(arguments);
            assert!(ended.status.success(), "{:?}", ended.status);
        }

        /// The output of estafette run to its end.
        fn estafette(&self, arguments: &[&str]) -> Output {
            self.command(Path::new(ESTAFETTE), arguments)
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap()
        }

        /// A session of the stand-in keeper that has shaken hands, its standard error kept in a file under the label.
        fn session(&self, label: &str, arguments: &[&str]) -> Session {
            let mut every_argument = vec!["mcp", KEEPER_OPTION, STAND_IN];
            every_argument.extend(arguments);
            self.started(label, self.command(Path::new(ESTAFETTE), &every_argument))
        }

        /// A session of the real keeper, started by its own path, which keeps its files in this home.
        fn session_of_the_real_keeper(&self, label: &str) -> Session {
            let keeper = real_keeper();
            let arguments = ["mcp", NO_DEBUG, KEEPER_OPTION, keeper.to_str().unwrap()];
            self.started(label, self.command(Path::new(ESTAFETTE), &arguments))
        }

        /// A session that asks the real keeper of the files which the stand-in works on, past the stand-in.
        fn session_past_the_stand_in(&self, label: &str) -> Session {
            self.started(label, self.server_past_the_stand_in())
        }

        /// A session as `session_past_the_stand_in` starts, in the network of the name.
        fn session_past_the_stand_in_of(&self, network: &str, label: &str) -> Session {
            let mut command = self.server_past_the_stand_in();
            command.env(NETWORK_VARIABLE, network);
            self.started(label, command)
        }

        /// The server that asks the real keeper of the files which the stand-in works on, handed no key.
        fn server_past_the_stand_in(&self) -> Command {
            let keeper = real_keeper();
            let arguments = ["mcp", NO_DEBUG, KEEPER_OPTION, keeper.to_str().unwrap()];
            let mut command = self.command(Path::new(ESTAFETTE), &arguments);
            command
                .env("HOME", self.of_the_keeper())
                .env_remove(KEY_VARIABLE);
            command
        }

        /// The session of the command once it has shaken hands.
        fn started(&self, label: &str, mut command: Command) -> Session {
            let mut session =
                Session::start(&mut command, self.root.join(format!("{label}.stderr")));
            session.shake_hands();
            session
        }

        /// What the keeper was asked so far, a line for each run.
        fn asked(&self) -> Vec<String> {
            fs::read_to_string(self.of_the_keeper().join("asked"))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }

        /// What the keeper was asked so far but for its members, whose keys a session in a network without a host goes on asking for, and for those met.
        fn asked_but_for_members(&self) -> Vec<String> {
            let mut asked = self.asked();
            asked.retain(|line| ![MEMBERS, CARDS, KEEP_CARDS].contains(&line.as_str()));
            asked
        }

        /// Waits until a session has taken the keys of its members from an answer that the keeper gave after this call.
        fn wait_until_members_were_taken(&self) {
            const ROUNDS_UNTIL_TAKEN: usize = 2;
            let so_far = self.times_asked(MEMBERS);
            found_in_time("two more rounds of the session", || {
                (self.times_asked(MEMBERS).saturating_sub(so_far) >= ROUNDS_UNTIL_TAKEN)
                    .then_some(())
            });
        }

        /// Requires that no network was made or joined, neither in this home nor at the keeper.
        fn assert_no_network_was_made(&self) {
            for home in [&self.root, &self.of_the_keeper()] {
                assert!(!home.join(NETWORKS_FROM_HOME).exists());
            }
        }

        /// The environment of every run of the keeper so far, whatever it was asked.
        fn environments_of_the_keeper(&self) -> String {
            fs::read_to_string(self.of_the_keeper().join("environment")).unwrap()
        }

        /// How often the keeper was asked so.
        fn times_asked(&self, asked: &str) -> usize {
            self.asked().iter().filter(|line| *line == asked).count()
        }

        /// The output of the real keeper that was asked the words where it keeps its files, run to its end.
        fn typed_to_the_keeper(&self, arguments: &[&str]) -> Output {
            self.command(&real_keeper(), arguments)
                .env("HOME", self.of_the_keeper())
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap()
        }

        /// How the real keeper ends that is asked for the name's key and let go of it at once.
        fn end_of_a_look_at(&self, name: &str) -> Option<i32> {
            self.typed_to_the_keeper(&["key", name]).status.code()
        }

        /// Requires the name to be held, then to be free within a second of what ends its session.
        fn assert_free_within_a_second_of(&self, name: &str, ending: impl FnOnce()) {
            assert_eq!(self.end_of_a_look_at(name), Some(HELD_BY_A_LIVING_SESSION));
            ending();
            self.assert_soon_free(name);
        }

        /// Requires the name to be free within a second from now.
        fn assert_soon_free(&self, name: &str) {
            let ended = Instant::now();
            while self.end_of_a_look_at(name) != Some(0) {
                assert!(ended.elapsed() < FREE_WITHIN, "{name} is still held");
            }
            assert!(ended.elapsed() < FREE_WITHIN, "{:?}", ended.elapsed());
        }

        /// The texts of every trace file beneath this home.
        fn trace_texts(&self) -> Vec<String> {
            let mut unread = vec![self.root.join(".local/share/estafette")];
            let mut texts = Vec::new();
            while let Some(directory) = unread.pop() {
                for entry in fs::read_dir(directory).into_iter().flatten() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        unread.push(path);
                    } else {
                        texts.push(String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned());
                    }
                }
            }
            texts
        }
    }

    /// A network without a host, with the key of its owner.
    fn network_without_a_host() -> (NetworkConfig, SecretKey) {
        let owner = SecretKey::generate();
        let network = NetworkConfig {
            secret: render_network_secret(&NetworkSecret::from_bytes(
                SecretKey::generate().to_bytes(),
            )),
            owner: render_public_key(&owner.public()),
            hosts: Vec::new(),
        };
        (network, owner)
    }

    /// The line of an invitation to the network, whose one host nobody runs.
    fn line_of_an_invitation_to(network: &NetworkConfig) -> String {
        line_of_an_invitation_naming(
            &WirePublicKey::from(SecretKey::generate().public()),
            RELAY_NOBODY_RUNS,
            network,
        )
    }

    /// The line of an invitation to the network that names the one host at the relay.
    fn line_of_an_invitation_naming(
        host: &WirePublicKey,
        relay: &str,
        network: &NetworkConfig,
    ) -> String {
        render_invitation(&Invitation {
            v: Version::CURRENT,
            network: INVITED_NETWORK.to_owned(),
            secret: parse_network_secret(&network.secret).unwrap(),
            owner: WirePublicKey::from(parse_public_key(&network.owner).unwrap()),
            hosts: vec![HostAddr {
                v: Version::CURRENT,
                id: *host,
                relay: WireRelayUrl::try_from(relay.to_owned()).unwrap(),
            }],
        })
        .unwrap()
    }

    /// Requires the two sessions, by their members' names, to list each other and each to deliver to the other.
    fn assert_deliver_both_ways(
        (first, first_name): (&mut Session, &str),
        (second, second_name): (&mut Session, &str),
    ) {
        first.wait_until_here(second_name);
        first.delivers_to(second, second_name);
        second.wait_until_here(first_name);
        second.delivers_to(first, first_name);
    }

    /// What is written to standard error once a keeper failed so at `members` before it ever told a member.
    fn line_of_no_member_read(told: &str) -> String {
        format!("{NO_MEMBER_READ}{told}\n")
    }

    /// The code and the message that a tool's failure tells.
    fn failure(code: &str, message: &str) -> Value {
        json!({"code": code, "message": message})
    }

    /// The lines of what was written to standard error that hold the words.
    fn lines_holding(told: &str, words: &str) -> String {
        told.split_inclusive('\n')
            .filter(|line| line.contains(words))
            .collect()
    }

    /// The lines that the session wrote to standard error so far that hold the words.
    fn lines_told_with(session: &Session, words: &str) -> String {
        lines_holding(&session.standard_error(), words)
    }

    /// Every signal to a process group of a test is sent from this file, where a group is killed until it is empty.
    #[test]
    fn signals_a_process_group_from_no_test_file_but_this_one() {
        const GROUP_SIGNAL_CALL: &str = "killpg";
        let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");

        let naming: Vec<PathBuf> = rust_sources_beneath(&tests)
            .unwrap()
            .into_iter()
            .filter(|source| {
                fs::read_to_string(source)
                    .unwrap()
                    .contains(GROUP_SIGNAL_CALL)
            })
            .collect();

        assert_eq!(naming, [tests.join("binary_session_keeper.rs")]);
    }

    #[test]
    fn meets_as_the_member_its_keeper_makes_a_session_that_reads_the_same_files_itself() {
        let home = Home::empty("made");

        let mut anna = home.session_of_the_real_keeper("anna");
        anna.take_a_new_card_as("anna");
        let mut ben = home.started(
            "ben",
            home.command(Path::new(ESTAFETTE), &["mcp", NO_DEBUG]),
        );
        ben.take_a_new_card_as("ben");

        assert_deliver_both_ways((&mut ben, "ben"), (&mut anna, "anna"));
    }
}
