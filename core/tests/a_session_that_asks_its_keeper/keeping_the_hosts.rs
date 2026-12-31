//! The hosts that a session learns, handed to its keeper as often as they would go to the network's file.

use std::io::Write;
use std::net::Ipv4Addr;

use estafette::config::{Host as KeptHost, HostOrigin};
use estafette::crypto::{Mac, NetworkKeys, sign_host_certificate};
use estafette::keys::{parse_network_secret, parse_secret_key};
use estafette::net::endpoint::StartedRouter;
use estafette::net::loopback::{LoopbackPort, loopback_ports_of};
use estafette::net::placement::EndpointPlacement;
use estafette::payload::seal_payload;
use estafette::stream_items::StreamExt;
use estafette::wire::{
    Addr, Infrastructure, Payload, Presence, SignatureBytes, Version, WirePublicKey, WireRelayUrl,
};
use iroh::{EndpointAddr, PublicKey, TransportAddr};
use iroh_gossip::api::GossipSender;
use iroh_gossip::{ALPN as GOSSIP_ALPN, TopicId};
use tokio::runtime::Handle;

use super::refused_or_failed::{GIVEN_UP, NO_ANSWER_IN_TIME, never_answering, told_of_a_failing};
use super::staying_in_its_network::HOSTS_NOT_SAVED;
use super::*;
use crate::driven_runtime::DrivenRuntime;
use crate::gated_endpoint::{bind_gated_endpoint, unrecorded_connections};
use crate::port_for_one_test::port_for_one_test;
use crate::wall_clock::wall_clock_ms;

pub const FIRST_RELAY: &str = "https://relay-one.estafette.invalid/";
pub const SECOND_RELAY: &str = "https://relay-two.estafette.invalid/";
/// What the trace's line of a rebind that has ended holds.
pub const REBOUND: [&str; 2] = ["state.counters", "\"rebound\""];
/// What the trace's line of a host that the session took holds.
pub const TAKEN_HOST: [&str; 2] = ["gossip.payload_accepted", "infrastructure"];
/// What the trace's line of a member that asks everybody who is here holds.
const EVERYBODY_ASKED: [&str; 2] = ["gossip.payload_broadcast", "\"presence_request\""];
/// What the trace's line of a member that announces itself holds.
const ANNOUNCED: [&str; 2] = ["gossip.payload_broadcast", "\"presence\""];
/// What the trace's line of a member holds that has heard nobody for 15 seconds, reaches no relay and stays beside another member.
const NOBODY_HEARD: [&str; 2] = ["transport.rebind_held", ""];
/// How long that line may take to come: chosen, not measured, far above the 15 seconds and the look at the relay.
const NOBODY_HEARD_WITHIN: Duration = Duration::from_secs(60);
/// What a keeper does that a test has do again what the real one does.
pub const AS_THE_REAL_KEEPER: &str = "HOME=\"$STAND_IN\" exec \"$REAL_KEEPER\" \"$@\"";
/// The verb by which a session hands over its network with the hosts it learned.
pub const KEEP_NETWORK: &str = "keep-network";
/// What the trace's line of a session that has begun to end holds.
const STOPPING: [&str; 2] = ["process.input_ended", ""];
const MILLISECONDS_PER_SECOND: u64 = 1000;
/// How long a host may take for one thing it does: chosen, not measured, far above any of them.
const HOST_DOES_WITHIN: Duration = Duration::from_secs(20);
/// Less than the keeper has for an answer.
const BEFORE_A_SILENT_KEEPER_IS_ENDED: Duration = Duration::from_secs(4);

/// What the work ends with on the runtime, failing with what was awaited when the bound runs out.
fn done_in_time<Done>(runtime: &Handle, awaited: &str, work: impl Future<Output = Done>) -> Done {
    runtime
        .block_on(async { tokio::time::timeout(HOST_DOES_WITHIN, work).await })
        .unwrap_or_else(|_elapsed| panic!("no {awaited} within {HOST_DOES_WITHIN:?}"))
}

/// The time that a host's record tells now.
pub fn wall_clock_seconds() -> u64 {
    wall_clock_ms() / MILLISECONDS_PER_SECOND
}

/// A host of the network that has joined the member's topic on this machine and tells what the test wants told.
pub struct Host {
    runtime: DrivenRuntime,
    key: SecretKey,
    keys: NetworkKeys,
    owner: SecretKey,
    topic: GossipSender,
    router: StartedRouter,
}

impl Drop for Host {
    fn drop(&mut self) {
        let stopping = self.router.shut_down_within_bound();
        drop(self.runtime.handle().block_on(stopping));
    }
}

impl Host {
    /// The host once it is a neighbor of the member at the address.
    fn beside(member: EndpointAddr, network: &NetworkConfig, owner: SecretKey) -> Self {
        let driven = DrivenRuntime::start();
        let runtime = driven.handle().clone();
        let keys = NetworkKeys::derive(&parse_network_secret(&network.secret).unwrap());
        let key = SecretKey::generate();
        let endpoint = bind_gated_endpoint(
            &runtime,
            key.clone(),
            *keys.gate_key(),
            None,
            |_closing| {},
            unrecorded_connections(),
            EndpointPlacement::OnLoopbackAlone,
        );
        let (gossip, router) = {
            let _inside_runtime = runtime.enter();
            let gossip = endpoint.endpoint().spawn_gossip();
            let accepting = gossip.clone();
            let router = endpoint
                .endpoint()
                .start_router(|protocols| protocols.accept(GOSSIP_ALPN, accepting));
            (gossip, router)
        };
        let member_id = member.id;
        endpoint.replace_address(member);
        let topic = done_in_time(&runtime, "member beside the host", async {
            let topic = TopicId::from_bytes(*keys.topic_id().as_bytes());
            let (sender, mut receiver) = gossip
                .subscribe(topic, vec![member_id])
                .await
                .unwrap()
                .split();
            receiver.joined().await.unwrap();
            tokio::spawn(async move { while receiver.next().await.is_some() {} });
            sender
        });
        Self {
            runtime: driven,
            key,
            keys,
            owner,
            topic,
            router,
        }
    }

    /// Tells the topic of another host, which the owner has certified, at the relay.
    pub fn tells_of_a_host_at(&self, relay: &str) {
        self.tells_of(&SecretKey::generate(), relay, wall_clock_seconds());
    }

    /// Tells the topic of the host of the key, which the owner has certified, at the relay and the time in seconds.
    pub fn tells_of(&self, host: &SecretKey, relay: &str, ts: u64) {
        let record = Payload::Infrastructure(Infrastructure {
            v: Version::CURRENT,
            host: WirePublicKey::from(host.public()),
            relay: WireRelayUrl::try_from(relay.to_owned()).unwrap(),
            addr: Addr::from_endpoint_report([relay.to_owned()], []),
            ts,
            cert: SignatureBytes(sign_host_certificate(&self.owner, &host.public()).to_bytes()),
            mac: Mac::from_bytes([0; 32]),
            sig: SignatureBytes([0; 64]),
        });
        self.tells(host, record);
    }

    /// Tells the topic that a member of the name stands here too, by this host's own key.
    pub fn announces_itself_as(&self, member: &str) {
        let presence = Payload::Presence(Presence {
            v: Version::CURRENT,
            card: WirePublicKey::from(self.key.public()),
            handle: member.to_owned(),
            public: b"{}".to_vec(),
            attached: false,
            addr: Addr::from_endpoint_report([], []),
            seq: wall_clock_ms(),
            mac: Mac::from_bytes([0; 32]),
            sig: SignatureBytes([0; 64]),
        });
        self.tells(&self.key, presence);
    }

    /// Tells the topic the payload, signed by the key.
    fn tells(&self, signer: &SecretKey, payload: Payload) {
        let sealed = seal_payload(&self.keys, signer, payload).unwrap();
        let told = self.topic.broadcast(sealed.into());
        done_in_time(self.runtime.handle(), "telling the topic", told).unwrap();
    }
}

/// The address of the card at the one of its ports that the process listens at, since a stranger's answer at another one would end the host's only dial.
fn address_that_the_process_holds(process_id: u32, card: PublicKey) -> EndpointAddr {
    let listing = Command::new("lsof")
        .args(["-nP", "-a", "-p", &process_id.to_string()])
        .args(["-iUDP", "-Fn"])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();
    let held = String::from_utf8(listing.stdout).unwrap();
    let listened_at = loopback_ports_of(&card)
        .map(LoopbackPort::socket)
        .into_iter()
        .find(|port| held.lines().any(|line| line == format!("n{port}")))
        .expect("the process listens at a port of its card");
    EndpointAddr::from_parts(card, [TransportAddr::Ip(listened_at)])
}

impl Home {
    /// The network `local` as the keeper has it.
    pub fn kept_network(&self) -> NetworkConfig {
        self.kept_network_named(LOCAL_NETWORK)
    }

    /// The network of the name as the keeper has it.
    pub fn kept_network_named(&self, network: &str) -> NetworkConfig {
        crate::network_in_file::network_in_file(&self.kept_file(&format!("{network}.toml")))
    }

    /// Has the network of the name, as the keeper has it, name the host of the key at the relay beside those it names.
    pub fn have_the_kept_network_name(&self, network: &str, host: &SecretKey, relay: &str) {
        let mut kept = self.kept_network_named(network);
        kept.hosts.push(KeptHost {
            id: WirePublicKey::from(host.public()),
            relay: relay.to_owned(),
            ts: None,
            origin: HostOrigin::Configured,
        });
        let file = self.kept_file(&format!("{network}.toml"));
        fs::write(&file, kept.validated_text(&file).unwrap()).unwrap();
    }

    /// A file of the keeper's networks.
    pub fn kept_file(&self, name: &str) -> PathBuf {
        self.of_the_keeper().join(NETWORKS_FROM_HOME).join(name)
    }

    /// Waits until a line of a trace of this home holds every one of the parts.
    pub(super) fn wait_until_traced(&self, awaited: &str, parts: [&str; 2]) {
        self.wait_until_traced_times(1, awaited, parts);
    }

    /// Waits until as many lines of the traces of this home hold every one of the parts.
    pub(super) fn wait_until_traced_times(&self, times: usize, awaited: &str, parts: [&str; 2]) {
        found_in_time(awaited, || {
            (self.times_traced(parts) >= times).then_some(())
        });
    }

    /// How many lines of the traces of this home hold every one of the parts.
    fn times_traced(&self, parts: [&str; 2]) -> usize {
        self.trace_texts()
            .iter()
            .flat_map(|trace| trace.lines())
            .filter(|line| parts.iter().all(|part| line.contains(part)))
            .count()
    }

    /// Waits until the keeper was asked to keep the network as often.
    pub fn wait_until_asked_to_keep_the_network(&self, times: usize) {
        found_in_time("question to keep the network", || {
            (self.times_asked(KEEP_NETWORK) == times).then_some(())
        });
    }

    /// The key of the member whom the keeper made in the network `local`.
    pub fn kept_key_of(&self, name: &str) -> SecretKey {
        self.kept_key_in(LOCAL_NETWORK, name)
    }

    /// The key of the member whom the keeper made in the network of the name.
    pub fn kept_key_in(&self, network: &str, name: &str) -> SecretKey {
        let members = self.of_the_keeper().join(CARDS_FROM_HOME).join(network);
        key_in(&members.join(format!("{name}.key")))
    }

    /// A host beside anna, whom the keeper made in the network `local`.
    pub fn host_beside_anna(&self, anna: &Session) -> Host {
        self.host_beside_anna_in(LOCAL_NETWORK, anna)
    }

    /// A host beside anna, whom the keeper made in the network of the name.
    pub fn host_beside_anna_in(&self, network: &str, anna: &Session) -> Host {
        self.host_beside(network, "anna", anna.child.id())
    }

    /// A host beside the member of the name, which the keeper made in the network of the name and the process of the id listens for.
    fn host_beside(&self, network: &str, name: &str, process_id: u32) -> Host {
        let member = self.kept_key_in(network, name).public();
        self.host_beside_the_one_at(network, address_that_the_process_holds(process_id, member))
    }

    /// A host of the network of the name beside the member or the host at the address.
    pub fn host_beside_the_one_at(&self, network: &str, address: EndpointAddr) -> Host {
        let owner = key_in(&self.kept_file(&format!("{network}.owner.key")));
        Host::beside(address, &self.kept_network_named(network), owner)
    }
}

/// The key that the file holds.
fn key_in(file: &Path) -> SecretKey {
    parse_secret_key(&fs::read_to_string(file).unwrap()).unwrap()
}

/// Requires the session to go on and, once its requests end, to end well.
fn assert_goes_on_and_ends_well(session: &mut Session) {
    assert_eq!(session.call("peers", &json!({}))["you"], json!("anna"));
    session.ends_well_once_its_requests_end();
}

#[test]
fn hands_a_host_that_it_learns_to_its_keeper_once() {
    let home = Home::empty("learned");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let host = home.host_beside_anna(&anna);
    assert_eq!(home.kept_network().hosts, []);

    host.tells_of_a_host_at(FIRST_RELAY);
    let kept = found_in_time("host at the keeper", || home.kept_network().hosts.pop());
    drop(host);
    assert_goes_on_and_ends_well(&mut anna);

    assert_eq!(kept.relay, FIRST_RELAY);
    assert!(kept.ts.is_some());
    assert_eq!(home.times_asked(KEEP_NETWORK), 1);
    assert_eq!(told_beside_the_usual_line(&anna.standard_error()), "");
    assert!(!home.root.join(NETWORKS_FROM_HOME).exists());
}

/// Point 9 of spec/each-host-is-known-by-itself.md, of a member that has its hosts from its keeper: a host that the keeper names counts as silent from the join on, so its first record after that and its first one after a second silence each have the member ask everybody and announce itself.
#[test]
fn asks_everybody_and_announces_itself_each_time_a_host_that_its_keeper_names_is_heard_after_a_silence()
 {
    let home = Home::empty("host-returns");
    home.type_to_the_keeper(&["network", "create", LOCAL_NETWORK]);
    let returning = SecretKey::generate();
    home.have_the_kept_network_name(LOCAL_NETWORK, &returning, FIRST_RELAY);
    let port = port_for_one_test();
    let mut anna = home.session("anna", &["--udp-port", &port.to_string()]);
    anna.take_a_new_card_as("anna");
    home.wait_until_traced("rebind of a session that met nobody", REBOUND);
    let at_its_port = TransportAddr::Ip((Ipv4Addr::LOCALHOST, port.get()).into());
    let id = home.kept_key_of("anna").public();
    let beside_anna =
        home.host_beside_the_one_at(LOCAL_NETWORK, EndpointAddr::from_parts(id, [at_its_port]));
    beside_anna.announces_itself_as("ben");

    for silences in 1..=2 {
        found_within(NOBODY_HEARD_WITHIN, "silence of 15 seconds", || {
            (home.times_traced(NOBODY_HEARD) == silences).then_some(())
        });
        let before = [EVERYBODY_ASKED, ANNOUNCED].map(|parts| home.times_traced(parts));
        beside_anna.tells_of(&returning, FIRST_RELAY, wall_clock_seconds());
        for (parts, before) in [EVERYBODY_ASKED, ANNOUNCED].into_iter().zip(before) {
            let awaited = format!("{} at the return after silence {silences}", parts[1]);
            home.wait_until_traced_times(before + 1, &awaited, parts);
        }
    }

    drop(beside_anna);
    assert_goes_on_and_ends_well(&mut anna);
    assert_eq!(home.times_asked(KEEP_NETWORK), 1);
}

#[test]
fn goes_on_where_its_keeper_does_not_keep_a_host_and_asks_again_at_its_end() {
    let home = Home::empty("unkept")
        .with_keeper_doing(KEEP_NETWORK, "echo 'The safe is full.' >&2\nexit 3");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let host = home.host_beside_anna(&anna);

    host.tells_of_a_host_at(FIRST_RELAY);
    found_in_time("line of the refusal", || {
        (!lines_told_with(&anna, HOSTS_NOT_SAVED).is_empty()).then_some(())
    });
    drop(host);
    assert_goes_on_and_ends_well(&mut anna);

    assert_eq!(
        lines_told_with(&anna, HOSTS_NOT_SAVED),
        "the known hosts were not saved: The safe is full.\n"
    );
    assert_eq!(home.times_asked(KEEP_NETWORK), 2);
}

#[test]
fn hands_a_host_over_again_at_its_next_word_where_its_keeper_did_not_keep_it() {
    let home = Home::empty("kept-later")
        .with_keeper_doing(KEEP_NETWORK, "echo 'The safe is full.' >&2\nexit 3");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let host = home.host_beside_anna(&anna);
    let (learned, now) = (SecretKey::generate(), wall_clock_seconds());
    host.tells_of(&learned, FIRST_RELAY, now);
    found_in_time("line of the refusal", || {
        (!lines_told_with(&anna, HOSTS_NOT_SAVED).is_empty()).then_some(())
    });
    home.have_the_keeper_do(KEEP_NETWORK, AS_THE_REAL_KEEPER);

    host.tells_of(&learned, FIRST_RELAY, now + 1);
    let kept = found_in_time("host at the keeper", || home.kept_network().hosts.pop());
    drop(host);
    assert_goes_on_and_ends_well(&mut anna);

    assert_eq!(kept.relay, FIRST_RELAY);
    assert_eq!(home.times_asked(KEEP_NETWORK), 2);
}

#[test]
fn goes_on_hearing_the_network_and_ends_well_while_its_keeper_keeps_silent() {
    let home = Home::empty("slow").with_keeper_doing(KEEP_NETWORK, "tail -f /dev/null");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let host = home.host_beside_anna(&anna);

    host.tells_of_a_host_at(FIRST_RELAY);
    found_in_time("first host at the keeper", || {
        (home.times_asked(KEEP_NETWORK) == 1).then_some(())
    });
    let first = Instant::now();
    host.tells_of_a_host_at(SECOND_RELAY);
    found_in_time("second host at the keeper", || {
        (home.times_asked(KEEP_NETWORK) == 2).then_some(())
    });

    let both_asked = first.elapsed();
    drop(host);
    assert_goes_on_and_ends_well(&mut anna);

    assert!(
        both_asked < BEFORE_A_SILENT_KEEPER_IS_ENDED,
        "{both_asked:?}"
    );
}

#[test]
fn ends_well_though_its_keeper_gives_no_answer_when_it_is_asked_again_at_the_end() {
    const REFUSES_THEN_KEEPS_SILENT: &str = "if [ \"$(grep -c keep-network \"$STAND_IN/asked\")\" -eq 1 ]; then\necho 'The safe is full.' >&2\nexit 3\nfi\nexec tail -f /dev/null";
    let home = Home::empty("silent-end").with_keeper_doing(KEEP_NETWORK, REFUSES_THEN_KEEPS_SILENT);
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let host = home.host_beside_anna(&anna);

    host.tells_of_a_host_at(FIRST_RELAY);
    found_in_time("line of the refusal", || {
        (!lines_told_with(&anna, HOSTS_NOT_SAVED).is_empty()).then_some(())
    });
    drop(host);
    assert_goes_on_and_ends_well(&mut anna);

    assert_eq!(home.times_asked(KEEP_NETWORK), 2);
    assert_eq!(
        lines_told_with(&anna, HOSTS_NOT_SAVED),
        "the known hosts were not saved: The safe is full.\nthe known hosts were not saved: The program that keeps your keys failed at keep-network: it gave no answer within 5 seconds.\n"
    );
}

/// The line of what was learned of the hosts and not kept, by a keeper that failed so.
fn line_of_hosts_not_kept(failing: &str) -> String {
    format!(
        "{HOSTS_NOT_SAVED}{}\n",
        told_of_a_failing(KEEP_NETWORK, failing)
    )
}

#[test]
fn keeps_a_host_that_its_slow_keeper_was_still_handed_as_it_ended() {
    const KEEPS_ONCE_TOLD: &str =
        "read told < \"$STAND_IN/told\"\nHOME=\"$STAND_IN\" exec \"$REAL_KEEPER\" \"$@\"";
    let home = Home::empty("slow-end").with_keeper_doing(KEEP_NETWORK, KEEPS_ONCE_TOLD);
    let mut told = home.pipe_to_the_keeper("told");
    let mut anna = home.session("anna", &["--debug"]);
    anna.take_a_new_card_as("anna");
    let host = home.host_beside_anna(&anna);
    host.tells_of_a_host_at(FIRST_RELAY);
    home.wait_until_asked_to_keep_the_network(1);
    drop(host);

    let asked_to_end = Instant::now();
    close_standard_input(&mut anna.child);
    home.wait_until_traced("stop of the session", STOPPING);
    told.write_all(b"go on\n").unwrap();
    anna.ends_well_once_its_requests_end();
    let took = asked_to_end.elapsed();

    assert!(took < ENDS_WITHIN, "{took:?}");
    assert_eq!(home.kept_network().hosts.pop().unwrap().relay, FIRST_RELAY);
    assert_eq!(home.times_asked(KEEP_NETWORK), 1);
    assert_eq!(lines_told_with(&anna, HOSTS_NOT_SAVED), "");
}

#[test]
fn says_once_that_the_hosts_were_not_kept_where_its_keeper_is_silent_as_it_ends() {
    let home = Home::empty("silent-twice").with_keeper_doing(KEEP_NETWORK, &never_answering());
    let mut anna = home.session("anna", &["--debug"]);
    anna.take_a_new_card_as("anna");
    let host = home.host_beside_anna(&anna);
    let (learned, now) = (SecretKey::generate(), wall_clock_seconds());
    host.tells_of(&learned, FIRST_RELAY, now);
    home.wait_until_asked_to_keep_the_network(1);
    host.tells_of(&learned, SECOND_RELAY, now + 1);
    home.wait_until_traced_times(2, "both words of the host", TAKEN_HOST);
    drop(host);

    let asked_to_end = Instant::now();
    anna.ends_well_once_its_requests_end();
    let took = asked_to_end.elapsed();

    assert!(took < ENDS_WITHIN, "{took:?}");
    assert_eq!(home.times_asked(KEEP_NETWORK), 2);
    assert_eq!(
        lines_told_with(&anna, HOSTS_NOT_SAVED),
        line_of_hosts_not_kept(NO_ANSWER_IN_TIME)
    );
    home.assert_every_child_ends();
}

#[test]
fn says_that_a_host_was_not_kept_where_a_second_signal_ends_it_before_its_keeper_answers() {
    let home = Home::empty("cut-hosts").with_keeper_doing(KEEP_NETWORK, &never_answering());
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let host = home.host_beside_anna(&anna);
    host.tells_of_a_host_at(FIRST_RELAY);
    home.wait_until_the_keeper_is_silent();
    drop(host);

    ask_to_end(&mut anna.child, Signal::SIGTERM);
    ask_to_end(&mut anna.child, Signal::SIGINT);
    let exit = anna.exit_in_time();

    assert_eq!(exit.and_then(|exit| exit.code()), Some(1), "{exit:?}");
    assert_eq!(
        lines_told_with(&anna, HOSTS_NOT_SAVED),
        line_of_hosts_not_kept(GIVEN_UP)
    );
    home.assert_every_child_ends();
}

#[test]
fn says_that_a_host_it_learned_while_it_departed_was_not_kept_and_ends_as_soon_as_ever() {
    let home = Home::empty("late-host").with_keeper_doing(KEEP_NETWORK, &never_answering());
    let mut anna = home.session("anna", &["--debug"]);
    anna.take_a_new_card_as("anna");
    let host = home.host_beside_anna(&anna);

    let asked_to_end = Instant::now();
    close_standard_input(&mut anna.child);
    home.wait_until_traced("stop of the session", STOPPING);
    host.tells_of_a_host_at(FIRST_RELAY);
    home.wait_until_asked_to_keep_the_network(1);
    anna.ends_well_once_its_requests_end();
    let took = asked_to_end.elapsed();
    drop(host);

    assert!(took < ENDS_WITHIN, "{took:?}");
    let told = lines_told_with(&anna, HOSTS_NOT_SAVED);
    assert!(
        [NO_ANSWER_IN_TIME, GIVEN_UP]
            .map(line_of_hosts_not_kept)
            .contains(&told),
        "{told}"
    );
    home.assert_every_child_ends();
}

/// Has a session of anna, who was handed a key of her own beside an invitation to the network of the owner, learn of a host and end.
fn learn_of_a_host_where_invited(home: Home, network: &NetworkConfig, owner: SecretKey) -> Home {
    let key = SecretKey::generate();
    let port = port_for_one_test();
    let home = home
        .with_variable(INVITATION_VARIABLE, &line_of_an_invitation_to(network))
        .with_variable(KEY_VARIABLE, &handed_text_of(&key));
    let mut anna = home.session("anna", &["--debug", "--udp-port", &port.to_string()]);
    anna.join_as("anna");
    home.wait_until_traced("rebind of a session that met nobody", REBOUND);
    let at_its_port = TransportAddr::Ip((Ipv4Addr::LOCALHOST, port.get()).into());
    let host = Host::beside(
        EndpointAddr::from_parts(key.public(), [at_its_port]),
        network,
        owner,
    );

    host.tells_of_a_host_at(FIRST_RELAY);
    home.wait_until_traced("host taken by the session", TAKEN_HOST);
    drop(host);
    assert_goes_on_and_ends_well(&mut anna);
    assert_eq!(lines_told_with(&anna, HOSTS_NOT_SAVED), "");
    home
}

#[test]
fn hands_its_keeper_nothing_of_the_hosts_of_a_network_it_was_invited_to_and_its_keeper_does_not_have()
 {
    let (network, owner) = network_without_a_host();

    let home = learn_of_a_host_where_invited(Home::empty("invited-host"), &network, owner);

    assert_eq!(home.asked_but_for_members(), ["network"]);
    home.assert_no_network_was_made();
}

#[test]
fn hands_a_host_of_the_network_it_was_invited_to_to_its_keeper_that_has_that_network() {
    let home = Home::empty("invited-kept");
    home.type_to_the_keeper(&["network", "create", INVITED_NETWORK]);
    let network = home.kept_network_named(INVITED_NETWORK);
    let owner = key_in(&home.kept_file(&format!("{INVITED_NETWORK}.owner.key")));

    let home = learn_of_a_host_where_invited(home, &network, owner);

    assert_eq!(home.asked_but_for_members(), ["network", KEEP_NETWORK]);
    let mut relays: Vec<String> = home
        .kept_network_named(INVITED_NETWORK)
        .hosts
        .into_iter()
        .map(|host| host.relay)
        .collect();
    relays.sort();
    assert_eq!(relays, [FIRST_RELAY, RELAY_NOBODY_RUNS]);
    assert!(!home.root.join(NETWORKS_FROM_HOME).exists());
}

#[test]
fn hands_a_host_that_a_test_message_learns_of_to_its_keeper() {
    let home = Home::empty("learned-beside");
    let mut sending = StartedProgram::spawned(
        home.command(
            Path::new(ESTAFETTE),
            &["test-send", KEEPER_OPTION, STAND_IN, "ben", "hello"],
        )
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null()),
        "test-send",
        &home.root.programs,
    )
    .unwrap();
    home.wait_until_traced("start of the operator", ["state.counters", "\"start\""]);

    let host = home.host_beside(LOCAL_NETWORK, "operator", sending.id());
    host.tells_of_a_host_at(FIRST_RELAY);
    let kept = found_in_time("host at the keeper", || home.kept_network().hosts.pop());
    drop(host);
    let exit = sending.exit_within(COMMAND_ENDS_WITHIN).unwrap();

    assert!(exit.is_some(), "test-send ran on");
    assert_eq!(kept.relay, FIRST_RELAY);
    assert_eq!(home.times_asked(KEEP_NETWORK), 1);
    assert!(!home.root.join(NETWORKS_FROM_HOME).exists());
}
