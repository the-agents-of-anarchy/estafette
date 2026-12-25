use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::process::Output;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use estafette_trace_reader::TraceLine;
use iroh::{EndpointAddr, EndpointId, RelayUrl, TransportAddr};
use iroh_relay::server::{Access, AccessControl, ClientRequest, RelayConfig, Server, ServerConfig};
use serde_json::json;

use crate::chosen_port_of_a_member::{REBOUND_MOMENT, shares_a_port};
use crate::driven_runtime::DrivenRuntime;
use crate::events_lines::KIND_FIELD;
use crate::local_network::{AMY_CARD, AMY_HANDLE, BOB_CARD, BOB_HANDLE, LocalNetwork, NETWORK};
use crate::mcp_server::{INIT_TOOL, PRESENCE_WAIT, call_succeeded, init_arguments, online};
use crate::member::Member;
use crate::message_body::BODY;
use crate::node_start::is_counters_snapshot_of_moment;
use crate::scratch_machine::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use crate::scratch_machine::{Card, KeptFilesPolicy};
use crate::scripted_node::ScriptedNode;
use crate::web_proxy::{PROXY_PASSWORD, ProxyAuthority, TlsFront, WebProxy, password_as_sent};

/// The name of the stand-in host's relay, which no resolver answers, so that a member reaches it through the web proxy alone.
const RELAY_NAME: &str = "relay.estafette.invalid";
/// The variable that names the web proxy for HTTPS.
pub const HTTPS_PROXY: &str = "HTTPS_PROXY";
/// The variable that names the proxy for every scheme.
pub const ALL_PROXY: &str = "ALL_PROXY";
/// The name of this machine that a relay on it is reached at with no proxy between.
pub const THIS_MACHINE: &str = "localhost";
/// The two variables that name the hosts reached without the web proxy.
pub const NO_PROXY: &str = "NO_PROXY";
pub const NO_PROXY_IN_LOWER_CASE: &str = "no_proxy";
/// The URL of the stand-in host's relay as the network's configuration names it.
const RELAY_URL: &str = "https://relay.estafette.invalid/";
/// The host and port a tunnel to the relay is asked to.
const RELAY_TARGET: &str = "relay.estafette.invalid:443";
/// The event a member records for each path it selects (spec/observability.md decision 9).
const PATH_SELECTED_EVENT: &str = "transport.path_selected";
/// The kind of a path that goes through no relay, as an events line names it.
const DIRECT_PATH_KIND: &str = "direct";
/// The event a member records for each relay it probes at a rebind (spec/observability.md decision 9).
const RELAY_PROBED_EVENT: &str = "transport.relay_probed";
/// The event a member records when it rebinds, and the one it records when it begins to hold a rebind back (spec/members-without-a-host.md decision 4).
const REBINDING_EVENT: &str = "transport.rebinding";
const REBIND_HELD_EVENT: &str = "transport.rebind_held";
/// The deaf timeout of spec 3.14 (15 s) and the relay probe (1000 ms), with slack.
const LOOKED_ONCE_DEAF_WITHIN: Duration = Duration::from_secs(40);
/// The time between two looks at a rebind held back (5000 ms), the relay probe (1000 ms) and the close of the old endpoint (at most 5000 ms), with slack.
const REBOUND_AFTER_A_LOOK_WITHIN: Duration = Duration::from_secs(30);
/// The event a member records for each change of its home relay's connection, and the field saying whether it is connected (spec/observability.md decision 9).
const HOME_RELAY_EVENT: &str = "transport.home_relay";
const CONNECTED_FIELD: &str = "connected";
/// How long a member may take from its claim or its rebind to the connection to its home relay: chosen, not measured.
const HOME_RELAY_CONNECTED_WITHIN: Duration = Duration::from_secs(20);
/// The field of an events line saying whether a probed relay answered.
const ANSWERED_FIELD: &str = "answered";
/// How long a member may take to select a direct path to a node it met through a relay: chosen, not measured.
const DIRECT_PATH_WITHIN: Duration = Duration::from_secs(20);
/// The join timeout of spec 3.14 (5000 ms), the close of the old endpoint (at most 5000 ms) and the relay probe (1000 ms), with slack.
const PROBED_WITHIN: Duration = Duration::from_secs(30);
/// The exit code of a usage error (spec 3.13).
const USAGE_ERROR_EXIT_CODE: i32 = 2;
/// The variable that names a file of certificate authorities.
const SSL_CERT_FILE: &str = "SSL_CERT_FILE";

/// A relay on this machine that serves plain HTTP, as one behind a reverse proxy does.
struct RunningRelay {
    address: SocketAddr,
    clients: Clients,
    _server: Server,
    _runtime: DrivenRuntime,
}

/// The id of every client a relay took, in order.
#[derive(Debug, Clone, Default)]
struct Clients(Arc<Mutex<Vec<EndpointId>>>);

impl AccessControl for Clients {
    fn on_connect(&self, request: &ClientRequest) -> impl Future<Output = Access> + Send {
        self.0.lock().unwrap().push(request.endpoint_id());
        std::future::ready(Access::Allow)
    }
}

impl RunningRelay {
    fn start() -> Self {
        let clients = Clients::default();
        let runtime = DrivenRuntime::start();
        let mut config = ServerConfig::default();
        let mut relay = RelayConfig::new((Ipv4Addr::LOCALHOST, 0));
        relay.access = Arc::new(clients.clone());
        config.relay = Some(relay);
        let server = runtime.handle().block_on(Server::spawn(config)).unwrap();
        Self {
            address: server.http_addr().unwrap(),
            clients,
            _server: server,
            _runtime: runtime,
        }
    }

    /// The URL a node beside the relay reaches it at, with no proxy between.
    fn url_beside_it(&self) -> RelayUrl {
        format!("http://{}/", self.address).parse().unwrap()
    }
}

/// The address of a proxy that speaks SOCKS and not HTTP, as programs for private networks set it, with a password.
pub fn socks_proxy_address() -> OsString {
    format!("socks5://session:{PROXY_PASSWORD}@127.0.0.1:1080").into()
}

/// What standard error says of a variable that names a proxy that speaks no HTTP.
pub fn passed_over_line(variable: &str) -> String {
    format!(
        "the environment variable {variable} is passed over: the proxy it names is not of the kind http://"
    )
}

/// A network whose one host is reached at its relay alone, and that relay through a web proxy by its name, or past every proxy.
pub struct NetworkBehindAWebProxy {
    host: ScriptedNode,
    pub network: LocalNetwork,
    proxy: WebProxy,
    _front: TlsFront,
    relay: RunningRelay,
}

impl NetworkBehindAWebProxy {
    /// Starts the relay, the host, the web proxy, and a machine whose environment trusts the proxy's authority and names no proxy yet.
    fn start(test_tag: &str) -> Self {
        Self::with_its_relay_named(test_tag, RELAY_NAME, |_front| RELAY_URL.to_owned())
    }

    /// Starts the same network with its relay reached at a port of this machine, past every proxy.
    pub fn start_reached_directly(test_tag: &str) -> Self {
        Self::with_its_relay_named(test_tag, THIS_MACHINE, |front| {
            format!("https://{THIS_MACHINE}:{}/", front.port)
        })
    }

    /// Starts the network with the relay under the name and at the URL the closure gives of the front before it.
    fn with_its_relay_named(
        test_tag: &str,
        relay_name: &str,
        relay_url: impl FnOnce(&TlsFront) -> String,
    ) -> Self {
        let relay = RunningRelay::start();
        let network = LocalNetwork::create(test_tag, &KeptFilesPolicy::from_environment());
        let host = network.stand_in_host_at_relay(relay.url_beside_it());
        let authority = ProxyAuthority::certifying(relay_name);
        let front = TlsFront::started_before(relay.address, &authority);
        network.add_stand_in_host_reached_at(&host, &relay_url(&front));
        let proxy = WebProxy::started_before(relay.address, &authority);
        let authorities = network.machine().root.join("authorities.pem");
        fs::write(&authorities, &authority.pem).unwrap();
        network.set_variable(SSL_CERT_FILE, authorities.into_os_string());
        Self {
            host,
            network,
            proxy,
            _front: front,
            relay,
        }
    }

    /// Names the proxy, with its password, in the machine's environment.
    fn with_the_proxy_named(self) -> Self {
        self.network
            .set_variable(HTTPS_PROXY, self.proxy.url_with_password().into());
        self
    }

    /// Runs the doctor on the machine and returns what it wrote.
    fn diagnosed(&self) -> Output {
        self.network
            .machine()
            .command()
            .args(["doctor", NETWORK])
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap()
    }

    /// The relays line of a doctor run on the machine.
    #[track_caller]
    fn relays_line(&self) -> String {
        let report = String::from_utf8(self.diagnosed().stdout).unwrap();
        report
            .lines()
            .find(|line| line.starts_with("relays\t"))
            .unwrap_or_else(|| panic!("no relays line: {report}"))
            .to_owned()
    }

    /// Requires the doctor to try the relay past the proxy and to say so.
    #[track_caller]
    fn assert_the_doctor_tries_the_relay_directly(&self) {
        let line = self.relays_line();
        assert!(
            line.starts_with(&format!("relays\tfail\t{RELAY_URL} does not answer")),
            "{line}"
        );
        assert!(line.ends_with("; tried directly"), "{line}");
    }

    /// Requires no file under the machine's scratch root to hold the proxy's password, as it is or as it is sent.
    #[track_caller]
    pub fn assert_no_file_holds_the_password(&self) {
        let root = fs::read_dir(&self.network.machine().root).unwrap();
        let run_records = root
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file());
        let files: Vec<_> = run_records
            .chain(self.network.base_directory_files())
            .collect();
        assert_ne!(files.len(), 0);
        for file in files {
            if file.is_file() {
                assert_holds_no_password(&fs::read(&file).unwrap(), &file.display().to_string());
            }
        }
    }

    /// Starts a member that claims the card, the host taking it in at its relay.
    #[track_caller]
    pub fn member_claiming(&self, card: &Card) -> Member {
        let mut member = self.network.start_member();
        let init = member
            .server_mut()
            .start_call(INIT_TOOL, &init_arguments(&card.name));
        self.host.admit(EndpointAddr::from_parts(
            card.id,
            [TransportAddr::Relay(self.relay.url_beside_it())],
        ));
        let claim = member.server().answer(&init);
        assert!(call_succeeded(&claim), "{claim}");
        member
    }

    /// Starts amy and bob and waits until each lists the other online.
    #[track_caller]
    fn amy_and_bob_met(&self) -> (Member, Member) {
        let mut amy = self.member_claiming(&self.network.create_card(AMY_CARD, AMY_HANDLE));
        let mut bob = self.member_claiming(&self.network.create_card(BOB_CARD, BOB_HANDLE));
        amy.server_mut()
            .peer_within(BOB_HANDLE, PRESENCE_WAIT, online);
        bob.server_mut()
            .peer_within(AMY_HANDLE, PRESENCE_WAIT, online);
        (amy, bob)
    }
}

#[test]
fn session_from_what_it_is_handed_decisions_8_and_9_members_whose_only_way_to_the_host_is_a_web_proxy_with_an_authority_of_its_own_meet_and_deliver()
 {
    let network = NetworkBehindAWebProxy::start("wp1").with_the_proxy_named();

    let (mut amy, mut bob) = network.amy_and_bob_met();
    let sent = amy.server_mut().send(BOB_HANDLE, BODY);

    assert!(call_succeeded(&sent), "{sent}");
    assert_eq!(bob.inbox_bodies(), [BODY]);
    let tunnels = network.proxy.tunnels();
    assert!(
        tunnels.iter().any(|target| target == RELAY_TARGET),
        "{tunnels:?}"
    );
}

/// Requires the bytes to hold the proxy's password neither as it is nor as it is sent.
#[track_caller]
fn assert_holds_no_password(written: &[u8], origin: &str) {
    let text = String::from_utf8_lossy(written);
    for password in [PROXY_PASSWORD, &password_as_sent()] {
        assert!(!text.contains(password), "{origin} holds the password");
    }
}

#[test]
fn session_from_what_it_is_handed_decision_8_members_whose_environment_names_a_socks_proxy_alone_meet_past_it_and_each_says_once_that_it_passed_it_over()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("wp11");
    network
        .network
        .set_variable(ALL_PROXY, socks_proxy_address());

    let (mut amy, mut bob) = network.amy_and_bob_met();
    let sent = amy.server_mut().send(BOB_HANDLE, BODY);

    assert!(call_succeeded(&sent), "{sent}");
    assert_eq!(bob.inbox_bodies(), [BODY]);
    let said: Vec<usize> = network
        .network
        .machine()
        .run_records()
        .unwrap()
        .iter()
        .map(|run_record| {
            let said = fs::read_to_string(run_record).unwrap();
            said.lines()
                .filter(|line| *line == passed_over_line(ALL_PROXY))
                .count()
        })
        .collect();
    assert_eq!(said, [1, 1]);
    network.assert_no_file_holds_the_password();
}

#[test]
fn session_from_what_it_is_handed_decision_8_a_web_proxy_named_without_its_scheme_behind_two_variables_passed_over_is_used_and_no_output_holds_a_value()
 {
    let network = NetworkBehindAWebProxy::start("wp12");
    let machine = &network.network;
    machine.set_variable(HTTPS_PROXY, socks_proxy_address());
    machine.set_variable(
        "https_proxy",
        format!("https://session:{PROXY_PASSWORD}@127.0.0.1:3129").into(),
    );
    machine.set_variable(ALL_PROXY, network.proxy.address_with_password().into());

    let diagnosed = network.diagnosed();

    let report = String::from_utf8(diagnosed.stdout).unwrap();
    assert!(
        report.contains(&format!(
            "relays\tpass\trelays answering: 1, reached through the web proxy {} that ALL_PROXY names\n",
            network.proxy.url()
        )),
        "{report}"
    );
    let said = String::from_utf8(diagnosed.stderr).unwrap();
    let passed_over: Vec<&str> = said
        .lines()
        .filter(|line| line.contains("passed over"))
        .collect();
    assert_eq!(
        passed_over,
        [
            passed_over_line(HTTPS_PROXY),
            passed_over_line("https_proxy")
        ]
    );
    assert_holds_no_password(report.as_bytes(), "the doctor's standard output");
    assert_holds_no_password(said.as_bytes(), "the doctor's standard error");
    network.assert_no_file_holds_the_password();
}

#[test]
fn session_from_what_it_is_handed_decision_11_a_member_with_a_proxy_named_still_takes_a_direct_path_where_udp_passes()
 {
    let network = NetworkBehindAWebProxy::start("wp2").with_the_proxy_named();

    let (amy, _bob) = network.amy_and_bob_met();

    amy.wait_until("a direct path selected", DIRECT_PATH_WITHIN, |lines| {
        lines
            .iter()
            .any(|line| {
                line.event == PATH_SELECTED_EVENT
                    && line.value(KIND_FIELD) == Some(&json!(DIRECT_PATH_KIND))
            })
            .then_some(())
    });
}

#[test]
fn session_from_what_it_is_handed_decision_8_a_proxys_password_stands_in_no_output_and_no_file_of_a_member_or_a_doctor()
 {
    let network = NetworkBehindAWebProxy::start("wp3").with_the_proxy_named();
    let (mut amy, mut bob) = network.amy_and_bob_met();

    let diagnosed = network.diagnosed();
    amy.server_mut().end();
    bob.server_mut().end();

    assert_holds_no_password(&diagnosed.stdout, "the doctor's standard output");
    assert_holds_no_password(&diagnosed.stderr, "the doctor's standard error");
    network.assert_no_file_holds_the_password();
}

#[test]
fn session_from_what_it_is_handed_decision_8_a_proxy_named_by_an_http_address_that_cannot_be_read_is_a_usage_error_of_every_command_that_starts_an_endpoint_and_writes_nothing()
 {
    let network = LocalNetwork::create("wp4", &KeptFilesPolicy::from_environment());
    network.set_variable(
        HTTPS_PROXY,
        format!("http://session:{PROXY_PASSWORD}@127.0.0.1:port").into(),
    );
    let files_before = network.base_directory_files();
    let commands: [&[&str]; 6] = [
        &["mcp", NETWORK],
        &["doctor", NETWORK],
        &["show-peers", NETWORK],
        &["tail", NETWORK],
        &["test-send", NETWORK, AMY_HANDLE, BODY],
        &["run-infrastructure", NETWORK, "127.0.0.1", RELAY_NAME],
    ];
    for command in commands {
        let refused = network
            .machine()
            .command()
            .args(command)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();

        assert_eq!(
            refused.status.code(),
            Some(USAGE_ERROR_EXIT_CODE),
            "{command:?}"
        );
        assert_eq!(
            String::from_utf8(refused.stdout).unwrap(),
            "",
            "{command:?}"
        );
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            "the environment variable HTTPS_PROXY names a web proxy by an address that cannot be read, not shown here since it may hold a password; such an address reads http://proxy.example.com:3128\n",
            "{command:?}"
        );
    }
    assert_eq!(network.base_directory_files(), files_before);
}

#[test]
fn session_from_what_it_is_handed_decision_8_a_command_that_starts_no_endpoint_runs_whatever_the_proxy_variable_holds()
 {
    let network = LocalNetwork::create("wp5", &KeptFilesPolicy::from_environment());
    network.set_variable(HTTPS_PROXY, "http://127.0.0.1:port".into());

    let card = network.create_card(AMY_CARD, AMY_HANDLE);

    assert_eq!(card.name, AMY_CARD);
}

#[test]
fn session_from_what_it_is_handed_decision_8_the_rebinds_relay_probe_finds_a_relay_alive_that_only_the_proxy_reaches()
 {
    let network = NetworkBehindAWebProxy::start("wp6").with_the_proxy_named();
    let card = network.network.create_card(AMY_CARD, AMY_HANDLE);
    let mut amy = network.network.start_member();

    let claim = amy
        .server_mut()
        .call(INIT_TOOL, &init_arguments(&card.name));

    assert!(call_succeeded(&claim), "{claim}");
    let probed = amy.wait_for_event(RELAY_PROBED_EVENT, PROBED_WITHIN);
    assert_eq!(probed.value(ANSWERED_FIELD), Some(&json!(true)));
}

#[test]
fn session_from_what_it_is_handed_decision_8_a_member_behind_a_proxy_rebinds_on_its_old_ports_and_reaches_its_relay_through_the_proxy_again()
 {
    let network = NetworkBehindAWebProxy::start("wp17").with_the_proxy_named();
    let card = network.network.create_card(AMY_CARD, AMY_HANDLE);
    let mut amy = network.network.start_member();
    let init = amy
        .server_mut()
        .start_call(INIT_TOOL, &init_arguments(&card.name));
    let ports_before = amy.bound_udp_ports();
    let claim = amy.server().answer(&init);
    assert!(call_succeeded(&claim), "{claim}");

    amy.counters_snapshot_of_moment(REBOUND_MOMENT, PROBED_WITHIN);

    let ports_after = amy.ipv4_udp_ports();
    assert!(
        shares_a_port(&ports_before, &ports_after),
        "{ports_before:?} before the rebind, {ports_after:?} after"
    );
    amy.wait_until(
        "home relay connected after the rebind",
        HOME_RELAY_CONNECTED_WITHIN,
        |lines| {
            lines
                .iter()
                .skip_while(|line| !is_counters_snapshot_of_moment(line, REBOUND_MOMENT))
                .any(is_home_relay_connected)
                .then_some(())
        },
    );
}

/// Whether the line says that a home relay is connected.
fn is_home_relay_connected(line: &TraceLine) -> bool {
    line.event == HOME_RELAY_EVENT && line.value(CONNECTED_FIELD) == Some(&json!(true))
}

/// Requires the member to find its home relay and to connect to it.
#[track_caller]
pub fn assert_finds_its_home_relay(member: &Member) {
    member.wait_until("a home relay", HOME_RELAY_CONNECTED_WITHIN, |lines| {
        lines.iter().any(is_home_relay_connected).then_some(())
    });
}

/// Whether each relay probe among the lines answered, in order.
fn probes_answered(lines: &[TraceLine]) -> Vec<bool> {
    lines
        .iter()
        .filter(|line| line.event == RELAY_PROBED_EVENT)
        .map(|line| line.value(ANSWERED_FIELD) == Some(&json!(true)))
        .collect()
}

/// The lines from the first that names the event, once a relay probe is among them.
fn once_probed_from(event: &'static str) -> impl FnMut(Vec<TraceLine>) -> Option<Vec<TraceLine>> {
    move |mut lines| {
        let first = lines.iter().position(|line| line.event == event)?;
        let from_the_event = lines.split_off(first);
        (!probes_answered(&from_the_event).is_empty()).then_some(from_the_event)
    }
}

/// Requires the member to rebind at the first look it takes once deaf, holding nothing back.
#[track_caller]
fn assert_rebinds_at_its_first_look(member: &Member) {
    let looked = member.wait_until("look at the relay", LOOKED_ONCE_DEAF_WITHIN, |lines| {
        lines
            .iter()
            .any(|line| [REBINDING_EVENT, REBIND_HELD_EVENT].contains(&line.event.as_str()))
            .then_some(lines)
    });
    assert!(
        !looked.iter().any(|line| line.event == REBIND_HELD_EVENT),
        "the member held its rebind back though the way it goes reaches the relay"
    );
}

#[test]
fn session_from_what_it_is_handed_decision_8_the_look_of_a_deaf_member_whose_relay_is_exempt_goes_past_a_proxy_that_does_not_reach_it()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("wp16").with_the_proxy_named();
    network.network.set_variable(NO_PROXY, THIS_MACHINE.into());
    network.proxy.open_tunnels(false);
    let (amy, _bob) = network.amy_and_bob_met();

    assert_rebinds_at_its_first_look(&amy);

    let probed = amy.wait_for_event(RELAY_PROBED_EVENT, PROBED_WITHIN);
    assert_eq!(probed.value(ANSWERED_FIELD), Some(&json!(true)));
}

#[test]
fn session_from_what_it_is_handed_decision_8_the_look_a_deaf_member_with_a_neighbor_takes_before_it_closes_goes_through_the_proxy_under_a_key_of_its_own()
 {
    let network = NetworkBehindAWebProxy::start("wp13").with_the_proxy_named();
    let (amy, _bob) = network.amy_and_bob_met();
    let members_and_host: BTreeSet<EndpointId> = network
        .relay
        .clients
        .0
        .lock()
        .unwrap()
        .iter()
        .copied()
        .collect();

    assert_rebinds_at_its_first_look(&amy);

    let clients = network.relay.clients.0.lock().unwrap().clone();
    assert!(
        clients
            .iter()
            .any(|client| !members_and_host.contains(client)),
        "{clients:?}"
    );
}

#[test]
fn session_from_what_it_is_handed_decision_8_a_rebind_held_back_goes_ahead_at_the_later_look_that_finds_the_relay_through_the_proxy()
 {
    let network = NetworkBehindAWebProxy::start("wp14").with_the_proxy_named();
    let (amy, _bob) = network.amy_and_bob_met();
    network.proxy.open_tunnels(false);
    amy.wait_for_event(REBIND_HELD_EVENT, LOOKED_ONCE_DEAF_WITHIN);

    network.proxy.open_tunnels(true);

    let since_held = amy.wait_until(
        "relay probed after the rebind was held back",
        REBOUND_AFTER_A_LOOK_WITHIN,
        once_probed_from(REBIND_HELD_EVENT),
    );
    assert_eq!(probes_answered(&since_held), [true]);
}

#[test]
fn session_from_what_it_is_handed_decision_10_the_doctor_passes_a_relay_the_proxy_reaches_and_names_the_proxy_without_its_password()
 {
    let network = NetworkBehindAWebProxy::start("wp7").with_the_proxy_named();

    assert_eq!(
        network.relays_line(),
        format!(
            "relays\tpass\trelays answering: 1, reached through the web proxy {} that HTTPS_PROXY names",
            network.proxy.url()
        )
    );
}

#[test]
fn session_from_what_it_is_handed_decision_10_the_doctor_fails_a_relay_behind_a_proxy_whose_authority_nothing_names_as_the_member_is_refused_there()
 {
    let network = NetworkBehindAWebProxy::start("wp8").with_the_proxy_named();
    let missing = network.network.machine().root.join("missing.pem");
    network
        .network
        .set_variable(SSL_CERT_FILE, missing.clone().into_os_string());

    let line = network.relays_line();

    assert!(
        line.starts_with(&format!(
            "relays\tfail\t{RELAY_URL} presents a certificate that is not valid for its name: "
        )),
        "{line}"
    );
    assert!(
        line.contains(&format!(
            "; tried through the web proxy {} that HTTPS_PROXY names; certificate authorities not read: ",
            network.proxy.url()
        )),
        "{line}"
    );
    assert!(line.contains(&missing.display().to_string()), "{line}");
}

#[test]
fn session_from_what_it_is_handed_decision_10_the_doctor_fails_a_relay_behind_a_proxy_that_refuses_the_tunnel()
 {
    let network = NetworkBehindAWebProxy::start("wp9");
    network
        .network
        .set_variable(HTTPS_PROXY, network.proxy.url().into());

    assert_eq!(
        network.relays_line(),
        format!(
            "relays\tfail\t{RELAY_URL} does not answer: Failed proxy connection: 407 Proxy Authentication Required; tried through the web proxy {} that HTTPS_PROXY names",
            network.proxy.url()
        )
    );
}

#[test]
fn session_from_what_it_is_handed_decisions_8_and_10_a_relay_no_proxy_names_is_reached_past_the_proxy()
 {
    let network = NetworkBehindAWebProxy::start("wp10").with_the_proxy_named();
    network
        .network
        .set_variable(NO_PROXY, "localhost,.estafette.invalid".into());

    network.assert_the_doctor_tries_the_relay_directly();
    let tunnels = network.proxy.tunnels();
    assert!(
        !tunnels.iter().any(|target| target == RELAY_TARGET),
        "{tunnels:?}"
    );
}

#[test]
fn session_from_what_it_is_handed_decisions_8_and_10_the_doctor_tries_a_relay_directly_that_either_exempt_list_names_where_both_are_set()
 {
    let network = NetworkBehindAWebProxy::start("wp15").with_the_proxy_named();
    for (naming_the_relay, naming_another_host) in [
        (NO_PROXY_IN_LOWER_CASE, NO_PROXY),
        (NO_PROXY, NO_PROXY_IN_LOWER_CASE),
    ] {
        network
            .network
            .set_variable(naming_the_relay, RELAY_NAME.into());
        network
            .network
            .set_variable(naming_another_host, THIS_MACHINE.into());

        network.assert_the_doctor_tries_the_relay_directly();
    }
}
