use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use estafette::cli::infra::RUN_INFRASTRUCTURE_COMMAND;
use estafette::config::Host;
use estafette::invite::parse_host_line;
use estafette::keys::render_key_bytes;
use iroh::EndpointId;

use crate::events_lines::{is_accepted_payload_of, short_id_of_node};
use crate::host_behind_a_proxy::{
    ADDRESS_LINE_WITHIN, BEHIND_PROXY_OPTION, CertifiedHost, DOMAIN_LEADING_NOWHERE,
    FAILURE_EXIT_CODE, HOST_LABEL, NEIGHBOR_GAINED_WITHIN, NEIGHBOR_UP_EVENT, RunningHost,
    free_tcp_port, web_proxy_every_run_goes_through,
};
use crate::host_from_one_line::{INFRASTRUCTURE_KIND, RECORD_HEARD_WITHIN, prepared_host_command};
use crate::local_network::{AMY, NETWORK};
use crate::mcp_server::{JOIN_TOOL, call_succeeded, join_arguments};
use crate::member::{LOOPBACK, wait_for_first_line_named};
use crate::real_keeper::real_keeper;
use crate::scratch_machine::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use crate::scratch_machine::network_in_file::network_in_file;
use crate::scratch_machine::{KeptFilesPolicy, ScratchMachine, asking};
use crate::way_out_through_a_web_proxy::RELAY_PROBED_EVENT;

/// The event of a host that does not reach its own relay, which it tells once it has served for 30 seconds.
const OWN_RELAY_UNREACHED_EVENT: &str = "transport.own_relay_unreached";
/// How long a host may take to tell so: chosen, not measured, far above its 30 seconds.
const OWN_RELAY_UNREACHED_WITHIN: Duration = Duration::from_secs(60);
const OWNERS_PROGRAM_MODE: u32 = 0o700;
/// How long a host may take from its address line to its first answer through its relay: chosen, not measured, far above a start.
const HOST_ANSWERS_WITHIN: Duration = Duration::from_secs(60);

impl CertifiedHost {
    /// What the files hold by which the others know this host: its key and its certificate.
    fn key_and_certificate(&self) -> [Vec<u8>; 2] {
        let directories = self.network.machine().directories();
        let network = NETWORK.parse().unwrap();
        [
            directories.infrastructure_key_file(&network),
            directories.infrastructure_certificate_file(&network),
        ]
        .map(|file| fs::read(file).unwrap())
    }

    /// The other hosts that the network's file names, which is the keeper's.
    fn kept_hosts(&self) -> Vec<Host> {
        let kept = self.network.machine().kept_files();
        let file = kept.network_config_file(&NETWORK.parse().unwrap());
        network_in_file(&file).hosts
    }

    /// Starts this host on the network that the words after its command name, its relay at the port.
    #[track_caller]
    fn started_on(&self, network: &[&str], port: u16) -> RunningHost {
        let mut command = self.network.machine().command();
        command
            .arg(RUN_INFRASTRUCTURE_COMMAND)
            .args(network)
            .args([&LOOPBACK.to_string(), DOMAIN_LEADING_NOWHERE])
            .args([BEHIND_PROXY_OPTION, &port.to_string()]);
        self.started_by(command)
    }
}

#[test]
fn the_program_keeps_no_identity_file_point_11_a_host_started_again_beside_its_keeper_goes_on_as_the_host_that_a_member_knows()
 {
    let host = CertifiedHost::on_a_fresh_machine("k1");
    let machine = host.network.machine();
    machine.type_to_the_keeper(&["network", "add-host", NETWORK, host.address_line.trim_end()]);
    let port = free_tcp_port();
    let _proxy = web_proxy_every_run_goes_through(machine, port);
    let mut first_run = host.started_behind_a_proxy(LOOPBACK, port);
    let card = host.network.create_card(AMY);
    let mut amy = host.network.start_member();
    let claim = amy
        .server_mut()
        .call(JOIN_TOOL, &join_arguments(&card.name));
    assert!(call_succeeded(&claim), "{claim}");
    amy.wait_for_event(NEIGHBOR_UP_EVENT, NEIGHBOR_GAINED_WITHIN);
    let held = host.key_and_certificate();
    let exit = first_run.stopped();
    assert!(exit.success(), "{exit}");

    let second_run = host.started_behind_a_proxy(LOOPBACK, port);

    let (_arrived, address_line) = second_run.printed.recv().unwrap();
    assert_eq!(address_line, host.address_line.trim_end());
    amy.wait_until(
        "the host as a neighbor once more",
        NEIGHBOR_GAINED_WITHIN,
        |lines| {
            lines
                .iter()
                .filter(|line| line.event == NEIGHBOR_UP_EVENT)
                .nth(1)
                .map(|_again| ())
        },
    );
    let is_held_still = host.key_and_certificate() == held;
    assert!(is_held_still, "the host's key or certificate changed");
}

/// The real keeper, which writes down each verb it is asked.
struct KeeperWritingDown {
    program: PathBuf,
    asked: PathBuf,
}

impl KeeperWritingDown {
    /// The keeper among the machine's files.
    fn on(machine: &ScratchMachine) -> Self {
        let [program, asked] = ["keeper-writing-down", "asked"].map(|name| machine.root.join(name));
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{}'\nexec '{}' \"$@\"\n",
            asked.display(),
            real_keeper().display()
        );
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, Permissions::from_mode(OWNERS_PROGRAM_MODE)).unwrap();
        Self { program, asked }
    }

    /// The verbs it was asked so far, in order.
    fn asked(&self) -> Vec<String> {
        let asked = fs::read_to_string(&self.asked).unwrap();
        asked.lines().map(str::to_owned).collect()
    }
}

/// The other host's relay stays out of this one's reach until every dial of its start has long failed, and knows nothing of this one, so that nobody but this host can join them.
#[test]
fn each_host_is_known_by_itself_6_a_host_beside_a_keeper_joins_through_the_silent_host_its_keeper_names_and_hands_it_over_once()
 {
    let host = CertifiedHost::on_a_fresh_machine("k6");
    let machine = host.network.machine();
    let setup_line =
        machine.type_to_the_keeper(&["network", "prepare-host", NETWORK, DOMAIN_LEADING_NOWHERE]);
    let named = host.kept_hosts();
    let others_machine =
        ScratchMachine::fresh("k6o", NETWORK, &KeptFilesPolicy::from_environment());
    let others_port = free_tcp_port();
    let _others_proxy = web_proxy_every_run_goes_through(&others_machine, others_port);
    let _other = others_machine.start_printing_lines(
        &mut prepared_host_command(&others_machine, setup_line.trim_end(), others_port),
        HOST_LABEL,
        ADDRESS_LINE_WITHIN,
    );
    let proxy = web_proxy_every_run_goes_through(machine, others_port);
    proxy.open_tunnels(false);
    let keeper = KeeperWritingDown::on(machine);
    let mut running = host.started_on(&asking(&keeper.program), free_tcp_port());
    let events = host.events();
    for event in [RELAY_PROBED_EVENT, OWN_RELAY_UNREACHED_EVENT] {
        wait_for_first_line_named(&events, event, OWN_RELAY_UNREACHED_WITHIN);
    }

    proxy.open_tunnels(true);

    wait_for_first_line_named(&events, NEIGHBOR_UP_EVENT, NEIGHBOR_GAINED_WITHIN);
    let others_id = short_id_of_node(EndpointId::from_bytes(named[0].id.as_bytes()).unwrap());
    events.wait_until(
        "two records of the other host",
        RECORD_HEARD_WITHIN,
        |lines| {
            lines
                .iter()
                .filter(|line| is_accepted_payload_of(line, INFRASTRUCTURE_KIND, &others_id))
                .nth(1)
                .map(|_second| ())
        },
    );
    let exit = running.stopped();
    assert!(exit.success(), "{exit}");
    assert_eq!(keeper.asked(), ["network", "keep-network"]);
    let kept = host.kept_hosts();
    assert_eq!(
        [&named, &kept].map(|hosts| hosts.iter().map(|host| host.id).collect::<Vec<_>>()),
        [vec![named[0].id], vec![named[0].id]]
    );
    assert!(kept[0].ts > named[0].ts, "{:?}", kept[0].ts);
}

/// The refusal to take out a host at the domain once it tells that one there answers, which a host does from the moment at which it has reached its own relay.
#[track_caller]
fn refusal_once_a_host_answers(machine: &ScratchMachine) -> String {
    let asked_first = Instant::now();
    loop {
        let refused = machine
            .keeper_command()
            .args(["network", "remove-host", NETWORK, DOMAIN_LEADING_NOWHERE])
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert_eq!(refused.status.code(), Some(FAILURE_EXIT_CODE));
        let told = String::from_utf8(refused.stderr).unwrap();
        if told.contains("Answering there now: ") {
            return told;
        }
        assert!(
            asked_first.elapsed() < HOST_ANSWERS_WITHIN,
            "no host answers at the domain within {HOST_ANSWERS_WITHIN:?}"
        );
    }
}

/// Decision 2 of spec/a-host-is-given-up.md: of two hosts at one domain, one of which was made anew, the refusal tells which answers there now, as the relay of the living one shows it.
#[test]
fn a_host_is_given_up_2_of_two_hosts_at_one_domain_the_one_that_runs_is_told_as_answering() {
    let host = CertifiedHost::on_a_fresh_machine("k7");
    let machine = host.network.machine();
    machine.type_to_the_keeper(&["network", "prepare-host", NETWORK, DOMAIN_LEADING_NOWHERE]);
    machine.type_to_the_keeper(&["network", "add-host", NETWORK, host.address_line.trim_end()]);
    let port = free_tcp_port();
    let _proxy = web_proxy_every_run_goes_through(machine, port);
    let _running = host.started_behind_a_proxy(LOOPBACK, port);
    let id_of_the_running = parse_host_line(host.address_line.trim_end()).unwrap().id;
    let id_of_the_running = render_key_bytes(id_of_the_running.as_bytes());

    let told = refusal_once_a_host_answers(machine);

    assert!(told.contains(&format!(
        " names 2 hosts at {DOMAIN_LEADING_NOWHERE}, so none was taken out: "
    )));
    assert!(
        told.contains(&format!(". Answering there now: {id_of_the_running}. ")),
        "the running host is not the one that is told as answering"
    );
}
