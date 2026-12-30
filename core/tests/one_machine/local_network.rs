use std::ffi::OsString;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
#[cfg(feature = "relay")]
use std::path::Path;
use std::path::PathBuf;

use estafette::config::NetworkConfig;
use estafette::crypto::{NetworkKeys, NetworkSecret};
use estafette::invite::render_host_line;
use estafette::keys::{parse_network_secret, parse_secret_key};
use estafette::net::direct::{AckRefusal, DirectHost, DirectServer};
use estafette::net::endpoint::NodeEndpoint;
use estafette::net::placement::EndpointPlacement;
use estafette::wire::{
    self, Addr, HostAddr, Introduce, IntroduceAck, Message, Version, WireRelayUrl,
};
#[cfg(feature = "relay")]
use iroh::RelayUrl;
use iroh::{EndpointId, SecretKey};
use iroh_gossip::TopicId;

use crate::held_connections_of_a_dialer::HeldConnections;
use crate::mcp_server::{PRESENCE_WAIT, here};
use crate::member::Member;
use crate::payload_placeholders::UNSET_MAC;
use crate::real_keeper::real_keeper;
use crate::scratch_machine::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use crate::scratch_machine::{Card, KeptFilesPolicy, ScratchMachine, asking, printed_by};
use crate::scripted_node::ScriptedNode;

/// The name of the network every local test creates.
pub const NETWORK: &str = "acme";
/// The name of the first member.
pub const AMY: &str = "amy";
/// The name of the second member.
pub const BOB: &str = "bob";
/// The name of the third member.
pub const CAROL: &str = "carol";
/// A relay URL no resolver answers, for a host that is never reached.
const SILENT_RELAY: &str = "https://relay.estafette.invalid/";

/// A network the keeper created on this machine, with the keys its members derive from its secret.
pub struct LocalNetwork {
    machine: ScratchMachine,
    keys: NetworkKeys,
}

/// Two members, amy and bob, joined through a host, each listing the other here, with the inbox socket bob serves.
pub struct MetPair {
    pub amy: Member,
    pub amy_card: Card,
    pub bob: Member,
    pub bob_card: Card,
    pub bob_inbox_socket: PathBuf,
}

impl ScratchMachine {
    /// Runs the binary to completion on this machine, requiring success, and returns what it printed.
    pub fn run(&self, arguments: &[&str]) -> String {
        printed_by(self.command().args(arguments))
    }
}

impl LocalNetwork {
    /// The cause that a session of the arguments and given the name of amy tells the person at its start, serving until its standard input ends.
    pub fn cause_told_at_a_start_as_amy(&self, arguments: &[&str]) -> String {
        let ended = self
            .machine()
            .member_command(0)
            .args(["mcp", "--no-debug", "--name", AMY])
            .args(arguments)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert!(ended.status.success(), "{ended:?}");
        String::from_utf8(ended.stderr)
            .unwrap()
            .lines()
            .find_map(|line| {
                line.strip_prefix("did not join as amy at the start: This session did not join: ")?
                    .strip_suffix('.')
            })
            .unwrap()
            .to_owned()
    }

    /// Creates the network as a person types it to the keeper on a fresh machine named for the test, its members' run records kept as the test asks.
    pub fn create(test_tag: &str, kept_files_policy: &KeptFilesPolicy) -> Self {
        let machine = ScratchMachine::fresh(test_tag, NETWORK, kept_files_policy);
        machine.type_to_the_keeper(&["network", "create", NETWORK]);
        let secret = parse_network_secret(&configuration_on(&machine).secret).unwrap();
        Self {
            machine,
            keys: NetworkKeys::derive(&NetworkSecret::from_bytes(*secret.as_bytes())),
        }
    }

    /// Creates a card of the name as a person types it to the keeper.
    pub fn create_card(&self, name: &str) -> Card {
        self.machine.create_card(name)
    }

    /// Starts the binary's MCP server beside the keeper of this machine's files, handshaken and with no card claimed, its events awaited in the trace directory it writes in.
    #[track_caller]
    pub fn start_member(&self) -> Member {
        self.start_member_with(&[])
    }

    /// Starts a member as `start_member` does, the flags given after the keeper.
    #[track_caller]
    pub fn start_member_with(&self, flags: &[&str]) -> Member {
        self.start_member_told(&[&asking(&real_keeper()), flags].concat())
    }

    /// Starts a member as `start_member` does, but beside the keeper that is given.
    #[cfg(feature = "relay")]
    #[track_caller]
    pub fn start_member_of_the_keeper(&self, keeper: &Path) -> Member {
        self.start_member_told(&asking(keeper))
    }

    /// Starts a member as `start_member` does, but on the files of this machine itself.
    #[track_caller]
    pub fn start_member_on_the_files(&self) -> Member {
        self.start_member_told(&[NETWORK])
    }

    /// Starts the binary's MCP server with the arguments after `mcp`, handshaken.
    #[track_caller]
    fn start_member_told(&self, arguments: &[&str]) -> Member {
        let (process, events) = self.machine.spawn_recorded_mcp_server(arguments);
        Member::start(process, events)
    }

    /// Every file under the base directories of the machine the members run on.
    pub fn base_directory_files(&self) -> Vec<PathBuf> {
        self.machine.base_directory_files().unwrap()
    }

    /// The machine the members run on.
    pub const fn machine(&self) -> &ScratchMachine {
        &self.machine
    }

    /// The keys every member derives from the network secret.
    pub const fn keys(&self) -> &NetworkKeys {
        &self.keys
    }

    /// The gossip topic of the network.
    pub fn topic(&self) -> TopicId {
        TopicId::from_bytes(*self.keys.topic_id().as_bytes())
    }

    /// Adds as a person types it to the keeper a configured host whose relay never answers, so a member always knows a host and may rebind.
    pub fn add_host_that_never_answers(&self) {
        self.add_host_named(
            wire::WirePublicKey::from(SecretKey::generate().public()),
            SILENT_RELAY,
        );
    }

    /// Adds as a person types it to the keeper a stand-in host as a configured host whose relay never answers, so every member sends it its join, and starts it.
    pub fn stand_in_host_of_the_configuration(&self) -> ScriptedNode {
        let key = SecretKey::generate();
        self.add_host_named(wire::WirePublicKey::from(key.public()), SILENT_RELAY);
        self.scripted_host(key)
    }

    /// Where a member of the network that starts now listens: on this machine alone while the network's file names no host.
    pub fn placement_of_a_member(&self) -> EndpointPlacement {
        if configuration_on(&self.machine).hosts.is_empty() {
            EndpointPlacement::OnLoopbackAlone
        } else {
            EndpointPlacement::default()
        }
    }

    /// Adds as a person types it to the keeper the stand-in host as a configured host reached at the relay.
    #[cfg(feature = "relay")]
    pub fn add_stand_in_host_reached_at(&self, host: &ScriptedNode, relay: &str) {
        self.add_host_named(wire::WirePublicKey::from(host.addr().id), relay);
    }

    /// Adds as a person types it to the keeper a configured host of that node id and relay.
    fn add_host_named(&self, id: wire::WirePublicKey, relay: &str) {
        let host_line = render_host_line(&HostAddr {
            v: Version::CURRENT,
            id,
            relay: WireRelayUrl::try_from(relay.to_owned()).unwrap(),
        })
        .unwrap();
        self.machine
            .type_to_the_keeper(&["network", "add-host", NETWORK, &host_line]);
    }

    /// The secret key the card's sidecar holds, so a scripted node can run under the card a member claims.
    pub fn card_key(&self, card: &Card) -> SecretKey {
        let sidecar = self
            .machine
            .directories()
            .card_sidecar_file(&NETWORK.parse().unwrap(), &card.name.parse().unwrap());
        parse_secret_key(&fs::read_to_string(sidecar).unwrap()).unwrap()
    }

    /// Rewrites the card file's public key in upper-case hexadecimal.
    pub fn uppercase_public_key(&self, card: &Card) {
        let card_file = self
            .machine
            .directories()
            .card_file(&NETWORK.parse().unwrap(), &card.name.parse().unwrap());
        let lower = card.id.to_string();
        let text = fs::read_to_string(&card_file).unwrap();
        assert!(text.contains(&lower), "the card file does not hold {lower}");
        fs::write(card_file, text.replace(&lower, &lower.to_uppercase())).unwrap();
    }

    /// Sets the permission bits of the card's sidecar.
    pub fn set_sidecar_mode(&self, card: &Card, mode: u32) {
        let sidecar = self
            .machine
            .directories()
            .card_sidecar_file(&NETWORK.parse().unwrap(), &card.name.parse().unwrap());
        fs::set_permissions(sidecar, Permissions::from_mode(mode)).unwrap();
    }

    /// Starts a node standing in for a bootstrap host: it holds the network secret and links the members it admits.
    pub fn stand_in_host(&self) -> ScriptedNode {
        self.scripted_host(SecretKey::generate())
    }

    /// Starts a node standing in for a bootstrap host under the key, placed as a member is.
    fn scripted_host(&self, key: SecretKey) -> ScriptedNode {
        ScriptedNode::start(
            key,
            *self.keys.gate_key(),
            self.topic(),
            self.placement_of_a_member(),
        )
    }

    /// Gives every later run of the binary on this machine the variable, over any value a test gave it before.
    pub fn set_variable(&self, name: &'static str, value: OsString) {
        self.machine
            .given_variables
            .borrow_mut()
            .push((name, value));
    }

    /// Does the work and takes back what it gave the later runs of the binary, which run again as those before it.
    pub fn giving_only_during<Done>(&self, work: impl FnOnce() -> Done) -> Done {
        let given_before = self.machine.given_variables.borrow().len();
        let done = work();
        self.machine
            .given_variables
            .borrow_mut()
            .truncate(given_before);
        done
    }

    /// Gives every later run of the binary a runtime directory of its own, as a container has, where no session before it holds a key.
    #[cfg(feature = "relay")]
    pub fn move_to_another_runtime_directory(&self) {
        const RUNTIME_DIRECTORY_VARIABLE: &str = "XDG_RUNTIME_DIR";
        const ANOTHER_RUNTIME_DIRECTORY: &str = "r2";
        let elsewhere = self.machine.root.join(ANOTHER_RUNTIME_DIRECTORY);
        self.set_variable(RUNTIME_DIRECTORY_VARIABLE, elsewhere.into_os_string());
    }

    /// Starts a node standing in for a bootstrap host under the key, homed on the relay.
    #[cfg(feature = "relay")]
    pub fn stand_in_host_at_relay(&self, key: SecretKey, relay: RelayUrl) -> ScriptedNode {
        ScriptedNode::start_at_relay(key, *self.keys.gate_key(), self.topic(), relay)
    }

    /// The inbox socket the member serves.
    pub fn inbox_socket_of(&self, member: &mut Member) -> PathBuf {
        self.machine
            .inbox_socket_of(member.server_mut().process_id())
    }

    /// Starts amy and bob on cards of those names, each claiming through the host, and waits until each lists the other online.
    #[track_caller]
    pub fn amy_and_bob_met(&self, host: &ScriptedNode) -> MetPair {
        let amy_card = self.create_card(AMY);
        let bob_card = self.create_card(BOB);
        let mut amy = self.start_member();
        amy.join_through(&amy_card, host);
        let mut bob = self.start_member();
        bob.join_through(&bob_card, host);
        let bob_inbox_socket = self.inbox_socket_of(&mut bob);
        amy.server_mut().peer_within(BOB, PRESENCE_WAIT, here);
        bob.server_mut().peer_within(AMY, PRESENCE_WAIT, here);
        MetPair {
            amy,
            amy_card,
            bob,
            bob_card,
            bob_inbox_socket,
        }
    }

    /// Starts a node standing in for a member holding the key's card under the handle: it accepts every Message and answers every Introduce with that handle.
    pub fn scripted_member(&self, key: &SecretKey, handle: &str) -> ScriptedNode {
        ScriptedNode::start_answering_direct(
            key.clone(),
            *self.keys.gate_key(),
            self.topic(),
            self.placement_of_a_member(),
            |endpoint| self.scripted_member_server(key, handle, endpoint),
        )
    }

    /// Starts a scripted member as `scripted_member` does, except that it leaves each connection of the dialer unserved until the returned handle releases them, so a request the dialer writes stays unanswered.
    pub fn scripted_member_holding_connections_of(
        &self,
        key: &SecretKey,
        handle: &str,
        dialer: EndpointId,
    ) -> (ScriptedNode, HeldConnections) {
        let (held_from_dialer, hold) = HeldConnections::of(dialer);
        let node = ScriptedNode::start_answering_direct(
            key.clone(),
            *self.keys.gate_key(),
            self.topic(),
            self.placement_of_a_member(),
            |endpoint| hold.before_serving(self.scripted_member_server(key, handle, endpoint)),
        );
        (node, held_from_dialer)
    }

    /// The direct server of a scripted member holding the key's card under the handle.
    fn scripted_member_server(
        &self,
        key: &SecretKey,
        handle: &str,
        endpoint: &NodeEndpoint,
    ) -> DirectServer<ScriptedMemberHost> {
        DirectServer::new(
            NetworkKeys::clone(&self.keys),
            ScriptedMemberHost {
                card: wire::WirePublicKey::from(key.public()),
                handle: handle.to_owned(),
            },
            endpoint,
        )
    }
}

/// What the file of the network holds on the machine.
fn configuration_on(machine: &ScratchMachine) -> NetworkConfig {
    let config_file = machine
        .directories()
        .network_config_file(&NETWORK.parse().unwrap());
    NetworkConfig::load(&config_file).unwrap()
}

/// The direct side of a scripted member holding a card under a handle: it accepts every Message and answers every Introduce with the handle.
#[derive(Clone)]
struct ScriptedMemberHost {
    card: wire::WirePublicKey,
    handle: String,
}

impl DirectHost for ScriptedMemberHost {
    fn is_stopping(&self) -> bool {
        false
    }

    fn own_card(&self) -> Option<wire::WirePublicKey> {
        Some(self.card)
    }

    fn is_attached(&self) -> bool {
        false
    }

    fn receive_message(&self, _sender: wire::WirePublicKey, _message: Message) -> bool {
        false
    }

    fn receive_file(
        &self,
        _sender: wire::WirePublicKey,
        _file: wire::SentFile,
    ) -> impl Future<Output = Result<bool, AckRefusal>> + Send {
        std::future::ready(Err(AckRefusal::Refused))
    }

    fn has_arrived(&self, _sender: wire::WirePublicKey, _transfer: wire::MessageId) -> bool {
        false
    }

    fn receive_introduce(
        &self,
        _sender: wire::WirePublicKey,
        _introduce: Introduce,
    ) -> IntroduceAck {
        IntroduceAck {
            v: Version::CURRENT,
            handle: Some(self.handle.clone()),
            public: b"{}".to_vec(),
            attached: false,
            addr: Addr::from_endpoint_report(Vec::<String>::new(), []),
            mac: UNSET_MAC,
        }
    }
}
