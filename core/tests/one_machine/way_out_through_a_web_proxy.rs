use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr};
use std::process::Output;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use estafette::keeper::KEEPER_FLAG;
use estafette::wire::WirePublicKey;
use estafette_trace::MEMBER_KEY_PREFIX;
use estafette_trace_reader::TraceLine;
use iroh::{EndpointAddr, EndpointId, RelayUrl, SecretKey, TransportAddr};
use iroh_relay::server::{Access, AccessControl, ClientRequest, RelayConfig, Server, ServerConfig};
use serde_json::{Value, json};

use crate::announced_addresses_of_a_member::address_announced;
use crate::chosen_port_of_a_member::{REBOUND_MOMENT, shares_a_port};
use crate::driven_runtime::DrivenRuntime;
use crate::events_lines::KIND_FIELD;
use crate::host_behind_a_proxy::NEIGHBOR_UP_EVENT;
use crate::local_network::{AMY, BOB, LocalNetwork, NETWORK};
use crate::mcp_server::{JOIN_TOOL, PRESENCE_WAIT, call_succeeded, here, join_arguments};
use crate::member::Member;
use crate::message_body::BODY;
use crate::node_start::is_counters_snapshot_of_moment;
use crate::real_keeper::real_keeper;
use crate::scratch_machine::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use crate::scratch_machine::{Card, KeptFilesPolicy, asking};
use crate::scripted_node::ScriptedNode;
use crate::web_proxy::{PROXY_PASSWORD, ProxyAuthority, TlsFront, WebProxy, password_as_sent};

/// The name of the stand-in host's relay, which no resolver answers, so that a member reaches it through the web proxy alone.
const RELAY_NAME: &str = "relay.estafette.invalid";
/// The variable that names the web proxy for HTTPS.
const HTTPS_PROXY: &str = "HTTPS_PROXY";
/// The variable that names the proxy for every scheme.
const ALL_PROXY: &str = "ALL_PROXY";
/// The name of this machine that a relay on it is reached at with no proxy between.
const THIS_MACHINE: &str = "localhost";
/// The address of this machine that a second relay on it is reached at with no proxy between.
const THIS_MACHINES_ADDRESS: &str = "127.0.0.1";
/// The address of a web proxy that nothing answers at: port 9 of this machine, which no test listens on.
const DEAD_WEB_PROXY: &str = "http://127.0.0.1:9";
/// The relay of a host that nobody runs, at the same port.
pub const DEAD_RELAY: &str = "https://127.0.0.1:9/";
/// A list of exempt hosts that does not name the relay.
const ANOTHER_HOST: &str = "other.example";
/// The two variables that name the hosts reached without the web proxy.
const NO_PROXY: &str = "NO_PROXY";
const NO_PROXY_IN_LOWER_CASE: &str = "no_proxy";
/// The URL of the stand-in host's relay as the network's configuration names it.
const RELAY_URL: &str = "https://relay.estafette.invalid/";
/// The host and port a tunnel to the relay is asked to.
const RELAY_TARGET: &str = "relay.estafette.invalid:443";
/// The event a member records for each variable it passed over, and its field naming the variable (spec/observability.md decision 9).
const PASSED_OVER_EVENT: &str = "process.proxy_passed_over";
const VARIABLE_FIELD: &str = "variable";
/// The event a member records for each path it selects (spec/observability.md decision 9).
const PATH_SELECTED_EVENT: &str = "transport.path_selected";
/// The kind of a path that goes through no relay, as an events line names it.
const DIRECT_PATH_KIND: &str = "direct";
/// The event a member records for each relay it probes at a rebind (spec/observability.md decision 9).
pub const RELAY_PROBED_EVENT: &str = "transport.relay_probed";
/// The event a member records when it rebinds, and the one it records when it begins to hold a rebind back (spec/members-without-a-host.md decision 4).
const REBINDING_EVENT: &str = "transport.rebinding";
const REBIND_HELD_EVENT: &str = "transport.rebind_held";
/// The deaf timeout of spec 3.14 (15 s) and the look at the relays (3000 ms), with slack.
const LOOKED_ONCE_DEAF_WITHIN: Duration = Duration::from_secs(40);
/// The time between two looks at a rebind held back (5000 ms), the look at the relays (3000 ms) and the close of the old endpoint (at most 5000 ms), with slack.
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
/// The join timeout of spec 3.14 (5000 ms), the close of the old endpoint (at most 5000 ms) and the look at the relays (3000 ms), with slack.
const PROBED_WITHIN: Duration = Duration::from_secs(30);
/// The note of a join that meets the others, in a session whose messages no client takes up.
const NOTHING_TAKES_UP_MESSAGES: &str =
    "Nothing takes up your messages here: read `inbox` whenever you pause.";
/// The exit code of a usage error (spec 3.13).
const USAGE_ERROR_EXIT_CODE: i32 = 2;
/// The variable that names a file of certificate authorities, and the name of that file on the machine.
const SSL_CERT_FILE: &str = "SSL_CERT_FILE";
const AUTHORITIES_FILE: &str = "authorities.pem";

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
    /// Starts a relay at a port of its own.
    fn start() -> Self {
        Self::start_at((Ipv4Addr::LOCALHOST, 0).into())
    }

    /// Starts a relay at the address.
    fn start_at(address: SocketAddr) -> Self {
        let clients = Clients::default();
        let runtime = DrivenRuntime::start();
        let mut config = ServerConfig::default();
        let mut relay = RelayConfig::new(address);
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

    /// How many times the relay took the client.
    fn times_taken(&self, client: EndpointId) -> usize {
        let taken = self.clients.0.lock().unwrap();
        taken.iter().filter(|id| **id == client).count()
    }

    /// The URL a node beside the relay reaches it at, with no proxy between.
    fn url_beside_it(&self) -> RelayUrl {
        format!("http://{}/", self.address).parse().unwrap()
    }
}

/// The address of a proxy that speaks SOCKS and not HTTP, as programs for private networks set it, with a password.
fn socks_proxy_address() -> OsString {
    format!("socks5://session:{PROXY_PASSWORD}@127.0.0.1:1080").into()
}

/// What standard error says of a variable that names a proxy that speaks no HTTP.
fn passed_over_line(variable: &str) -> String {
    format!(
        "estafette cannot use the proxy in {variable}, whose address names another kind of proxy than http://, and goes on without it: through the next proxy variable, or directly"
    )
}

/// Runs the doctor with the arguments on the machine of the network and returns what it wrote.
fn diagnosed_with(network: &LocalNetwork, arguments: &[&str]) -> Output {
    network
        .machine()
        .command()
        .arg("doctor")
        .args(arguments)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap()
}

/// Runs the doctor as `NetworkBehindAWebProxy::diagnosed` does, but on the files of the machine itself.
fn diagnosed_on_the_files(network: &LocalNetwork) -> Output {
    diagnosed_with(network, &[NETWORK])
}

/// The line of the check in what a doctor run wrote.
#[track_caller]
fn line_of_check(diagnosed: &Output, check: &str) -> String {
    let report = std::str::from_utf8(&diagnosed.stdout).unwrap();
    report
        .lines()
        .find(|line| line.split('\t').next() == Some(check))
        .unwrap_or_else(|| panic!("no {check} line: {report}"))
        .to_owned()
}

/// The lines of the standard error that say a variable was passed over.
fn lines_on_variables_passed_over(said: &str) -> Vec<&str> {
    said.lines()
        .filter(|line| line.contains("cannot use the proxy"))
        .collect()
}

/// The URL of the relay behind the front, at a port of this machine by that name of it.
fn url_past_every_proxy(name_of_this_machine: &str, front: &TlsFront) -> String {
    format!("https://{name_of_this_machine}:{}/", front.port)
}

/// A network whose one host is reached at its relay alone, and that relay through a web proxy by its name, or past every proxy.
pub struct NetworkBehindAWebProxy {
    host_key: SecretKey,
    pub host: ScriptedNode,
    pub network: LocalNetwork,
    proxy: WebProxy,
    front: TlsFront,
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
            url_past_every_proxy(THIS_MACHINE, front)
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
        let host_key = SecretKey::generate();
        let host = network.stand_in_host_at_relay(host_key.clone(), relay.url_beside_it());
        let authority = ProxyAuthority::certifying(relay_name);
        let front = TlsFront::started_before(relay.address, &authority);
        network.add_stand_in_host_reached_at(&host, &relay_url(&front));
        let proxy = WebProxy::started_before(relay.address, &authority);
        let authorities = network.machine().root.join(AUTHORITIES_FILE);
        fs::write(&authorities, &authority.pem).unwrap();
        network.set_variable(SSL_CERT_FILE, authorities.into_os_string());
        Self {
            host_key,
            host,
            network,
            proxy,
            front,
            relay,
        }
    }

    /// Stops the host and its relay, runs what is handed in, and starts both again as they were.
    fn with_its_host_stopped<Output>(
        mut self,
        meanwhile: impl FnOnce(&LocalNetwork) -> Output,
    ) -> (Self, Output) {
        let address = self.relay.address;
        drop(self.host);
        drop(self.relay);
        let output = meanwhile(&self.network);
        self.relay = RunningRelay::start_at(address);
        self.host = self
            .network
            .stand_in_host_at_relay(self.host_key.clone(), self.relay.url_beside_it());
        (self, output)
    }

    /// Names the proxy, with its password, in the machine's environment.
    fn with_the_proxy_named(self) -> Self {
        self.network
            .set_variable(HTTPS_PROXY, self.proxy.url_with_password().into());
        self
    }

    /// Runs the doctor beside the keeper of the machine's files and returns what it wrote.
    fn diagnosed(&self) -> Output {
        diagnosed_with(&self.network, &asking(&real_keeper()))
    }

    /// The relays line of a doctor run on the machine.
    #[track_caller]
    fn relays_line(&self) -> String {
        line_of_check(&self.diagnosed(), "relays")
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
    fn assert_no_file_holds_the_password(&self) {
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
        self.member_and_its_claim(card).0
    }

    /// Starts a member as `member_claiming` does, and returns with it the answer to its claim.
    #[track_caller]
    fn member_and_its_claim(&self, card: &Card) -> (Member, Value) {
        self.member_started_with(card, &[])
    }

    /// Starts a member as `member_and_its_claim` does, the flags given after the keeper.
    #[track_caller]
    pub fn member_started_with(&self, card: &Card, flags: &[&str]) -> (Member, Value) {
        self.member_joined(self.network.start_member_with(flags), card)
    }

    /// Has the started member claim the card, the host taking it in at its relay, and returns with it the answer to its claim.
    #[track_caller]
    pub fn member_joined(&self, mut member: Member, card: &Card) -> (Member, Value) {
        let join = member
            .server_mut()
            .start_call(JOIN_TOOL, &join_arguments(&card.name));
        self.admit(card);
        let claim = member.server().answer(&join);
        assert!(call_succeeded(&claim), "{claim}");
        (member, claim)
    }

    /// Has the host take in the card's member, at the relay.
    fn admit(&self, card: &Card) {
        self.host.admit(EndpointAddr::from_parts(
            card.id,
            [TransportAddr::Relay(self.relay.url_beside_it())],
        ));
    }

    /// Starts amy and bob and waits until each lists the other online.
    #[track_caller]
    fn amy_and_bob_met(&self) -> (Member, Member) {
        self.bob_met_by(&self.network.create_card(AMY))
    }

    /// Starts amy under the card and bob, and waits until each lists the other online.
    #[track_caller]
    fn bob_met_by(&self, amy_card: &Card) -> (Member, Member) {
        let mut amy = self.member_claiming(amy_card);
        let mut bob = self.member_claiming(&self.network.create_card(BOB));
        amy.server_mut().peer_within(BOB, PRESENCE_WAIT, here);
        bob.server_mut().peer_within(AMY, PRESENCE_WAIT, here);
        (amy, bob)
    }
}

#[test]
fn session_from_what_it_is_handed_decisions_8_and_9_members_whose_only_way_to_the_host_is_a_web_proxy_with_an_authority_of_its_own_meet_and_deliver()
 {
    let network = NetworkBehindAWebProxy::start("wp1").with_the_proxy_named();

    let (mut amy, mut bob) = network.amy_and_bob_met();
    let sent = amy.server_mut().send(BOB, BODY);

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
    let sent = amy.server_mut().send(BOB, BODY);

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
    assert_eq!(
        lines_on_variables_passed_over(&said),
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
fn session_from_what_it_is_handed_decisions_8_and_10_a_doctor_beside_a_socks_proxy_says_once_that_it_passed_it_over_and_that_it_reached_the_relay_directly()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("wp18");
    network
        .network
        .set_variable(ALL_PROXY, socks_proxy_address());

    let diagnosed = network.diagnosed();

    let report = String::from_utf8(diagnosed.stdout).unwrap();
    assert!(
        report.contains("relays\tpass\trelays answering: 1, reached directly\n"),
        "{report}"
    );
    let said = String::from_utf8(diagnosed.stderr).unwrap();
    assert_eq!(
        lines_on_variables_passed_over(&said),
        [passed_over_line(ALL_PROXY)]
    );
    assert_holds_no_password(report.as_bytes(), "the doctor's standard output");
    assert_holds_no_password(said.as_bytes(), "the doctor's standard error");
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
fn session_from_what_it_is_handed_decision_8_a_proxy_named_by_an_http_address_that_cannot_be_read_is_refused_by_every_command_that_starts_an_endpoint_and_writes_nothing()
 {
    const REFUSAL: &str = "the environment variable HTTPS_PROXY names a web proxy by an address that cannot be read, not shown here since it may hold a password; such an address reads http://proxy.example.com:3128";
    let network = LocalNetwork::create("wp4", &KeptFilesPolicy::from_environment());
    network.set_variable(
        HTTPS_PROXY,
        format!("http://session:{PROXY_PASSWORD}@127.0.0.1:port").into(),
    );
    let files_before = network.base_directory_files();
    let keeper = real_keeper();
    let commands: [&[&str]; 5] = [
        &["doctor"],
        &["show-peers"],
        &["tail"],
        &["test-send", AMY, BODY],
        &["run-infrastructure", "127.0.0.1", RELAY_NAME],
    ];
    for command in commands {
        let refused = network
            .machine()
            .command()
            .args(command)
            .args(asking(&keeper))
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
            format!("{REFUSAL}\n"),
            "{command:?}"
        );
    }
    assert_eq!(
        network.cause_told_at_a_start_as_amy(&asking(&keeper)),
        REFUSAL
    );
    assert_eq!(network.base_directory_files(), files_before);
}

#[test]
fn session_from_what_it_is_handed_decision_8_a_command_that_starts_no_endpoint_runs_whatever_the_proxy_variable_holds()
 {
    let network = LocalNetwork::create("wp5", &KeptFilesPolicy::from_environment());
    network.set_variable(HTTPS_PROXY, "http://127.0.0.1:port".into());

    let card = network.create_card(AMY);
    let made = network.machine().run(&["make-key"]);

    assert_eq!(card.name, AMY);
    assert!(made.starts_with(MEMBER_KEY_PREFIX), "no key was made");
}

#[test]
fn session_from_what_it_is_handed_decision_8_the_rebinds_relay_probe_finds_a_relay_alive_that_only_the_proxy_reaches()
 {
    let network = NetworkBehindAWebProxy::start("wp6").with_the_proxy_named();
    let card = network.network.create_card(AMY);
    let mut amy = network.network.start_member();

    let claim = amy
        .server_mut()
        .call(JOIN_TOOL, &join_arguments(&card.name));

    assert!(call_succeeded(&claim), "{claim}");
    let probed = amy.wait_for_event(RELAY_PROBED_EVENT, PROBED_WITHIN);
    assert_eq!(probed.value(ANSWERED_FIELD), Some(&json!(true)));
}

#[test]
fn session_from_what_it_is_handed_decision_8_a_member_behind_a_proxy_rebinds_on_its_old_ports_and_reaches_its_relay_through_the_proxy_again()
 {
    let network = NetworkBehindAWebProxy::start("wp17").with_the_proxy_named();
    let card = network.network.create_card(AMY);
    let mut amy = network.network.start_member();
    let join = amy
        .server_mut()
        .start_call(JOIN_TOOL, &join_arguments(&card.name));
    let ports_before = amy.bound_udp_ports();
    let claim = amy.server().answer(&join);
    assert!(call_succeeded(&claim), "{claim}");

    amy.counters_snapshot_of_moment(REBOUND_MOMENT, PROBED_WITHIN);

    let ports_after = amy.ipv4_udp_ports();
    assert!(
        shares_a_port(&ports_before, &ports_after),
        "{ports_before:?} before the rebind, {ports_after:?} after"
    );
    assert_finds_its_home_relay_again_once_rebound(&amy);
}

/// Whether the line says that a home relay is connected.
fn is_home_relay_connected(line: &TraceLine) -> bool {
    line.event == HOME_RELAY_EVENT && line.value(CONNECTED_FIELD) == Some(&json!(true))
}

/// Requires the member to find its home relay and to connect to it.
#[track_caller]
fn assert_finds_its_home_relay(member: &Member) {
    member.wait_until("a home relay", HOME_RELAY_CONNECTED_WITHIN, |lines| {
        lines.iter().any(is_home_relay_connected).then_some(())
    });
}

/// Requires the member, once it has rebound, to find its home relay and to connect to it.
#[track_caller]
fn assert_finds_its_home_relay_again_once_rebound(member: &Member) {
    member.wait_until(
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

/// A member on a network whose relay it reaches with no proxy, in an environment that holds the variables, once it found its home relay and told the others that it is reached there.
#[track_caller]
fn member_that_told_its_home_relay(
    test_tag: &str,
    variables: &[(&'static str, OsString)],
) -> (NetworkBehindAWebProxy, Member) {
    let network = NetworkBehindAWebProxy::start_reached_directly(test_tag);
    for (variable, value) in variables {
        network.network.set_variable(variable, value.clone());
    }
    let card = network.network.create_card(AMY);
    let amy = network.member_claiming(&card);
    assert_finds_its_home_relay(&amy);
    let relay = url_past_every_proxy(THIS_MACHINE, &network.front);
    network.host.wait_for_events(
        "Presence that names the home relay",
        HOME_RELAY_CONNECTED_WITHIN,
        |events| {
            events
                .iter()
                .filter_map(|event| address_announced(event, WirePublicKey::from(card.id)))
                .any(|address| address.relays().iter().any(|told| told.as_str() == relay))
        },
    );
    (network, amy)
}

#[test]
fn session_from_what_it_is_handed_decision_16_a_member_whose_environment_names_a_socks_proxy_for_every_scheme_finds_its_home_relay_and_tells_the_others()
 {
    let (network, amy) =
        member_that_told_its_home_relay("wp19", &[(ALL_PROXY, socks_proxy_address())]);

    let passed_over = amy.wait_for_event(PASSED_OVER_EVENT, HOME_RELAY_CONNECTED_WITHIN);
    assert_eq!(passed_over.value(VARIABLE_FIELD), Some(&json!(ALL_PROXY)));
    network.assert_no_file_holds_the_password();
}

#[test]
fn session_from_what_it_is_handed_decision_16_a_member_whose_environment_names_a_socks_proxy_for_https_finds_its_home_relay_and_tells_the_others()
 {
    member_that_told_its_home_relay("wp20", &[(HTTPS_PROXY, socks_proxy_address())]);
}

#[test]
fn session_from_what_it_is_handed_decision_16_a_member_whose_relay_the_second_exempt_list_alone_names_finds_its_home_relay_and_tells_the_others()
 {
    member_that_told_its_home_relay(
        "wp21",
        &[
            (HTTPS_PROXY, DEAD_WEB_PROXY.into()),
            (NO_PROXY, ANOTHER_HOST.into()),
            (NO_PROXY_IN_LOWER_CASE, THIS_MACHINE.into()),
        ],
    );
}

#[test]
fn session_from_what_it_is_handed_decision_16_a_member_whose_two_relays_are_named_by_one_exempt_list_each_reaches_both_and_asks_the_proxy_for_neither()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("wp22").with_the_proxy_named();
    let second_relay = RunningRelay::start();
    let second_host = network
        .network
        .stand_in_host_at_relay(SecretKey::generate(), second_relay.url_beside_it());
    let second_authority = ProxyAuthority::certifying(THIS_MACHINES_ADDRESS);
    let second_front = TlsFront::started_before(second_relay.address, &second_authority);
    network.network.add_stand_in_host_reached_at(
        &second_host,
        &url_past_every_proxy(THIS_MACHINES_ADDRESS, &second_front),
    );
    File::options()
        .append(true)
        .open(network.network.machine().root.join(AUTHORITIES_FILE))
        .unwrap()
        .write_all(second_authority.pem.as_bytes())
        .unwrap();
    network.network.set_variable(NO_PROXY, THIS_MACHINE.into());
    network
        .network
        .set_variable(NO_PROXY_IN_LOWER_CASE, THIS_MACHINES_ADDRESS.into());
    let card = network.network.create_card(AMY);

    let amy = network.member_claiming(&card);
    second_host.admit(EndpointAddr::from_parts(
        card.id,
        [TransportAddr::Relay(second_relay.url_beside_it())],
    ));

    assert_finds_its_home_relay(&amy);
    network.host.wait_for_neighbor_up(card.id);
    second_host.wait_for_neighbor_up(card.id);
    assert_eq!(network.proxy.tunnels(), Vec::<String>::new());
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

/// Amy, met with bob and holding her rebind back since their one relay stopped with its host, that relay started again at its address, exempt from the proxy named, which does not reach it.
struct HeldUntilItsExemptRelayReturned {
    amy: Member,
    amy_id: EndpointId,
    relay: RunningRelay,
    _bob: Member,
    _network: LocalNetwork,
    _proxy: WebProxy,
    _front: TlsFront,
}

impl HeldUntilItsExemptRelayReturned {
    #[track_caller]
    fn on_a_network(test_tag: &str) -> Self {
        let behind =
            NetworkBehindAWebProxy::start_reached_directly(test_tag).with_the_proxy_named();
        behind.network.set_variable(NO_PROXY, THIS_MACHINE.into());
        behind.proxy.open_tunnels(false);
        let amy_card = behind.network.create_card(AMY);
        let (amy, bob) = behind.bob_met_by(&amy_card);
        let NetworkBehindAWebProxy {
            host,
            network,
            proxy,
            front,
            relay,
            ..
        } = behind;
        let address = relay.address;
        drop(host);
        drop(relay);
        amy.wait_for_event(REBIND_HELD_EVENT, LOOKED_ONCE_DEAF_WITHIN);
        Self {
            amy,
            amy_id: amy_card.id,
            relay: RunningRelay::start_at(address),
            _bob: bob,
            _network: network,
            _proxy: proxy,
            _front: front,
        }
    }
}

#[test]
fn session_from_what_it_is_handed_decision_8_a_held_member_asks_its_lost_exempt_relay_past_the_proxy_and_rebinds_once_it_is_back()
 {
    let held = HeldUntilItsExemptRelayReturned::on_a_network("wp24");

    let since_held = held.amy.wait_until(
        "relay probed after the rebind was held back",
        REBOUND_AFTER_A_LOOK_WITHIN,
        once_probed_from(REBIND_HELD_EVENT),
    );

    assert_eq!(probes_answered(&since_held), [true]);
}

#[test]
fn session_from_what_it_is_handed_decision_8_the_endpoint_of_a_rebind_reaches_the_lost_exempt_relay_past_the_proxy()
 {
    let held = HeldUntilItsExemptRelayReturned::on_a_network("wp25");
    held.amy
        .wait_for_event(REBINDING_EVENT, REBOUND_AFTER_A_LOOK_WITHIN);
    let taken_before_the_rebind = held.relay.times_taken(held.amy_id);

    held.amy.wait_until(
        "connection of the rebound member to its relay",
        HOME_RELAY_CONNECTED_WITHIN,
        |_lines| (held.relay.times_taken(held.amy_id) > taken_before_the_rebind).then_some(()),
    );
}

#[test]
fn session_from_what_it_is_handed_decision_8_a_deaf_member_beside_a_socks_proxy_looks_at_its_relay_and_rebinds_to_it_with_no_proxy_between()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("wp26");
    network
        .network
        .set_variable(HTTPS_PROXY, socks_proxy_address());
    let (amy, _bob) = network.amy_and_bob_met();

    assert_rebinds_at_its_first_look(&amy);

    let probed = amy.wait_for_event(RELAY_PROBED_EVENT, PROBED_WITHIN);
    assert_eq!(probed.value(ANSWERED_FIELD), Some(&json!(true)));
    amy.counters_snapshot_of_moment(REBOUND_MOMENT, PROBED_WITHIN);
    assert_finds_its_home_relay_again_once_rebound(&amy);
}

/// Three looks at a rebind held back, 5000 ms apart, and longer than the 20 s between two rebinds (decision 2 of spec/members-without-a-host.md, spec 3.14).
const HELD_THROUGH: Duration = Duration::from_secs(25);

#[test]
fn members_without_a_host_7_two_members_whose_host_stopped_behind_a_proxy_that_goes_on_answering_stay_together_with_no_rebind()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("wp23");
    let (mut amy, mut bob) = network.amy_and_bob_met();
    let NetworkBehindAWebProxy {
        host,
        relay,
        host_key: _,
        network: _network,
        proxy: _proxy,
        front: _proxy_of_the_host,
    } = network;

    drop(host);
    drop(relay);
    let held = [&amy, &bob].map(|member| {
        member
            .wait_for_event(REBIND_HELD_EVENT, LOOKED_ONCE_DEAF_WITHIN)
            .wall_ms
    });
    for (member, held_since) in [&amy, &bob].into_iter().zip(held) {
        member.wait_for_time_to_pass(held_since, HELD_THROUGH);
    }

    let sent = amy.server_mut().send(BOB, BODY);
    assert!(call_succeeded(&sent), "{sent}");
    assert_eq!(bob.inbox_bodies(), [BODY]);
    for member in [&amy, &bob] {
        let rebinds = member.wait_until("the member's events", LOOKED_ONCE_DEAF_WITHIN, |lines| {
            let recorded = lines
                .iter()
                .filter(|line| line.event == REBINDING_EVENT)
                .count();
            Some(recorded)
        });
        assert_eq!(rebinds, 0);
    }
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
            "relays\tfail\t{RELAY_URL} presents a certificate signed by an authority that estafette does not trust; a web proxy that opens TLS signs with an authority of its own, which estafette trusts once SSL_CERT_FILE names a PEM file that holds it: "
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

/// What the doctor says of a network in which it met nobody.
const NOBODY_ELSE_SEEN: &str = "peers\tfail\tnobody else was seen in the network: this passes once an agent has joined and can be reached";
/// What the doctor says where a host answers and it met nobody, though a session here holds amy's card.
const NOBODY_SEEN_BESIDE_A_HELD_CARD: &str = "peers\tfail\tnobody else was seen in the network, though running sessions here hold its cards: amy. One that was started before the network had its first host keeps to this machine until it is started again; any other joins by itself once it reaches a host, so run this again in half a minute";

#[test]
fn told_at_a_refusal_decision_9_the_doctor_names_the_card_of_a_session_from_before_the_first_host_and_both_acts()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("wp30");
    let config_file = network
        .network
        .machine()
        .directories()
        .network_config_file(&NETWORK.parse().unwrap());
    let with_its_host = fs::read_to_string(&config_file).unwrap();
    let (above_the_host, _host) = with_its_host.split_once("[[hosts]]").unwrap();
    fs::write(&config_file, format!("{above_the_host}hosts = []\n")).unwrap();
    let amy_card = network.network.create_card(AMY);
    let mut amy = network.network.start_member();
    let claimed = amy
        .server_mut()
        .call(JOIN_TOOL, &join_arguments(&amy_card.name));
    assert!(call_succeeded(&claimed), "{claimed}");
    fs::write(&config_file, &with_its_host).unwrap();

    let beside_amy = diagnosed_on_the_files(&network.network);
    amy.server_mut().kill();
    amy.server_mut().wait_for_exit();
    let with_no_session = diagnosed_on_the_files(&network.network);

    assert_eq!(
        line_of_check(&beside_amy, "peers"),
        NOBODY_SEEN_BESIDE_A_HELD_CARD
    );
    assert_eq!(line_of_check(&with_no_session, "peers"), NOBODY_ELSE_SEEN);
    assert_eq!(beside_amy.status.code(), with_no_session.status.code());
}

#[test]
fn told_at_a_refusal_decision_9_the_doctor_says_the_same_of_a_session_that_joined_through_a_host_since_restarted()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("wp33");
    let amy_card = network.network.create_card(AMY);
    let amy = network.member_claiming(&amy_card);
    amy.wait_for_event(NEIGHBOR_UP_EVENT, HOME_RELAY_CONNECTED_WITHIN);
    let (network, ()) = network.with_its_host_stopped(|_network| ());

    let diagnosed = diagnosed_on_the_files(&network.network);

    assert!(line_of_check(&diagnosed, "relays").starts_with("relays\tpass\t"));
    assert_eq!(
        line_of_check(&diagnosed, "peers"),
        NOBODY_SEEN_BESIDE_A_HELD_CARD
    );
}

#[test]
fn told_at_a_refusal_decision_9_the_doctor_names_the_held_card_where_one_host_answers_and_another_does_not()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("wp35");
    let amy_card = network.network.create_card(AMY);
    let _amy = network.member_claiming(&amy_card);
    let host_nobody_runs = network
        .network
        .stand_in_host_at_relay(SecretKey::generate(), network.relay.url_beside_it());
    network
        .network
        .add_stand_in_host_reached_at(&host_nobody_runs, DEAD_RELAY);
    drop(host_nobody_runs);

    let diagnosed = diagnosed_on_the_files(&network.network);

    let relays = line_of_check(&diagnosed, "relays");
    assert!(
        relays.starts_with(&format!("relays\tfail\t{DEAD_RELAY} does not answer")),
        "{relays}"
    );
    assert_eq!(
        line_of_check(&diagnosed, "peers"),
        NOBODY_SEEN_BESIDE_A_HELD_CARD
    );
}

#[test]
fn told_at_a_refusal_decision_9_the_doctor_keeps_its_words_beside_a_session_whose_host_does_not_answer()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("wp31");
    let amy_card = network.network.create_card(AMY);
    let _amy = network.member_claiming(&amy_card);
    let NetworkBehindAWebProxy {
        host,
        network,
        proxy: _proxy,
        front: _front,
        relay,
        ..
    } = network;
    drop(host);
    drop(relay);

    let diagnosed = diagnosed_on_the_files(&network);

    assert!(line_of_check(&diagnosed, "relays").starts_with("relays\tfail\t"));
    assert_eq!(line_of_check(&diagnosed, "peers"), NOBODY_ELSE_SEEN);
}

/// What a session that has met no member says of the network while no host answers.
fn told_that_no_host_answers() -> String {
    format!(
        "no host of this network answers this session, and this session has met no member since its start. It goes on trying by itself and sees the others once a host answers; `estafette doctor {KEEPER_FLAG} '{}'` in a shell tells more",
        real_keeper().display()
    )
}

/// What a send to a name that nobody has is refused with.
const NO_PRESENT_MEMBER: &str = "No member here has that name. `peers` tells who is here.";
/// The time between two rebinds of a member that is alone (20 s, spec 3.14), the look at the relays and the join, with slack.
const JOINED_THROUGH_ITS_HOST_AGAIN_WITHIN: Duration = Duration::from_secs(60);

/// How many rebinds the member has ended, once it has ended at least so many.
#[track_caller]
fn rebinds_ended(member: &Member, at_least: usize) -> usize {
    member.wait_until(
        &format!("{at_least} rebinds ended"),
        JOINED_THROUGH_ITS_HOST_AGAIN_WITHIN,
        |lines| {
            let ended = lines
                .iter()
                .filter(|line| is_counters_snapshot_of_moment(line, REBOUND_MOMENT))
                .count();
            (ended >= at_least).then_some(ended)
        },
    )
}

/// The errors a send and a broadcast to the handle are answered with.
#[track_caller]
fn refusals_to(member: &mut Member, handle: &str) -> [Value; 2] {
    let server = member.server_mut();
    let sent = server.send(handle, BODY);
    let broadcast = server.call("broadcast", &json!({"to": [handle], "message": BODY}));
    let mut not_delivered = broadcast["not_delivered"][0].clone();
    let to = not_delivered.as_object_mut().unwrap().remove("to");
    assert_eq!(to, Some(json!([handle])), "{broadcast}");
    [sent, not_delivered]
}

/// The error of a send to a name that is not listed, in the words.
fn name_unknown(message: &str) -> Value {
    json!({"code": "name_unknown", "message": message})
}

#[test]
fn told_at_a_refusal_decision_13_a_session_that_met_nobody_says_that_no_host_answers_until_one_does()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("wp32");
    let amy_card = network.network.create_card(AMY);
    let bob_card = network.network.create_card(BOB);

    let (network, (mut amy, claimed_alone, refused_alone)) =
        network.with_its_host_stopped(|network| {
            let mut amy = network.start_member();
            let claimed = amy
                .server_mut()
                .call(JOIN_TOOL, &join_arguments(&amy_card.name));
            let refused = refusals_to(&mut amy, BOB);
            (amy, claimed, refused)
        });
    network.admit(&amy_card);
    amy.wait_for_event(NEIGHBOR_UP_EVENT, JOINED_THROUGH_ITS_HOST_AGAIN_WITHIN);
    let refused_beside_its_host = refusals_to(&mut amy, BOB);
    let (mut bob, bob_claimed) = network.member_and_its_claim(&bob_card);
    amy.server_mut().peer_within(BOB, PRESENCE_WAIT, here);
    let sent = amy.server_mut().send(BOB, BODY);
    let (_network, refused_once_met) = network.with_its_host_stopped(|_network| {
        let rebinds_before = rebinds_ended(&amy, 0);
        bob.server_mut().kill();
        rebinds_ended(&amy, rebinds_before.saturating_add(1));
        refusals_to(&mut amy, "carol")
    });

    assert!(call_succeeded(&claimed_alone), "{claimed_alone}");
    let no_host_answers = told_that_no_host_answers();
    assert_eq!(
        claimed_alone["note"],
        json!(format!("{no_host_answers}. {NOTHING_TAKES_UP_MESSAGES}"))
    );
    let alone = name_unknown(&format!("Nothing was sent: {no_host_answers}."));
    assert_eq!(refused_alone, [alone.clone(), alone]);
    let not_listed = name_unknown(NO_PRESENT_MEMBER);
    assert_eq!(
        refused_beside_its_host,
        [not_listed.clone(), not_listed.clone()]
    );
    assert_eq!(bob_claimed["note"], json!(NOTHING_TAKES_UP_MESSAGES));
    assert!(call_succeeded(&sent), "{sent}");
    assert_eq!(refused_once_met, [not_listed.clone(), not_listed]);
}

#[test]
fn told_at_a_refusal_decision_13_a_session_with_no_neighbor_and_no_member_met_keeps_the_old_words_where_a_relay_answers()
 {
    let network = NetworkBehindAWebProxy::start_reached_directly("wp34");
    let amy_card = network.network.create_card(AMY);
    let mut amy = network.network.start_member();

    let claimed = amy
        .server_mut()
        .call(JOIN_TOOL, &join_arguments(&amy_card.name));
    let refused = refusals_to(&mut amy, BOB);

    let neighbors_gained = amy.wait_until(
        "home relay connected",
        HOME_RELAY_CONNECTED_WITHIN,
        |lines| {
            let is_connected = lines.iter().any(|line| {
                line.event == HOME_RELAY_EVENT && line.value(CONNECTED_FIELD) == Some(&json!(true))
            });
            is_connected.then(|| {
                lines
                    .iter()
                    .filter(|line| line.event == NEIGHBOR_UP_EVENT)
                    .count()
            })
        },
    );
    assert_eq!(neighbors_gained, 0);
    assert!(call_succeeded(&claimed), "{claimed}");
    assert_eq!(claimed["note"], json!(NOTHING_TAKES_UP_MESSAGES));
    let not_listed = name_unknown(NO_PRESENT_MEMBER);
    assert_eq!(refused, [not_listed.clone(), not_listed]);
}
