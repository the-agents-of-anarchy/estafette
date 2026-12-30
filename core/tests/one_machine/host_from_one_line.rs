use std::fs::{self, File};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use data_encoding::HEXLOWER;
use estafette::cli::host_setup::RUN_PREPARED_HOST_COMMAND;
use estafette::config::NetworkConfig;
use estafette::dirs::{DirectoryFilesystem, OperatingSystemFilesystem};
use estafette::invite::{parse_host_line, render_host_line};
use estafette::keys::parse_secret_key;
use estafette::wire::{HostAddr, Version, WireRelayUrl};
use iroh::EndpointId;
use serde_json::Value;

use crate::bounded_lines::first_lines_within;
use crate::events_lines::{KIND_FIELD, PEER_FIELD, is_accepted_payload_of, short_id_of_node};
use crate::host_behind_a_proxy::{
    ADDRESS_LINE_WITHIN, BEHIND_PROXY_OPTION, CertifiedHost, DOMAIN_LEADING_NOWHERE,
    FAILURE_EXIT_CODE, HEALTH_PATH, HOST_LABEL, HTTP_OK, NEIGHBOR_GAINED_WITHIN, NEIGHBOR_UP_EVENT,
    RunningHost, USAGE_ERROR_EXIT_CODE, events_of_the_host_on, free_tcp_port, status_line_of,
    web_proxy_every_run_goes_through,
};
use crate::local_network::{AMY, LocalNetwork, NETWORK};
use crate::mcp_server::{JOIN_TOOL, call_succeeded, join_arguments};
use crate::member::{LOOPBACK, Member, loopback_address, terminate};
use crate::member_events::MemberEvents;
use crate::real_keeper::real_keeper;
use crate::scratch_machine::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use crate::scratch_machine::owned_process::OwnedProcess;
use crate::scratch_machine::{KeptFilesPolicy, ScratchMachine, asking};

/// The event a member records for each payload it takes from the topic (spec/observability.md decision 6).
const PAYLOAD_ACCEPTED_EVENT: &str = "gossip.payload_accepted";
/// The kind of the record a host broadcasts (spec 3.7).
pub const INFRASTRUCTURE_KIND: &str = "infrastructure";
/// How long a member may take to hear a host's record once a node they both know links them: chosen, not measured, far above the 5 s between two records.
pub const RECORD_HEARD_WITHIN: Duration = Duration::from_secs(30);
/// How long two hosts may take to hear each other once one of them was started again: chosen, not measured, far above the 10 s without a record after which a host looks for another.
const HOSTS_HEAR_EACH_OTHER_WITHIN: Duration = Duration::from_secs(90);
/// The option that has a run write no debug files.
const NO_DEBUG_OPTION: &str = "--no-debug";
/// How long a host may take from a SIGTERM to its exit.
const SPEC_HOST_ENDS_AFTER_SIGTERM_WITHIN: Duration = Duration::from_secs(10);
/// A second domain no resolver answers, for a second host of one network.
const SECOND_DOMAIN: &str = "second.estafette.invalid";
/// A certificate file that certifies no host.
const OTHER_CERTIFICATE: &str = "00\n";
/// How many directories lie from a host file up to the data base directory: `estafette/infra/` and the file.
const DIRECTORIES_FROM_A_HOST_FILE_TO_THE_DATA_BASE: usize = 3;
/// How long a part of the line, past its prefix, a refusal is searched for.
const LINE_PART_SEARCHED_FOR: usize = 16;
/// A network secret no network was created with.
const ANOTHER_SECRET: &str = "1111111111111111111111111111111111111111111111111111111111111111";
/// The text a setup line starts with.
const SETUP_LINE_PREFIX: &str = "estafette-host-setup-1:";
const HOST_SETUP_VARIABLE: &str = "ESTAFETTE_HOST_SETUP";
/// How many times a test starts two hosts at once: chosen, some tens, since the one that lost the race failed in each of 15 rounds measured before.
const ROUNDS_OF_TWO_STARTS_AT_ONCE: usize = 30;
/// How the system words a write that finds a file in its place.
const FILE_EXISTS: &str = "File exists";
/// What a refusal of a setup line that is not whole here says to do.
const PUT_THE_WHOLE_LINE_IN: &str = ". Put the whole setup line in it, from where you keep it";
/// What every refusal of a setup line ends with.
const WHAT_A_LOST_LINE_LEAVES: &str = ". If it is lost, a host that has run starts from its own files, where it ran: `ESTAFETTE_NETWORK=<network> estafette-keeper run run-infrastructure <bind IP> <domain>`, with `--behind-proxy <port>` if it had that. Those are its key and its certificate, so where the network has no file there, first join it with `estafette-keeper network join '<invitation>'`. With neither line nor files, make a line for a domain that has had no host: `estafette-keeper network prepare-host <network> <domain>`, where the network's owner key is kept\n";

/// A network on its owner's machine with one host prepared for it, and the fresh machine that host is to run on.
struct PreparedHost {
    owner: LocalNetwork,
    setup_line: String,
    machine: ScratchMachine,
}

impl PreparedHost {
    /// Creates a network and prepares a host of the domain leading nowhere for it, as a person types it to the keeper.
    fn of_a_fresh_network(test_tag: &str) -> Self {
        let kept_files_policy = KeptFilesPolicy::from_environment();
        let owner = LocalNetwork::create(test_tag, &kept_files_policy);
        let setup_line = owner.machine().type_to_the_keeper(&[
            "network",
            "prepare-host",
            NETWORK,
            DOMAIN_LEADING_NOWHERE,
        ]);
        let machine = ScratchMachine::fresh(&format!("{test_tag}h"), NETWORK, &kept_files_policy);
        Self {
            owner,
            setup_line: setup_line.trim_end().to_owned(),
            machine,
        }
    }

    /// The node id the owner's file gives the prepared host.
    fn host_id(&self) -> EndpointId {
        let config_file = self
            .owner
            .machine()
            .directories()
            .network_config_file(&NETWORK.parse().unwrap());
        let config = NetworkConfig::load(&config_file).unwrap();
        EndpointId::from_bytes(config.hosts[0].id.as_bytes()).unwrap()
    }

    /// Starts the prepared host behind a proxy and waits for the line it prints at its start.
    #[track_caller]
    fn started(&self, port: u16) -> RunningHost {
        let (process, printed) = self.machine.start_printing_lines(
            &mut self.command(port),
            HOST_LABEL,
            ADDRESS_LINE_WITHIN,
        );
        RunningHost { process, printed }
    }

    /// The command that runs the prepared host from its setup line, its relay on the loopback port.
    fn command(&self, port: u16) -> Command {
        prepared_host_command(&self.machine, &self.setup_line, port)
    }

    /// Joins the network on the host's own machine by its invitation, as a person types it to the keeper.
    fn join_the_network_on_the_hosts_machine(&self) {
        let invitation =
            self.owner
                .machine()
                .type_to_the_keeper(&["network", "show-invitation", NETWORK]);
        self.machine
            .type_to_the_keeper(&["network", "join", invitation.trim_end()]);
    }

    /// Has a new member of the owner's network join through the host's relay at the port, and requires it to hear the host's record.
    #[track_caller]
    fn require_a_member_hears_the_host_at(&self, port: u16) {
        let _proxy = web_proxy_every_run_goes_through(self.owner.machine(), port);
        let card = self.owner.create_card(AMY);
        let mut amy = self.owner.start_member();
        let claim = amy
            .server_mut()
            .call(JOIN_TOOL, &join_arguments(&card.name));
        assert!(call_succeeded(&claim), "{claim}");
        amy.wait_for_event(NEIGHBOR_UP_EVENT, NEIGHBOR_GAINED_WITHIN);
        let host = short_id_of_node(self.host_id());
        amy.wait_until("the host's record", RECORD_HEARD_WITHIN, |lines| {
            lines
                .iter()
                .any(|line| is_accepted_payload_of(line, INFRASTRUCTURE_KIND, &host))
                .then_some(())
        });
    }
}

/// The command that runs a host on the machine from the setup line, its relay on the loopback port.
pub fn prepared_host_command(machine: &ScratchMachine, setup_line: &str, port: u16) -> Command {
    let mut command = machine.command();
    command
        .args([RUN_PREPARED_HOST_COMMAND, &LOOPBACK.to_string()])
        .args([BEHIND_PROXY_OPTION, &port.to_string()])
        .env(HOST_SETUP_VARIABLE, setup_line);
    command
}

/// One of two hosts started at once on one machine.
struct StartedAtOnce {
    process: OwnedProcess,
    port: u16,
    standard_error: PathBuf,
}

impl StartedAtOnce {
    /// Starts a host from each setup line on the machine, neither waited for before the other.
    #[track_caller]
    fn pair(machine: &ScratchMachine, setup_lines: [&str; 2]) -> [Self; 2] {
        let ports = [free_tcp_port(), free_tcp_port()];
        std::array::from_fn(|index| {
            let label = format!("{HOST_LABEL}-{index}");
            let standard_error = machine.root.join(format!("{label}.stderr"));
            let port = ports[index];
            let mut command = prepared_host_command(machine, setup_lines[index], port);
            command
                .stdout(Stdio::piped())
                .stderr(File::create(&standard_error).unwrap());
            Self {
                process: machine.spawn_owned(&mut command, &label),
                port,
                standard_error,
            }
        })
    }

    /// Whether the host printed its address line, which it does once its files stand, and did not end before.
    #[track_caller]
    fn printed_its_address_line(&mut self) -> bool {
        let printed = self.process.child_mut().stdout.take().unwrap();
        !first_lines_within(printed, 1, ADDRESS_LINE_WITHIN)
            .unwrap()
            .is_empty()
    }

    /// Everything the host wrote on standard error so far.
    fn told(&self) -> String {
        fs::read_to_string(&self.standard_error).unwrap()
    }
}

/// Starts the host twice at once from its line and requires both to serve, neither told that a file exists.
#[track_caller]
fn require_two_starts_at_once_both_serve(machine: &ScratchMachine, setup_line: &str, round: &str) {
    for mut started in StartedAtOnce::pair(machine, [setup_line, setup_line]) {
        assert!(
            started.printed_its_address_line(),
            "{round}: {}",
            started.told()
        );
        assert_eq!(status_line_of(started.port, HEALTH_PATH, ""), HTTP_OK);
        require_process_ends_cleanly_on_sigterm(&mut started.process);
        assert!(
            !started.told().contains(FILE_EXISTS),
            "{round}: {}",
            started.told()
        );
    }
}

#[test]
fn host_from_one_line_decision_6_two_starts_at_once_from_one_line_both_serve_on_an_empty_volume() {
    let prepared = PreparedHost::of_a_fresh_network("oj");
    for round in 0..ROUNDS_OF_TWO_STARTS_AT_ONCE {
        let machine = ScratchMachine::fresh(
            &format!("oj{round}"),
            NETWORK,
            &KeptFilesPolicy::from_environment(),
        );

        require_two_starts_at_once_both_serve(
            &machine,
            &prepared.setup_line,
            &format!("round {round}"),
        );
    }
}

#[test]
fn host_from_one_line_decision_5_a_fresh_machine_given_the_line_serves_a_relay_and_a_member_hears_its_record()
 {
    let prepared = PreparedHost::of_a_fresh_network("o1");
    let port = free_tcp_port();

    let running = prepared.started(port);

    assert_eq!(status_line_of(port, HEALTH_PATH, ""), HTTP_OK);
    let host_id = prepared.host_id();
    let address_line = render_host_line(&HostAddr {
        v: Version::CURRENT,
        id: host_id.into(),
        relay: WireRelayUrl::try_from(format!("https://{DOMAIN_LEADING_NOWHERE}/")).unwrap(),
    })
    .unwrap();
    assert_eq!(running.printed.recv().unwrap().1, address_line);
    let stand_in = prepared.owner.stand_in_host();
    stand_in.admit(loopback_address(
        host_id,
        &running.udp_ports_once_its_endpoint_is_bound(),
    ));
    let amy_card = prepared.owner.create_card(AMY);
    let mut amy = prepared.owner.start_member();
    amy.join_through(&amy_card, &stand_in);
    let host_named = Value::from(short_id_of_node(host_id));
    amy.wait_until("the host's record", RECORD_HEARD_WITHIN, |lines| {
        lines
            .iter()
            .any(|line| {
                line.event == PAYLOAD_ACCEPTED_EVENT
                    && line.value(KIND_FIELD) == Some(&Value::from(INFRASTRUCTURE_KIND))
                    && line.value(PEER_FIELD) == Some(&host_named)
            })
            .then_some(())
    });
    require_clean_end_on_sigterm(running);
}

#[test]
fn network_on_one_machine_decision_13_an_agent_on_the_hosts_own_machine_reaches_its_network_through_that_host()
 {
    let prepared = PreparedHost::of_a_fresh_network("og");
    let port = free_tcp_port();
    let _proxy = web_proxy_every_run_goes_through(&prepared.machine, port);
    let _running = prepared.started(port);
    prepared.join_the_network_on_the_hosts_machine();
    let amy_card = prepared.machine.create_card(AMY);
    let (server, events) = prepared
        .machine
        .spawn_recorded_mcp_server(&asking(&real_keeper()));
    let mut amy = Member::start(server, events);

    let claim = amy
        .server_mut()
        .call(JOIN_TOOL, &join_arguments(&amy_card.name));

    assert!(call_succeeded(&claim), "{claim}");
    let neighbor = amy.wait_for_event(NEIGHBOR_UP_EVENT, NEIGHBOR_GAINED_WITHIN);
    assert_eq!(
        neighbor.value(PEER_FIELD),
        Some(&Value::from(short_id_of_node(prepared.host_id())))
    );
}

#[test]
fn network_on_one_machine_decision_13_the_doctor_on_the_hosts_own_machine_judges_that_hosts_relay()
{
    let prepared = PreparedHost::of_a_fresh_network("oi");
    let port = free_tcp_port();
    let proxy = web_proxy_every_run_goes_through(&prepared.machine, port);
    let _running = prepared.started(port);
    assert_eq!(status_line_of(port, HEALTH_PATH, ""), HTTP_OK);
    prepared.join_the_network_on_the_hosts_machine();

    let diagnosed = prepared
        .machine
        .keeper_command()
        .args(["run", "doctor"])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    let report = String::from_utf8(diagnosed.stdout).unwrap();
    assert_eq!(
        report.lines().find(|line| line.starts_with("relays\t")),
        Some(
            format!(
                "relays\tpass\trelays answering: 1, reached through the web proxy {} that ALL_PROXY names",
                proxy.url()
            )
            .as_str()
        ),
        "{report}"
    );
}

#[test]
fn host_from_one_line_decision_6_of_two_hosts_started_at_once_on_an_empty_volume_one_serves_and_the_other_is_refused_by_the_key_that_stands()
 {
    let prepared = PreparedHost::of_a_fresh_network("ol");
    let first_id = prepared.host_id();
    let second_line = prepared.owner.machine().type_to_the_keeper(&[
        "network",
        "prepare-host",
        NETWORK,
        SECOND_DOMAIN,
    ]);
    let setup_lines = [prepared.setup_line.as_str(), second_line.trim_end()];
    for round in 0..ROUNDS_OF_TWO_STARTS_AT_ONCE {
        let machine = ScratchMachine::fresh(
            &format!("ol{round}"),
            NETWORK,
            &KeptFilesPolicy::from_environment(),
        );
        let key_file = machine
            .directories()
            .infrastructure_key_file(&NETWORK.parse().unwrap());

        let mut started = StartedAtOnce::pair(&machine, setup_lines);

        let serves = started
            .each_mut()
            .map(StartedAtOnce::printed_its_address_line);
        let winner = serves.iter().position(|serves| *serves).unwrap();
        let loser = 1 - winner;
        assert!(!serves[loser], "round {round}: both hosts serve");
        let refusal = started[loser].told();
        assert_eq!(
            refusal.lines().last(),
            Some(another_host_stands_by_its("host key", &key_file).as_str()),
            "round {round}"
        );
        assert_eq!(
            started[loser]
                .process
                .exit_within(COMMAND_ENDS_WITHIN)
                .code(),
            Some(FAILURE_EXIT_CODE),
            "round {round}"
        );
        assert_eq!(
            status_line_of(started[winner].port, HEALTH_PATH, ""),
            HTTP_OK
        );
        require_process_ends_cleanly_on_sigterm(&mut started[winner].process);
        let standing = parse_secret_key(&fs::read_to_string(&key_file).unwrap()).unwrap();
        assert_eq!(
            standing.public() == first_id,
            winner == 0,
            "round {round}: the key that stands is not that of the host that serves"
        );
    }
}

#[test]
fn host_from_one_line_decision_6_a_link_to_no_file_in_the_place_of_a_host_file_is_refused_as_leading_to_none()
 {
    let prepared = PreparedHost::of_a_fresh_network("om");
    let key_file = prepared
        .machine
        .directories()
        .infrastructure_key_file(&NETWORK.parse().unwrap());
    OperatingSystemFilesystem::of_this_process()
        .unwrap()
        .create_private_directory(key_file.parent().unwrap())
        .unwrap();
    symlink("nowhere", &key_file).unwrap();
    let cause = fs::read(&key_file).unwrap_err();

    require_refused_saying(
        prepared.command(free_tcp_port()),
        &format!("{}: {cause}", key_file.display()),
    );
}

/// Sends the host a SIGTERM and requires it to end with status 0 within the time spec decision 9 gives it.
#[track_caller]
fn require_clean_end_on_sigterm(mut running: RunningHost) {
    require_process_ends_cleanly_on_sigterm(&mut running.process);
}

/// Sends the host's process a SIGTERM and requires it to end as `require_clean_end_on_sigterm` does.
#[track_caller]
fn require_process_ends_cleanly_on_sigterm(process: &mut OwnedProcess) {
    terminate(process.child().id());
    let exit = process.exit_within(SPEC_HOST_ENDS_AFTER_SIGTERM_WITHIN);
    assert!(exit.success(), "{exit}");
}

#[test]
fn host_from_one_line_decision_5_blanks_around_the_line_count_for_nothing() {
    let prepared = PreparedHost::of_a_fresh_network("oe");
    let between_blanks = PreparedHost {
        setup_line: format!(" \t{}\r\n", prepared.setup_line),
        ..prepared
    };
    let port = free_tcp_port();

    let running = between_blanks.started(port);

    assert_eq!(status_line_of(port, HEALTH_PATH, ""), HTTP_OK);
    require_clean_end_on_sigterm(running);
}

#[test]
fn host_from_one_line_decision_6_a_start_again_with_the_same_line_serves_and_keeps_the_key_and_the_certificate()
 {
    let prepared = PreparedHost::of_a_fresh_network("o2");
    let port = free_tcp_port();
    let first = prepared.started(port);
    assert_eq!(status_line_of(port, HEALTH_PATH, ""), HTTP_OK);
    require_clean_end_on_sigterm(first);
    let directories = prepared.machine.directories();
    let network = NETWORK.parse().unwrap();
    let held = [
        directories.infrastructure_key_file(&network),
        directories.infrastructure_certificate_file(&network),
    ];
    let before: Vec<Vec<u8>> = held.iter().map(|path| fs::read(path).unwrap()).collect();

    let second_port = free_tcp_port();
    let second = prepared.started(second_port);

    assert_eq!(status_line_of(second_port, HEALTH_PATH, ""), HTTP_OK);
    require_clean_end_on_sigterm(second);
    let after: Vec<Vec<u8>> = held.iter().map(|path| fs::read(path).unwrap()).collect();
    assert_eq!(after, before);
}

/// How the refusal names the host that stands where the line's host would, by the file that differs.
fn another_host_stands_by_its(differing: &str, path: &Path) -> String {
    format!(
        "a host of network {NETWORK} already stands here: {} holds another {differing} than the setup line in {HOST_SETUP_VARIABLE}, so nothing was written. Start that host as it was started before, or this line on another server or with an empty volume. Or, to give that host up, end it and move {NETWORK}.key and {NETWORK}.cert out of `{}`. Keep the key: without it that host never comes back",
        path.display(),
        path.parent().unwrap().display()
    )
}

/// Proves what the program says of a lost line: a host that has served starts from its own files under the id it had, once its machine has joined the network.
#[test]
fn host_from_one_line_decision_5_a_host_that_has_served_starts_again_from_its_own_files_without_its_line()
 {
    let prepared = PreparedHost::of_a_fresh_network("oe");
    let first = prepared.started(free_tcp_port());
    let address_line = first.printed.recv().unwrap().1;
    require_clean_end_on_sigterm(first);
    prepared.join_the_network_on_the_hosts_machine();
    let port = free_tcp_port();
    let mut without_the_line = prepared.machine.keeper_command();
    without_the_line
        .args(["run", "run-infrastructure", &LOOPBACK.to_string()])
        .args([
            DOMAIN_LEADING_NOWHERE,
            BEHIND_PROXY_OPTION,
            &port.to_string(),
        ])
        .env_remove(HOST_SETUP_VARIABLE);

    let (process, printed) = prepared.machine.start_printing_lines(
        &mut without_the_line,
        HOST_LABEL,
        ADDRESS_LINE_WITHIN,
    );

    assert_eq!(status_line_of(port, HEALTH_PATH, ""), HTTP_OK);
    assert_eq!(printed.recv().unwrap().1, address_line);
    require_clean_end_on_sigterm(RunningHost { process, printed });
}

/// Runs the machine's host from the line to its refusal and requires that it ends with status 1 and this last line.
#[track_caller]
fn require_refused_saying(mut command: Command, expected: &str) {
    let refused = command.output_within(COMMAND_ENDS_WITHIN).unwrap();
    assert_eq!(
        refused.status.code(),
        Some(FAILURE_EXIT_CODE),
        "{refused:?}"
    );
    assert_eq!(String::from_utf8(refused.stdout).unwrap(), "");
    let standard_error = String::from_utf8(refused.stderr).unwrap();
    assert_eq!(standard_error.lines().last(), Some(expected));
}

#[test]
fn host_from_one_line_decision_6_a_start_that_finds_another_key_is_refused_naming_the_key_file() {
    let prepared = PreparedHost::of_a_fresh_network("o5");
    let second_line = prepared.owner.machine().type_to_the_keeper(&[
        "network",
        "prepare-host",
        NETWORK,
        SECOND_DOMAIN,
    ]);
    let of_another_network = PreparedHost::of_a_fresh_network("o3");
    require_clean_end_on_sigterm(prepared.started(free_tcp_port()));
    let network = NETWORK.parse().unwrap();
    let key_file = prepared
        .machine
        .directories()
        .infrastructure_key_file(&network);
    let before = fs::read(&key_file).unwrap();

    for other_line in [second_line.trim_end(), &of_another_network.setup_line] {
        let mut command = prepared.command(free_tcp_port());
        command.env(HOST_SETUP_VARIABLE, other_line);

        require_refused_saying(command, &another_host_stands_by_its("host key", &key_file));
        assert_eq!(fs::read(&key_file).unwrap(), before);
    }
}

#[test]
fn host_from_one_line_decision_6_a_start_that_finds_another_certificate_writes_no_key() {
    let prepared = PreparedHost::of_a_fresh_network("o6");
    let network = NETWORK.parse().unwrap();
    let directories = prepared.machine.directories();
    let certificate_file = directories.infrastructure_certificate_file(&network);
    OperatingSystemFilesystem::of_this_process()
        .unwrap()
        .create_private_directory(certificate_file.parent().unwrap())
        .unwrap();
    fs::write(&certificate_file, OTHER_CERTIFICATE).unwrap();

    require_refused_saying(
        prepared.command(free_tcp_port()),
        &another_host_stands_by_its("certificate", &certificate_file),
    );

    assert_eq!(
        fs::read_to_string(&certificate_file).unwrap(),
        OTHER_CERTIFICATE
    );
    assert!(!directories.infrastructure_key_file(&network).exists());
}

/// Flips the last hexadecimal digit of the line, which is the last of its certificate.
fn with_another_certificate(line: &str) -> String {
    let (kept, last) = line.split_at(line.len().saturating_sub(1));
    format!("{kept}{}", if last == "0" { "1" } else { "0" })
}

/// Writes the second text in the line in place of the first, which is as long.
#[track_caller]
fn with_text_replaced(line: &str, replaced: &str, with: &str) -> String {
    let encoded = HEXLOWER.encode(replaced.as_bytes());
    assert!(line.contains(&encoded), "the line holds no {replaced}");
    line.replacen(&encoded, &HEXLOWER.encode(with.as_bytes()), 1)
}

/// Writes the version after the line's own in place of it.
fn of_another_version(line: &str) -> String {
    line.replacen(
        &format!("{SETUP_LINE_PREFIX}01"),
        &format!("{SETUP_LINE_PREFIX}02"),
        1,
    )
}

#[test]
fn host_from_one_line_decision_7_no_line_an_undecodable_one_another_version_and_a_false_certificate_are_usage_errors()
 {
    let prepared = PreparedHost::of_a_fresh_network("o7");
    let line = &prepared.setup_line;
    let cases = [
        (
            None,
            "ESTAFETTE_HOST_SETUP is not set",
            PUT_THE_WHOLE_LINE_IN,
        ),
        (
            Some(" \r\n".to_owned()),
            "ESTAFETTE_HOST_SETUP is not set",
            PUT_THE_WHOLE_LINE_IN,
        ),
        (
            Some("not a setup line".to_owned()),
            "ESTAFETTE_HOST_SETUP holds no setup line: the text must start with `estafette-host-setup-1:`",
            PUT_THE_WHOLE_LINE_IN,
        ),
        (
            Some(format!("{line}0")),
            "ESTAFETTE_HOST_SETUP holds no setup line: the text is cut short or damaged: copy the whole line again",
            "",
        ),
        (
            Some(of_another_version(line)),
            "ESTAFETTE_HOST_SETUP holds no setup line: the text is of another version of estafette: use the version that printed it",
            "",
        ),
        (
            Some(with_text_replaced(line, NETWORK, "9cme")),
            "ESTAFETTE_HOST_SETUP holds a setup line whose network name is not usable",
            PUT_THE_WHOLE_LINE_IN,
        ),
        (
            Some(with_text_replaced(
                line,
                DOMAIN_LEADING_NOWHERE,
                "relay/estafette.invalid",
            )),
            "ESTAFETTE_HOST_SETUP holds a setup line whose domain is not usable",
            PUT_THE_WHOLE_LINE_IN,
        ),
        (
            Some(with_another_certificate(line)),
            "ESTAFETTE_HOST_SETUP holds a setup line whose certificate does not verify",
            PUT_THE_WHOLE_LINE_IN,
        ),
    ];

    for (value, reason, act) in cases {
        let mut command = prepared.command(free_tcp_port());
        match &value {
            Some(value) => command.env(HOST_SETUP_VARIABLE, value),
            None => command.env_remove(HOST_SETUP_VARIABLE),
        };

        let refused = command.output_within(COMMAND_ENDS_WITHIN).unwrap();

        assert_eq!(
            refused.status.code(),
            Some(USAGE_ERROR_EXIT_CODE),
            "{refused:?}"
        );
        assert_eq!(String::from_utf8(refused.stdout).unwrap(), "");
        let standard_error = String::from_utf8(refused.stderr).unwrap();
        assert_eq!(
            standard_error,
            format!("{reason}{act}{WHAT_A_LOST_LINE_LEAVES}")
        );
        let past_the_prefix = line.strip_prefix(SETUP_LINE_PREFIX).unwrap().as_bytes();
        assert!(
            past_the_prefix
                .windows(LINE_PART_SEARCHED_FOR)
                .all(|part| !standard_error.contains(std::str::from_utf8(part).unwrap())),
            "{reason}: {standard_error}"
        );
        assert_eq!(
            prepared.machine.base_directory_files().unwrap(),
            Vec::<std::path::PathBuf>::new()
        );
    }
}

#[test]
fn host_from_one_line_decision_9_a_host_run_by_run_infrastructure_ends_with_status_0_on_sigterm() {
    let host = CertifiedHost::on_a_fresh_machine("o8");
    let port = free_tcp_port();
    let running = host.started_behind_a_proxy(LOOPBACK, port);
    assert_eq!(status_line_of(port, HEALTH_PATH, ""), HTTP_OK);

    require_clean_end_on_sigterm(running);
}

/// Every file of the machine but those spec 3.3 gives a secret to hold: the network configuration and each key file.
fn files_that_hold_no_secret(machine: &ScratchMachine) -> Vec<PathBuf> {
    machine
        .base_directory_files()
        .unwrap()
        .into_iter()
        .filter(|path| {
            path.is_file()
                && !path
                    .extension()
                    .is_some_and(|extension| extension == "toml" || extension == "key")
        })
        .collect()
}

#[test]
fn host_from_one_line_decision_3_no_secret_part_of_the_line_stands_in_an_output_or_a_trace() {
    let prepared = PreparedHost::of_a_fresh_network("o9");
    let other = PreparedHost::of_a_fresh_network("oa");
    let network = NETWORK.parse().unwrap();
    let second_prepared = prepared
        .owner
        .machine()
        .keeper_command()
        .args(["network", "prepare-host", NETWORK, SECOND_DOMAIN])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();
    let port = free_tcp_port();
    let standard_error = standard_error_file_of(&prepared.machine);
    let mut command = prepared.command(port);
    command.stderr(File::create(&standard_error).unwrap());
    let (process, printed) =
        prepared
            .machine
            .start_printing_lines(&mut command, HOST_LABEL, ADDRESS_LINE_WITHIN);
    let running = RunningHost { process, printed };
    let stand_in = prepared.owner.stand_in_host();
    stand_in.admit(loopback_address(
        prepared.host_id(),
        &running.udp_ports_once_its_endpoint_is_bound(),
    ));
    let amy_card = prepared.owner.create_card(AMY);
    let mut amy = prepared.owner.start_member();
    amy.join_through(&amy_card, &stand_in);
    let mut printed_by_the_host = running.printed.recv().unwrap().1;
    require_clean_end_on_sigterm(running);
    printed_by_the_host.push_str(&fs::read_to_string(&standard_error).unwrap());
    let mut refused = prepared.command(free_tcp_port());
    refused.env(HOST_SETUP_VARIABLE, &other.setup_line);
    let refused = refused.output_within(COMMAND_ENDS_WITHIN).unwrap();

    let directories = prepared.machine.directories();
    let owners_directories = prepared.owner.machine().directories();
    let secret = NetworkConfig::load(&owners_directories.network_config_file(&network))
        .unwrap()
        .secret;
    let key = fs::read_to_string(directories.infrastructure_key_file(&network)).unwrap();
    let parts = [prepared.setup_line.as_str(), &secret, key.trim_end()];
    let mut searched = vec![
        (
            PathBuf::from("prepare-host standard error"),
            second_prepared.stderr,
        ),
        (
            PathBuf::from("run-prepared-host outputs"),
            printed_by_the_host.into_bytes(),
        ),
        (
            PathBuf::from("refused start standard output"),
            refused.stdout,
        ),
        (
            PathBuf::from("refused start standard error"),
            refused.stderr,
        ),
    ];
    for path in [prepared.owner.machine(), &prepared.machine]
        .into_iter()
        .flat_map(files_that_hold_no_secret)
    {
        let contents = fs::read(&path).unwrap();
        searched.push((path, contents));
    }
    let traces_searched = searched
        .iter()
        .filter(|(path, _)| {
            path.extension()
                .is_some_and(|extension| extension == "jsonl")
        })
        .count();
    assert!(
        traces_searched >= 4,
        "{traces_searched} trace files searched"
    );
    for (place, contents) in searched {
        let text = String::from_utf8_lossy(&contents).to_lowercase();
        for part in parts {
            assert!(
                !text.contains(part),
                "a secret part stands in {}",
                place.display()
            );
        }
    }
}

/// A file for the host's standard error, in the data directory of its machine.
fn standard_error_file_of(machine: &ScratchMachine) -> PathBuf {
    machine
        .directories()
        .infrastructure_key_file(&NETWORK.parse().unwrap())
        .ancestors()
        .nth(DIRECTORIES_FROM_A_HOST_FILE_TO_THE_DATA_BASE)
        .unwrap()
        .join("host.stderr")
}

#[test]
fn host_from_one_line_decision_3_the_help_of_run_prepared_host_says_what_the_line_is_and_where_it_goes()
 {
    let prepared = PreparedHost::of_a_fresh_network("ob");

    let help = prepared.machine.run(&[RUN_PREPARED_HOST_COMMAND, "--help"]);

    for statement in [
        "Run the host that `estafette-keeper network prepare-host` made, from its setup line",
        "Whoever reads the line is the host and holds the network's secret",
        "It was shown once",
        "keep a copy where you keep passwords. Once the host has run, it also starts from its own files. Those are its key and its certificate, so where the network has no file there, first join it with `estafette-keeper network join '<invitation>'`. Where the network's file names the host, a lost line cannot be made again, and without those files the host needs another domain; where prepare-host ran without that file, the same command prints another line, and a second line for one domain makes a second host that takes the first one's members",
        "Such a host cannot tell members their public addresses, so two members behind different routers mostly talk through it for good, where a host without a proxy could have let them meet directly. That costs time, not messages. Two members in one home network still reach each other directly.",
        HOST_SETUP_VARIABLE,
        BEHIND_PROXY_OPTION,
        "A network configuration file here is neither read nor written.",
        "writing nothing",
        "Refuses:",
    ] {
        assert!(help.contains(statement), "{statement}: {help}");
    }
}

#[test]
fn the_program_keeps_no_identity_file_point_11_a_first_start_leaves_a_key_a_certificate_and_a_counter_and_nothing_else()
 {
    let prepared = PreparedHost::of_a_fresh_network("on");
    let port = free_tcp_port();
    let _proxy = web_proxy_every_run_goes_through(&prepared.machine, port);
    let (process, printed) = prepared.machine.start_printing_lines(
        prepared.command(port).arg(NO_DEBUG_OPTION),
        HOST_LABEL,
        ADDRESS_LINE_WITHIN,
    );
    prepared.require_a_member_hears_the_host_at(port);

    require_clean_end_on_sigterm(RunningHost { process, printed });

    let directories = prepared.machine.directories();
    let network = NETWORK.parse().unwrap();
    let mut expected = [
        directories.infrastructure_key_file(&network),
        directories.infrastructure_certificate_file(&network),
        directories.infrastructure_last_record_timestamp_file(&network),
    ];
    expected.sort();
    let mut left = prepared.machine.base_directory_files().unwrap();
    left.sort();
    assert_eq!(left, expected);
}

#[test]
fn the_program_keeps_no_identity_file_point_11_a_start_from_a_changed_line_serves_the_changed_network()
 {
    let mut prepared = PreparedHost::of_a_fresh_network("op");
    require_clean_end_on_sigterm(prepared.started(free_tcp_port()));
    let config_file = prepared
        .owner
        .machine()
        .directories()
        .network_config_file(&NETWORK.parse().unwrap());
    let mut config = NetworkConfig::load(&config_file).unwrap();
    assert!(prepared.setup_line.contains(&config.secret));
    prepared.setup_line = prepared
        .setup_line
        .replacen(&config.secret, ANOTHER_SECRET, 1);
    ANOTHER_SECRET.clone_into(&mut config.secret);
    fs::write(&config_file, config.validated_text(&config_file).unwrap()).unwrap();
    let port = free_tcp_port();
    let _proxy = web_proxy_every_run_goes_through(&prepared.machine, port);

    let running = prepared.started(port);

    prepared.require_a_member_hears_the_host_at(port);
    require_clean_end_on_sigterm(running);
}

#[test]
fn the_program_keeps_no_identity_file_point_11_a_networks_file_of_an_older_version_is_passed_over_and_stays_as_it_is()
 {
    let prepared = PreparedHost::of_a_fresh_network("oq");
    prepared
        .machine
        .type_to_the_keeper(&["network", "create", NETWORK]);
    let config_file = prepared
        .machine
        .directories()
        .network_config_file(&NETWORK.parse().unwrap());
    let of_another_network = fs::read_to_string(&config_file).unwrap();
    let unreadable = format!("extra = 1\n{of_another_network}");
    let port = free_tcp_port();
    let _proxy = web_proxy_every_run_goes_through(&prepared.machine, port);

    for standing in [&unreadable, &of_another_network] {
        fs::write(&config_file, standing).unwrap();

        let running = prepared.started(port);

        assert_eq!(status_line_of(port, HEALTH_PATH, ""), HTTP_OK);
        require_clean_end_on_sigterm(running);
        assert!(
            fs::read_to_string(&config_file).unwrap() == *standing,
            "the network's file was rewritten"
        );
    }
    let running = prepared.started(port);
    prepared.require_a_member_hears_the_host_at(port);
    require_clean_end_on_sigterm(running);
    assert!(
        fs::read_to_string(&config_file).unwrap() == of_another_network,
        "the network's file was rewritten"
    );
}

/// Starts a host from the line and returns it with the short id of the node in the address line it printed.
#[track_caller]
fn started_with_its_id(
    machine: &ScratchMachine,
    setup_line: &str,
    port: u16,
) -> (RunningHost, String) {
    let (process, printed) = machine.start_printing_lines(
        &mut prepared_host_command(machine, setup_line, port),
        HOST_LABEL,
        ADDRESS_LINE_WITHIN,
    );
    let address = parse_host_line(&printed.recv().unwrap().1).unwrap();
    let id = EndpointId::from_bytes(address.id.as_bytes()).unwrap();
    (RunningHost { process, printed }, short_id_of_node(id))
}

/// Waits until the events tell of as many records of the host as wanted, and returns how many they tell of.
#[track_caller]
fn records_heard_of(host: &str, events: &MemberEvents, wanted: usize) -> usize {
    events.wait_until(
        &format!("{wanted} records of the host {host}"),
        HOSTS_HEAR_EACH_OTHER_WITHIN,
        |lines| {
            let heard = lines
                .iter()
                .filter(|line| is_accepted_payload_of(line, INFRASTRUCTURE_KIND, host))
                .count();
            (heard >= wanted).then_some(heard)
        },
    )
}

/// The second host's line names the first, and the first's names nobody, so the first knows the second by its records alone, after each start anew.
#[test]
fn the_program_keeps_no_identity_file_point_11_two_prepared_hosts_know_each_other_and_do_so_again_once_the_first_was_started_again()
 {
    let prepared = PreparedHost::of_a_fresh_network("or");
    let second_line = prepared.owner.machine().type_to_the_keeper(&[
        "network",
        "prepare-host",
        NETWORK,
        SECOND_DOMAIN,
    ]);
    let second_machine =
        ScratchMachine::fresh("orb", NETWORK, &KeptFilesPolicy::from_environment());
    let port = free_tcp_port();
    let _proxies = [&prepared.machine, &second_machine]
        .map(|machine| web_proxy_every_run_goes_through(machine, port));
    let (first, first_id) = started_with_its_id(&prepared.machine, &prepared.setup_line, port);
    let (_second, second_id) =
        started_with_its_id(&second_machine, second_line.trim_end(), free_tcp_port());
    let of_the_first = events_of_the_host_on(&prepared.machine);
    let of_the_second = events_of_the_host_on(&second_machine);
    records_heard_of(&second_id, &of_the_first, 1);
    records_heard_of(&first_id, &of_the_second, 1);

    require_clean_end_on_sigterm(first);
    let heard_by_the_first = records_heard_of(&second_id, &of_the_first, 1);
    let heard_by_the_second = records_heard_of(&first_id, &of_the_second, 1);
    let (_first_again, id_again) =
        started_with_its_id(&prepared.machine, &prepared.setup_line, port);

    assert_eq!(id_again, first_id);
    records_heard_of(&second_id, &of_the_first, heard_by_the_first + 1);
    records_heard_of(&first_id, &of_the_second, heard_by_the_second + 1);
}

/// What an older version left is of the line's own network, names this host, and lacks the second one, which only a record can bring.
#[test]
fn the_program_keeps_no_identity_file_point_11_a_file_of_the_lines_own_network_stays_as_it_is_while_the_host_learns_another()
 {
    let prepared = PreparedHost::of_a_fresh_network("os");
    prepared.join_the_network_on_the_hosts_machine();
    let config_file = prepared
        .machine
        .directories()
        .network_config_file(&NETWORK.parse().unwrap());
    let standing = fs::read_to_string(&config_file).unwrap();
    let named: Vec<EndpointId> = NetworkConfig::load(&config_file)
        .unwrap()
        .hosts
        .iter()
        .map(|host| EndpointId::from_bytes(host.id.as_bytes()).unwrap())
        .collect();
    assert_eq!(named, [prepared.host_id()]);
    let second_line = prepared.owner.machine().type_to_the_keeper(&[
        "network",
        "prepare-host",
        NETWORK,
        SECOND_DOMAIN,
    ]);
    let second_machine =
        ScratchMachine::fresh("osb", NETWORK, &KeptFilesPolicy::from_environment());
    let port = free_tcp_port();
    let _proxies = [&prepared.machine, &second_machine]
        .map(|machine| web_proxy_every_run_goes_through(machine, port));
    let first = prepared.started(port);
    let (_second, second_id) =
        started_with_its_id(&second_machine, second_line.trim_end(), free_tcp_port());

    records_heard_of(&second_id, &events_of_the_host_on(&prepared.machine), 1);

    require_clean_end_on_sigterm(first);
    assert!(
        fs::read_to_string(&config_file).unwrap() == standing,
        "the network's file was rewritten"
    );
}
