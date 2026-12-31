use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, ExitStatus};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use estafette::cli::infra::RUN_INFRASTRUCTURE_COMMAND;
use estafette::dirs::TraceDirectory;
use estafette::node::ShutdownSignal;
use estafette::wire::WirePublicKey;
use estafette_trace::Variable;
use estafette_trace_reader::events_files_in;
use iroh::SecretKey;

use crate::local_network::{AMY, BOB, LocalNetwork, NETWORK};
use crate::mcp_server::{JOIN_TOOL, call_succeeded, join_arguments};
use crate::member::{
    LOOPBACK, LSOF_NAME_FIELD, Member, OPEN_FILES_COMMAND, ask_to_end, ipv4_udp_ports_of,
    wait_for_first_line_named,
};
use crate::member_events::MemberEvents;
use crate::message_body::BODY;
use crate::payload_placeholders::wall_clock_reading;
use crate::port_for_one_test::port_for_one_test;
use crate::scratch_machine::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use crate::scratch_machine::owned_process::OwnedProcess;
use crate::scratch_machine::{KeptFilesPolicy, ScratchMachine};
use crate::time_passing::wait_for_time_to_pass;
use crate::way_out_through_a_web_proxy::DEAD_RELAY;
use crate::web_proxy::{ProxyAuthority, WebProxy};

/// The option of `run-infrastructure` that has a proxy hold the certificate, before the TCP port the relay takes for it.
pub const BEHIND_PROXY_OPTION: &str = "--behind-proxy";
/// The domain of every host here, which no resolver answers, so no proxy ever answers either.
pub const DOMAIN_LEADING_NOWHERE: &str = "relay.estafette.invalid";
/// The port no proxy could be told to go to.
const PORT_ZERO: &str = "0";
/// The path the relay says it is healthy at.
pub const HEALTH_PATH: &str = "/healthz";
/// The path a member measures the relay's latency at.
const LATENCY_PROBE_PATH: &str = "/ping";
/// The path iroh always connects to a relay at.
const RELAY_PATH: &str = "/relay";
/// The exit code of a command line the binary refuses to run (spec 3.13).
pub const USAGE_ERROR_EXIT_CODE: i32 = 2;
/// The exit code of a command that failed (spec 3.13).
pub const FAILURE_EXIT_CODE: i32 = 1;
/// How long a host may take to print its address line: chosen, not measured, far above a start.
pub const ADDRESS_LINE_WITHIN: Duration = Duration::from_secs(30);
/// How long a host may take from its address line to its relay's answer, and an answer to a request: chosen, not measured, far above a start.
const RELAY_ANSWERS_WITHIN: Duration = Duration::from_secs(30);
/// How long a host may take from its relay's first answer to its own endpoint's socket: chosen, not measured, far above a bind.
const ENDPOINT_BOUND_WITHIN: Duration = Duration::from_secs(30);
/// The UDP port a host that holds its own certificate serves QUIC address discovery on (spec 3.14).
const SPEC_QUIC_ADDRESS_DISCOVERY_PORT: u16 = 7842;
/// How long a host may take to end once it is told to stop: chosen, not measured, far above its two shutdown bounds of 5000 ms.
const HOST_ENDS_WITHIN: Duration = Duration::from_secs(30);
/// How long a host serves with no proxy answering at its domain before a test calls it unended: one interval of its counters snapshots (spec/observability.md decision 9).
const SERVED_WITHOUT_A_PROXY: Duration = Duration::from_secs(60);
/// How a failing test names the host's process.
pub const HOST_LABEL: &str = "host";
/// The status line of a request the relay answers.
pub const HTTP_OK: &str = "HTTP/1.1 200 OK\r\n";
/// The status line of a request the relay takes over as a WebSocket.
const HTTP_SWITCHING_PROTOCOLS: &str = "HTTP/1.1 101 Switching Protocols\r\n";
/// The headers a member's iroh asks the relay for a WebSocket with, its key the sample of RFC 6455.
const RELAY_UPGRADE_HEADERS: &str = "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: iroh-relay-v2\r\n";

/// A machine whose host the network's owner certified, with the address line that host prints without the option.
pub struct CertifiedHost {
    pub network: LocalNetwork,
    pub address_line: String,
}

/// A certified host running behind a proxy, with the lines it prints.
pub struct RunningHost {
    pub process: OwnedProcess,
    pub printed: Receiver<(Instant, String)>,
}

impl CertifiedHost {
    /// Runs the host once without the option to its missing certificate, then certifies the address line it printed as a person types it to the keeper.
    #[track_caller]
    pub fn on_a_fresh_machine(test_tag: &str) -> Self {
        let network = LocalNetwork::create(test_tag, &KeptFilesPolicy::from_environment());
        let machine = network.machine();
        let uncertified = machine
            .keeper_command()
            .args(host_arguments(LOOPBACK))
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert_eq!(
            uncertified.status.code(),
            Some(FAILURE_EXIT_CODE),
            "{uncertified:?}"
        );
        let address_line = String::from_utf8(uncertified.stdout).unwrap();
        let certificate =
            machine.type_to_the_keeper(&["network", "certify", NETWORK, address_line.trim_end()]);
        let certificate_file = machine
            .directories()
            .infrastructure_certificate_file(&NETWORK.parse().unwrap());
        fs::write(certificate_file, certificate).unwrap();
        Self {
            network,
            address_line,
        }
    }

    /// The events this host records in its machine's trace directory.
    pub fn events(&self) -> MemberEvents {
        events_of_the_host_on(self.network.machine())
    }

    /// The command that runs this host behind a proxy, its relay on the port of the bind address.
    fn command_behind_a_proxy(&self, bind_address: IpAddr, port: u16) -> Command {
        let mut command = self.network.machine().keeper_command();
        command
            .args(host_arguments(bind_address))
            .args([BEHIND_PROXY_OPTION, &port.to_string()]);
        command
    }

    /// Starts this host behind a proxy and waits for the line it prints at its start.
    #[track_caller]
    pub fn started_behind_a_proxy(&self, bind_address: IpAddr, port: u16) -> RunningHost {
        self.started_by(self.command_behind_a_proxy(bind_address, port))
    }

    /// Starts this host by the command and waits for the line it prints at its start.
    #[track_caller]
    pub fn started_by(&self, mut command: Command) -> RunningHost {
        let (process, printed) = self.network.machine().start_printing_lines(
            &mut command,
            HOST_LABEL,
            ADDRESS_LINE_WITHIN,
        );
        RunningHost { process, printed }
    }
}

impl RunningHost {
    /// The IPv4 UDP ports the host holds once its own endpoint is bound, the last socket its start opens.
    #[track_caller]
    pub fn udp_ports_once_its_endpoint_is_bound(&self) -> Vec<u16> {
        let asked = Instant::now();
        loop {
            let held = ipv4_udp_ports_of(self.process.child().id());
            if !held.is_empty() {
                return held;
            }
            assert!(
                asked.elapsed() < ENDPOINT_BOUND_WITHIN,
                "no UDP socket of the host's endpoint within {ENDPOINT_BOUND_WITHIN:?}"
            );
        }
    }

    /// Tells the host to stop and returns its exit.
    #[track_caller]
    pub fn stopped(&mut self) -> ExitStatus {
        ask_to_end(&mut self.process, ShutdownSignal::Terminate);
        self.process.exit_within(HOST_ENDS_WITHIN)
    }

    /// Every address and port the host listens on over TCP, as the open files command names them.
    fn tcp_listeners(&self) -> Vec<String> {
        let listing = Command::new(OPEN_FILES_COMMAND)
            .args(["-nP", "-a", "-p", &self.process.child().id().to_string()])
            .args(["-iTCP", "-sTCP:LISTEN", "-Fn"])
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        String::from_utf8(listing.stdout)
            .unwrap()
            .lines()
            .filter_map(|field| field.strip_prefix(LSOF_NAME_FIELD))
            .map(str::to_owned)
            .collect()
    }
}

/// The events that every run of the host on the machine records in its trace directory.
pub fn events_of_the_host_on(machine: &ScratchMachine) -> MemberEvents {
    MemberEvents::new(HOST_LABEL, &traces_directory_of(machine))
}

/// The trace directory of the host on the machine.
fn traces_directory_of(machine: &ScratchMachine) -> PathBuf {
    let command = machine.command();
    TraceDirectory::resolve(&|wanted: Variable| {
        command
            .get_envs()
            .find(|(variable, _)| *variable == wanted.name())
            .and_then(|(_, value)| value.map(ToOwned::to_owned))
    })
    .unwrap()
    .path()
}

/// What a person types to the keeper to run the network's host on the bind address under the domain that leads nowhere.
fn host_arguments(bind_address: IpAddr) -> [String; 4] {
    [
        "run".to_owned(),
        RUN_INFRASTRUCTURE_COMMAND.to_owned(),
        bind_address.to_string(),
        DOMAIN_LEADING_NOWHERE.to_owned(),
    ]
}

/// The TCP port a test gives a host, which no other running test of this user is given.
#[track_caller]
pub fn free_tcp_port() -> u16 {
    port_for_one_test().get()
}

/// The connection the relay takes at the port once it listens, failing naming the port and the bound when it does not listen by then.
#[track_caller]
pub fn connected_to_the_relay_at(port: u16) -> TcpStream {
    let relay = SocketAddr::new(LOOPBACK, port);
    let asked = Instant::now();
    loop {
        match TcpStream::connect_timeout(&relay, RELAY_ANSWERS_WITHIN) {
            Ok(connection) => return connection,
            Err(refused) => assert!(
                asked.elapsed() < RELAY_ANSWERS_WITHIN,
                "no relay listening at {relay} within {RELAY_ANSWERS_WITHIN:?}: {refused}"
            ),
        }
        std::thread::yield_now();
    }
}

/// The status line the relay at the port answers a plain HTTP request for the path with, the headers given added to it.
#[track_caller]
pub fn status_line_of(port: u16, path: &str, headers: &str) -> String {
    let mut connection = connected_to_the_relay_at(port);
    connection
        .set_read_timeout(Some(RELAY_ANSWERS_WITHIN))
        .unwrap();
    write!(
        connection,
        "GET {path} HTTP/1.1\r\nHost: {DOMAIN_LEADING_NOWHERE}\r\n{headers}\r\n"
    )
    .unwrap();
    let mut status_line = String::new();
    BufReader::new(connection)
        .read_line(&mut status_line)
        .unwrap_or_else(|failure| {
            panic!("no answer to {path} within {RELAY_ANSWERS_WITHIN:?}: {failure}")
        });
    status_line
}

#[test]
fn host_behind_a_proxy_decision_1_a_proxy_reaches_the_relay_over_plain_http_at_the_chosen_port() {
    let host = CertifiedHost::on_a_fresh_machine("p1");
    let port = free_tcp_port();

    let _running = host.started_behind_a_proxy(LOOPBACK, port);

    assert_eq!(status_line_of(port, HEALTH_PATH, ""), HTTP_OK);
    assert_eq!(status_line_of(port, LATENCY_PROBE_PATH, ""), HTTP_OK);
}

#[test]
fn host_behind_a_proxy_decision_7_a_websocket_upgrade_the_proxy_passes_to_relay_is_taken() {
    let host = CertifiedHost::on_a_fresh_machine("p2");
    let port = free_tcp_port();

    let _running = host.started_behind_a_proxy(LOOPBACK, port);

    assert_eq!(
        status_line_of(port, RELAY_PATH, RELAY_UPGRADE_HEADERS),
        HTTP_SWITCHING_PROTOCOLS
    );
}

#[test]
fn host_behind_a_proxy_decisions_1_and_2_the_host_listens_on_the_chosen_tcp_port_alone_and_leaves_udp_7842_free()
 {
    let host = CertifiedHost::on_a_fresh_machine("p3");
    let port = free_tcp_port();

    let running = host.started_behind_a_proxy(LOOPBACK, port);
    let udp_ports = running.udp_ports_once_its_endpoint_is_bound();

    assert_eq!(running.tcp_listeners(), [format!("{LOOPBACK}:{port}")]);
    assert!(
        !udp_ports.contains(&SPEC_QUIC_ADDRESS_DISCOVERY_PORT),
        "{udp_ports:?}"
    );
}

#[test]
fn host_behind_a_proxy_decision_2_a_host_that_ran_and_stopped_leaves_no_certificate_cache() {
    let host = CertifiedHost::on_a_fresh_machine("p4");
    let port = free_tcp_port();
    let mut running = host.started_behind_a_proxy(LOOPBACK, port);
    drop(connected_to_the_relay_at(port));

    let exit = running.stopped();

    assert!(exit.success(), "{exit}");
    let certificate_cache = host
        .network
        .machine()
        .directories()
        .infrastructure_certificate_cache_directory(&NETWORK.parse().unwrap());
    assert!(
        !certificate_cache.exists(),
        "{}",
        certificate_cache.display()
    );
}

#[test]
fn host_behind_a_proxy_decision_3_a_host_prints_the_address_line_it_prints_without_the_option() {
    let host = CertifiedHost::on_a_fresh_machine("p5");
    let mut running = host.started_behind_a_proxy(LOOPBACK, free_tcp_port());

    let exit = running.stopped();

    assert!(exit.success(), "{exit}");
    let printed: Vec<String> = running
        .printed
        .iter()
        .map(|(_arrived, line)| format!("{line}\n"))
        .collect();
    assert_eq!(printed, [host.address_line]);
}

#[test]
fn host_behind_a_proxy_decision_4_a_port_already_taken_ends_the_command_naming_the_address_the_port_and_the_cause()
 {
    let host = CertifiedHost::on_a_fresh_machine("p6");
    let holder = TcpListener::bind((LOOPBACK, 0)).unwrap();
    let taken = holder.local_addr().unwrap();
    let cause = TcpListener::bind(taken).unwrap_err();

    let refused = host
        .command_behind_a_proxy(taken.ip(), taken.port())
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(refused.status.code(), Some(FAILURE_EXIT_CODE));
    let standard_error = String::from_utf8(refused.stderr).unwrap();
    assert_eq!(
        standard_error.lines().last(),
        Some(
            format!(
                "the embedded relay did not start: Failed to bind server socket to {taken}: {cause}"
            )
            .as_str()
        ),
        "{standard_error}"
    );
}

#[test]
fn host_behind_a_proxy_decision_1_port_0_is_a_usage_error_naming_the_ports_taken() {
    let network = LocalNetwork::create("p7", &KeptFilesPolicy::from_environment());

    let refused = network
        .machine()
        .keeper_command()
        .args(host_arguments(LOOPBACK))
        .args([BEHIND_PROXY_OPTION, PORT_ZERO])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(refused.status.code(), Some(USAGE_ERROR_EXIT_CODE));
    assert_eq!(String::from_utf8(refused.stdout).unwrap(), "");
    let standard_error = String::from_utf8(refused.stderr).unwrap();
    assert_eq!(
        standard_error.lines().next(),
        Some("error: invalid value '0' for '--behind-proxy <PORT>': 0 is not in 1..=65535")
    );
}

#[test]
fn host_behind_a_proxy_decision_1_an_unspecified_bind_address_is_taken() {
    let host = CertifiedHost::on_a_fresh_machine("p8");
    let port = free_tcp_port();

    let running = host.started_behind_a_proxy(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port);

    assert_eq!(status_line_of(port, HEALTH_PATH, ""), HTTP_OK);
    assert_eq!(running.tcp_listeners(), [format!("*:{port}")]);
}

#[test]
fn host_behind_a_proxy_decision_5_a_host_whose_proxy_never_answers_goes_on_serving_past_60_s() {
    let host = CertifiedHost::on_a_fresh_machine("p9");
    let port = free_tcp_port();
    let started = wall_clock_reading();
    let mut running = host.started_behind_a_proxy(LOOPBACK, port);

    wait_for_time_to_pass(&host.events(), started, SERVED_WITHOUT_A_PROXY);

    assert_eq!(status_line_of(port, HEALTH_PATH, ""), HTTP_OK);
    assert_eq!(
        status_line_of(port, RELAY_PATH, RELAY_UPGRADE_HEADERS),
        HTTP_SWITCHING_PROTOCOLS
    );
    let exit = running.stopped();
    assert!(exit.success(), "{exit}");
}

/// The event a host records once it has gone without its own relay for 30 s.
const OWN_RELAY_UNREACHED_EVENT: &str = "transport.own_relay_unreached";
/// How long a host may take to say that it does not reach its own relay, its 30 s and its question included: chosen, not measured.
const UNREACHED_TOLD_WITHIN: Duration = Duration::from_secs(60);

#[test]
fn told_after_an_update_decision_12_a_host_that_said_it_does_not_reach_itself_is_as_healthy_as_before_and_ends_with_success()
 {
    let host = CertifiedHost::on_a_fresh_machine("p11");
    let port = free_tcp_port();
    let mut running = host.started_behind_a_proxy(LOOPBACK, port);

    wait_for_first_line_named(
        &host.events(),
        OWN_RELAY_UNREACHED_EVENT,
        UNREACHED_TOLD_WITHIN,
    );

    assert_eq!(status_line_of(port, HEALTH_PATH, ""), HTTP_OK);
    assert_eq!(
        status_line_of(port, RELAY_PATH, RELAY_UPGRADE_HEADERS),
        HTTP_SWITCHING_PROTOCOLS
    );
    let exit = running.stopped();
    assert!(exit.success(), "{exit}");
}

#[test]
fn observability_decision_6_no_line_of_the_events_file_of_a_host_that_said_it_does_not_reach_itself_holds_its_domain()
 {
    let host = CertifiedHost::on_a_fresh_machine("p12");
    let _running = host.started_behind_a_proxy(LOOPBACK, free_tcp_port());

    wait_for_first_line_named(
        &host.events(),
        OWN_RELAY_UNREACHED_EVENT,
        UNREACHED_TOLD_WITHIN,
    );

    let holding_the_domain: Vec<String> =
        events_files_in(&traces_directory_of(host.network.machine()))
            .unwrap()
            .iter()
            .flat_map(|file| {
                let text = fs::read_to_string(file).unwrap();
                text.lines().map(str::to_owned).collect::<Vec<_>>()
            })
            .filter(|line| line.to_lowercase().contains(DOMAIN_LEADING_NOWHERE))
            .collect();
    assert_eq!(holding_the_domain, Vec::<String>::new());
}

/// The event a member records for each gossip neighbor it gains (spec/observability.md decision 9).
pub const NEIGHBOR_UP_EVENT: &str = "gossip.neighbor_up";
/// How long a member may take to gain the host as its neighbor, one rebind of a host that was late to its relay included: chosen, not measured.
pub const NEIGHBOR_GAINED_WITHIN: Duration = Duration::from_secs(60);

/// Stands a web proxy before the relay at the port, holding a certificate of the relay's domain that every later run on the machine trusts and goes through.
pub fn web_proxy_every_run_goes_through(machine: &ScratchMachine, port: u16) -> WebProxy {
    let authority = ProxyAuthority::certifying(DOMAIN_LEADING_NOWHERE);
    let proxy = WebProxy::started_before(SocketAddr::new(LOOPBACK, port), &authority);
    let authorities = machine.root.join("authorities.pem");
    fs::write(&authorities, &authority.pem).unwrap();
    machine.given_variables.borrow_mut().extend([
        ("SSL_CERT_FILE", authorities.into_os_string()),
        ("ALL_PROXY", proxy.url_with_password().into()),
    ]);
    proxy
}

/// A host behind a web proxy and amy, who has it as a neighbor, each ended when this is dropped.
struct HostWithAmyBesideIt {
    _amy: Member,
    _host: RunningHost,
    _proxy: WebProxy,
}

impl CertifiedHost {
    /// Names this host in its machine's network, starts it behind a web proxy that every run goes through, and has amy join through it.
    #[track_caller]
    fn started_with_amy_beside_it(&self) -> HostWithAmyBesideIt {
        let machine = self.network.machine();
        machine.type_to_the_keeper(&["network", "add-host", NETWORK, self.address_line.trim_end()]);
        let port = free_tcp_port();
        let proxy = web_proxy_every_run_goes_through(machine, port);
        let host = self.started_behind_a_proxy(LOOPBACK, port);
        let card = self.network.create_card(AMY);
        let mut amy = self.network.start_member();
        let claim = amy
            .server_mut()
            .call(JOIN_TOOL, &join_arguments(&card.name));
        assert!(call_succeeded(&claim), "{claim}");
        amy.wait_for_event(NEIGHBOR_UP_EVENT, NEIGHBOR_GAINED_WITHIN);
        HostWithAmyBesideIt {
            _amy: amy,
            _host: host,
            _proxy: proxy,
        }
    }
}

#[test]
fn session_from_what_it_is_handed_decision_8_a_host_and_an_observer_reach_the_relay_through_the_web_proxy_too()
 {
    let host = CertifiedHost::on_a_fresh_machine("p10");
    let _running = host.started_with_amy_beside_it();

    let listed = host
        .network
        .machine()
        .type_to_the_keeper(&["run", "show-peers"]);

    assert!(listed.starts_with(&format!("{AMY}\t")), "{listed}");
}

#[test]
fn a_host_is_given_up_decision_1_the_keepers_doctor_passes_a_network_with_a_living_and_a_dead_host_and_names_the_dead_one()
 {
    let host = CertifiedHost::on_a_fresh_machine("g1");
    host.network.add_host_named(
        WirePublicKey::from(SecretKey::generate().public()),
        DEAD_RELAY,
    );
    let _running = host.started_with_amy_beside_it();

    let diagnosed = host
        .network
        .machine()
        .keeper_command()
        .arg("doctor")
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    let report = String::from_utf8(diagnosed.stdout).unwrap();
    assert_eq!(diagnosed.status.code(), Some(0), "{report}");
    assert!(
        report.contains(&format!(
            "\nrelays\tpass\trelays answering: 1 of 2; {DEAD_RELAY} "
        )),
        "{report}"
    );
}

/// The variable that hands a command its network.
const INVITATION_VARIABLE: &str = Variable::Invitation.name();
/// How long a sent message may take to stand in its receiver's inbox: chosen, not measured.
const DELIVERED_WITHIN: Duration = Duration::from_secs(20);

#[test]
fn session_from_what_it_is_handed_decision_7_a_test_send_handed_the_invitation_alone_delivers() {
    let host = CertifiedHost::on_a_fresh_machine("t7");
    let machine = host.network.machine();
    machine.type_to_the_keeper(&["network", "add-host", NETWORK, host.address_line.trim_end()]);
    let port = free_tcp_port();
    let _proxy = web_proxy_every_run_goes_through(machine, port);
    let _running = host.started_behind_a_proxy(LOOPBACK, port);
    let card = host.network.create_card(BOB);
    let mut bob = host.network.start_member();
    let claim = bob
        .server_mut()
        .call(JOIN_TOOL, &join_arguments(&card.name));
    assert!(call_succeeded(&claim), "{claim}");
    bob.wait_for_event(NEIGHBOR_UP_EVENT, NEIGHBOR_GAINED_WITHIN);
    let invitation = machine.type_to_the_keeper(&["network", "show-invitation", NETWORK]);
    let elsewhere = ScratchMachine::fresh("t7s", NETWORK, &KeptFilesPolicy::from_environment());
    let _other_proxy = web_proxy_every_run_goes_through(&elsewhere, port);
    elsewhere
        .given_variables
        .borrow_mut()
        .push((INVITATION_VARIABLE, invitation.trim_end().into()));

    let printed = elsewhere.run(&["test-send", BOB, BODY]);

    assert!(printed.starts_with("delivered\t"), "{printed}");
    bob.wait_for_inbox_body(BODY, DELIVERED_WITHIN);
}
