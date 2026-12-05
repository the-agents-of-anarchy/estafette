use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use clap::Args;
use iroh::{PublicKey, RelayUrl};

use crate::card::{Card, CardInvalid, CardUnusable};
use crate::cli::cards::{
    CardRegistryReader, FileTextReader, RegistryArgs, card_files_in, card_name_of,
};
use crate::cli::lines::tab_separated_line;
use crate::cli::observer::{self, Interruption, ObservationStart, ObserverEffects};
use crate::clock::{MonotonicTime, before_deadline, later_by};
use crate::config::{ConfigError, NetworkConfig};
use crate::dirs::{Directories, OperatingSystemFilesystem};
use crate::errors::ExitStatus;
use crate::handle::{Handle, HandleError};
use crate::node::{NodeError, RelayProbe, known_host_addresses};
use crate::sidecar::{SidecarError, claim};
use crate::stream_items::join_all;
use estafette_private_entry::{OWNER_ONLY_FILE_MODE, PERMISSION_BITS_MASK};

const RELAY_ANSWER_DEADLINE: Duration = Duration::from_secs(5);
const ITEM_SEPARATOR: &str = "; ";
const PASSED_WORD: &str = "pass";
const FAILED_WORD: &str = "fail";

/// How the doctor takes SIGINT: it leaves SIGINT to end the process.
pub const INTERRUPTION: Interruption = Interruption::EndsTheProcess;

/// The network whose node the doctor checks.
#[derive(Debug, Clone, Args)]
pub struct DoctorArgs {
    #[command(flatten)]
    pub registry: RegistryArgs,
}

/// The reads the doctor performs beyond the card registry, supplied by the composition root.
pub trait DoctorFilesystem: CardRegistryReader {
    /// Returns the permission bits of the file, such as 0o600.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be inspected; `NotFound` when it does not exist.
    fn permission_bits(&self, path: &Path) -> io::Result<u32>;
}

impl DoctorFilesystem for OperatingSystemFilesystem {
    /// Reads the permission bits from the file's metadata.
    fn permission_bits(&self, path: &Path) -> io::Result<u32> {
        Ok(fs::metadata(path)?.permissions().mode() & PERMISSION_BITS_MASK)
    }
}

/// A doctor run that could not report, stated for whoever ran it.
#[derive(Debug)]
pub struct DoctorError(io::Error);

impl fmt::Display for DoctorError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "cannot write the result: {}", self.0)
    }
}

impl std::error::Error for DoctorError {}

/// One of the five checks of spec 3.13.
#[derive(Debug, Clone, Copy)]
enum Check {
    ConfigurationFile,
    Cards,
    Sidecars,
    KnownRelays,
    VisiblePeer,
}

impl Check {
    /// The word that opens the check's line.
    const fn name(self) -> &'static str {
        match self {
            Self::ConfigurationFile => "config",
            Self::Cards => "cards",
            Self::Sidecars => "sidecars",
            Self::KnownRelays => "relays",
            Self::VisiblePeer => "peers",
        }
    }
}

/// What a check decided, with the detail printed beside it.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Passed(String),
    Failed(String),
}

impl Verdict {
    /// Passes with the detail when no item failed, else fails listing every failed item.
    fn of_failures(passed_detail: String, failures: &[String]) -> Self {
        if failures.is_empty() {
            Self::Passed(passed_detail)
        } else {
            Self::Failed(failures.join(ITEM_SEPARATOR))
        }
    }
}

/// Prints each check as one line the moment it is decided, and remembers whether any failed.
struct Report<'stream, Stream: Write> {
    stdout: &'stream mut Stream,
    any_failed: bool,
}

impl<'stream, Stream: Write> Report<'stream, Stream> {
    /// A report that has printed nothing and failed nothing.
    const fn new(stdout: &'stream mut Stream) -> Self {
        Self {
            stdout,
            any_failed: false,
        }
    }

    /// Prints the check's line and flushes it, remembering a failed verdict.
    fn record(&mut self, check: Check, verdict: &Verdict) -> Result<(), DoctorError> {
        let (word, detail) = match verdict {
            Verdict::Passed(detail) => (PASSED_WORD, detail),
            Verdict::Failed(detail) => {
                self.any_failed = true;
                (FAILED_WORD, detail)
            }
        };
        let line = tab_separated_line(&[check.name(), word, detail]);
        self.stdout
            .write_all(line.as_bytes())
            .and_then(|()| self.stdout.flush())
            .map_err(DoctorError)
    }

    /// The exit status of the whole report: failure when any check failed.
    const fn exit_status(&self) -> ExitStatus {
        if self.any_failed {
            ExitStatus::DoctorFoundFailedCheck
        } else {
            ExitStatus::Success
        }
    }
}

/// Runs the five checks of spec 3.13, printing one line per check and returning the exit status.
///
/// # Errors
///
/// Returns [`DoctorError`] when the network name or the result stream refuses; a failed check is a line and an exit status, not an error.
pub async fn run(
    arguments: &DoctorArgs,
    directories: &Directories,
    filesystem: &(impl DoctorFilesystem + Sync),
    effects: ObserverEffects,
    probe_relay: RelayProbe,
    stdout: &mut impl Write,
) -> Result<ExitStatus, DoctorError> {
    let network = &arguments.registry.network;
    let config_path = directories.network_config_file(network);
    let cards_directory = directories.cards_directory(network);
    let mut report = Report::new(stdout);
    report.record(
        Check::ConfigurationFile,
        &configuration_file_verdict(filesystem, &config_path),
    )?;
    let registry = read_registry(filesystem, &cards_directory, network);
    report.record(Check::Cards, &cards_verdict(&registry))?;
    report.record(
        Check::Sidecars,
        &sidecars_verdict(directories, network, &*effects.monotonic, &registry).await,
    )?;
    report.record(
        Check::KnownRelays,
        &known_relays_verdict(filesystem, &config_path, &probe_relay, &*effects.monotonic).await,
    )?;
    let started =
        observer::join_as_the_doctors_observer(directories, network, effects, filesystem).await;
    finish_with_visible_peer_check(report, started).await
}

/// Records the peers check from the started observation and returns the exit status of the whole report.
async fn finish_with_visible_peer_check(
    mut report: Report<'_, impl Write>,
    started: ObservationStart,
) -> Result<ExitStatus, DoctorError> {
    report.record(Check::VisiblePeer, &visible_peer_verdict(started).await)?;
    Ok(report.exit_status())
}

/// Passes only a configuration file whose permissions are the owner-only mode.
fn configuration_file_verdict(filesystem: &impl DoctorFilesystem, path: &Path) -> Verdict {
    match filesystem.permission_bits(path) {
        Ok(OWNER_ONLY_FILE_MODE) => Verdict::Passed(format!(
            "{} has permissions {OWNER_ONLY_FILE_MODE:04o}",
            path.display()
        )),
        Ok(bits) => Verdict::Failed(format!(
            "{} has permissions {bits:04o}; only {OWNER_ONLY_FILE_MODE:04o} is accepted",
            path.display()
        )),
        Err(source) => Verdict::Failed(format!("{}: {source}", path.display())),
    }
}

/// A card file of the registry, read and validated.
struct RegistryCard {
    file: PathBuf,
    validated: Result<ValidCard, CardProblem>,
}

/// A card of the registry that parses and is usable on the network.
struct ValidCard {
    name: Handle,
    public_key: PublicKey,
}

/// Why a card file of the registry is not valid.
#[derive(Debug)]
enum CardProblem {
    NameRefused(HandleError),
    Unreadable(io::Error),
    Invalid(CardInvalid),
    Unusable(CardUnusable),
}

impl fmt::Display for CardProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameRefused(source) => write!(formatter, "not a valid card name: {source}"),
            Self::Unreadable(source) => write!(formatter, "cannot be read: {source}"),
            Self::Invalid(source) => write!(formatter, "not a valid card: {source}"),
            Self::Unusable(source) => write!(formatter, "not usable: {source}"),
        }
    }
}

/// The cards directory that could not be read, with the reason.
struct RegistryUnreadable {
    directory: PathBuf,
    source: io::Error,
}

impl fmt::Display for RegistryUnreadable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.directory.display(), self.source)
    }
}

/// Reads and validates every card file of the cards directory, in path order.
fn read_registry(
    filesystem: &impl CardRegistryReader,
    cards_directory: &Path,
    network: &Handle,
) -> Result<Vec<RegistryCard>, RegistryUnreadable> {
    let card_files =
        card_files_in(filesystem, cards_directory).map_err(|source| RegistryUnreadable {
            directory: cards_directory.to_owned(),
            source,
        })?;
    let mut cards: Vec<RegistryCard> = card_files
        .into_iter()
        .map(|file| RegistryCard {
            validated: validate_card_file(filesystem, &file, network),
            file,
        })
        .collect();
    cards.sort_by(|first, second| first.file.cmp(&second.file));
    Ok(cards)
}

/// Reads a card file and judges its name, text and usability on the network.
fn validate_card_file(
    filesystem: &impl CardRegistryReader,
    file: &Path,
    network: &Handle,
) -> Result<ValidCard, CardProblem> {
    let name = card_name_of(file).map_err(CardProblem::NameRefused)?;
    let text = filesystem
        .read_text(file)
        .map_err(CardProblem::Unreadable)?;
    let card = Card::from_str(&text).map_err(CardProblem::Invalid)?;
    let usable = card
        .check_usable_on(network.as_str())
        .map_err(CardProblem::Unusable)?;
    Ok(ValidCard {
        name,
        public_key: usable.public_key,
    })
}

/// Fails naming each invalid card file, or the unreadable registry.
fn cards_verdict(registry: &Result<Vec<RegistryCard>, RegistryUnreadable>) -> Verdict {
    match registry {
        Ok(cards) => {
            let failures: Vec<String> = cards
                .iter()
                .filter_map(|card| {
                    card.validated
                        .as_ref()
                        .err()
                        .map(|problem| format!("{} is {problem}", card.file.display()))
                })
                .collect();
            Verdict::of_failures(format!("cards valid: {}", cards.len()), &failures)
        }
        Err(unreadable) => Verdict::Failed(unreadable.to_string()),
    }
}

/// Fails naming each sidecar that does not match its card, a sidecar held by a running session matching.
async fn sidecars_verdict(
    directories: &Directories,
    network: &Handle,
    clock: &dyn MonotonicTime,
    registry: &Result<Vec<RegistryCard>, RegistryUnreadable>,
) -> Verdict {
    let Ok(cards) = registry else {
        return Verdict::Failed(String::from("the card registry cannot be read"));
    };
    let valid_cards: Vec<&ValidCard> = cards
        .iter()
        .filter_map(|card| card.validated.as_ref().ok())
        .collect();
    let mut failures = Vec::new();
    for valid in &valid_cards {
        let sidecar = directories.card_sidecar_file(network, &valid.name);
        match claim(&sidecar, valid.public_key.as_bytes(), clock).await {
            Ok(_) | Err(SidecarError::CardHeld) => {}
            Err(problem) => failures.push(format!("{}: {problem}", sidecar.display())),
        }
    }
    Verdict::of_failures(
        format!("sidecars matching: {}", valid_cards.len()),
        &failures,
    )
}

/// Fails naming each known relay that does not answer within the relay deadline.
async fn known_relays_verdict(
    filesystem: &(impl FileTextReader + Sync),
    config_path: &Path,
    probe_relay: &RelayProbe,
    clock: &dyn MonotonicTime,
) -> Verdict {
    let relays = match known_relays(filesystem, config_path) {
        Ok(relays) => relays,
        Err(refusal) => return Verdict::Failed(refusal.to_string()),
    };
    let deadline = later_by(clock.now(), RELAY_ANSWER_DEADLINE);
    let answers = join_all(
        relays
            .iter()
            .map(|relay| before_deadline(clock, Some(deadline), probe_relay(relay.clone()))),
    )
    .await;
    let silent: Vec<String> = relays
        .iter()
        .zip(answers)
        .filter(|(_relay, answer)| !matches!(answer, Some(true)))
        .map(|(relay, _answer)| format!("{relay} does not answer"))
        .collect();
    Verdict::of_failures(format!("relays answering: {}", relays.len()), &silent)
}

/// The relays of the known hosts of the network configuration.
fn known_relays(
    filesystem: &impl FileTextReader,
    config_path: &Path,
) -> Result<BTreeSet<RelayUrl>, KnownRelaysUnreadable> {
    let config = NetworkConfig::from_read(config_path, filesystem.read_text(config_path))
        .map_err(KnownRelaysUnreadable::Configuration)?;
    let hosts = known_host_addresses(&config).map_err(KnownRelaysUnreadable::Host)?;
    Ok(hosts.into_iter().map(|host| host.relay).collect())
}

/// Why the known relays could not be read from the network configuration.
#[derive(Debug)]
enum KnownRelaysUnreadable {
    Configuration(ConfigError),
    Host(NodeError),
}

impl fmt::Display for KnownRelaysUnreadable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Configuration(source) => write!(formatter, "{source}"),
            Self::Host(source) => write!(formatter, "{source}"),
        }
    }
}

/// The doctor's verdict on its started observation: failed when it saw no peer or its topic failed.
async fn visible_peer_verdict(started: ObservationStart) -> Verdict {
    let counted = match started {
        Ok(observation) => observer::count_peers_seen(observation).await,
        Err(refusal) => Err(refusal),
    };
    match counted {
        Ok(0) => Verdict::Failed(String::from("the observer saw no peer")),
        Ok(peers) => Verdict::Passed(format!("peers seen by the observer: {peers}")),
        Err(refusal) => Verdict::Failed(refusal.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::future::Future;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use iroh::{EndpointAddr, SecretKey};
    use tokio::time::Instant;

    use super::*;
    use crate::cli::observer::ObserverEffects;
    use crate::cli::observer::tests::{
        LAGGED_TOPIC_MESSAGE, LaggedObservation, lagged_observation,
        outcome_after_the_topic_failure,
    };
    use crate::clock::{MonotonicTime, RuntimeClock};
    use crate::config::{Host, HostOrigin, NetworkConfig};
    use crate::crypto::{KEY_LEN, NetworkKeys, NetworkSecret};
    use crate::dirs::CardsDirectoryOverride;
    use crate::event::Event;
    use crate::handle::AnnouncedHandle;
    use crate::inbox::socket::{InboxSocket, ProcessTable};
    use crate::keys::render_public_key;
    use crate::net::direct::tests::ShiftedClock;
    use crate::net::endpoint::NodeEndpoint;
    use crate::node::{Identity, Network, Node, NodeEffects};
    use crate::sidecar::{SEED_BYTES, create_card};
    use crate::test_waits::{PROBE_NONCE, answered_within, secret_key, wall_clock_ms};
    use crate::wire::Nonce;

    const SPEC_FIELD_SEPARATOR: char = '\t';
    const PEERS_CHECK_NAME: &str = "peers";
    const FAILED_VERDICT_WORD: &str = "fail";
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
    const THIRD_CARD_NAME: &str = "kit";
    const THIRD_CARD_SEED: [u8; SEED_BYTES] = [93; SEED_BYTES];
    const INVALID_CARD_NAME: &str = "bad";
    const LOOSE_CONFIG_MODE: u32 = 0o644;
    const CARD_NAME: &str = "zed";
    const CARD_SEED: [u8; SEED_BYTES] = [90; SEED_BYTES];
    const OTHER_CARD_NAME: &str = "ned";
    const OTHER_CARD_SEED: [u8; SEED_BYTES] = [91; SEED_BYTES];
    const UNRELATED_SEED: [u8; SEED_BYTES] = [92; SEED_BYTES];

    struct EveryProcessRuns;

    impl ProcessTable for EveryProcessRuns {
        fn is_running(&self, _process_id: u32) -> io::Result<bool> {
            Ok(true)
        }
    }

    static LAB_SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

    struct Lab {
        root: PathBuf,
        directories: Arc<Directories>,
        member: Option<(Node, EndpointAddr)>,
        _slot: tokio::sync::SemaphorePermit<'static>,
    }

    fn network_keys() -> NetworkKeys {
        NetworkKeys::derive(&NetworkSecret::from_bytes(NETWORK_SECRET))
    }

    fn configured_host(seed: u8, relay: &str) -> Host {
        Host {
            id: crate::wire::PublicKey::from(secret_key(seed).public()),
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
            Vec::new(),
            |nonce: &mut [u8; KEY_LEN]| *nonce = [OBSERVER_SEED; KEY_LEN],
            |_ignored| {},
            crate::net::direct::tests::unrecorded_register(),
        )
        .await
        .unwrap()
    }

    impl Lab {
        async fn healthy(tag: &str) -> Self {
            Self::healthy_holding(Self::slot().await, tag).await
        }

        async fn slot() -> tokio::sync::SemaphorePermit<'static> {
            LAB_SLOT.acquire().await.unwrap()
        }

        async fn healthy_holding(slot: tokio::sync::SemaphorePermit<'static>, tag: &str) -> Self {
            Self::without_peers_holding(slot, tag).start_member().await
        }

        async fn without_peers(tag: &str) -> Self {
            Self::without_peers_holding(Self::slot().await, tag)
        }

        fn without_peers_holding(slot: tokio::sync::SemaphorePermit<'static>, tag: &str) -> Self {
            let root = crate::this_process_directory::fresh_directory_of_this_process_in(
                &std::env::temp_dir(),
                &format!("u28-{tag}"),
            )
            .unwrap();
            let base = root.clone();
            let environment = move |name: &str| match name {
                "XDG_CONFIG_HOME" => Some(base.join("c").into_os_string()),
                "XDG_DATA_HOME" => Some(base.join("d").into_os_string()),
                "XDG_RUNTIME_DIR" => Some(base.join("r").into_os_string()),
                _ => None::<OsString>,
            };
            let directories = Directories::establish(
                environment,
                &OperatingSystemFilesystem::of_this_process().unwrap(),
                CardsDirectoryOverride::Offered(None),
            )
            .unwrap();
            let lab = Self {
                root,
                directories: Arc::new(directories),
                member: None,
                _slot: slot,
            };
            lab.write_config();
            lab.write_card(CARD_NAME, CARD_SEED);
            lab.write_card(OTHER_CARD_NAME, OTHER_CARD_SEED);
            lab.write_card(THIRD_CARD_NAME, THIRD_CARD_SEED);
            lab
        }

        fn config_path(&self) -> PathBuf {
            self.directories
                .network_config_file(&NETWORK_NAME.parse().unwrap())
        }

        fn write_config(&self) {
            let path = self.config_path();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            network_config_with_three_hosts_on_two_relays()
                .rewrite(&path, wall_clock_ms() / 1000)
                .unwrap();
        }

        fn write_card(&self, name: &str, seed: [u8; SEED_BYTES]) {
            let cards = self
                .directories
                .cards_directory(&NETWORK_NAME.parse().unwrap());
            fs::create_dir_all(&cards).unwrap();
            create_card(
                &self
                    .directories
                    .card_file(&NETWORK_NAME.parse().unwrap(), &name.parse().unwrap()),
                &self
                    .directories
                    .card_sidecar_file(&NETWORK_NAME.parse().unwrap(), &name.parse().unwrap()),
                &name.parse().unwrap(),
                seed,
            )
            .unwrap();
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
                    public: MEMBER_PUBLIC.to_vec(),
                },
                Network::new(
                    NetworkConfig {
                        hosts: Vec::new(),
                        ..network_config_with_three_hosts_on_two_relays()
                    },
                    self.root.join("member-network.toml"),
                )
                .unwrap(),
                NodeEffects {
                    clock: Arc::new(wall_clock_ms),
                    monotonic: Arc::new(RuntimeClock),
                    fill_probe_nonce: Arc::new(|nonce: &mut Nonce| *nonce = PROBE_NONCE),
                    report: Arc::new(|_event: Event| {}),
                    inbox,
                    probe_relay: Arc::new(|_relay| Box::pin(async { true })),
                },
            )
            .await
            .unwrap();
            self.member = Some((node, address));
            self
        }

        fn effects(&self) -> (ObserverEffects, RelayProbe) {
            let member_addresses: Vec<EndpointAddr> = self
                .member
                .iter()
                .map(|(_node, address)| address.clone())
                .collect();
            let effects = ObserverEffects {
                clock: Arc::new(wall_clock_ms),
                monotonic: Arc::new(RuntimeClock),
                fill_seed: Arc::new(|seed| *seed = [OBSERVER_SEED; SEED_BYTES]),
                bind_endpoint: Box::new(move |key, gate_key, relays, monotonic| {
                    Box::pin(async move {
                        let endpoint = NodeEndpoint::bind(
                            key,
                            gate_key,
                            relays,
                            |nonce: &mut [u8; KEY_LEN]| *nonce = [OBSERVER_SEED; KEY_LEN],
                            |_ignored| {},
                            crate::net::direct::HeldConnections::new(
                                monotonic,
                                crate::net::direct::tests::dropping_transport(),
                            ),
                        )
                        .await?;
                        for address in member_addresses {
                            endpoint.replace_address(address);
                        }
                        Ok(endpoint)
                    })
                }),
                report: Arc::new(|_event: Event| {}),
                interrupted: Box::pin(std::future::pending()),
            };
            let probe_relay: RelayProbe = Arc::new(|_relay| Box::pin(async { true }));
            (effects, probe_relay)
        }

        async fn diagnose(&self) -> (ExitStatus, Vec<String>) {
            let (effects, probe_relay) = self.effects();
            self.diagnose_with(effects, probe_relay).await
        }

        async fn diagnose_with(
            &self,
            effects: ObserverEffects,
            probe_relay: RelayProbe,
        ) -> (ExitStatus, Vec<String>) {
            let mut output = Vec::new();
            let status = run(
                &DoctorArgs {
                    registry: RegistryArgs {
                        network: NETWORK_NAME.parse().unwrap(),
                        cards_directory: crate::cli::cards::CardsDirectoryArg::default(),
                    },
                },
                &self.directories,
                &OperatingSystemFilesystem::of_this_process().unwrap(),
                effects,
                probe_relay,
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

    #[tokio::test]
    async fn spec_3_13_doctor_reports_a_config_file_with_permissions_0644_as_failed_and_exits_3() {
        let lab = Lab::healthy("loose-config").await;
        fs::set_permissions(
            lab.config_path(),
            fs::Permissions::from_mode(LOOSE_CONFIG_MODE),
        )
        .unwrap();

        let (status, lines) = lab.diagnose().await;
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert!(
            line_of_check(&lines, "config").starts_with("config\tfail\t"),
            "{lines:?}"
        );
        assert!(line_of_check(&lines, "config").contains("0644"));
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
        assert_eq!(checks, ["config", "cards", "sidecars", "relays", "peers"]);
        for check in checks {
            assert_eq!(verdict_word_of_check(&lines, check), "pass", "{lines:?}");
        }
        assert_eq!(detail_of_check(&lines, "cards"), "cards valid: 3");
        assert_eq!(detail_of_check(&lines, "sidecars"), "sidecars matching: 3");
        assert_eq!(detail_of_check(&lines, "relays"), "relays answering: 2");
        assert_eq!(
            detail_of_check(&lines, "peers"),
            "peers seen by the observer: 1"
        );
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_the_cards_check_naming_the_invalid_card_file_and_exits_3() {
        let lab = Lab::healthy("invalid-card").await;
        let invalid_card = lab.directories.card_file(
            &NETWORK_NAME.parse().unwrap(),
            &INVALID_CARD_NAME.parse().unwrap(),
        );
        fs::write(&invalid_card, "handle: [unclosed").unwrap();

        let (status, lines) = lab.diagnose().await;
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "cards"), "fail");
        assert!(
            detail_of_check(&lines, "cards").contains(&format!("{INVALID_CARD_NAME}.yaml")),
            "{lines:?}"
        );
        assert_eq!(detail_of_check(&lines, "sidecars"), "sidecars matching: 3");
    }

    #[tokio::test]
    async fn spec_3_13_doctor_spells_out_a_control_character_of_a_card_file_name_as_every_line_does()
     {
        let lab = Lab::healthy("control-in-name").await;
        let cards = lab
            .directories
            .cards_directory(&NETWORK_NAME.parse().unwrap());
        fs::write(cards.join("bad\u{1}name.yaml"), "handle: [unclosed").unwrap();

        let (_status, lines) = lab.diagnose().await;
        drop(lab);

        assert!(
            detail_of_check(&lines, "cards").contains("bad\\u{1}name.yaml"),
            "{lines:?}"
        );
    }

    #[tokio::test]
    async fn spec_3_5_doctor_fails_the_cards_check_for_a_card_init_would_refuse_naming_both_files()
    {
        let lab = Lab::healthy("unusable-cards").await;
        let public_key = render_public_key(&secret_key(UNRELATED_SEED[0]).public());
        let cards = lab
            .directories
            .cards_directory(&NETWORK_NAME.parse().unwrap());
        fs::write(
            cards.join("long-handle.yaml"),
            format!("handle: abcdefghijklmnopqrstuvwxyzabcdef-2\npublic_key: {public_key}\n"),
        )
        .unwrap();
        fs::write(
            cards.join("other-network.yaml"),
            format!("handle: ada\npublic_key: {public_key}\nnetwork: acme\n"),
        )
        .unwrap();

        let (status, lines) = lab.diagnose().await;
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "cards"), "fail");
        let detail = detail_of_check(&lines, "cards");
        assert!(detail.contains("long-handle.yaml"), "{lines:?}");
        assert!(detail.contains("other-network.yaml"), "{lines:?}");
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_the_sidecars_check_when_a_sidecar_belongs_to_another_key_and_exits_3()
     {
        let lab = Lab::healthy("mismatched-sidecar").await;
        let sidecar = lab.directories.card_sidecar_file(
            &NETWORK_NAME.parse().unwrap(),
            &OTHER_CARD_NAME.parse().unwrap(),
        );
        fs::write(
            &sidecar,
            format!("{}\n", data_encoding::HEXLOWER.encode(&UNRELATED_SEED)),
        )
        .unwrap();

        let (status, lines) = lab.diagnose().await;
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "cards"), "pass");
        assert_eq!(verdict_word_of_check(&lines, "sidecars"), "fail");
        assert!(
            detail_of_check(&lines, "sidecars").contains(&format!("{OTHER_CARD_NAME}.key")),
            "{lines:?}"
        );
    }

    #[test]
    fn spec_864_doctor_fails_the_sidecars_check_for_a_sidecar_that_is_a_fifo_and_exits_3() {
        let fifo = crate::test_waits::FifoWithNoWriter::made("doctor");
        let fifo_path = fifo.path();

        let (status, lines) = crate::test_waits::ended_on_a_thread_within_once_begun(
            "end of a doctor run whose sidecar is a FIFO",
            crate::test_waits::FIFO_WORK_ENDS_WITHIN,
            &fifo,
            async move |bound| {
                let lab = Lab::healthy_holding(
                    crate::test_waits::begun_once_held(bound, Lab::slot()).await,
                    "fifo-sidecar",
                )
                .await;
                let sidecar = lab.directories.card_sidecar_file(
                    &NETWORK_NAME.parse().unwrap(),
                    &OTHER_CARD_NAME.parse().unwrap(),
                );
                fs::rename(&sidecar, lab.root.join("sidecar-set-aside")).unwrap();
                std::os::unix::fs::symlink(&fifo_path, &sidecar).unwrap();
                let diagnosed = lab.diagnose().await;
                drop(lab);
                diagnosed
            },
        );

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "sidecars"), "fail");
        assert!(
            detail_of_check(&lines, "sidecars").contains("is not a regular file"),
            "{lines:?}"
        );
    }

    #[tokio::test]
    async fn spec_3_13_doctor_counts_a_sidecar_held_by_a_running_session_as_matching() {
        let lab = Lab::healthy("held-sidecar").await;
        let sidecar = lab
            .directories
            .card_sidecar_file(&NETWORK_NAME.parse().unwrap(), &CARD_NAME.parse().unwrap());
        let public_key = SecretKey::from_bytes(&CARD_SEED).public();
        let _session = claim(&sidecar, public_key.as_bytes(), &RuntimeClock)
            .await
            .unwrap();
        let (mut effects, probe_relay) = lab.effects();
        let clock = Arc::new(ClockNotingReadingsAndDeadlines::default());
        effects.monotonic = clock.clone();

        let ((status, lines), ()) = tokio::join!(
            lab.diagnose_with(effects, probe_relay),
            clock.moved_through_the_claim_pauses()
        );
        drop(lab);

        assert_eq!(status, ExitStatus::Success);
        assert_eq!(detail_of_check(&lines, "sidecars"), "sidecars matching: 3");
    }

    /// The deadline the doctor gives each relay's answer as built, which spec:450 leaves to the implementer.
    const BUILT_RELAY_ANSWER_DEADLINE: Duration = Duration::from_secs(5);
    /// The longest a test waits for the doctor to ask its clock to wake it at the relay deadline.
    const RELAY_DEADLINE_ASKED_WITHIN: Duration = Duration::from_secs(10);
    /// The pause the card claim takes between two tries of the card's lock as built, which spec:450 leaves to the implementer.
    const BUILT_LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(10);
    /// How many pauses the card claim takes in its lock retry window as built.
    const BUILT_PAUSES_IN_THE_LOCK_RETRY_WINDOW: u32 = 20;

    /// The runtime's clock shifted by however far the test has moved it, noting every reading and every deadline a waiter asked it to wake that waiter at.
    #[derive(Default)]
    struct ClockNotingReadingsAndDeadlines {
        shifted: ShiftedClock,
        readings: Mutex<Vec<Instant>>,
        asked_deadlines: tokio::sync::watch::Sender<BTreeSet<Instant>>,
    }

    impl MonotonicTime for ClockNotingReadingsAndDeadlines {
        fn now(&self) -> Instant {
            let reading = self.shifted.now();
            self.readings.lock().unwrap().push(reading);
            reading
        }

        fn reached(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            self.asked_deadlines.send_modify(|asked| {
                asked.insert(deadline);
            });
            self.shifted.reached(deadline)
        }
    }

    impl ClockNotingReadingsAndDeadlines {
        /// Waits until waiters have asked the clock the given number of times to wake them at a deadline exactly the span past a reading the clock gave, failing by the waiter's name when they have not within the wait.
        async fn asked_to_wake_a_span_past_a_reading(
            &self,
            waiter: &str,
            span: Duration,
            times: usize,
        ) {
            let mut asked_deadlines = self.asked_deadlines.subscribe();
            answered_within(
                RELAY_DEADLINE_ASKED_WITHIN,
                &format!(
                    "wake asked of the clock {times} times for {waiter} a span of {span:?} past a reading"
                ),
                asked_deadlines.wait_for(|asked| {
                    let readings = self.readings.lock().unwrap();
                    asked
                        .iter()
                        .filter(|deadline| {
                            readings
                                .iter()
                                .any(|reading| reading.checked_add(span) == Some(**deadline))
                        })
                        .count()
                        >= times
                }),
            )
            .await
            .expect("the clock holds the sender of its asked deadlines");
        }

        /// Moves every later reading forward by the span, waking each waiter whose deadline it then reads.
        fn move_forward(&self, by: Duration) {
            self.shifted.move_forward(by);
        }

        /// Moves the clock by one pause each time a claim has asked it to wake it a pause past a reading, through every pause of the lock retry window.
        async fn moved_through_the_claim_pauses(&self) {
            for pause in 1..=BUILT_PAUSES_IN_THE_LOCK_RETRY_WINDOW {
                self.asked_to_wake_a_span_past_a_reading(
                    "the claim's pause between lock tries",
                    BUILT_LOCK_RETRY_INTERVAL,
                    usize::try_from(pause).unwrap(),
                )
                .await;
                self.move_forward(BUILT_LOCK_RETRY_INTERVAL);
            }
        }
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_the_relays_check_naming_a_relay_that_does_not_answer_and_exits_3()
     {
        let lab = Lab::healthy("silent-relay").await;
        let (mut effects, _) = lab.effects();
        let clock = Arc::new(ClockNotingReadingsAndDeadlines::default());
        effects.monotonic = clock.clone();
        let observer_started = Arc::new(AtomicBool::new(false));
        let observer_start_noted = Arc::clone(&observer_started);
        let bind_endpoint = effects.bind_endpoint;
        effects.bind_endpoint = Box::new(move |key, gate_key, relays, monotonic| {
            observer_start_noted.store(true, Ordering::SeqCst);
            bind_endpoint(key, gate_key, relays, monotonic)
        });
        let silent_probe: RelayProbe = Arc::new(|relay| {
            Box::pin(async move {
                if relay.to_string() == SECOND_RELAY {
                    std::future::pending::<()>().await;
                }
                true
            })
        });

        let ((status, lines), ()) = tokio::join!(lab.diagnose_with(effects, silent_probe), async {
            clock
                .asked_to_wake_a_span_past_a_reading(
                    "the doctor's relay answers",
                    BUILT_RELAY_ANSWER_DEADLINE,
                    1,
                )
                .await;
            assert!(
                !observer_started.load(Ordering::SeqCst),
                "the doctor ended its relays check before the clock it was handed read the relay deadline"
            );
            clock.move_forward(BUILT_RELAY_ANSWER_DEADLINE);
        });
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "relays"), "fail");
        assert!(detail_of_check(&lines, "relays").contains(SECOND_RELAY));
        assert!(!detail_of_check(&lines, "relays").contains(LIVE_RELAY));
        assert_eq!(verdict_word_of_check(&lines, "peers"), "pass");
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_the_peers_check_when_the_observer_sees_no_peer_and_exits_3() {
        let lab = Lab::without_peers("no-peer").await;

        let (status, lines) = lab.diagnose().await;
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "peers"), "fail");
        assert_eq!(verdict_word_of_check(&lines, "config"), "pass");
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_the_config_check_for_a_network_without_a_configuration_file() {
        let lab = Lab::without_peers("no-config").await;
        fs::remove_file(lab.config_path()).unwrap();

        let (status, lines) = lab.diagnose().await;
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "config"), "fail");
        assert_eq!(verdict_word_of_check(&lines, "relays"), "fail");
        assert_eq!(verdict_word_of_check(&lines, "peers"), "fail");
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_the_peers_check_with_the_topic_failure_and_exits_3_when_the_observers_topic_lagged()
     {
        let LaggedObservation {
            observation,
            router,
            keepers,
        } = lagged_observation("lagged-doctor").await;
        let mut output = Vec::new();

        let status = outcome_after_the_topic_failure(
            &router,
            "doctor",
            finish_with_visible_peer_check(Report::new(&mut output), Ok(observation)),
        )
        .await
        .unwrap();
        drop(keepers);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(
            String::from_utf8(output).unwrap(),
            format!(
                "{PEERS_CHECK_NAME}{SPEC_FIELD_SEPARATOR}{FAILED_VERDICT_WORD}{SPEC_FIELD_SEPARATOR}{LAGGED_TOPIC_MESSAGE}\n"
            )
        );
    }
}
