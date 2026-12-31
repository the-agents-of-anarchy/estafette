use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::Write;

use iroh::{PublicKey, RelayUrl};

use crate::cli::checks::{DoctorError, ITEM_SEPARATOR, NamedCheck, Report, Verdict};
use crate::cli::handed_invitation::show_invitation_command;
use crate::cli::keeper::{
    HandedBy, InvitedBesideTheKept, NetworkHandedOver, NoNetworkHandedOver, which_network,
};
use crate::cli::lines::remove_host_command;
use crate::cli::observer::{self, Interruption, ObservationStart, ObserverEffects};
use crate::clock::MonotonicTime;
use crate::config::{Host, NetworkConfig};
use crate::event::ExitStatus;
use crate::keeper::Keeper;
use crate::keys::render_public_key;
use crate::net::relay_check::{RelayCheck, answer_in_time, relay_failure};
use crate::net::way_to_relays::WayToRelays;
use crate::node::known_host_addresses;
use crate::program::{KEEPER, join_network_command};
use crate::session_keys::{HandedKey, HandedKeyInvalid, MembersKept};
use crate::stream_items::join_all;
use estafette_trace::INVITATION_VARIABLE;
use estafette_trace::{KEY_VARIABLE, Variable};

/// What the peers check says when its observer saw no member, whether or not one it cannot reach is in the network.
const NOBODY_ELSE_SEEN: &str =
    "nobody else was seen in the network: this passes once an agent has joined and can be reached";

/// How the doctor takes SIGINT: it leaves SIGINT to end the process.
pub const INTERRUPTION: Interruption = Interruption::EndsTheProcess;

/// What the help says of the doctor.
#[must_use]
pub fn help_of_the_command() -> String {
    format!(
        "Check what a session started here is handed, its network and, where `{KEY_VARIABLE}` is set, its key, then each known relay and the visibility of a peer, print one line per check, and exit {} when any check fails; {}. `{KEEPER} doctor` checks the files that the keeper keeps too",
        u8::from(ExitStatus::DoctorFoundFailedCheck),
        which_network()
    )
}

/// Where a session started here gets its member's key.
pub enum KeysOfASession {
    /// From where `MembersKept` says, whether the variable for a key is not set or is set and holds nothing or blanks alone, which the doctor tells and nothing else regards.
    NotHanded { key_variable_is_blank: bool },
    /// From the variable for a key, told by its public key alone.
    Handed(PublicKey),
    /// From nowhere, since the variable for a key holds something else and no session starts.
    NoKey(HandedKeyInvalid),
}

impl KeysOfASession {
    /// The keys of a session with this environment, where a variable that is empty or holds blanks alone hands none.
    pub fn in_environment(environment: impl Fn(Variable) -> Option<OsString>) -> Self {
        let key_variable_is_set = environment(KEY_VARIABLE).is_some();
        match HandedKey::in_environment(environment) {
            Ok(None) => Self::NotHanded {
                key_variable_is_blank: key_variable_is_set,
            },
            Ok(Some(key)) => Self::Handed(key.public_key()),
            Err(invalid) => Self::NoKey(invalid),
        }
    }

    /// Judges what the variable for a key holds, none where it is not set, and says where a session gets its key without it.
    fn verdict_on_the_variable(&self, kept: MembersKept) -> Option<Verdict> {
        match self {
            Self::NotHanded {
                key_variable_is_blank: false,
            } => None,
            Self::NotHanded {
                key_variable_is_blank: true,
            } => Some(Verdict::Passed(format!(
                "`{KEY_VARIABLE}` is set and empty, so no key was handed in by it; a session started here {}",
                kept.way_of_joining()
            ))),
            Self::Handed(public_key) => Some(handed_key_shown(public_key)),
            Self::NoKey(invalid) => Some(Verdict::Failed(invalid.to_string())),
        }
    }
}

/// A check of what a session started here is handed, or of whom it reaches.
#[derive(Debug, Clone, Copy)]
enum Check {
    NetworkHandedOver,
    HandedKey,
    KnownRelays,
    VisiblePeer,
}

impl NamedCheck for Check {
    fn name(self) -> &'static str {
        match self {
            Self::NetworkHandedOver => "network",
            Self::HandedKey => "key",
            Self::KnownRelays => "relays",
            Self::VisiblePeer => "peers",
        }
    }
}

/// Tells of the network handed over, or why none was and checks no more, then of a handed key, the relays and the others seen, printing one line per check, and returns the exit status.
///
/// # Errors
///
/// Returns [`DoctorError`] when the result stream refuses; a failed check is a line and an exit status, not an error.
pub async fn run(
    handed: Result<NetworkHandedOver, NoNetworkHandedOver>,
    keys: &KeysOfASession,
    keeper: Option<&Keeper>,
    effects: ObserverEffects,
    way_to_relays: &WayToRelays,
    check_relay: RelayCheck,
    stdout: &mut impl Write,
) -> Result<ExitStatus, DoctorError> {
    let mut report = Report::new(stdout);
    let network = match handed {
        Ok(network) => network,
        Err(refusal) => {
            report.record(
                Check::NetworkHandedOver,
                &Verdict::Failed(refusal.to_string()),
            )?;
            return Ok(report.exit_status());
        }
    };
    report.record(Check::NetworkHandedOver, &handed_network_verdict(&network))?;
    if let Some(verdict) = keys.verdict_on_the_variable(MembersKept::by(keeper)) {
        report.record(Check::HandedKey, &verdict)?;
    }
    let relays = known_relays_verdict(
        &network.config,
        way_to_relays,
        &check_relay,
        &*effects.monotonic,
    )
    .await;
    report.record(Check::KnownRelays, &relays)?;
    let started = observer::join_as_the_doctors_observer(network, keeper, effects).await;
    report.record(Check::VisiblePeer, &visible_peer_verdict(started).await)?;
    Ok(report.exit_status())
}

/// Passes a network handed over, saying what gave it, how many hosts it names and, where two gave it, which hosts come from which.
fn handed_network_verdict(NetworkHandedOver { config, by }: &NetworkHandedOver) -> Verdict {
    let the_invitation = format!("the invitation in {INVITATION_VARIABLE}");
    let (giver, hosts_by_giver) = match by {
        HandedBy::TheKeeper { .. } => (String::from("the keeper"), String::new()),
        HandedBy::TheInvitation(_) => (the_invitation, String::new()),
        HandedBy::Both { invited, .. } => (
            format!("{the_invitation} and by the keeper"),
            told_of_hosts_by_giver(&config.hosts, invited),
        ),
    };
    Verdict::Passed(format!(
        "handed over by {giver}; hosts named: {}{hosts_by_giver}",
        config.hosts.len()
    ))
}

/// Which of the hosts the keeper names and which the invitation alone, and what is told of those that they name at two domains.
fn told_of_hosts_by_giver(hosts: &[Host], invited: &InvitedBesideTheKept) -> String {
    let InvitedBesideTheKept {
        alone_in_the_invitation,
        hosts_not_moved,
    } = invited;
    let kept = hosts
        .iter()
        .filter(|host| !alone_in_the_invitation.contains(host));
    let by_giver = format!(
        "{ITEM_SEPARATOR}by the keeper: {}{ITEM_SEPARATOR}by the invitation alone: {}",
        relays_of(kept),
        relays_of(alone_in_the_invitation)
    );
    match hosts_not_moved {
        Some(not_moved) => format!("{by_giver}{ITEM_SEPARATOR}{not_moved}"),
        None => by_giver,
    }
}

/// The relays of the hosts, or that there is none.
fn relays_of<'host>(hosts: impl IntoIterator<Item = &'host Host>) -> String {
    let relays: Vec<&str> = hosts.into_iter().map(|host| host.relay.as_str()).collect();
    if relays.is_empty() {
        "none".to_owned()
    } else {
        relays.join(", ")
    }
}

/// Passes a handed key, showing the public key as a listed card's is shown.
fn handed_key_shown(public_key: &PublicKey) -> Verdict {
    Verdict::Passed(format!(
        "a session started here is handed its key by `{KEY_VARIABLE}`; its public key is {}",
        render_public_key(public_key)
    ))
}

/// Passes when the network names no host, or when the entry of every host can be read and at least one relay answers, and fails otherwise, naming the entry that cannot be read or, passed or failed, each relay that does not answer, with the way taken.
async fn known_relays_verdict(
    config: &NetworkConfig,
    way_to_relays: &WayToRelays,
    check_relay: &RelayCheck,
    clock: &dyn MonotonicTime,
) -> Verdict {
    let relays: BTreeSet<RelayUrl> = match known_host_addresses(config) {
        Ok(hosts) => hosts.into_iter().map(|host| host.relay).collect(),
        Err(refusal) => return Verdict::Failed(refusal.to_string()),
    };
    if relays.is_empty() {
        return Verdict::Passed(sessions_meet_only_here());
    }
    let web_proxy = way_to_relays.web_proxy_to(&relays);
    let answers = join_all(
        relays
            .iter()
            .map(|relay| answer_in_time(check_relay, relay.clone(), web_proxy, clock)),
    )
    .await;
    let failures: Vec<String> = relays
        .iter()
        .zip(answers)
        .filter_map(|(relay, answer)| relay_failure(relay, answer.as_ref()))
        .collect();
    let way_taken = web_proxy.map_or_else(
        || String::from("directly"),
        |web_proxy| format!("through {web_proxy}"),
    );
    if failures.is_empty() {
        return Verdict::Passed(format!(
            "relays answering: {}, reached {way_taken}",
            relays.len()
        ));
    }
    let answering = relays.len().saturating_sub(failures.len());
    let authorities_unread = way_to_relays
        .authorities_unread()
        .iter()
        .map(|cause| format!("certificate authorities not read: {cause}"));
    let told_of_failures = failures
        .into_iter()
        .chain([format!("tried {way_taken}")])
        .chain(authorities_unread)
        .collect::<Vec<_>>()
        .join(ITEM_SEPARATOR);
    if answering == 0 {
        Verdict::Failed(told_of_failures)
    } else {
        Verdict::Passed(format!(
            "relays answering: {answering} of {}{ITEM_SEPARATOR}{told_of_failures}{ITEM_SEPARATOR}{}",
            relays.len(),
            what_a_silent_host_asks_for()
        ))
    }
}

/// What the relays check says to do of a host that does not answer in a network that works through another.
fn what_a_silent_host_asks_for() -> String {
    format!(
        "the network works through the others. If the reason names a fault that can be mended, such as one of a certificate, mend it, or tell whoever runs the host. If a host is away for a while, do nothing. If one is gone for good, take it out with {} on each machine that keeps the network, then give whoever was handed an invitation a new one, which {} prints. If you were handed an invitation yourself, ask for a new one",
        remove_host_command("'<network>'", "<domain>"),
        show_invitation_command("'<network>'")
    )
}

/// What the relays check says of a network that names no host, which works between the sessions here.
fn sessions_meet_only_here() -> String {
    format!(
        "the network names no host, so its sessions meet only here. To meet sessions elsewhere, join their network by its invitation (`{INVITATION_VARIABLE}`, or {}), or give this one a host",
        join_network_command()
    )
}

/// The doctor's verdict on its started observation: failed when its topic failed or it saw no peer.
async fn visible_peer_verdict(started: ObservationStart) -> Verdict {
    let counted = match started {
        Ok(observation) => Box::pin(observer::count_peers_seen(observation)).await,
        Err(refusal) => Err(refusal),
    };
    match counted {
        Ok(0) => Verdict::Failed(NOBODY_ELSE_SEEN.to_owned()),
        Ok(peers) => Verdict::Passed(format!("peers seen by the observer: {peers}")),
        Err(refusal) => Verdict::Failed(refusal.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::net::Ipv4Addr;
    use std::net::SocketAddr;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use iroh::EndpointAddr;
    use iroh::dns::DnsResolver;
    #[cfg(feature = "relay")]
    use iroh_relay::server::AllowAll;
    use iroh_relay::tls::{CaTlsConfig, default_provider};
    use rustls::server::ResolvesServerCertUsingSni;
    use tokio::net::{TcpListener, TcpSocket};
    use tokio::sync::mpsc::UnboundedReceiver;
    use tokio_rustls::TlsAcceptor;

    use super::*;
    use crate::cli::observer::ObserverEffects;
    use crate::cli::observer::tests::{
        LAGGED_TOPIC_MESSAGE, LaggedObservation, SPEC_OBSERVER_WAIT, lagged_observation,
        outcome_after_the_topic_failure,
    };
    use crate::clock::{MonotonicTime, RuntimeClock, later_by};
    use crate::config::{Host, HostOrigin, NetworkConfig};
    use crate::crypto::{KEY_LEN, NetworkKeys, NetworkSecret};
    use crate::dirs::{Directories, OperatingSystemFilesystem};
    use crate::event::test_fixtures::ENTRY_CREATED;
    use crate::handle::AnnouncedHandle;
    use crate::inbox::socket::{InboxSocket, ProcessTable};
    use crate::keys::render_public_key;
    use crate::net::endpoint::NodeEndpoint;
    use crate::net::relay_check::{RelayAnswer, relay_check_as_a_member};
    use crate::node::{Identity, MembersHere, Network, Node, NodeEffects};
    use crate::received_files::ReceivedFiles;
    use crate::session_start::NetworkKeeping;
    use crate::test_clocks::StandingClock;
    #[cfg(feature = "relay")]
    use crate::test_relays::https_relay;
    use crate::test_relays::{
        LOOPBACK_NAME, every_relay_answers, https_url_at, web_server_certified_for,
    };
    use crate::test_waits::{
        OrFailTheTest, PROBE_NONCE, RecordedEvent, TOPIC_JOINED, WaitMissed, answered_within,
        next_recorded_among, record_dropping_every_event, recorded_events, secret_key,
        wall_clock_ms,
    };
    use crate::wire::Nonce;
    use estafette_trace::Variable;

    const SPEC_FIELD_SEPARATOR: char = '\t';
    const NETWORK_NAME: &str = "lab";
    const NETWORK_SECRET: [u8; KEY_LEN] = [33; KEY_LEN];
    const OWNER_SEED: u8 = 60;
    const MEMBER_SEED: u8 = 61;
    const OBSERVER_SEED: u8 = 70;
    const MEMBER_HANDLE: &str = "amy";
    const MEMBER_PUBLIC: &[u8] = br#"{"role":"member"}"#;
    const LIVE_RELAY: &str = "https://relay.estafette.invalid/";
    const SECOND_RELAY: &str = "https://relay-two.estafette.invalid/";
    const SHARING_HOST_SEED: u8 = 80;
    const SECOND_RELAY_HOST_SEED: u8 = 81;

    struct EveryProcessRuns;

    impl ProcessTable for EveryProcessRuns {
        fn is_known_to_run(&self, _process_id: u32) -> bool {
            true
        }
    }

    const DOCTOR_TESTS_AT_ONCE_ON_GITHUBS_RUNNER: std::num::NonZeroUsize =
        std::num::NonZeroUsize::MIN;
    static LAB_SLOTS: std::sync::LazyLock<tokio::sync::Semaphore> =
        std::sync::LazyLock::new(|| {
            crate::test_slots::slots_of_this_machine(DOCTOR_TESTS_AT_ONCE_ON_GITHUBS_RUNNER)
        });

    struct Lab {
        root: PathBuf,
        directories: Arc<Directories>,
        network: NetworkConfig,
        member: Option<(Node, EndpointAddr)>,
        _slot: tokio::sync::SemaphorePermit<'static>,
    }

    fn network_keys() -> NetworkKeys {
        NetworkKeys::derive(&NetworkSecret::from_bytes(NETWORK_SECRET))
    }

    fn configured_host(seed: u8, relay: &str) -> Host {
        Host {
            id: crate::wire::WirePublicKey::from(secret_key(seed).public()),
            relay: relay.to_owned(),
            ts: None,
            origin: HostOrigin::Configured,
        }
    }

    fn network_config_with_three_hosts_on_two_relays() -> NetworkConfig {
        NetworkConfig {
            secret: data_encoding::HEXLOWER.encode(&NETWORK_SECRET),
            owner: render_public_key(&secret_key(OWNER_SEED).public()),
            hosts: vec![
                configured_host(MEMBER_SEED, LIVE_RELAY),
                configured_host(SHARING_HOST_SEED, LIVE_RELAY),
                configured_host(SECOND_RELAY_HOST_SEED, SECOND_RELAY),
            ],
        }
    }

    async fn bind_endpoint(seed: u8) -> NodeEndpoint {
        NodeEndpoint::bind(
            secret_key(seed),
            *network_keys().gate_key(),
            crate::net::way_to_relays::WayOut::default(),
            |nonce: &mut [u8; KEY_LEN]| *nonce = [OBSERVER_SEED; KEY_LEN],
            |_ignored| {},
            crate::net::direct::tests::unrecorded_register(),
            crate::net::placement::EndpointPlacement::default(),
        )
        .await
        .unwrap()
    }

    impl Lab {
        async fn healthy(tag: &str) -> Self {
            Self::without_peers(tag).await.start_member().await
        }

        async fn without_peers(tag: &str) -> Self {
            let slot = LAB_SLOTS.acquire().await.unwrap();
            let root =
                crate::fresh_root_for_a_socket::fresh_root_for_a_socket(&format!("u28-{tag}"))
                    .unwrap();
            let base = root.clone();
            let environment = move |variable: Variable| match variable.name() {
                "XDG_DATA_HOME" => Some(base.join("d").into_os_string()),
                "XDG_RUNTIME_DIR" => Some(base.join("r").into_os_string()),
                _ => None::<OsString>,
            };
            let directories = Directories::establish(
                environment,
                &OperatingSystemFilesystem::of_this_process().unwrap(),
            )
            .unwrap();
            Self {
                root,
                directories: Arc::new(directories),
                network: network_config_with_three_hosts_on_two_relays(),
                member: None,
                _slot: slot,
            }
        }

        async fn start_member(mut self) -> Self {
            let endpoint = bind_endpoint(MEMBER_SEED).await;
            let address = endpoint.endpoint().addr();
            endpoint.replace_address(address.clone());
            let inbox = Arc::new(
                InboxSocket::start(
                    &self.directories,
                    u32::from(MEMBER_SEED),
                    &EveryProcessRuns,
                    Arc::new(RuntimeClock),
                    |_failure| {},
                )
                .unwrap(),
            );
            let node = Node::start(
                endpoint,
                Identity {
                    card_key: secret_key(MEMBER_SEED),
                    requested_handle: MEMBER_HANDLE.parse::<AnnouncedHandle>().unwrap(),
                    public: crate::public_mapping::PublicMapping::of(MEMBER_PUBLIC),
                },
                Network::new(
                    NetworkConfig {
                        hosts: Vec::new(),
                        ..network_config_with_three_hosts_on_two_relays()
                    },
                    NetworkKeeping::InThisProcessAlone,
                )
                .unwrap(),
                MembersHere::default(),
                NodeEffects {
                    clock: Arc::new(wall_clock_ms),
                    monotonic: Arc::new(RuntimeClock),
                    fill_probe_nonce: Arc::new(|nonce: &mut Nonce| *nonce = PROBE_NONCE),
                    report: record_dropping_every_event(),
                    inbox,
                    received_files: ReceivedFiles::in_runtime_directory(
                        Directories::clone(&self.directories),
                        OperatingSystemFilesystem::of_this_process().unwrap(),
                    ),
                    probe_relay: every_relay_answers(),
                    doctor: crate::errors::tests::doctor_beside_a_keeper(),
                },
            )
            .await
            .unwrap();
            self.member = Some((node, address));
            self
        }

        fn effects(&self) -> (ObserverEffects, RelayCheck) {
            let member_addresses: Vec<EndpointAddr> = self
                .member
                .iter()
                .map(|(_node, address)| address.clone())
                .collect();
            let effects = ObserverEffects {
                clock: Arc::new(wall_clock_ms),
                monotonic: Arc::new(RuntimeClock),
                own_key: secret_key(OBSERVER_SEED),
                bind_endpoint: Box::new(move |key, gate_key, relays, monotonic, _placement| {
                    Box::pin(async move {
                        let endpoint = NodeEndpoint::bind(
                            key,
                            gate_key,
                            crate::net::way_to_relays::WayOut {
                                relays,
                                way_to_relays: Arc::default(),
                            },
                            |nonce: &mut [u8; KEY_LEN]| *nonce = [OBSERVER_SEED; KEY_LEN],
                            |_ignored| {},
                            crate::net::direct::HeldConnections::new(
                                monotonic,
                                crate::net::direct::tests::dropping_transport(),
                            ),
                            crate::net::placement::EndpointPlacement::default(),
                        )
                        .await?;
                        for address in member_addresses {
                            endpoint.replace_address(address);
                        }
                        Ok(endpoint)
                    })
                }),
                report: record_dropping_every_event(),
                interrupted: Box::pin(std::future::pending()),
            };
            (effects, every_relay_answers())
        }

        async fn diagnose(&self) -> (ExitStatus, Vec<String>) {
            let (effects, check_relay) = self.effects();
            self.diagnose_with(effects, check_relay).await
        }

        async fn diagnose_with(
            &self,
            effects: ObserverEffects,
            check_relay: RelayCheck,
        ) -> (ExitStatus, Vec<String>) {
            let mut output = Vec::new();
            let status = run(
                Ok(NetworkHandedOver::by_an_invitation(
                    NETWORK_NAME,
                    self.network.clone(),
                )),
                &KeysOfASession::NotHanded {
                    key_variable_is_blank: false,
                },
                None,
                effects,
                &Arc::<WayToRelays>::default(),
                check_relay,
                &mut output,
            )
            .await
            .unwrap();
            let lines = String::from_utf8(output)
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect();
            (status, lines)
        }
    }

    impl Drop for Lab {
        fn drop(&mut self) {
            crate::scratch_removal::remove_when_the_test_ends(&self.root);
        }
    }

    fn line_of_check<'a>(lines: &'a [String], check: &str) -> &'a str {
        lines
            .iter()
            .find(|line| line.starts_with(&format!("{check}\t")))
            .unwrap_or_else(|| panic!("no line for the {check} check in {lines:?}"))
    }

    fn detail_of_check<'a>(lines: &'a [String], check: &str) -> &'a str {
        line_of_check(lines, check)
            .split(SPEC_FIELD_SEPARATOR)
            .nth(2)
            .unwrap()
    }

    fn verdict_word_of_check<'a>(lines: &'a [String], check: &str) -> &'a str {
        line_of_check(lines, check)
            .split(SPEC_FIELD_SEPARATOR)
            .nth(1)
            .unwrap()
    }

    #[tokio::test]
    async fn spec_3_13_doctor_prints_one_pass_line_per_check_in_order_and_exits_0_on_a_healthy_network()
     {
        let lab = Lab::healthy("healthy").await;

        let (status, lines) = lab.diagnose().await;
        drop(lab);

        assert_eq!(status, ExitStatus::Success);
        let checks: Vec<&str> = lines
            .iter()
            .map(|line| line.split(SPEC_FIELD_SEPARATOR).next().unwrap())
            .collect();
        assert_eq!(checks, ["network", "relays", "peers"]);
        for check in checks {
            assert_eq!(verdict_word_of_check(&lines, check), "pass", "{lines:?}");
        }
        assert_eq!(
            detail_of_check(&lines, "network"),
            "handed over by the invitation in ESTAFETTE_INVITATION; hosts named: 3"
        );
        assert_eq!(
            detail_of_check(&lines, "relays"),
            "relays answering: 2, reached directly"
        );
        assert_eq!(
            detail_of_check(&lines, "peers"),
            "peers seen by the observer: 1"
        );
    }

    /// The longest a diagnosis takes once the test has moved every wait it asked: chosen, not measured, far above the real work of binding and probing.
    const DIAGNOSIS_WITHIN: Duration = Duration::from_secs(60);
    /// The deadline the doctor gives each relay's answer as built, which spec:450 leaves to the implementer.
    const BUILT_RELAY_ANSWER_DEADLINE: Duration = Duration::from_secs(5);
    const OBSERVER_WAIT_WAITER: &str = "the doctor's observer wait";

    /// Moves the clock by the observer wait once the doctor's observer has joined the topic and listed its first peer, so the wait ends with the peer counted.
    async fn moved_past_the_observer_wait(
        clock: &StandingClock,
        recorded: &mut UnboundedReceiver<RecordedEvent>,
    ) {
        let mut awaited = vec![TOPIC_JOINED, ENTRY_CREATED];
        while !awaited.is_empty() {
            let (seen, _fields) = next_recorded_among(recorded, &awaited)
                .await
                .or_fail_the_test();
            awaited.retain(|name| *name != seen);
        }
        clock
            .moved_by_the_span_a_waiter_waits(OBSERVER_WAIT_WAITER, SPEC_OBSERVER_WAIT)
            .await;
    }

    /// What a diagnosis tells and ends with where these relays never answer and every other does, the test moving each wait it asks.
    async fn diagnosed_beside_silent_relays(
        test_name: &str,
        silent: &'static [&'static str],
    ) -> (ExitStatus, Vec<String>) {
        let lab = Lab::healthy(test_name).await;
        let (mut effects, _) = lab.effects();
        let clock = StandingClock::standing_now();
        effects.monotonic = clock.monotonic();
        let (record, mut recorded) = recorded_events();
        effects.report = record;
        let observer_started = Arc::new(AtomicBool::new(false));
        let observer_start_noted = Arc::clone(&observer_started);
        let bind_endpoint = effects.bind_endpoint;
        effects.bind_endpoint = Box::new(move |key, gate_key, relays, monotonic, placement| {
            observer_start_noted.store(true, Ordering::SeqCst);
            bind_endpoint(key, gate_key, relays, monotonic, placement)
        });
        let silent_check: RelayCheck = Arc::new(move |relay, _web_proxy| {
            let is_silent = silent.contains(&relay.as_str());
            Box::pin(async move {
                if is_silent {
                    std::future::pending::<()>().await;
                }
                RelayAnswer::Relay
            })
        });

        let (told, ()) = tokio::try_join!(
            answered_within(
                DIAGNOSIS_WITHIN,
                "end of the doctor's diagnosis once the test moved every wait it asked",
                lab.diagnose_with(effects, silent_check),
            ),
            async {
                clock
                    .asked_to_wake(
                        &format!(
                            "the doctor's relay answers, due {BUILT_RELAY_ANSWER_DEADLINE:?} past the clock's reading"
                        ),
                        later_by(clock.now(), BUILT_RELAY_ANSWER_DEADLINE),
                    )
                    .await;
                assert!(
                    !observer_started.load(Ordering::SeqCst),
                    "the doctor ended its relays check before the clock it was handed read the relay deadline"
                );
                clock.move_forward(BUILT_RELAY_ANSWER_DEADLINE);
                moved_past_the_observer_wait(&clock, &mut recorded).await;
                Ok::<(), WaitMissed>(())
            }
        )
        .or_fail_the_test();
        drop(lab);
        told
    }

    #[tokio::test]
    async fn a_host_is_given_up_decision_1_doctor_passes_a_network_that_works_through_one_relay_naming_the_one_that_does_not_answer_and_exits_0()
     {
        let (status, lines) = diagnosed_beside_silent_relays("silent-relay", &[SECOND_RELAY]).await;

        assert_eq!(status, ExitStatus::Success, "{lines:?}");
        assert_eq!(verdict_word_of_check(&lines, "relays"), "pass");
        assert_eq!(
            detail_of_check(&lines, "relays"),
            format!(
                "relays answering: 1 of 2; {SECOND_RELAY} does not answer within {BUILT_RELAY_ANSWER_DEADLINE:?}; tried directly; the network works through the others. If the reason names a fault that can be mended, such as one of a certificate, mend it, or tell whoever runs the host. If a host is away for a while, do nothing. If one is gone for good, take it out with `estafette-keeper network remove-host '<network>' '<domain>'` on each machine that keeps the network, then give whoever was handed an invitation a new one, which `estafette-keeper network show-invitation '<network>'` prints. If you were handed an invitation yourself, ask for a new one"
            )
        );
        assert_eq!(verdict_word_of_check(&lines, "peers"), "pass");
    }

    #[tokio::test]
    async fn a_host_is_given_up_decision_1_doctor_fails_a_network_none_of_whose_relays_answers_naming_each_and_exits_3()
     {
        let (status, lines) =
            diagnosed_beside_silent_relays("silent-relays", &[LIVE_RELAY, SECOND_RELAY]).await;

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "relays"), "fail");
        assert_eq!(
            detail_of_check(&lines, "relays"),
            format!(
                "{SECOND_RELAY} does not answer within {BUILT_RELAY_ANSWER_DEADLINE:?}; {LIVE_RELAY} does not answer within {BUILT_RELAY_ANSWER_DEADLINE:?}; tried directly"
            )
        );
        assert_eq!(verdict_word_of_check(&lines, "peers"), "pass");
    }

    #[tokio::test]
    async fn a_host_is_given_up_decision_1_doctor_fails_a_host_whose_address_cannot_be_read_beside_one_that_answers()
     {
        const RELAY_WITHOUT_TLS: &str = "http://relay-three.estafette.invalid/";
        let mut lab = Lab::without_peers("unread-relay").await;
        lab.network.hosts = vec![
            configured_host(MEMBER_SEED, LIVE_RELAY),
            configured_host(SECOND_RELAY_HOST_SEED, RELAY_WITHOUT_TLS),
        ];

        let (status, lines) = answered_within(
            DIAGNOSIS_WITHIN,
            "end of the doctor's diagnosis of a host whose address cannot be read",
            lab.diagnose(),
        )
        .await
        .or_fail_the_test();
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "relays"), "fail");
        let unread = detail_of_check(&lines, "relays");
        assert!(unread.starts_with("known host "), "{unread}");
    }

    /// The name a certificate is issued for when the test's relay is to hold one for another name.
    const ANOTHER_NAME: &str = "another.estafette.invalid";
    /// What a web server that serves every path answers any request.
    const WEB_PAGE_ANSWER: &str =
        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    /// An HTTPS server on this machine that holds no certificate for any name, and so refuses every handshake by an alert.
    async fn server_holding_no_certificate() -> RelayUrl {
        let server = rustls::ServerConfig::builder_with_provider(default_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(ResolvesServerCertUsingSni::new()));
        let listener = TcpListener::bind((LOOPBACK_NAME, 0)).await.unwrap();
        let url = https_url_at(listener.local_addr().unwrap());
        let acceptor = TlsAcceptor::from(Arc::new(server));
        tokio::spawn(async move {
            while let Ok((stream, _from)) = listener.accept().await {
                acceptor.accept(stream).await.unwrap_err();
            }
        });
        url
    }

    #[tokio::test]
    async fn host_behind_a_proxy_decision_9_doctor_says_a_server_that_refuses_the_handshake_likely_holds_no_certificate()
     {
        let relay = server_holding_no_certificate().await;

        let (status, verdict, detail) =
            relays_line_for("no-certificate-held", &relay, &CaTlsConfig::embedded()).await;

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict, "fail");
        assert!(
            detail.starts_with(&format!(
                "{relay} refuses the TLS handshake, so it likely holds no certificate for its name: received fatal alert: "
            )),
            "{detail}"
        );
    }

    /// The relays line of a diagnosis of a network naming the one relay, the relay checked for real while trusting the authorities.
    async fn relays_line_for(
        test_name: &str,
        relay: &RelayUrl,
        authorities: &CaTlsConfig,
    ) -> (ExitStatus, String, String) {
        let mut lab = Lab::without_peers(test_name).await;
        lab.network.hosts = vec![configured_host(MEMBER_SEED, relay.as_str())];
        let (effects, _) = lab.effects();
        let check =
            relay_check_as_a_member(authorities, DnsResolver::new, || secret_key(OBSERVER_SEED))
                .unwrap();

        let (status, lines) = answered_within(
            DIAGNOSIS_WITHIN,
            "end of the doctor's diagnosis with the relay checked for real",
            lab.diagnose_with(effects, check),
        )
        .await
        .or_fail_the_test();
        drop(lab);

        (
            status,
            verdict_word_of_check(&lines, "relays").to_owned(),
            detail_of_check(&lines, "relays").to_owned(),
        )
    }

    #[tokio::test]
    async fn host_behind_a_proxy_decision_9_doctor_says_a_port_with_nothing_listening_does_not_answer()
     {
        let held = TcpSocket::new_v4().unwrap();
        held.bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .unwrap();
        let relay = https_url_at(held.local_addr().unwrap());

        let (status, verdict, detail) =
            relays_line_for("closed-relay-port", &relay, &CaTlsConfig::embedded()).await;

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict, "fail");
        assert!(
            detail.starts_with(&format!("{relay} does not answer: ")),
            "{detail}"
        );
        drop(held);
    }

    #[tokio::test]
    async fn host_behind_a_proxy_decision_9_doctor_says_a_certificate_for_another_name_is_not_valid_for_the_relays_name()
     {
        let (relay, certificate) = web_server_certified_for(ANOTHER_NAME, WEB_PAGE_ANSWER).await;

        let (status, verdict, detail) = relays_line_for(
            "certificate-for-another-name",
            &relay,
            &CaTlsConfig::custom_roots([certificate]),
        )
        .await;

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict, "fail");
        assert!(
            detail.starts_with(&format!(
                "{relay} presents a certificate that is not valid for its name: "
            )),
            "{detail}"
        );
    }

    #[tokio::test]
    async fn host_behind_a_proxy_decision_9_doctor_says_a_web_server_with_a_valid_certificate_is_no_relay()
     {
        let (relay, certificate) = web_server_certified_for(LOOPBACK_NAME, WEB_PAGE_ANSWER).await;

        let (status, verdict, detail) = relays_line_for(
            "web-server-for-a-relay",
            &relay,
            &CaTlsConfig::custom_roots([certificate]),
        )
        .await;

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict, "fail");
        assert!(
            detail.starts_with(&format!("{relay} answers, but not as a relay: ")),
            "{detail}"
        );
    }

    #[tokio::test]
    async fn host_behind_a_proxy_decision_9_doctor_says_that_a_certificate_comes_from_an_authority_not_trusted()
     {
        let (relay, _certificate) = web_server_certified_for(LOOPBACK_NAME, WEB_PAGE_ANSWER).await;

        let (status, verdict, detail) =
            relays_line_for("untrusted-certificate", &relay, &CaTlsConfig::embedded()).await;

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict, "fail");
        assert!(
            detail.starts_with(&format!(
                "{relay} presents a certificate signed by an authority that estafette does not trust; a web proxy that opens TLS signs with an authority of its own, which estafette trusts once SSL_CERT_FILE names a PEM file that holds it: "
            )),
            "{detail}"
        );
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn host_behind_a_proxy_decision_9_doctor_passes_a_relay_that_answers_over_https_with_a_certificate_for_its_name()
     {
        let (server, certificate) = https_relay(AllowAll).await;
        let relay = https_url_at(server.https_addr().unwrap());

        let (_status, verdict, detail) = relays_line_for(
            "https-relay",
            &relay,
            &CaTlsConfig::custom_roots([certificate]),
        )
        .await;

        assert_eq!(
            (verdict.as_str(), detail.as_str()),
            ("pass", "relays answering: 1, reached directly")
        );
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_the_peers_check_when_the_observer_sees_no_peer_and_exits_3() {
        let lab = Lab::without_peers("no-peer").await;

        let (status, lines) = lab.diagnose().await;
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "peers"), "fail");
        assert_eq!(
            detail_of_check(&lines, "peers"),
            "nobody else was seen in the network: this passes once an agent has joined and can be reached"
        );
        assert_eq!(verdict_word_of_check(&lines, "network"), "pass");
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_13_doctor_passes_the_relays_check_of_a_network_that_names_no_host_saying_how_to_meet_others()
     {
        let mut lab = Lab::without_peers("no-host").await;
        lab.network.hosts.clear();

        let (status, lines) = answered_within(
            DIAGNOSIS_WITHIN,
            "end of the doctor's diagnosis of a network with no host",
            lab.diagnose(),
        )
        .await
        .or_fail_the_test();
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "relays"), "pass");
        assert_eq!(
            detail_of_check(&lines, "relays"),
            "the network names no host, so its sessions meet only here. To meet sessions elsewhere, join their network by its invitation (`ESTAFETTE_INVITATION`, or `estafette-keeper network join '<invitation>'`), or give this one a host"
        );
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_the_peers_check_with_the_topic_failure_when_the_observers_topic_lagged()
     {
        let LaggedObservation {
            observation,
            router,
            keepers,
        } = lagged_observation("lagged-doctor").await;

        let verdict = outcome_after_the_topic_failure(
            &router,
            "doctor",
            visible_peer_verdict(Ok(observation)),
        )
        .await;
        drop(keepers);

        assert_eq!(verdict, Verdict::Failed(LAGGED_TOPIC_MESSAGE.to_owned()));
    }
}
