use std::fmt;
use std::future::Future;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use clap::Subcommand;
use data_encoding::HEXLOWER;
use iroh::SecretKey;
use iroh::endpoint::Connection;
use iroh_gossip::Gossip;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinError;
use tokio::time::Instant;

use crate::card::PublicMapping;
use crate::cli::cards::{
    CardFailure, CardRegistryReader, CardsDirectoryArg, SeedSource, create_card_in_registry,
    judge_card_text, key_file_refusal,
};
use crate::cli::debug::DebugArgs;
use crate::cli::keeper::{
    NetworkFrom, NetworkHandedOver, WHICH_NETWORK_WITH_A_KEEPER, network_described,
    network_handed_over,
};
use crate::cli::lines::tab_separated_line;
use crate::cli::network::{
    HandedInvitation, NetworkAsked, NetworkFilesystem, NetworkToServe, NetworkToServeError,
    ServingCommand, network_to_send_on_help, network_to_serve, network_to_serve_help,
};
use crate::cli::placement::{placement_of, registry_reader_at};
use crate::clock::{MonotonicClock, deadline_reached};
use crate::config::ConfigError;
use crate::crypto::GateKey;
use crate::dirs::{CardsDirectoryOverride, Directories, FileTextReader, OperatingSystemFilesystem};
use crate::errors::{DoctorCommand, ErrorCode};
use crate::event::{Event, ExitStatus, RunRecord, TransportEvent};
use crate::handle::{Handle, LocalHandle};
use crate::inbox::socket::{InboxSocket, InboxSocketError};
use crate::keeper::{Keeper, KeeperRefusal, KeptMember};
use crate::net::direct::{AckRefusal, ClientTimeouts, DirectClient, DirectHost};
use crate::net::endpoint::{
    BoundEndpoint, EndpointBinding, NodeEndpoint, RouterShutdownFailure, SnapshotMoment,
    StartedRouter,
};
use crate::net::gossip::{GossipError, GossipEvent, NetworkTopic};
use crate::net::placement::{ChosenPlacement, EndpointNotBound, EndpointPlacement};
use crate::net::relay_check::RelayCheck;
use crate::node::{
    Clock, DEPARTURE_WAIT, Delivery, DirectAnswer, DirectRequest, DirectRequester, GossipNeighbors,
    Identity, KnownHostAddress, MembersHere, Network, Node, NodeEffects, NodeError, PeerRows,
    ProbeNonceSource, ReadRegistryKeys, RegistryMeeting, RegistryRead, RoundNews, Session,
    broadcast_recorded, known_host_addresses, news_of_the_round, next_recorded_gossip_event,
    observer_wait_over_at, presence_request, record_counters, replace_lookup_entry,
    seed_lookup_with_known_hosts, send_in_background, serve, snapshot_due_after,
    taken_without_a_row_record,
};
use crate::payload::{DescribedPayload, OpenedPayload, ZERO_MAC};
use crate::peers::{Effect, Peer, WordsTaken};
use crate::program::{Program, ToldByAProgram};
use crate::received_files::ReceivedFiles;
use crate::refused_join::NameInUse;
use crate::session_keys::{
    KeyLockNotMade, KeyLockRefused, KeyLocks, KeySource, MemberKey, TakenKey,
};
use crate::session_start::{MemberKeySource, SessionNetwork};
use crate::sidecar::{SEED_BYTES, SidecarError, claim};
use crate::wire::{self, Introduce, IntroduceAck, Message, Version, message_id_text};

/// The name the command line parses the tail command by and its trace writes.
pub const TAIL_COMMAND: &str = "tail";
/// The name the command line parses the test-send command by and its trace writes.
pub const TEST_SEND_COMMAND: &str = ServingCommand::TestSend.name();
const NETWORK_TO_TAIL_HELP: &str = "The network whose gossip to print";
const OBSERVER_PUBLIC: &[u8] = b"{}";
const OPERATOR_CARD: &str = "operator";
const DELIVERED_KIND: &str = "delivered";
const NO_PUBLIC_FIELDS: &str = "-";
const PRESENCE_KIND: &str = "presence";
const DEPARTURE_KIND: &str = "departure";
const UNREACHABLE_KIND: &str = "unreachable";
const INFRASTRUCTURE_KIND: &str = "infrastructure";
const PRESENCE_REQUEST_KIND: &str = "presence-request";

type BindEndpoint = Box<
    dyn FnOnce(
            SecretKey,
            GateKey,
            Vec<iroh::RelayUrl>,
            MonotonicClock,
            EndpointPlacement,
        ) -> EndpointBinding
        + Send,
>;
type ReadKeysOfNetwork = Arc<dyn Fn(&Handle) -> RegistryRead + Send + Sync>;
type StartInbox = Box<dyn FnOnce() -> Result<Arc<InboxSocket>, InboxSocketError> + Send>;
type Interrupted = Pin<Box<dyn Future<Output = ()> + Send>>;

/// What SIGINT does while a runtime runs an observer command or the doctor, each command naming its own.
#[derive(Debug, Clone, Copy)]
pub enum Interruption {
    /// The command listens for SIGINT and ends its own run when it arrives.
    EndsTheCommand,
    /// SIGINT keeps its default and ends the process, for a command that never waits for it.
    EndsTheProcess,
}

/// The commands that join a network apart from its members: two as an observer without a card, one as the reserved operator card.
#[derive(Debug, Clone, Subcommand)]
pub enum ObserverCommand {
    #[command(name = ServingCommand::ShowPeers.name(), about = show_peers_about(), mut_args(network_described(&network_to_serve_help(ServingCommand::ShowPeers))))]
    ShowPeers {
        #[command(flatten)]
        network: NetworkFrom<Option<Handle>>,
        #[command(flatten)]
        cards_directory: CardsDirectoryArg,
        #[command(flatten)]
        debug: DebugArgs,
    },
    #[command(name = TAIL_COMMAND, about = tail_about(), mut_args(network_described(NETWORK_TO_TAIL_HELP)))]
    Tail {
        #[command(flatten)]
        network: NetworkFrom<Handle>,
        #[command(flatten)]
        cards_directory: CardsDirectoryArg,
        #[command(flatten)]
        debug: DebugArgs,
    },
    #[command(name = TEST_SEND_COMMAND, about = test_send_about(), mut_args(network_described(&network_to_send_on_help())))]
    TestSend {
        #[command(flatten)]
        network: NetworkFrom<Handle>,
        /// The name of the member to send to
        #[arg(value_name = "NAME")]
        handle: LocalHandle,
        /// The text of the message
        body: String,
        #[command(flatten)]
        cards_directory: CardsDirectoryArg,
        #[command(flatten)]
        debug: DebugArgs,
    },
}

/// What the help says of `show-peers`.
fn show_peers_about() -> String {
    format!(
        "List who is in the network: a line each with name, status, whether messages appear by themselves, and what the member says of itself, its description among it, as JSON. Takes a few seconds, prints nothing when nobody was seen, and refuses a network that has no file here and no invitation; {WHICH_NETWORK_WITH_A_KEEPER}"
    )
}

/// What the help says of `tail`.
fn tail_about() -> String {
    format!(
        "Join the network without a card and print each gossip payload as it arrives until interrupted, refusing a network without a configuration file; {WHICH_NETWORK_WITH_A_KEEPER}"
    )
}

/// What the help says of `test-send`.
fn test_send_about() -> String {
    format!(
        "Send one test message to a member, from the card `{OPERATOR_CARD}`, which is made when missing, here or by the keeper, and print a line with the message's id once it is delivered. Refuses a card `{OPERATOR_CARD}` that another process holds, and a network that has no file here and no invitation; {WHICH_NETWORK_WITH_A_KEEPER}"
    )
}

impl ObserverCommand {
    /// The name the command line parses this command by.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::ShowPeers { .. } => ServingCommand::ShowPeers.name(),
            Self::Tail { .. } => TAIL_COMMAND,
            Self::TestSend { .. } => TEST_SEND_COMMAND,
        }
    }

    /// The keeper the command was told of, none where it works on the files of this machine.
    #[must_use]
    pub const fn keeper(&self) -> Option<&Keeper> {
        match self {
            Self::ShowPeers { network, .. } => network.keeper(),
            Self::Tail { network, .. } | Self::TestSend { network, .. } => network.keeper(),
        }
    }

    /// How the command takes SIGINT: show peers and tail end their observation, test send leaves SIGINT to end the process.
    #[must_use]
    pub const fn interruption(&self) -> Interruption {
        match self {
            Self::ShowPeers { .. } | Self::Tail { .. } => Interruption::EndsTheCommand,
            Self::TestSend { .. } => Interruption::EndsTheProcess,
        }
    }

    /// The cards directory override of the command, since each reads the cards of a network without a host.
    #[must_use]
    pub fn cards_directory_override(&self) -> CardsDirectoryOverride {
        match self {
            Self::ShowPeers {
                cards_directory, ..
            }
            | Self::Tail {
                cards_directory, ..
            }
            | Self::TestSend {
                cards_directory, ..
            } => CardsDirectoryOverride::Offered(cards_directory.cards_dir.clone()),
        }
    }

    /// The `--debug` and `--no-debug` pair the command was given.
    #[must_use]
    pub const fn debug(&self) -> &DebugArgs {
        match self {
            Self::ShowPeers { debug, .. }
            | Self::Tail { debug, .. }
            | Self::TestSend { debug, .. } => debug,
        }
    }
}

/// The side effects every observer command runs on, initialized by the composition root.
pub struct ObserverEffects {
    pub clock: Clock,
    pub monotonic: MonotonicClock,
    pub fill_seed: SeedSource,
    pub bind_endpoint: BindEndpoint,
    /// Reads the keys of this machine's cards of a network, which a node of a network without a host dials.
    pub read_registry_keys: ReadKeysOfNetwork,
    pub report: RunRecord,
    pub interrupted: Interrupted,
    /// What the network's file is locked, read and written over with as a node that announces itself keeps the hosts it learns.
    pub network_files: OperatingSystemFilesystem,
}

/// The side effects only a node that announces itself needs; `test-send` alone reads the nonce source, the locks of the keys, the inbox start and where a file that arrives is put, and the doctor reads the relay probe.
pub struct OperatorEffects {
    pub key_locks: KeyLocks,
    pub fill_probe_nonce: ProbeNonceSource,
    pub probe_relay: RelayCheck,
    pub start_inbox: StartInbox,
    pub received_files: ReceivedFiles,
}

/// Why an observer command failed, printed as its message alone.
#[derive(Debug)]
enum Failure {
    NetworkToServe(NetworkToServeError),
    Config(ConfigError),
    Node(NodeError),
    Bind(EndpointNotBound),
    Topic(GossipError),
    Inbox(InboxSocketError),
    Io {
        path: PathBuf,
        source: io::Error,
    },
    KeyFile {
        path: PathBuf,
        refusal: String,
    },
    Card(CardFailure),
    CardNotMade(String),
    KeyLockNotMade(KeyLockNotMade),
    Session(ErrorCode),
    OperatorAtTheKeeper(OperatorRefused),
    NoPresentMember {
        listing_command: String,
    },
    NotDelivered(ErrorCode),
    TopicClosed,
    RouterShutdown(JoinError),
    Output(io::Error),
    PayloadRender {
        kind: &'static str,
        source: serde_json::Error,
    },
}

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NetworkToServe(source) => source.tell(Program::Estafette, formatter),
            Self::Config(source) => source.tell(Program::Estafette, formatter),
            Self::Node(source) => write!(formatter, "{source}"),
            Self::Bind(source) => write!(formatter, "cannot bind an endpoint: {source}"),
            Self::Topic(source) => write!(formatter, "the gossip topic failed: {source}"),
            Self::Inbox(source) => write!(formatter, "{source}"),
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::KeyFile { path, refusal } => write!(formatter, "{}: {refusal}", path.display()),
            Self::Card(source) => source.tell(Program::Estafette, formatter),
            Self::CardNotMade(refusal) => formatter.write_str(refusal),
            Self::KeyLockNotMade(source) => write!(formatter, "{source}"),
            Self::Session(code) => write!(formatter, "the session did not take the node: {code}"),
            Self::TopicClosed => formatter.write_str("the gossip topic closed"),
            Self::RouterShutdown(source) => {
                write!(
                    formatter,
                    "the listeners did not shut down cleanly: {source}"
                )
            }
            Self::OperatorAtTheKeeper(refused) => write!(formatter, "{refused}"),
            Self::NoPresentMember { listing_command } => write!(
                formatter,
                "the message was not delivered: No present member has that name, so nothing was sent. `{listing_command}` lists who is in the network now."
            ),
            Self::NotDelivered(code) => write!(formatter, "delivery was not confirmed: {code}"),
            Self::Output(source) => write!(formatter, "cannot write the result: {source}"),
            Self::PayloadRender { kind, source } => {
                write!(formatter, "cannot print a {kind} payload: {source}")
            }
        }
    }
}

/// An observer command that could not run, stated for whoever ran it.
#[derive(Debug)]
pub struct ObserverCommandError(Failure);

impl fmt::Display for ObserverCommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for ObserverCommandError {}

impl ObserverCommandError {
    /// How a process ends that this stops.
    #[must_use]
    pub const fn exit_status(&self) -> ExitStatus {
        match &self.0 {
            Failure::NetworkToServe(source) => source.exit_status(),
            Failure::Config(_)
            | Failure::Node(_)
            | Failure::Bind(_)
            | Failure::Topic(_)
            | Failure::Inbox(_)
            | Failure::Io { .. }
            | Failure::KeyFile { .. }
            | Failure::Card(_)
            | Failure::CardNotMade(_)
            | Failure::KeyLockNotMade(_)
            | Failure::Session(_)
            | Failure::OperatorAtTheKeeper(_)
            | Failure::NoPresentMember { .. }
            | Failure::NotDelivered(_)
            | Failure::TopicClosed
            | Failure::RouterShutdown(_)
            | Failure::Output(_)
            | Failure::PayloadRender { .. } => ExitStatus::Failure,
        }
    }
}

/// Runs one observer command that joins a network as a node, writing the result to `stdout`, `tail` taking the invitation handed over beside a keeper alone.
///
/// # Errors
///
/// Returns [`ObserverCommandError`] naming what the operator must change.
pub async fn run(
    command: &ObserverCommand,
    directories: &Directories,
    filesystem: &(impl NetworkFilesystem + CardRegistryReader + Sync),
    handed: Option<HandedInvitation>,
    effects: ObserverEffects,
    operator_effects: OperatorEffects,
    stdout: &mut (impl Write + Send),
) -> Result<(), ObserverCommandError> {
    run_command(
        command,
        directories,
        filesystem,
        handed,
        effects,
        operator_effects,
        stdout,
    )
    .await
    .map_err(ObserverCommandError)
}

/// Runs the command, naming each failure by its own variant.
async fn run_command(
    command: &ObserverCommand,
    directories: &Directories,
    filesystem: &(impl NetworkFilesystem + CardRegistryReader + Sync),
    handed: Option<HandedInvitation>,
    effects: ObserverEffects,
    operator_effects: OperatorEffects,
    stdout: &mut (impl Write + Send),
) -> Result<(), Failure> {
    let here = FilesHere {
        directories,
        filesystem,
        read_registry_keys: &effects.read_registry_keys,
        monotonic: &effects.monotonic,
        fill_seed: &effects.fill_seed,
        report: &effects.report,
    };
    match command {
        ObserverCommand::ShowPeers { network, .. } => {
            let setup = network_setup(network, handed, &here, |named, handed| {
                here.served_network(NetworkAsked {
                    command: ServingCommand::ShowPeers,
                    named: named.clone(),
                    handed,
                })
            })
            .await?;
            print_peers_of(join_as_observer(setup, effects).await?, stdout).await
        }
        ObserverCommand::Tail { network, .. } => {
            let setup = network_setup(network, handed, &here, |named, _untaken| {
                Ok(NetworkToServe::configured_here(named.clone()))
            })
            .await?;
            join_as_observer(setup, effects).await?.tail(stdout).await
        }
        ObserverCommand::TestSend {
            network,
            handle,
            body,
            ..
        } => {
            let setup = network_setup(network, handed, &here, |named, handed| {
                here.served_network(NetworkAsked {
                    command: ServingCommand::TestSend,
                    named: Some(named.clone()),
                    handed,
                })
            })
            .await?;
            let operator = claimed_operator(network, &here, &operator_effects.key_locks).await?;
            let delivery =
                send_as_operator(setup, operator, handle, body, (effects, operator_effects))
                    .await?;
            write_line(stdout, &delivery_line(&delivery))
        }
    }
}

/// The files of this machine, by which a command finds a network and its members without a keeper, with the effects it does so by.
struct FilesHere<'run, Filesystem> {
    directories: &'run Directories,
    filesystem: &'run Filesystem,
    read_registry_keys: &'run ReadKeysOfNetwork,
    monotonic: &'run MonotonicClock,
    fill_seed: &'run SeedSource,
    report: &'run RunRecord,
}

impl<Filesystem: NetworkFilesystem + CardRegistryReader> FilesHere<'_, Filesystem> {
    /// The network a command serves, made here where it is a new one.
    fn served_network(&self, asked: NetworkAsked) -> Result<NetworkToServe, Failure> {
        network_to_serve(asked, self.directories, self.filesystem, &**self.report)
            .and_then(|settled| {
                settled.made_where_new(
                    self.directories,
                    self.filesystem,
                    |seed| (self.fill_seed)(seed),
                    &**self.report,
                )
            })
            .map_err(Failure::NetworkToServe)
    }
}

/// The setup of the network of a command: the one handed over where the command names a keeper, else the one that it settles on from the files of this machine by the name it was given.
async fn network_setup<Named: Sync>(
    network: &NetworkFrom<Named>,
    handed: Option<HandedInvitation>,
    here: &FilesHere<'_, impl FileTextReader + Sync>,
    settled_here: impl FnOnce(&Named, Option<HandedInvitation>) -> Result<NetworkToServe, Failure>
    + Send,
) -> Result<NetworkSetup, Failure> {
    match network {
        NetworkFrom::AKeeper(keeper) => {
            let network = network_handed_over(handed, keeper, &**here.monotonic, here.report)
                .await
                .map_err(|refused| Failure::NetworkToServe(refused.into()))?;
            network.record_hosts_not_moved(&**here.report);
            handed_network_setup(network, keeper, here.monotonic)
        }
        NetworkFrom::FilesHere(named) => served_network_setup(
            here.directories,
            here.filesystem,
            &settled_here(named, handed)?,
            here.read_registry_keys,
        ),
    }
}

/// The member `operator` for as long as the value lives, of the keeper where the command names one, else of the cards of this machine.
async fn claimed_operator(
    network: &NetworkFrom<Handle>,
    here: &FilesHere<'_, impl NetworkFilesystem + Sync>,
    key_locks: &KeyLocks,
) -> Result<OperatorCard, Failure> {
    match network {
        NetworkFrom::AKeeper(keeper) => {
            operator_of_a_keeper(keeper, here.monotonic, key_locks, here.report).await
        }
        NetworkFrom::FilesHere(named) => {
            claim_operator_card(
                here.directories,
                here.filesystem,
                here.monotonic,
                key_locks,
                named,
                here.fill_seed,
            )
            .await
        }
    }
}

/// What starting an observation gave: the observation, or what the operator must change.
pub(crate) type ObservationStart = Result<Observation, ObserverCommandError>;

/// Waits out the observer wait of a started observation and prints a line for each peer it holds, none when its topic failed.
async fn print_peers_of(observation: Observation, stdout: &mut impl Write) -> Result<(), Failure> {
    let peers = observation.collect_peers().await?;
    for peer in &peers {
        write_line(stdout, &peer_line(peer))?;
    }
    Ok(())
}

/// Starts the observation the doctor counts peers on, its loop not yet running, on the network served from the files of this machine.
pub(crate) async fn join_as_the_doctors_observer(
    directories: &Directories,
    served: &NetworkToServe,
    effects: ObserverEffects,
    filesystem: &(impl FileTextReader + Sync),
) -> ObservationStart {
    let setup = served_network_setup(directories, filesystem, served, &effects.read_registry_keys)
        .map_err(ObserverCommandError)?;
    join_as_observer(setup, effects)
        .await
        .map_err(ObserverCommandError)
}

/// Starts the observation the doctor counts peers on, its loop not yet running, on the network handed to a command that names the keeper.
pub(crate) async fn join_a_network_handed_over_as_the_doctors_observer(
    network: NetworkHandedOver,
    keeper: &Keeper,
    effects: ObserverEffects,
) -> ObservationStart {
    let setup =
        handed_network_setup(network, keeper, &effects.monotonic).map_err(ObserverCommandError)?;
    join_as_observer(setup, effects)
        .await
        .map_err(ObserverCommandError)
}

/// Waits out the observer wait of a started observation and counts the peers it sees.
pub(crate) async fn count_peers_seen(
    observation: Observation,
) -> Result<usize, ObserverCommandError> {
    observation
        .collect_peers()
        .await
        .map(|peers| peers.len())
        .map_err(ObserverCommandError)
}

/// The reserved member `operator` as claimed: its name, its key taken from every other process and its public mapping.
struct OperatorCard {
    name: Handle,
    key: TakenKey,
    public: PublicMapping,
}

/// Why a keeper gave no key of the member `operator`.
#[derive(Debug)]
enum OperatorRefused {
    /// It has the member or could not look for it.
    AsAKeptOne(KeeperRefusal),
    /// It has no such member that can be used and makes none, each told in a sentence of its own.
    AsAKeptOneAndAsANewOne { kept: String, new: KeeperRefusal },
    /// Another process of this machine lives by the key that it gave.
    HeldHere,
}

impl fmt::Display for OperatorRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AsAKeptOne(refusal) => write!(formatter, "{refusal}"),
            Self::AsAKeptOneAndAsANewOne { kept, new } => write!(formatter, "{kept} {new}"),
            Self::HeldHere => NameInUse::Here(KeySource::NotHanded).fmt(formatter),
        }
    }
}

/// The member `operator` of the keeper, made there when missing, its key held by a run of the keeper for as long as the value lives.
async fn operator_of_a_keeper(
    keeper: &Keeper,
    clock: &MonotonicClock,
    key_locks: &KeyLocks,
    report: &RunRecord,
) -> Result<OperatorCard, Failure> {
    let name = operator_name(Path::new(OPERATOR_CARD))?;
    let held = match keeper
        .hold_key(KeptMember::Standing, &name, clock, report)
        .await
    {
        Err(KeeperRefusal::Refused(kept)) => keeper
            .hold_key(KeptMember::New, &name, clock, report)
            .await
            .map_err(|new| OperatorRefused::AsAKeptOneAndAsANewOne { kept, new }),
        Err(refusal @ (KeeperRefusal::Held(_) | KeeperRefusal::Failed(_))) => {
            Err(OperatorRefused::AsAKeptOne(refusal))
        }
        Ok(held) => Ok(held),
    }
    .map_err(Failure::OperatorAtTheKeeper)?;
    let key = key_locks
        .take(MemberKey::AtAKeeper(held), clock)
        .await
        .map_err(|refused| match refused {
            KeyLockRefused::HeldByAnother => {
                Failure::OperatorAtTheKeeper(OperatorRefused::HeldHere)
            }
            KeyLockRefused::NotMade(failure) => Failure::KeyLockNotMade(failure),
        })?;
    Ok(OperatorCard {
        name,
        key,
        public: PublicMapping::default(),
    })
}

/// Joins the network as the operator card, sends the body once and releases the card.
async fn send_as_operator(
    setup: NetworkSetup,
    operator: OperatorCard,
    to: &LocalHandle,
    body: &str,
    (effects, operator_effects): (ObserverEffects, OperatorEffects),
) -> Result<Delivery, Failure> {
    let ObserverEffects {
        clock,
        monotonic,
        bind_endpoint,
        report,
        network_files,
        ..
    } = effects;
    let OperatorEffects {
        fill_probe_nonce,
        probe_relay,
        start_inbox,
        received_files,
        ..
    } = operator_effects;
    let card_key = operator.key.secret_key().clone();
    let endpoint = bind_for_network(bind_endpoint, &setup, card_key.clone(), &monotonic).await?;
    let inbox = start_inbox().map_err(Failure::Inbox)?;
    let node = Node::start(
        endpoint,
        Identity {
            card_key,
            requested_handle: operator.name.clone().into(),
            public: operator.public,
        },
        setup.network,
        MembersHere {
            read_registry_keys: setup.read_registry_keys,
            keeper: None,
        },
        NodeEffects {
            clock,
            monotonic: Arc::clone(&monotonic),
            fill_probe_nonce,
            report: Arc::clone(&report),
            inbox,
            received_files,
            probe_relay,
            doctor: setup.doctor,
            network_files,
        },
    )
    .await
    .map_err(Failure::Node)?;
    let session = Session::new(Arc::clone(&report), monotonic);
    let node = session
        .claim(operator.name, node, operator.key)
        .map_err(Failure::Session)?;
    let delivery = node.send(to.as_str(), body).await;
    release_card(&session).await;
    delivery.map_err(|undelivered| {
        if *undelivered.code() == ErrorCode::NameUnknown {
            Failure::NoPresentMember {
                listing_command: setup.listing_command,
            }
        } else {
            Failure::NotDelivered(undelivered.into())
        }
    })
}

/// Claims the reserved operator card from the registry, creating it first when absent.
async fn claim_operator_card(
    directories: &Directories,
    filesystem: &(impl NetworkFilesystem + Sync),
    clock: &MonotonicClock,
    key_locks: &KeyLocks,
    network: &Handle,
    fill_seed: &SeedSource,
) -> Result<OperatorCard, Failure> {
    let name = operator_name(&directories.cards_directory(network))?;
    let card_file = directories.card_file(network, &name);
    let sidecar_file = directories.card_sidecar_file(network, &name);
    let unreadable = |source: io::Error| Failure::Io {
        path: card_file.clone(),
        source,
    };
    let card_is_seen_to_stand = filesystem
        .path_exists(&card_file)
        .is_ok_and(|stands| stands);
    if !card_is_seen_to_stand {
        create_card_in_registry(directories, filesystem, network, &name, |seed| {
            fill_seed(seed);
        })
        .map_err(|failure| {
            Failure::CardNotMade(failure.with_its_act(Program::Estafette, directories, filesystem))
        })?;
    }
    let text = filesystem.read_text(&card_file).map_err(unreadable)?;
    let (card, public_key) = judge_card_text(&text, &card_file, network).map_err(Failure::Card)?;
    let key_file_refused = |problem: SidecarError| Failure::KeyFile {
        refusal: key_file_refusal(Program::Estafette, &problem, directories, network, &name),
        path: sidecar_file.clone(),
    };
    let key_file = claim(&sidecar_file, public_key.as_bytes(), &**clock)
        .await
        .map_err(key_file_refused)?;
    let key = key_locks
        .take(MemberKey::OfACard(key_file), clock)
        .await
        .map_err(|refused| match refused {
            KeyLockRefused::HeldByAnother => key_file_refused(SidecarError::CardHeld),
            KeyLockRefused::NotMade(failure) => Failure::KeyLockNotMade(failure),
        })?;
    Ok(OperatorCard {
        name,
        key,
        public: card.into_public(),
    })
}

/// Returns the operator card's name as a handle, refusing it for the path when it is no handle.
fn operator_name(path: &Path) -> Result<Handle, Failure> {
    OPERATOR_CARD.parse::<Handle>().map_err(|source| {
        Failure::Card(CardFailure::CardNameRefused {
            path: path.to_path_buf(),
            source,
        })
    })
}

/// Has the session depart and release the card as when standard input ends.
async fn release_card(session: &Session) {
    let (end_of_input, ended) = oneshot::channel();
    end_of_input.send(()).unwrap_or_default();
    let (_signals_sender, signals) = mpsc::unbounded_channel();
    session.run_until_exit(ended, signals, DEPARTURE_WAIT).await;
}

/// The result line of a delivered message.
fn delivery_line(delivery: &Delivery) -> String {
    tab_separated_line(&[
        DELIVERED_KIND,
        &message_id_text(delivery.id),
        &delivery.attached.to_string(),
    ])
}

/// Writes the line to the result stream and flushes it.
fn write_line(stdout: &mut impl Write, line: &str) -> Result<(), Failure> {
    stdout
        .write_all(line.as_bytes())
        .and_then(|()| stdout.flush())
        .map_err(Failure::Output)
}

/// What a command needs of its network: the keys, the owner and the hosts, where its endpoint is bound, what reads the members kept here where it dials them, and the commands that a person is told of.
struct NetworkSetup {
    network: Network,
    hosts: Vec<KnownHostAddress>,
    placement: EndpointPlacement,
    read_registry_keys: Option<ReadRegistryKeys>,
    doctor: DoctorCommand,
    listing_command: String,
}

impl NetworkSetup {
    /// The setup of the network, whose members kept here the reader reads, `network_option` naming it again after a command.
    fn of(
        SessionNetwork { config, keeping }: SessionNetwork,
        read_registry_keys: ReadRegistryKeys,
        doctor: DoctorCommand,
        network_option: &str,
    ) -> Result<Self, Failure> {
        let hosts = known_host_addresses(&config).map_err(Failure::Node)?;
        let placement = placement_of(&config, ChosenPlacement::default());
        Ok(Self {
            network: Network::new(config, keeping).map_err(Failure::Node)?,
            hosts,
            read_registry_keys: registry_reader_at(&placement, read_registry_keys),
            placement,
            doctor,
            listing_command: format!(
                "{} {} {network_option}",
                Program::Estafette,
                ServingCommand::ShowPeers.name()
            ),
        })
    }
}

/// The setup of the network handed over, the keeper giving the keys of the members kept here.
fn handed_network_setup(
    network: NetworkHandedOver,
    keeper: &Keeper,
    clock: &MonotonicClock,
) -> Result<NetworkSetup, Failure> {
    NetworkSetup::of(
        network.into(),
        MemberKeySource::AtAKeeper(keeper.clone()).reader(Arc::clone(clock)),
        DoctorCommand::asking(keeper),
        &keeper.option(),
    )
}

/// The setup of the network served from the files of this machine, or from memory where they could not take it.
fn served_network_setup(
    directories: &Directories,
    filesystem: &impl FileTextReader,
    served: &NetworkToServe,
    read_registry_keys: &ReadKeysOfNetwork,
) -> Result<NetworkSetup, Failure> {
    let network = served.network().clone();
    NetworkSetup::of(
        served
            .session_network(directories, filesystem)
            .map_err(Failure::Config)?,
        registry_keys_of(network.clone(), Arc::clone(read_registry_keys)),
        DoctorCommand::of(Program::Estafette, &network, directories),
        &format!(
            "{}{}",
            network.as_str(),
            directories.cards_directory_option()
        ),
    )
}

/// What reads the keys of the network's cards alone.
fn registry_keys_of(network: Handle, read_registry_keys: ReadKeysOfNetwork) -> ReadRegistryKeys {
    Arc::new(move || Box::pin(std::future::ready(read_registry_keys(&network))))
}

/// Binds an endpoint under the key for the network's gate and the relays of its hosts, then seeds its lookup with those hosts.
async fn bind_for_network(
    bind_endpoint: BindEndpoint,
    setup: &NetworkSetup,
    key: SecretKey,
    monotonic: &MonotonicClock,
) -> Result<NodeEndpoint, Failure> {
    let endpoint = bind_endpoint(
        key,
        *setup.network.keys().gate_key(),
        setup.hosts.iter().map(|host| host.relay.clone()).collect(),
        Arc::clone(monotonic),
        setup.placement.clone(),
    )
    .await
    .map_err(Failure::Bind)?;
    seed_lookup_with_known_hosts(&endpoint, &setup.hosts);
    Ok(endpoint)
}

/// Joins the network as an observer without a card on a fresh key, ready to be driven by `collect_peers` or `tail`.
async fn join_as_observer(
    setup: NetworkSetup,
    effects: ObserverEffects,
) -> Result<Observation, Failure> {
    let mut seed = [0; SEED_BYTES];
    (effects.fill_seed)(&mut seed);
    let secret_key = SecretKey::from_bytes(&seed);
    let keys = setup.network.keys();
    let endpoint = bind_for_network(
        effects.bind_endpoint,
        &setup,
        secret_key.clone(),
        &effects.monotonic,
    )
    .await?;
    let own_card = wire::WirePublicKey::from(secret_key.public());
    let (to_loop, from_loop) = mpsc::unbounded_channel();
    let host = Arc::new(ObserverHost {
        endpoint: endpoint.endpoint().clone(),
        rows: PeerRows::new(
            own_card,
            endpoint.held_connections(),
            Arc::clone(&effects.report),
        ),
        clock: effects.clock,
        to_loop,
    });
    let (router, gossip) = serve(&endpoint, keys, &host);
    let topic = NetworkTopic::join(
        &gossip,
        keys.clone(),
        setup.network.owner(),
        setup.hosts.iter().map(|host| host.id).collect(),
        Arc::clone(&effects.monotonic),
    )
    .await;
    match topic {
        Ok(topic) => {
            let joined_at = effects.monotonic.now();
            let snapshot_due = snapshot_due_after(joined_at);
            record_counters(
                SnapshotMoment::Start,
                endpoint.endpoint(),
                &gossip,
                &*effects.report,
            );
            Ok(Observation {
                client: Arc::new(DirectClient::new(
                    endpoint.endpoint().clone(),
                    keys.clone(),
                    ClientTimeouts::SPEC,
                    endpoint.held_connections(),
                )),
                host,
                endpoint,
                router,
                gossip,
                topic,
                neighbors: GossipNeighbors::default(),
                registry_meeting: setup.read_registry_keys.map(|read_registry_keys| {
                    Box::new(RegistryMeeting::starting_at(
                        joined_at,
                        read_registry_keys,
                        keys.clone(),
                        setup.network.owner(),
                    ))
                }),
                from_loop,
                monotonic: effects.monotonic,
                report: effects.report,
                interrupted: effects.interrupted,
                wait_over: None,
                snapshot_due,
                key: secret_key,
            })
        }
        Err(failure) => {
            drop(shut_down_within_bound(&router, &*effects.report).await);
            Err(Failure::Topic(failure))
        }
    }
}

/// What reaches the observer loop from the direct server and from the requests it sent.
enum ObserverEvent {
    Effects(Vec<Effect>),
    Answered(DirectAnswer),
}

/// The direct protocol host of an observer: no card, no inbox, and an introduction without a handle.
struct ObserverHost {
    endpoint: BoundEndpoint,
    rows: PeerRows,
    clock: Clock,
    to_loop: mpsc::UnboundedSender<ObserverEvent>,
}

impl ObserverHost {
    /// Milliseconds since the Unix epoch by the clock the composition root handed in.
    fn now_ms(&self) -> u64 {
        (self.clock)()
    }

    /// Hands an event to the observer loop, which is gone only once the run is.
    fn hand_to_loop(&self, event: ObserverEvent) {
        drop(self.to_loop.send(event));
    }
}

impl DirectHost for Arc<ObserverHost> {
    fn is_stopping(&self) -> bool {
        false
    }

    fn own_card(&self) -> Option<wire::WirePublicKey> {
        None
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

    fn receive_introduce(&self, sender: wire::WirePublicKey, introduce: Introduce) -> IntroduceAck {
        let now_ms = self.now_ms();
        let effects = self
            .rows
            .change(|table| table.receive_introduce(sender, &introduce, now_ms));
        self.hand_to_loop(ObserverEvent::Effects(effects));
        IntroduceAck::from(self.introduction())
    }
}

impl DirectRequester for Arc<ObserverHost> {
    fn is_stopping(&self) -> bool {
        DirectHost::is_stopping(self)
    }

    /// This observer's introduction: no handle, an empty public mapping, not attached, and its current address.
    fn introduction(&self) -> Introduce {
        Introduce {
            v: Version::CURRENT,
            handle: None,
            public: OBSERVER_PUBLIC.to_vec(),
            attached: false,
            addr: self.endpoint.wire_addr(),
            mac: ZERO_MAC,
        }
    }

    fn words_taken(&self) -> WordsTaken {
        self.rows.words_taken()
    }

    fn holds_a_later_session(&self, card: wire::WirePublicKey) -> bool {
        self.rows.holds_a_later_session(card, self.now_ms())
    }

    fn hand_answer(&self, answer: DirectAnswer) {
        self.hand_to_loop(ObserverEvent::Answered(answer));
    }
}

/// The topic, the direct client and the peer table of one observer run, joined and not yet driven.
pub(crate) struct Observation {
    host: Arc<ObserverHost>,
    endpoint: NodeEndpoint,
    client: Arc<DirectClient>,
    topic: NetworkTopic,
    router: StartedRouter,
    gossip: Gossip,
    neighbors: GossipNeighbors,
    registry_meeting: Option<Box<RegistryMeeting>>,
    from_loop: mpsc::UnboundedReceiver<ObserverEvent>,
    monotonic: MonotonicClock,
    report: RunRecord,
    interrupted: Interrupted,
    wait_over: Option<Instant>,
    snapshot_due: Instant,
    key: SecretKey,
}

/// Shuts the router down within its bound, recording on the run record that the bound ran out and going on as a shutdown that finished.
async fn shut_down_within_bound(
    router: &StartedRouter,
    report: &(dyn Fn(Event) + Send + Sync),
) -> Result<(), JoinError> {
    match router.shut_down_within_bound().await {
        Ok(()) => Ok(()),
        Err(RouterShutdownFailure::TaskFailed(failure)) => Err(failure),
        Err(RouterShutdownFailure::LeftAtItsBound { bound }) => {
            report(TransportEvent::RouterShutdownLeftAtItsBound { bound }.into());
            Ok(())
        }
    }
}

/// What an observer loop wakes for.
enum Step {
    Topic(Option<Result<GossipEvent, GossipError>>),
    Loop(ObserverEvent),
    WaitOver,
    SnapshotDue,
    RegistryRoundDue,
    RoundNews(RoundNews),
    Interrupted,
}

impl Observation {
    /// Handles events until the observer wait is over, the topic closes or the run is interrupted, shuts the listeners down, then returns the peers.
    async fn collect_peers(mut self) -> Result<Vec<Peer>, Failure> {
        let outcome = self.collect_until_done().await;
        let shutdown = shut_down_within_bound(&self.router, &*self.report).await;
        let peers = outcome?;
        shutdown.map_err(Failure::RouterShutdown)?;
        Ok(peers)
    }

    /// Returns the peers the table holds once the loop ends at the observer wait, the closed topic or the interrupt.
    async fn collect_until_done(&mut self) -> Result<Vec<Peer>, Failure> {
        loop {
            match self.next_step().await {
                Step::Topic(None) | Step::WaitOver | Step::Interrupted => break,
                Step::Topic(Some(Err(failure))) => return Err(Failure::Topic(failure)),
                Step::Topic(Some(Ok(GossipEvent::Joined))) => {
                    self.start_observer_wait();
                    self.request_presence_at_join().await?;
                }
                Step::Topic(Some(Ok(GossipEvent::JoinTimedOut))) => self.start_observer_wait(),
                Step::Topic(Some(Ok(event))) => self.take_gossip_event(event),
                Step::Loop(event) => self.take_loop_event(event),
                Step::SnapshotDue => self.record_counters(),
                Step::RegistryRoundDue => self.start_registry_round(),
                Step::RoundNews(news) => self.take_round_news(news).await,
            }
        }
        let now_ms = self.host.now_ms();
        Ok(self
            .host
            .rows
            .read(|table| table.peers(now_ms).cloned().collect()))
    }

    /// Prints each payload as it arrives until the run is interrupted, ending in failure when the topic closes by itself.
    async fn tail(mut self, stdout: &mut impl Write) -> Result<(), Failure> {
        let outcome = self.tail_until_done(stdout).await;
        let shutdown = shut_down_within_bound(&self.router, &*self.report).await;
        outcome?;
        shutdown.map_err(Failure::RouterShutdown)
    }

    /// Prints each payload until the run is interrupted or the topic closes.
    async fn tail_until_done(&mut self, stdout: &mut impl Write) -> Result<(), Failure> {
        loop {
            match self.next_step().await {
                Step::Interrupted => return Ok(()),
                Step::WaitOver | Step::Topic(Some(Ok(GossipEvent::JoinTimedOut))) => {}
                Step::Topic(Some(Ok(GossipEvent::Joined))) => {
                    self.request_presence_at_join().await?;
                }
                Step::Topic(None) => return Err(Failure::TopicClosed),
                Step::Topic(Some(Err(failure))) => return Err(Failure::Topic(failure)),
                Step::Topic(Some(Ok(event))) => {
                    if let GossipEvent::Payload(payload) = &event {
                        write_line(stdout, &payload_line(payload)?)?;
                    }
                    self.take_gossip_event(event);
                }
                Step::Loop(event) => self.take_loop_event(event),
                Step::SnapshotDue => self.record_counters(),
                Step::RegistryRoundDue => self.start_registry_round(),
                Step::RoundNews(news) => self.take_round_news(news).await,
            }
        }
    }

    /// Asks the members to announce themselves, once, at the join the topic reports.
    fn request_presence_at_join(&self) -> impl Future<Output = Result<(), Failure>> + Send + '_ {
        request_presence(&self.topic, &self.key, self.host.now_ms(), &*self.report)
    }

    /// Starts the observer wait at the first join or join timeout and keeps one already started.
    fn start_observer_wait(&mut self) {
        let joined_at = self.monotonic.now();
        self.wait_over
            .get_or_insert_with(|| observer_wait_over_at(joined_at));
    }

    /// Records the socket and gossip counters at an interval, so the events file is written at least that often while the observer runs.
    fn record_counters(&mut self) {
        self.snapshot_due = snapshot_due_after(self.monotonic.now());
        record_counters(
            SnapshotMoment::Interval,
            self.endpoint.endpoint(),
            &self.gossip,
            &*self.report,
        );
    }

    /// Starts a round of dials to the registry's cards with a reading of the registry, in a network without a host alone.
    fn start_registry_round(&mut self) {
        if let Some(meeting) = &mut self.registry_meeting {
            meeting.start_round(&self.monotonic);
        }
    }

    /// Acts on the news of the last round.
    async fn take_round_news(&mut self, news: RoundNews) {
        match news {
            RoundNews::RegistryRead(read) => self.dial_registry_cards(read),
            RoundNews::CardAnswered(connection) => self.join_through_card(connection).await,
        }
    }

    /// Dials the registry's cards as they were read, in a network without a host alone.
    fn dial_registry_cards(&mut self, read: RegistryRead) {
        if let Some(meeting) = &mut self.registry_meeting {
            meeting.dial_cards(
                read,
                self.endpoint.endpoint(),
                &self.monotonic,
                &*self.report,
                &[],
            );
        }
    }

    /// Joins the topic through the card that answered, in a network without a host alone.
    fn join_through_card(&self, answered: Connection) -> impl Future<Output = ()> + Send + '_ {
        let meeting = self.registry_meeting.as_deref();
        let (gossip, monotonic, report) = (&self.gossip, &self.monotonic, &*self.report);
        async move {
            if let Some(meeting) = meeting {
                meeting
                    .join_through(answered, gossip, monotonic, report)
                    .await;
            }
        }
    }

    /// Waits for the next topic event, loop event, observer wait deadline, counters snapshot, round of dials, news of a round or interrupt.
    async fn next_step(&mut self) -> Step {
        let registry_round_due = self
            .registry_meeting
            .as_deref()
            .and_then(|meeting| meeting.round_due(&self.neighbors, None));
        tokio::select! {
            event = next_recorded_gossip_event(
                &mut self.topic,
                Some((&self.host.rows, &*self.host.clock)),
                &*self.report,
            ) => Step::Topic(event),
            Some(event) = self.from_loop.recv() => Step::Loop(event),
            () = deadline_reached(&*self.monotonic, self.wait_over) => Step::WaitOver,
            () = self.monotonic.reached(self.snapshot_due) => Step::SnapshotDue,
            () = deadline_reached(&*self.monotonic, registry_round_due) => Step::RegistryRoundDue,
            news = news_of_the_round(self.registry_meeting.as_deref_mut()) => Step::RoundNews(news),
            () = &mut self.interrupted => Step::Interrupted,
        }
    }

    /// Applies the rows of spec 3.8 a topic event after the join triggers.
    fn take_gossip_event(&mut self, event: GossipEvent) {
        let now_ms = self.host.now_ms();
        match event {
            GossipEvent::Joined | GossipEvent::JoinTimedOut => {}
            GossipEvent::NeighborUp(node) => {
                self.neighbors.up(node);
                let effects = self.host.rows.take_neighbor_up(node, now_ms);
                self.perform(effects);
            }
            GossipEvent::NeighborDown(node) => {
                self.neighbors.down(node);
                if let Some(meeting) = &mut self.registry_meeting {
                    meeting.bring_the_round_forward(self.monotonic.now());
                }
                let effects = self.host.rows.take_neighbor_down(node, now_ms);
                self.perform(effects);
            }
            GossipEvent::Payload(payload) => self.take_payload(*payload, now_ms),
        }
    }

    /// Applies a verified payload to the peer table, recording a host record or a presence request as taken without a row, since an observer holds no host and answers no request.
    fn take_payload(&self, payload: OpenedPayload, now_ms: u64) {
        match payload {
            OpenedPayload::Presence(presence) => {
                let effects = self.host.rows.take_presence(&presence, now_ms);
                self.perform(effects);
            }
            OpenedPayload::Departure(departure) => {
                let effects = self.host.rows.take_departure(&departure, now_ms);
                self.perform(effects);
            }
            OpenedPayload::Unreachable(report) => {
                self.host.rows.take_unreachable(&report, now_ms);
            }
            unapplied @ (OpenedPayload::Infrastructure(_) | OpenedPayload::PresenceRequest(_)) => {
                (self.report)(taken_without_a_row_record(
                    unapplied.facts(),
                    Some((&self.host.rows, now_ms)),
                ));
            }
        }
    }

    /// Applies the effects the direct server handed over and the answer of each direct request this node sent.
    fn take_loop_event(&self, event: ObserverEvent) {
        match event {
            ObserverEvent::Effects(effects) => self.perform(effects),
            ObserverEvent::Answered(answer) => {
                #[cfg(test)]
                let answered = answer.answered();
                let effects = self
                    .host
                    .rows
                    .take_direct_answer(answer, self.host.now_ms());
                self.perform(effects);
                #[cfg(test)]
                self.host.rows.note_direct_exchanges([answered]);
            }
        }
    }

    /// Performs the effects as a member does, but sends no Probe and no Unreachable report, announces nothing, and asks for no Presence beyond the request at its join.
    fn perform(&self, effects: Vec<Effect>) {
        let mut requests = Vec::new();
        for effect in effects {
            match effect {
                Effect::ReplaceLookupEntry { card, addr } => {
                    replace_lookup_entry(&self.endpoint, &card, &addr);
                }
                Effect::DropHeldConnection(card) => {
                    requests.push(DirectRequest::DropHeldConnection(card));
                }
                Effect::SendIntroduce(card) => requests.push(DirectRequest::SendIntroduce(card)),
                Effect::SendProbe(_)
                | Effect::BroadcastUnreachable(_)
                | Effect::RequestPresence
                | Effect::AnnounceSelf => {}
            }
        }
        #[cfg(test)]
        self.host
            .rows
            .note_direct_exchanges(requests.iter().filter_map(DirectRequest::made));
        send_in_background(Arc::clone(&self.host), &self.client, requests);
    }
}

/// Broadcasts the one payload an observation sends, a Presence request signed by the observer's key, at the one join its topic reports, recording it once sent.
async fn request_presence(
    topic: &NetworkTopic,
    key: &SecretKey,
    now_ms: u64,
    report: &(dyn Fn(Event) + Send + Sync),
) -> Result<(), Failure> {
    broadcast_recorded(
        topic,
        key,
        presence_request(wire::WirePublicKey::from(key.public()), now_ms),
        report,
    )
    .await
    .map_err(Failure::Topic)
}

/// The result line of a peer: handle, status, attached and public fields.
fn peer_line(peer: &Peer) -> String {
    let public = peer
        .public
        .as_deref()
        .map_or_else(|| NO_PUBLIC_FIELDS.to_owned(), public_text);
    tab_separated_line(&[
        peer.effective_handle.as_str(),
        peer.status.wire_word(),
        &peer.attached.to_string(),
        &public,
    ])
}

/// The result line of a gossip payload: its kind, then every field of the payload in the order spec 3.7 declares them, a `seq` or an Unreachable `ts` in milliseconds and an Infrastructure `ts` in seconds.
fn payload_line(payload: &OpenedPayload) -> Result<String, Failure> {
    Ok(match payload {
        OpenedPayload::Presence(presence) => tab_separated_line(&[
            PRESENCE_KIND,
            &json_text(PRESENCE_KIND, &presence.v)?,
            &hex_text(presence.card.as_bytes()),
            &presence.handle,
            &public_text(&presence.public),
            &presence.attached.to_string(),
            &json_text(PRESENCE_KIND, &presence.addr)?,
            &presence.seq.to_string(),
            &hex_text(presence.mac.as_bytes()),
            &hex_text(&presence.sig.0),
        ]),
        OpenedPayload::Departure(departure) => tab_separated_line(&[
            DEPARTURE_KIND,
            &json_text(DEPARTURE_KIND, &departure.v)?,
            &hex_text(departure.card.as_bytes()),
            &departure.seq.to_string(),
            &hex_text(departure.mac.as_bytes()),
            &hex_text(&departure.sig.0),
        ]),
        OpenedPayload::Unreachable(report) => tab_separated_line(&[
            UNREACHABLE_KIND,
            &json_text(UNREACHABLE_KIND, &report.v)?,
            &hex_text(report.card.as_bytes()),
            &hex_text(report.reporter.as_bytes()),
            &report.ts.to_string(),
            &hex_text(report.mac.as_bytes()),
            &hex_text(&report.sig.0),
        ]),
        OpenedPayload::Infrastructure(valid) => {
            let record = valid.record();
            tab_separated_line(&[
                INFRASTRUCTURE_KIND,
                &json_text(INFRASTRUCTURE_KIND, &record.v)?,
                &hex_text(record.host.as_bytes()),
                record.relay.as_str(),
                &json_text(INFRASTRUCTURE_KIND, &record.addr)?,
                &record.ts.to_string(),
                &hex_text(&record.cert.0),
                &hex_text(record.mac.as_bytes()),
                &hex_text(&record.sig.0),
            ])
        }
        OpenedPayload::PresenceRequest(request) => tab_separated_line(&[
            PRESENCE_REQUEST_KIND,
            &json_text(PRESENCE_REQUEST_KIND, &request.v)?,
            &hex_text(request.requester.as_bytes()),
            &request.seq.to_string(),
            &hex_text(request.mac.as_bytes()),
            &hex_text(&request.sig.0),
        ]),
    })
}

/// Key, mac, certificate or signature bytes as lowercase hexadecimal.
fn hex_text(bytes: &[u8]) -> String {
    HEXLOWER.encode(bytes)
}

/// A wire field of a payload of that kind as compact JSON, every key and element in its declared order.
fn json_text(kind: &'static str, field: &impl serde::Serialize) -> Result<String, Failure> {
    serde_json::to_string(field).map_err(|source| Failure::PayloadRender { kind, source })
}

/// A public mapping as the text of its JSON bytes.
fn public_text(public: &[u8]) -> String {
    String::from_utf8_lossy(public).into_owned()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeSet;
    use std::ffi::OsString;
    use std::fs;
    use std::future::Future;
    use std::net::{Ipv4Addr, SocketAddr};
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::sync::{Mutex, OnceLock, PoisonError};
    use std::time::Duration;

    use iroh::EndpointAddr;
    use iroh::protocol::ProtocolHandler;

    use super::*;
    use crate::clock::{MonotonicTime, RuntimeClock, WorldInstant, later_by};
    use crate::config::{Host, HostOrigin, NetworkConfig};
    use crate::crypto::{KEY_LEN, NetworkKeys, NetworkSecret};
    use crate::dirs::OperatingSystemFilesystem;
    use crate::handle::AnnouncedHandle;
    use crate::inbox::socket::ProcessTable;
    use crate::keys::render_public_key;
    use crate::net::contested_ports::HeldPorts;
    use crate::net::direct::tests::{
        INTERVAL_MOMENT, INTRODUCE_KIND, PAYLOAD_ACCEPTED, REQUEST_SENT, RESTART_ATTEMPTS,
        SPEC_STATE_SNAPSHOT_INTERVAL, START_MOMENT, STATE_COUNTERS,
        counters_snapshot_one_interval_on, deadline_of_the_gossip_join_timeout, field,
        recorded_until_introduce_sent_to, was_taken_at,
    };
    use crate::net::direct::{DirectServer, HeldConnections};
    use crate::net::endpoint::tests::{
        fed_address_looked_up, router_whose_shutdown_never_ends, router_whose_shutdown_panics,
    };
    use crate::net::endpoint::{ConnectionId, Direction, SHUTDOWN_BOUND, StartedRouter};
    use crate::net::gossip::tests::{SPEC_JOIN_TIMEOUT, flood_received_by, presence_flood_below};
    use crate::net::placement::tests::card_with_ports_of_its_own;
    use crate::node::{DirectContact, Identity, MembersHere, Network, Node, NodeEffects};
    use crate::payload::ZERO_SIGNATURE;
    use crate::peers::{FailedContactKind, PeerTable, Status};
    use crate::test_clocks::{LeapingClock, StandingClock};
    use crate::test_relays::every_relay_answers;
    use crate::test_waits::{
        KeptEvent, PROBE_NONCE, RecordedEvent, answered_within, events_kept, found_within,
        gossip_events_recorded_until, next_recorded_meeting, record_dropping_every_event,
        recorded_events, recorded_until, secret_key, short_id_field, wall_clock_ms,
    };
    use crate::test_waits::{OrFailTheTest, WaitMissed};
    use crate::wire::{Addr, Nonce, Payload};
    use estafette_trace::Variable;

    const NETWORK_NAME: &str = "lab";
    const NETWORK_SECRET: [u8; KEY_LEN] = [33; KEY_LEN];
    const OWNER_SEED: u8 = 60;

    /// The setup of the lab's network from its file, for an observer that runs on the effects.
    fn setup_of(lab: &Lab, effects: &ObserverEffects) -> NetworkSetup {
        served_network_setup(
            &lab.directories,
            operating_system_filesystem(),
            &NetworkToServe::configured_here(NETWORK_NAME.parse().unwrap()),
            &effects.read_registry_keys,
        )
        .unwrap()
    }

    fn operating_system_filesystem() -> &'static OperatingSystemFilesystem {
        static FILESYSTEM: std::sync::OnceLock<OperatingSystemFilesystem> =
            std::sync::OnceLock::new();
        FILESYSTEM.get_or_init(|| OperatingSystemFilesystem::of_this_process().unwrap())
    }
    const FIRST_SEED: u8 = 61;
    const SECOND_SEED: u8 = 62;
    const OBSERVER_SEED: u8 = 70;
    const OPERATOR_SEED: u8 = 71;
    const NEIGHBOR_SEED: u8 = 72;
    const NEIGHBOR_HANDLE: &str = "zed";
    const NEIGHBOR_PUBLIC: &[u8] = br#"{"role":"neighbor"}"#;
    const FIRST_HANDLE: &str = "amy";
    const SECOND_HANDLE: &str = "bob";
    const FIRST_PUBLIC: &[u8] = br#"{"role":"first"}"#;
    const SECOND_PUBLIC: &[u8] = br#"{"role":"second"}"#;
    const THIRD_SEED: u8 = 63;
    const THIRD_HANDLE: &str = "cal";
    const THIRD_PUBLIC: &[u8] = br#"{"role":"third"}"#;
    const PRESENCE_REQUEST_LINE_START: &str = "presence-request\t1\t";
    const UNREACHABLE_RELAY: &str = "https://relay.estafette.invalid/";
    const OPERATOR_CARD: &str = "operator";
    const OPERATOR_BODY: &str = "a test message from the operator";
    const FRAME_WAIT: Duration = Duration::from_secs(2);
    const ATTACH_WAIT: Duration = Duration::from_secs(2);
    const PAYLOAD_WAIT: Duration = Duration::from_secs(20);
    pub const SPEC_OBSERVER_WAIT: Duration = Duration::from_millis(3000);
    /// A sent Introduce is recorded within the payload wait, as every other event the observer's loop records.
    const SENT_INTRODUCE_WITHIN: Duration = PAYLOAD_WAIT;

    struct EveryProcessRuns;

    impl ProcessTable for EveryProcessRuns {
        fn is_known_to_run(&self, _process_id: u32) -> bool {
            true
        }
    }

    const OBSERVER_TESTS_AT_ONCE_ON_GITHUBS_RUNNER: std::num::NonZeroUsize =
        std::num::NonZeroUsize::MIN;
    static LAB_SLOTS: std::sync::LazyLock<tokio::sync::Semaphore> =
        std::sync::LazyLock::new(|| {
            crate::test_slots::slots_of_this_machine(OBSERVER_TESTS_AT_ONCE_ON_GITHUBS_RUNNER)
        });

    struct Lab {
        root: PathBuf,
        directories: Arc<Directories>,
        _slot: tokio::sync::SemaphorePermit<'static>,
    }

    struct Member {
        node: Node,
        inbox: Arc<InboxSocket>,
        inbox_path: PathBuf,
        address: EndpointAddr,
        endpoint: BoundEndpoint,
    }

    struct MemberPlan {
        seed: u8,
        handle: &'static str,
        public: &'static [u8],
    }

    fn network_keys() -> NetworkKeys {
        NetworkKeys::derive(&NetworkSecret::from_bytes(NETWORK_SECRET))
    }

    async fn bind_endpoint(key: SecretKey) -> NodeEndpoint {
        NodeEndpoint::bind(
            key,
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
        async fn new(tag: &str) -> Self {
            Self::holding(Self::slot().await, tag)
        }

        async fn slot() -> tokio::sync::SemaphorePermit<'static> {
            LAB_SLOTS.acquire().await.unwrap()
        }

        fn holding(slot: tokio::sync::SemaphorePermit<'static>, tag: &str) -> Self {
            let root = crate::this_process_directory::fresh_directory_of_this_process_in(
                &std::env::temp_dir(),
                &format!("u27-{tag}"),
            )
            .unwrap();
            let base = root.clone();
            let environment = move |variable: Variable| match variable.name() {
                "XDG_CONFIG_HOME" => Some(base.join("c").into_os_string()),
                "XDG_DATA_HOME" => Some(base.join("d").into_os_string()),
                "XDG_RUNTIME_DIR" => Some(base.join("r").into_os_string()),
                _ => None::<OsString>,
            };
            let directories = Directories::establish(
                environment,
                operating_system_filesystem(),
                CardsDirectoryOverride::Offered(None),
            )
            .unwrap();
            Self {
                root,
                directories: Arc::new(directories),
                _slot: slot,
            }
        }

        fn write_network_config(&self, host_seeds: &[u8]) {
            let path = self
                .directories
                .network_config_file(&NETWORK_NAME.parse().unwrap());
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            NetworkConfig {
                secret: data_encoding::HEXLOWER.encode(&NETWORK_SECRET),
                owner: render_public_key(&secret_key(OWNER_SEED).public()),
                hosts: host_seeds
                    .iter()
                    .map(|&seed| Host {
                        id: crate::wire::WirePublicKey::from(secret_key(seed).public()),
                        relay: UNREACHABLE_RELAY.to_owned(),
                        ts: None,
                        origin: HostOrigin::Configured,
                    })
                    .collect(),
            }
            .write_over(&path);
        }

        async fn start_members(&self, plans: Vec<MemberPlan>) -> Vec<Member> {
            self.start_members_reaching(plans, &[]).await
        }

        /// Starts the members, each reaching the others and the running members at their addresses.
        async fn start_members_reaching(
            &self,
            plans: Vec<MemberPlan>,
            running: &[EndpointAddr],
        ) -> Vec<Member> {
            let mut endpoints = Vec::new();
            for plan in &plans {
                endpoints.push(bind_endpoint(secret_key(plan.seed)).await);
            }
            let addresses: Vec<EndpointAddr> = endpoints
                .iter()
                .map(|endpoint| endpoint.endpoint().addr())
                .chain(running.iter().cloned())
                .collect();
            for endpoint in &endpoints {
                for address in &addresses {
                    endpoint.replace_address(address.clone());
                }
            }
            let starting: Vec<_> = plans
                .into_iter()
                .zip(endpoints)
                .map(|(plan, endpoint)| {
                    let inbox = Arc::new(
                        InboxSocket::start(
                            &self.directories,
                            u32::from(plan.seed),
                            &EveryProcessRuns,
                            Arc::new(RuntimeClock),
                            |_failure| {},
                        )
                        .unwrap(),
                    );
                    let inbox_path = self.directories.inbox_socket_file(u32::from(plan.seed));
                    let config_path = self.root.join(format!("{}-network.toml", plan.seed));
                    let received_files = ReceivedFiles::in_runtime_directory(
                        Directories::clone(&self.directories),
                        *operating_system_filesystem(),
                    );
                    tokio::spawn(start_member(
                        plan,
                        endpoint,
                        inbox,
                        inbox_path,
                        config_path,
                        received_files,
                    ))
                })
                .collect();
            let mut members = Vec::new();
            for member in starting {
                members.push(member.await.unwrap());
            }
            members
        }

        fn effects(
            &self,
            member_addresses: Vec<EndpointAddr>,
            interrupted: Interrupted,
        ) -> (ObserverEffects, OperatorEffects) {
            self.effects_recording_to(
                member_addresses,
                interrupted,
                crate::net::direct::tests::dropping_transport(),
            )
        }

        /// The effects of an observer run that hands every event it records, its transport's included, to the record.
        fn effects_recording_every_event_to(
            &self,
            member_addresses: Vec<EndpointAddr>,
            interrupted: Interrupted,
            record: RunRecord,
        ) -> (ObserverEffects, OperatorEffects) {
            let (effects, operator_effects) = self.effects_recording_to(
                member_addresses,
                interrupted,
                crate::net::endpoint::TransportRecord::new(
                    Arc::clone(&record),
                    crate::net::direct::tests::test_salt(),
                ),
            );
            (
                ObserverEffects {
                    report: record,
                    ..effects
                },
                operator_effects,
            )
        }

        fn effects_recording_to(
            &self,
            member_addresses: Vec<EndpointAddr>,
            interrupted: Interrupted,
            transport: crate::net::endpoint::TransportRecord,
        ) -> (ObserverEffects, OperatorEffects) {
            let directories = Arc::clone(&self.directories);
            let effects = ObserverEffects {
                network_files: *operating_system_filesystem(),
                clock: Arc::new(wall_clock_ms),
                monotonic: Arc::new(RuntimeClock),
                fill_seed: Arc::new(|seed| *seed = [OBSERVER_SEED; SEED_BYTES]),
                read_registry_keys: Arc::new(|_network| Ok(Vec::new())),
                bind_endpoint: Box::new(move |key, gate_key, relays, monotonic, placement| {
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
                            crate::net::direct::HeldConnections::new(monotonic, transport),
                            placement,
                        )
                        .await?;
                        for address in member_addresses {
                            endpoint.replace_address(address);
                        }
                        Ok(endpoint)
                    })
                }),
                report: record_dropping_every_event(),
                interrupted,
            };
            let operator_effects = OperatorEffects {
                key_locks: KeyLocks::in_runtime_directory(
                    Directories::clone(&self.directories),
                    Arc::new(wall_clock_ms),
                ),
                fill_probe_nonce: Arc::new(|nonce: &mut Nonce| *nonce = PROBE_NONCE),
                probe_relay: every_relay_answers(),
                received_files: ReceivedFiles::in_runtime_directory(
                    Directories::clone(&self.directories),
                    *operating_system_filesystem(),
                ),
                start_inbox: Box::new(move || {
                    InboxSocket::start(
                        &directories,
                        u32::from(OBSERVER_SEED),
                        &EveryProcessRuns,
                        Arc::new(RuntimeClock),
                        |_failure| {},
                    )
                    .map(Arc::new)
                }),
            };
            (effects, operator_effects)
        }
    }

    async fn run(
        command: &ObserverCommand,
        directories: &Directories,
        filesystem: &(impl NetworkFilesystem + CardRegistryReader + Sync),
        (effects, operator_effects): (ObserverEffects, OperatorEffects),
        stdout: &mut (impl Write + Send),
    ) -> Result<(), ObserverCommandError> {
        super::run(
            command,
            directories,
            filesystem,
            None,
            effects,
            operator_effects,
            stdout,
        )
        .await
    }

    impl Drop for Lab {
        fn drop(&mut self) {
            crate::scratch_removal::remove_when_the_test_ends(&self.root);
        }
    }

    async fn start_member(
        plan: MemberPlan,
        endpoint: NodeEndpoint,
        inbox: Arc<InboxSocket>,
        inbox_path: PathBuf,
        config_path: PathBuf,
        received_files: ReceivedFiles,
    ) -> Member {
        let address = endpoint.endpoint().addr();
        let lookup_endpoint = endpoint.endpoint().clone();
        let hosts = [FIRST_SEED, SECOND_SEED]
            .into_iter()
            .filter(|&seed| seed != plan.seed)
            .map(|seed| Host {
                id: crate::wire::WirePublicKey::from(secret_key(seed).public()),
                relay: UNREACHABLE_RELAY.to_owned(),
                ts: None,
                origin: HostOrigin::Configured,
            })
            .collect();
        let node = Node::start(
            endpoint,
            Identity {
                card_key: secret_key(plan.seed),
                requested_handle: plan.handle.parse::<AnnouncedHandle>().unwrap(),
                public: PublicMapping::of(plan.public),
            },
            Network::new(
                NetworkConfig {
                    secret: data_encoding::HEXLOWER.encode(&NETWORK_SECRET),
                    owner: render_public_key(&secret_key(OWNER_SEED).public()),
                    hosts,
                },
                config_path,
            )
            .unwrap(),
            MembersHere::default(),
            NodeEffects {
                network_files: *operating_system_filesystem(),
                clock: Arc::new(wall_clock_ms),
                monotonic: Arc::new(RuntimeClock),
                fill_probe_nonce: Arc::new(|nonce: &mut Nonce| *nonce = PROBE_NONCE),
                report: record_dropping_every_event(),
                inbox: Arc::clone(&inbox),
                received_files,
                probe_relay: every_relay_answers(),
                doctor: crate::errors::tests::doctor_of_the_default_cards(NETWORK_NAME),
            },
        )
        .await
        .unwrap();
        Member {
            node,
            inbox,
            inbox_path,
            address,
            endpoint: lookup_endpoint,
        }
    }

    fn two_members() -> Vec<MemberPlan> {
        vec![
            MemberPlan {
                seed: FIRST_SEED,
                handle: FIRST_HANDLE,
                public: FIRST_PUBLIC,
            },
            MemberPlan {
                seed: SECOND_SEED,
                handle: SECOND_HANDLE,
                public: SECOND_PUBLIC,
            },
        ]
    }

    fn never_interrupted() -> Interrupted {
        Box::pin(std::future::pending())
    }

    async fn attach_client(member: &Member) -> tokio::net::UnixStream {
        let mut attached = member.inbox.attached();
        let mut stream = tokio::net::UnixStream::connect(&member.inbox_path)
            .await
            .unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut stream, b"{\"since\": 0}\n")
            .await
            .unwrap();
        tokio::time::timeout(ATTACH_WAIT, async {
            while !attached.is_attached() {
                attached.changed().await.unwrap();
            }
        })
        .await
        .unwrap_or_else(|_elapsed| {
            panic!("the inbox has no client attached within {ATTACH_WAIT:?}")
        });
        stream
    }

    /// Closes the client and waits until the member's inbox has no client attached.
    async fn detach_client(member: &Member, client: tokio::net::UnixStream) {
        let mut attached = member.inbox.attached();
        drop(client);
        tokio::time::timeout(ATTACH_WAIT, async {
            while attached.is_attached() {
                attached.changed().await.unwrap();
            }
        })
        .await
        .unwrap_or_else(|_elapsed| {
            panic!("the inbox still has a client attached after {ATTACH_WAIT:?}")
        });
    }

    #[tokio::test]
    async fn spec_3_15_test_15_show_peers_lists_every_member_by_handle_status_attached_and_public()
    {
        let lab = Lab::new("peers").await;
        let members = lab.start_members(two_members()).await;
        let _attached_client = attach_client(&members[0]).await;
        lab.write_network_config(&[FIRST_SEED, SECOND_SEED]);
        let mut output = Vec::new();

        run(
            &ObserverCommand::ShowPeers {
                cards_directory: CardsDirectoryArg::default(),
                network: NetworkFrom::FilesHere(Some(NETWORK_NAME.parse().unwrap())),
                debug: DebugArgs::default(),
            },
            &lab.directories,
            operating_system_filesystem(),
            lab.effects(
                members
                    .iter()
                    .map(|member| member.address.clone())
                    .collect(),
                never_interrupted(),
            ),
            &mut output,
        )
        .await
        .unwrap();

        let mut lines: Vec<String> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        lines.sort();
        assert_eq!(
            lines,
            vec![
                format!(
                    "{FIRST_HANDLE}\tonline\ttrue\t{}",
                    String::from_utf8_lossy(FIRST_PUBLIC)
                ),
                format!(
                    "{SECOND_HANDLE}\tonline\tfalse\t{}",
                    String::from_utf8_lossy(SECOND_PUBLIC)
                ),
            ]
        );
        for member in &members {
            assert_eq!(member.node.peers().len(), 1);
        }
        drop(lab);
    }

    #[derive(Clone, Default)]
    struct SharedOutput(Arc<tokio::sync::watch::Sender<Vec<u8>>>);

    impl SharedOutput {
        fn text(&self) -> String {
            String::from_utf8(self.0.borrow().clone()).unwrap()
        }

        /// Waits until the text written so far satisfies `wanted`.
        async fn holds(&self, wanted: impl Fn(&str) -> bool + Send + Sync) {
            drop(
                self.0
                    .subscribe()
                    .wait_for(|bytes| wanted(&String::from_utf8_lossy(bytes)))
                    .await,
            );
        }
    }

    impl Write for SharedOutput {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0
                .send_modify(|written| written.extend_from_slice(bytes));
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The fields of the first Presence line of the card in the text that says its member is attached.
    fn attached_presence_fields(text: &str, card: &str) -> Option<Vec<String>> {
        text.lines()
            .map(|line| line.split('\t').map(str::to_owned).collect::<Vec<_>>())
            .find(|fields| {
                matches!(
                    fields.as_slice(),
                    [kind, _, printed_card, _, _, attached, ..]
                        if kind == "presence" && printed_card == card && attached == "true"
                )
            })
    }

    /// Attaches a client to the member once the tail has joined its topic, so the member announces itself attached to a tail that hears it, waits until the tail prints that Presence, then detaches.
    async fn attached_once_the_tail_joins_until_output_has_its_presence(
        member: &Member,
        tail_recorded: &mut tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        output: &SharedOutput,
        card: &str,
    ) {
        next_recorded_meeting(tail_recorded, "gossip.topic_joined", |_| true, PAYLOAD_WAIT)
            .await
            .or_fail_the_test();
        let client = attach_client(member).await;
        answered_within(
            PAYLOAD_WAIT,
            &format!("line of tail for a Presence of the card {card} that is attached"),
            output.holds(|text| attached_presence_fields(text, card).is_some()),
        )
        .await
        .or_fail_the_test();
        detach_client(member, client).await;
    }

    #[tokio::test]
    async fn spec_3_13_tail_prints_a_members_presence_line_as_it_arrives_until_interrupted() {
        let lab = Lab::new("tail").await;
        let members = lab.start_members(two_members()).await;
        lab.write_network_config(&[FIRST_SEED, SECOND_SEED]);
        let output = SharedOutput::default();
        let mut tail_output = output.clone();
        let (interrupt, interrupted) = tokio::sync::oneshot::channel::<()>();
        let (record, mut recorded) = recorded_events();
        let first_card = card_text(FIRST_SEED);
        let tail = ObserverCommand::Tail {
            cards_directory: CardsDirectoryArg::default(),
            network: NetworkFrom::FilesHere(NETWORK_NAME.parse().unwrap()),
            debug: DebugArgs::default(),
        };

        let (tail_result, ()) = tokio::join!(
            run(
                &tail,
                &lab.directories,
                operating_system_filesystem(),
                lab.effects_recording_every_event_to(
                    members
                        .iter()
                        .map(|member| member.address.clone())
                        .collect(),
                    Box::pin(async move { drop(interrupted.await) }),
                    record,
                ),
                &mut tail_output,
            ),
            async {
                attached_once_the_tail_joins_until_output_has_its_presence(
                    &members[0],
                    &mut recorded,
                    &output,
                    &first_card,
                )
                .await;
                interrupt.send(()).unwrap_or_default();
            }
        );

        tail_result.unwrap();
        let fields = attached_presence_fields(&output.text(), &first_card).unwrap();
        let public: serde_json::Value = serde_json::from_str(&fields[4]).unwrap();
        assert_eq!(fields[2], first_card);
        assert_eq!(fields[3], FIRST_HANDLE);
        assert_eq!(public["role"], "first");
        drop(lab);
    }

    /// The card of the seed as a payload line prints it.
    fn card_text(seed: u8) -> String {
        render_public_key(&secret_key(seed).public())
    }

    /// The start of the line tail prints for a Presence of the seed's card under the handle.
    fn presence_line_start(seed: u8, handle: &str) -> String {
        format!("presence\t1\t{}\t{handle}\t", card_text(seed))
    }

    /// Waits until the tail has printed a line starting with each of the starts, requiring that within the payload wait.
    async fn printed_within_payload_wait(output: &SharedOutput, starts: &[String]) {
        tokio::time::timeout(
            PAYLOAD_WAIT,
            output.holds(|text| starts.iter().all(|start| text.contains(start.as_str()))),
        )
        .await
        .unwrap_or_else(|_elapsed| {
            panic!("tail printed no line starting {starts:?} within {PAYLOAD_WAIT:?}")
        });
    }

    #[tokio::test]
    async fn spec_3_13_tail_prints_one_presence_request_per_member_join_and_none_from_the_members_that_answer()
     {
        let lab = Lab::new("tail-joins").await;
        let members = lab.start_members(two_members()).await;
        lab.write_network_config(&[FIRST_SEED, SECOND_SEED]);
        let member_addresses: Vec<EndpointAddr> = members
            .iter()
            .map(|member| member.address.clone())
            .collect();
        let output = SharedOutput::default();
        let mut tail_output = output.clone();
        let (interrupt, interrupted) = tokio::sync::oneshot::channel::<()>();
        let tail = ObserverCommand::Tail {
            cards_directory: CardsDirectoryArg::default(),
            network: NetworkFrom::FilesHere(NETWORK_NAME.parse().unwrap()),
            debug: DebugArgs::default(),
        };

        let (tail_result, _third) = tokio::join!(
            run(
                &tail,
                &lab.directories,
                operating_system_filesystem(),
                lab.effects(
                    member_addresses.clone(),
                    Box::pin(async move { drop(interrupted.await) }),
                ),
                &mut tail_output,
            ),
            async {
                printed_within_payload_wait(
                    &output,
                    &[
                        presence_line_start(FIRST_SEED, FIRST_HANDLE),
                        presence_line_start(SECOND_SEED, SECOND_HANDLE),
                    ],
                )
                .await;
                let third = lab
                    .start_members_reaching(
                        vec![MemberPlan {
                            seed: THIRD_SEED,
                            handle: THIRD_HANDLE,
                            public: THIRD_PUBLIC,
                        }],
                        &member_addresses,
                    )
                    .await;
                printed_within_payload_wait(
                    &output,
                    &[presence_line_start(THIRD_SEED, THIRD_HANDLE)],
                )
                .await;
                interrupt.send(()).unwrap_or_default();
                third
            }
        );

        tail_result.unwrap();
        let requesters: Vec<String> = output
            .text()
            .lines()
            .filter_map(|line| line.strip_prefix(PRESENCE_REQUEST_LINE_START))
            .filter_map(|fields| fields.split('\t').next())
            .map(str::to_owned)
            .collect();
        assert_eq!(requesters, vec![card_text(THIRD_SEED)]);
        drop(lab);
    }

    async fn first_inbox_frame(member: &Member) -> serde_json::Value {
        let mut stream = tokio::net::UnixStream::connect(&member.inbox_path)
            .await
            .unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut stream, b"{\"since\": 0}\n")
            .await
            .unwrap();
        let mut line = String::new();
        tokio::time::timeout(
            FRAME_WAIT,
            tokio::io::AsyncBufReadExt::read_line(
                &mut tokio::io::BufReader::new(stream),
                &mut line,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        serde_json::from_str(&line).unwrap()
    }

    #[tokio::test]
    async fn spec_3_13_test_send_creates_the_operator_card_delivers_the_body_and_releases_the_card()
    {
        let lab = Lab::new("send").await;
        let _apart_from_child_spawns =
            crate::test_waits::kept_apart_from_child_spawns_across_awaits().await;
        let members = lab.start_members(two_members()).await;
        lab.write_network_config(&[FIRST_SEED, SECOND_SEED]);
        let mut output = Vec::new();
        let test_send = ObserverCommand::TestSend {
            network: NetworkFrom::FilesHere(NETWORK_NAME.parse().unwrap()),
            cards_directory: CardsDirectoryArg::default(),
            handle: SECOND_HANDLE.parse().unwrap(),
            body: OPERATOR_BODY.to_owned(),
            debug: DebugArgs::default(),
        };

        run(
            &test_send,
            &lab.directories,
            operating_system_filesystem(),
            lab.effects(
                members
                    .iter()
                    .map(|member| member.address.clone())
                    .collect(),
                never_interrupted(),
            ),
            &mut output,
        )
        .await
        .unwrap();

        let frame = first_inbox_frame(&members[1]).await;
        assert_eq!(
            String::from_utf8(output).unwrap(),
            format!("delivered\t{}\tfalse\n", frame["id"].as_str().unwrap())
        );
        assert_eq!(frame["from"], OPERATOR_CARD);
        assert_eq!(frame["body"], OPERATOR_BODY);
        let sidecar = lab.directories.card_sidecar_file(
            &NETWORK_NAME.parse().unwrap(),
            &OPERATOR_CARD.parse().unwrap(),
        );
        assert!(!crate::sidecar::is_held(&sidecar).unwrap());
        let operator = members[1]
            .node
            .peers()
            .into_iter()
            .find(|peer| peer.effective_handle.as_str() == OPERATOR_CARD)
            .unwrap();
        assert!(matches!(operator.status, Status::Gone { .. }));
        drop(lab);
    }

    fn register_operator_card(lab: &Lab) -> PathBuf {
        let card_file = lab.directories.card_file(
            &NETWORK_NAME.parse().unwrap(),
            &OPERATOR_CARD.parse().unwrap(),
        );
        let sidecar_file = lab.directories.card_sidecar_file(
            &NETWORK_NAME.parse().unwrap(),
            &OPERATOR_CARD.parse().unwrap(),
        );
        fs::create_dir_all(card_file.parent().unwrap()).unwrap();
        crate::sidecar::create_card(
            &card_file,
            &sidecar_file,
            &OPERATOR_CARD.parse().unwrap(),
            [OPERATOR_SEED; SEED_BYTES],
        )
        .unwrap();
        sidecar_file
    }

    fn operator_test_send() -> ObserverCommand {
        ObserverCommand::TestSend {
            network: NetworkFrom::FilesHere(NETWORK_NAME.parse().unwrap()),
            cards_directory: CardsDirectoryArg::default(),
            handle: SECOND_HANDLE.parse().unwrap(),
            body: OPERATOR_BODY.to_owned(),
            debug: DebugArgs::default(),
        }
    }

    #[tokio::test]
    async fn spec_3_13_test_send_claims_an_operator_card_already_in_the_registry() {
        let lab = Lab::new("send-existing").await;
        let _apart_from_child_spawns =
            crate::test_waits::kept_apart_from_child_spawns_across_awaits().await;
        let members = lab.start_members(two_members()).await;
        lab.write_network_config(&[FIRST_SEED, SECOND_SEED]);
        let sidecar_file = register_operator_card(&lab);
        let mut output = Vec::new();

        run(
            &operator_test_send(),
            &lab.directories,
            operating_system_filesystem(),
            lab.effects(
                members
                    .iter()
                    .map(|member| member.address.clone())
                    .collect(),
                never_interrupted(),
            ),
            &mut output,
        )
        .await
        .unwrap();

        assert!(
            String::from_utf8(output)
                .unwrap()
                .starts_with("delivered\t")
        );
        assert_eq!(first_inbox_frame(&members[1]).await["from"], OPERATOR_CARD);
        assert!(!crate::sidecar::is_held(&sidecar_file).unwrap());
        drop(lab);
    }

    #[tokio::test]
    async fn spec_3_13_test_send_says_of_a_body_past_the_limit_what_the_send_tool_says() {
        let lab = Lab::new("send-too-large").await;
        let _apart_from_child_spawns =
            crate::test_waits::kept_apart_from_child_spawns_across_awaits().await;
        let members = lab.start_members(two_members()).await;
        lab.write_network_config(&[FIRST_SEED, SECOND_SEED]);
        let test_send = ObserverCommand::TestSend {
            network: NetworkFrom::FilesHere(NETWORK_NAME.parse().unwrap()),
            cards_directory: CardsDirectoryArg::default(),
            handle: SECOND_HANDLE.parse().unwrap(),
            body: "x".repeat(wire::MESSAGE_BODY_LIMIT_BYTES + 1),
            debug: DebugArgs::default(),
        };

        let refusal = run(
            &test_send,
            &lab.directories,
            operating_system_filesystem(),
            lab.effects(
                members
                    .iter()
                    .map(|member| member.address.clone())
                    .collect(),
                never_interrupted(),
            ),
            &mut Vec::new(),
        )
        .await
        .unwrap_err();

        assert_eq!(
            refusal.to_string(),
            "delivery was not confirmed: The message is over the limit of 1048576 bytes, so nothing was sent. Send it in parts."
        );
        drop(lab);
    }

    #[tokio::test]
    async fn spec_3_5_test_send_refuses_an_operator_card_that_names_another_network() {
        let lab = Lab::new("send-other-network").await;
        lab.write_network_config(&[]);
        register_operator_card(&lab);
        let card_file = lab.directories.card_file(
            &NETWORK_NAME.parse().unwrap(),
            &OPERATOR_CARD.parse().unwrap(),
        );
        let mut text = fs::read_to_string(&card_file).unwrap();
        text.push_str("network: acme\n");
        fs::write(&card_file, text).unwrap();
        let mut output = Vec::new();

        let refusal = run(
            &operator_test_send(),
            &lab.directories,
            operating_system_filesystem(),
            lab.effects(Vec::new(), never_interrupted()),
            &mut output,
        )
        .await
        .unwrap_err();

        assert!(
            refusal.to_string().contains("names network acme"),
            "{refusal}"
        );
        assert_eq!(String::from_utf8(output).unwrap(), "");
        drop(lab);
    }

    #[test]
    fn spec_864_test_send_refuses_an_operator_sidecar_that_is_a_fifo() {
        let fifo = crate::test_waits::FifoWithNoWriter::made("test-send");
        let fifo_path = fifo.path();

        let ((refusal, key_file), output) = crate::test_waits::ended_on_a_thread_within_once_begun(
            "end of a test-send whose operator sidecar is a FIFO",
            crate::test_waits::FIFO_WORK_ENDS_WITHIN,
            &fifo,
            async move |bound| {
                let lab = Lab::holding(
                    crate::test_waits::begun_once_held(bound, Lab::slot()).await,
                    "send-fifo",
                );
                lab.write_network_config(&[]);
                let sidecar_file = register_operator_card(&lab);
                fs::rename(&sidecar_file, lab.root.join("sidecar-set-aside")).unwrap();
                std::os::unix::fs::symlink(&fifo_path, &sidecar_file).unwrap();
                let mut output = Vec::new();
                let refusal = run(
                    &operator_test_send(),
                    &lab.directories,
                    operating_system_filesystem(),
                    lab.effects(Vec::new(), never_interrupted()),
                    &mut output,
                )
                .await
                .unwrap_err()
                .to_string();
                drop(lab);
                ((refusal, sidecar_file), output)
            },
        );

        assert_eq!(
            refusal,
            format!(
                "{}: the card's key file is not a regular file",
                key_file.display()
            )
        );
        assert_eq!(String::from_utf8(output).unwrap(), "");
    }

    #[tokio::test(start_paused = true)]
    async fn spec_3_13_test_send_refuses_while_another_process_holds_the_operator_card() {
        let lab = Lab::new("send-held").await;
        lab.write_network_config(&[]);
        let sidecar_file = register_operator_card(&lab);
        let card_file = lab.directories.card_file(
            &NETWORK_NAME.parse().unwrap(),
            &OPERATOR_CARD.parse().unwrap(),
        );
        let _holder = crate::sidecar::claim(
            &sidecar_file,
            secret_key(OPERATOR_SEED).public().as_bytes(),
            &RuntimeClock,
        )
        .await
        .unwrap();
        assert!(card_file.exists());
        let mut output = Vec::new();

        let refusal = run(
            &operator_test_send(),
            &lab.directories,
            operating_system_filesystem(),
            lab.effects(Vec::new(), never_interrupted()),
            &mut output,
        )
        .await
        .unwrap_err();

        assert_eq!(
            refusal.to_string(),
            format!(
                "{}: another running session or `estafette test-send` holds this card: run this again once it has ended",
                sidecar_file.display()
            )
        );
        assert_eq!(String::from_utf8(output).unwrap(), "");
        drop(lab);
    }

    #[tokio::test(start_paused = true)]
    async fn a_key_is_handed_in_point_1a_test_send_refuses_while_a_session_that_was_handed_the_operators_key_lives_by_it()
     {
        let lab = Lab::new("send-key-held").await;
        lab.write_network_config(&[]);
        let sidecar_file = register_operator_card(&lab);
        let locks = KeyLocks::in_runtime_directory(
            Directories::clone(&lab.directories),
            Arc::new(wall_clock_ms),
        );
        let _holder = locks.taken_here(OPERATOR_SEED).await;

        let refusal = run(
            &operator_test_send(),
            &lab.directories,
            operating_system_filesystem(),
            lab.effects(Vec::new(), never_interrupted()),
            &mut Vec::new(),
        )
        .await
        .unwrap_err();

        assert_eq!(
            refusal.to_string(),
            format!(
                "{}: another running session or `estafette test-send` holds this card: run this again once it has ended",
                sidecar_file.display()
            )
        );
        drop(lab);
    }

    #[derive(Clone)]
    struct RecordingNeighbor {
        card: wire::WirePublicKey,
        introduces: Arc<Mutex<Vec<Introduce>>>,
        announced: Arc<Mutex<Addr>>,
    }

    impl DirectHost for RecordingNeighbor {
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
            introduce: Introduce,
        ) -> IntroduceAck {
            self.introduces
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(introduce);
            IntroduceAck {
                v: Version::CURRENT,
                handle: Some(NEIGHBOR_HANDLE.to_owned()),
                public: NEIGHBOR_PUBLIC.to_vec(),
                attached: true,
                addr: self
                    .announced
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone(),
                mac: ZERO_MAC,
            }
        }
    }

    /// The neighbor's direct server, keeping every connection it accepts for the test to watch.
    #[derive(Debug)]
    struct WatchedServer {
        server: DirectServer<RecordingNeighbor>,
        accepted: tokio::sync::watch::Sender<Vec<iroh::endpoint::Connection>>,
    }

    impl iroh::protocol::ProtocolHandler for WatchedServer {
        async fn accept(
            &self,
            connection: iroh::endpoint::Connection,
        ) -> Result<(), iroh::protocol::AcceptError> {
            self.accepted
                .send_modify(|accepted| accepted.push(connection.clone()));
            self.server.accept(connection).await
        }
    }

    struct SilentNeighbor {
        _router: StartedRouter,
        endpoint: BoundEndpoint,
        topic: NetworkTopic,
        address: EndpointAddr,
        introduces: Arc<Mutex<Vec<Introduce>>>,
        accepted: tokio::sync::watch::Sender<Vec<iroh::endpoint::Connection>>,
        announced: Arc<Mutex<Addr>>,
    }

    async fn start_silent_neighbor() -> SilentNeighbor {
        start_silent_neighbor_joined_through(Vec::new()).await
    }

    async fn start_silent_neighbor_joined_through(bootstrap: Vec<EndpointAddr>) -> SilentNeighbor {
        start_silent_neighbor_holding(secret_key(NEIGHBOR_SEED), bootstrap).await
    }

    /// Starts the neighbor on the card, joined through the nodes.
    async fn start_silent_neighbor_holding(
        card: SecretKey,
        bootstrap: Vec<EndpointAddr>,
    ) -> SilentNeighbor {
        let own_card = wire::WirePublicKey::from(card.public());
        let endpoint = bind_endpoint(card).await;
        let introduces = Arc::new(Mutex::new(Vec::new()));
        let accepted = tokio::sync::watch::Sender::new(Vec::new());
        let announced = Arc::new(Mutex::new(Addr::from_endpoint_report(
            Vec::new(),
            Vec::new(),
        )));
        let neighbor = RecordingNeighbor {
            card: own_card,
            introduces: Arc::clone(&introduces),
            announced: Arc::clone(&announced),
        };
        let bootstrap_ids = bootstrap.iter().map(|address| address.id).collect();
        for address in bootstrap {
            endpoint.replace_address(address);
        }
        let gossip = endpoint.endpoint().spawn_gossip();
        let router = endpoint.endpoint().start_router(|protocols| {
            protocols
                .accept(
                    crate::net::endpoint::DIRECT_ALPN,
                    WatchedServer {
                        server: DirectServer::new(network_keys(), neighbor, &endpoint),
                        accepted: accepted.clone(),
                    },
                )
                .accept(iroh_gossip::ALPN, gossip.clone())
        });
        let topic = NetworkTopic::join(
            &gossip,
            network_keys(),
            secret_key(OWNER_SEED).public(),
            bootstrap_ids,
            Arc::new(RuntimeClock),
        )
        .await
        .unwrap();
        SilentNeighbor {
            _router: router,
            endpoint: endpoint.endpoint().clone(),
            topic,
            address: endpoint.endpoint().addr(),
            introduces,
            accepted,
            announced,
        }
    }

    /// The first connection the neighbor accepted, failing by name when none arrives within the wait.
    async fn first_connection_accepted(
        neighbor: &SilentNeighbor,
        within: Duration,
    ) -> iroh::endpoint::Connection {
        let mut accepted = neighbor.accepted.subscribe();
        let accepted = tokio::time::timeout(
            within,
            accepted.wait_for(|connections| !connections.is_empty()),
        )
        .await
        .unwrap_or_else(|_elapsed| panic!("the neighbor accepted no connection within {within:?}"))
        .unwrap();
        accepted[0].clone()
    }

    /// Waits until the observer lists the neighbor, which it does once it has applied the neighbor's answer to its Introduce, failing with what it holds when the wait ends first.
    async fn neighbor_listed_by(observer: &ObserverHost, within: Duration) {
        let neighbor = wire::WirePublicKey::from(secret_key(NEIGHBOR_SEED).public());
        found_within(
            within,
            "listing of the neighbor by the observer",
            async || {
                observer
                    .rows
                    .read(|table| {
                        table
                            .peers(wall_clock_ms())
                            .any(|peer| peer.card == neighbor)
                    })
                    .then_some(())
            },
        )
        .await
        .unwrap_or_else(|missed| {
            let held: Vec<wire::WirePublicKey> = observer
                .rows
                .read(|table| table.peers(wall_clock_ms()).map(|peer| peer.card).collect());
            panic!("{missed}; it holds {held:?}")
        });
    }

    #[tokio::test]
    async fn spec_3_13_show_peers_introduces_the_observer_without_a_handle_and_lists_what_the_ack_carries()
     {
        let lab = Lab::new("introduce").await;
        let neighbor = start_silent_neighbor().await;
        lab.write_network_config(&[NEIGHBOR_SEED]);
        let mut output = Vec::new();
        let show_peers = ObserverCommand::ShowPeers {
            cards_directory: CardsDirectoryArg::default(),
            network: NetworkFrom::FilesHere(Some(NETWORK_NAME.parse().unwrap())),
            debug: DebugArgs::default(),
        };

        run(
            &show_peers,
            &lab.directories,
            operating_system_filesystem(),
            lab.effects(vec![neighbor.address.clone()], never_interrupted()),
            &mut output,
        )
        .await
        .unwrap();

        let introduces = neighbor.introduces.lock().unwrap().clone();
        assert_ne!(introduces.len(), 0);
        assert!(
            introduces
                .iter()
                .all(|introduce| introduce.handle.is_none() && introduce.public == b"{}")
        );
        assert_eq!(
            String::from_utf8(output).unwrap(),
            format!(
                "{NEIGHBOR_HANDLE}\tonline\ttrue\t{}\n",
                String::from_utf8_lossy(NEIGHBOR_PUBLIC)
            )
        );
        drop(lab);
    }

    /// The socket of this machine the node listens at on IPv4.
    fn socket_here_of(node: &BoundEndpoint) -> SocketAddr {
        let listening = node
            .direct_addresses()
            .into_iter()
            .find(SocketAddr::is_ipv4)
            .unwrap();
        SocketAddr::from((Ipv4Addr::LOCALHOST, listening.port()))
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_12_show_peers_lists_a_session_beside_a_stranger_that_always_answers_first()
     {
        let lab = Lab::new("beside-a-stranger").await;
        lab.write_network_config(&[]);
        let card = card_with_ports_of_its_own(401);
        let sought = card.public();
        let session = start_silent_neighbor_holding(card, Vec::new()).await;
        let stranger =
            start_silent_neighbor_holding(card_with_ports_of_its_own(402), Vec::new()).await;
        let _contested = HeldPorts::of(&sought).contested(
            (0, socket_here_of(&stranger.endpoint)),
            (1, socket_here_of(&session.endpoint)),
        );
        let (effects, operator_effects) = lab.effects(Vec::new(), never_interrupted());
        let effects = ObserverEffects {
            read_registry_keys: Arc::new(move |_network| Ok(vec![sought])),
            ..effects
        };
        let mut output = Vec::new();

        run(
            &ObserverCommand::ShowPeers {
                cards_directory: CardsDirectoryArg::default(),
                network: NetworkFrom::FilesHere(Some(NETWORK_NAME.parse().unwrap())),
                debug: DebugArgs::default(),
            },
            &lab.directories,
            operating_system_filesystem(),
            (effects, operator_effects),
            &mut output,
        )
        .await
        .unwrap();

        assert_eq!(
            String::from_utf8(output).unwrap(),
            format!(
                "{NEIGHBOR_HANDLE}\tonline\ttrue\t{}\n",
                String::from_utf8_lossy(NEIGHBOR_PUBLIC)
            )
        );
        drop(lab);
    }

    #[tokio::test]
    async fn observability_decision_9_show_peers_records_each_introduce_it_sends_to_a_member_by_kind_and_peer()
     {
        let lab = Lab::new("introduce-recorded").await;
        let neighbor = start_silent_neighbor().await;
        lab.write_network_config(&[NEIGHBOR_SEED]);
        let (record, mut recorded) = recorded_events();
        let show_peers = ObserverCommand::ShowPeers {
            cards_directory: CardsDirectoryArg::default(),
            network: NetworkFrom::FilesHere(Some(NETWORK_NAME.parse().unwrap())),
            debug: DebugArgs::default(),
        };

        run(
            &show_peers,
            &lab.directories,
            operating_system_filesystem(),
            lab.effects_recording_to(
                vec![neighbor.address.clone()],
                never_interrupted(),
                crate::net::endpoint::TransportRecord::new(
                    record,
                    crate::net::direct::tests::test_salt(),
                ),
            ),
            &mut Vec::new(),
        )
        .await
        .unwrap();

        recorded_until_introduce_sent_to(
            &mut recorded,
            &neighbor_short_id(),
            |fields| {
                field(fields, OUTCOME_FIELD) == Some(&serde_json::Value::from(ACKNOWLEDGED_OUTCOME))
            },
            SENT_INTRODUCE_WITHIN,
        )
        .await;
        drop(lab);
    }

    async fn next_presence_request(
        topic: &mut NetworkTopic,
        within: Duration,
    ) -> Result<wire::PresenceRequest, WaitMissed> {
        tokio::time::timeout(within, async {
            loop {
                if let Some(Ok(GossipEvent::Payload(payload))) = topic.next_event().await
                    && let Payload::PresenceRequest(request) = Payload::from(*payload)
                {
                    return request;
                }
            }
        })
        .await
        .map_err(|_elapsed| WaitMissed::new("presence request on the neighbor's topic", within))
    }

    /// The observer's presence request taken from the topic, failing by name when none comes within the payload wait.
    async fn observers_presence_request(topic: &mut NetworkTopic) -> wire::PresenceRequest {
        next_presence_request(topic, PAYLOAD_WAIT)
            .await
            .or_fail_the_test()
    }

    /// The `kind` and `peer` fields of an event's fields.
    fn kind_and_peer_of(
        fields: &crate::event::EventFields,
    ) -> (Option<serde_json::Value>, Option<serde_json::Value>) {
        (
            field(fields, KIND_FIELD).cloned(),
            field(fields, PEER_FIELD).cloned(),
        )
    }

    /// The `kind` and `peer` fields of each recorded event of the name, in the order recorded.
    fn kinds_and_peers_recorded_as(
        recorded: &[RecordedEvent],
        name: &str,
    ) -> Vec<(Option<serde_json::Value>, Option<serde_json::Value>)> {
        recorded
            .iter()
            .filter(|(recorded_name, _)| *recorded_name == name)
            .map(|(_, fields)| kind_and_peer_of(fields))
            .collect()
    }

    #[tokio::test]
    async fn spec_3_13_show_peers_sends_one_presence_request_after_joining_and_answers_none() {
        let lab = Lab::new("presence-request").await;
        let mut neighbor = start_silent_neighbor().await;
        lab.write_network_config(&[NEIGHBOR_SEED]);
        let show_peers = ObserverCommand::ShowPeers {
            cards_directory: CardsDirectoryArg::default(),
            network: NetworkFrom::FilesHere(Some(NETWORK_NAME.parse().unwrap())),
            debug: DebugArgs::default(),
        };
        let (record, mut recorded) = recorded_events();
        let effects = lab.effects_recording_every_event_to(
            vec![neighbor.address.clone()],
            never_interrupted(),
            record,
        );
        let mut output = Vec::new();

        let (outcome, sent) = tokio::join!(
            run(
                &show_peers,
                &lab.directories,
                operating_system_filesystem(),
                effects,
                &mut output,
            ),
            async {
                let sent = next_presence_request(&mut neighbor.topic, SPEC_OBSERVER_WAIT).await;
                neighbor
                    .topic
                    .broadcast(
                        &secret_key(NEIGHBOR_SEED),
                        Payload::PresenceRequest(wire::PresenceRequest {
                            v: Version::CURRENT,
                            requester: wire::WirePublicKey::from(
                                secret_key(NEIGHBOR_SEED).public(),
                            ),
                            seq: wall_clock_ms(),
                            mac: ZERO_MAC,
                            sig: ZERO_SIGNATURE,
                        }),
                    )
                    .await
                    .unwrap();
                sent
            }
        );

        outcome.unwrap();
        let recorded_through_the_end = crate::net::direct::tests::recorded_so_far(&mut recorded);
        let presence_request = Some(serde_json::Value::from(PRESENCE_REQUEST_EVENT_KIND));
        assert_eq!(
            sent.or_fail_the_test().requester,
            wire::WirePublicKey::from(secret_key(OBSERVER_SEED).public())
        );
        assert!(
            kinds_and_peers_recorded_as(&recorded_through_the_end, PAYLOAD_ACCEPTED)
                .contains(&(presence_request.clone(), Some(neighbor_short_id()))),
            "show-peers ended before it took the neighbor's presence request: {recorded_through_the_end:?}"
        );
        assert_eq!(
            kinds_and_peers_recorded_as(&recorded_through_the_end, "gossip.payload_broadcast"),
            vec![(presence_request, None)],
            "show-peers broadcast other than one presence request by the time it ended"
        );
        drop(lab);
    }

    /// The direct address the neighbor's presence announces.
    const NEIGHBOR_DIRECT_ADDRESS: &str = "203.0.113.7:4433";
    /// The seq of the neighbor's presence.
    const NEIGHBOR_PRESENCE_SEQ: u64 = 1_000_001;
    /// The seq of the neighbor's departure.
    const NEIGHBOR_DEPARTURE_SEQ: u64 = 1_000_002;
    /// The ts of the neighbor's unreachable report.
    const NEIGHBOR_REPORT_TS: u64 = 1_000_003;
    /// The ts of the neighbor's infrastructure record.
    const NEIGHBOR_RECORD_TS: u64 = 1_000_004;
    /// The seq of the neighbor's presence request.
    const NEIGHBOR_REQUEST_SEQ: u64 = 1_000_005;
    /// The card the neighbor reports unreachable.
    const REPORTED_CARD: wire::WirePublicKey = wire::WirePublicKey::from_bytes([8; 32]);

    /// The address the neighbor's presence announces: one relay and one direct address.
    fn neighbor_address() -> Addr {
        Addr::from_endpoint_report(
            [UNREACHABLE_RELAY.to_owned()],
            [NEIGHBOR_DIRECT_ADDRESS.parse().unwrap()],
        )
    }

    /// One payload of each kind the neighbor signs, every field set to a value no other field holds.
    fn neighbor_payloads() -> [Payload; 5] {
        let card = wire::WirePublicKey::from(secret_key(NEIGHBOR_SEED).public());
        let certificate = crate::crypto::sign_host_certificate(
            &secret_key(OWNER_SEED),
            &secret_key(NEIGHBOR_SEED).public(),
        );
        [
            Payload::Presence(wire::Presence {
                v: Version::CURRENT,
                card,
                handle: NEIGHBOR_HANDLE.to_owned(),
                public: NEIGHBOR_PUBLIC.to_vec(),
                attached: true,
                addr: neighbor_address(),
                seq: NEIGHBOR_PRESENCE_SEQ,
                mac: ZERO_MAC,
                sig: ZERO_SIGNATURE,
            }),
            Payload::Departure(wire::Departure {
                v: Version::CURRENT,
                card,
                seq: NEIGHBOR_DEPARTURE_SEQ,
                mac: ZERO_MAC,
                sig: ZERO_SIGNATURE,
            }),
            Payload::Unreachable(wire::Unreachable {
                v: Version::CURRENT,
                card: REPORTED_CARD,
                reporter: card,
                ts: NEIGHBOR_REPORT_TS,
                mac: ZERO_MAC,
                sig: ZERO_SIGNATURE,
            }),
            Payload::Infrastructure(wire::Infrastructure {
                v: Version::CURRENT,
                host: card,
                relay: wire::WireRelayUrl::try_from(UNREACHABLE_RELAY.to_owned()).unwrap(),
                addr: Addr::from_endpoint_report([UNREACHABLE_RELAY.to_owned()], []),
                ts: NEIGHBOR_RECORD_TS,
                cert: wire::SignatureBytes(certificate.to_bytes()),
                mac: ZERO_MAC,
                sig: ZERO_SIGNATURE,
            }),
            Payload::PresenceRequest(wire::PresenceRequest {
                v: Version::CURRENT,
                requester: card,
                seq: NEIGHBOR_REQUEST_SEQ,
                mac: ZERO_MAC,
                sig: ZERO_SIGNATURE,
            }),
        ]
    }

    /// The mac and signature the payload carries once the neighbor seals it, as lowercase hexadecimal.
    fn mac_and_signature_once_sealed(payload: &Payload) -> (String, String) {
        let sealed = crate::payload::seal_payload(
            &network_keys(),
            &secret_key(NEIGHBOR_SEED),
            payload.clone(),
        )
        .unwrap();
        let (mac, sig) = match wire::decode::<Payload>(&sealed).unwrap() {
            Payload::Presence(presence) => (presence.mac, presence.sig),
            Payload::Departure(departure) => (departure.mac, departure.sig),
            Payload::Unreachable(report) => (report.mac, report.sig),
            Payload::Infrastructure(record) => (record.mac, record.sig),
            Payload::PresenceRequest(request) => (request.mac, request.sig),
        };
        (HEXLOWER.encode(mac.as_bytes()), HEXLOWER.encode(&sig.0))
    }

    /// The line `tail` must print for each of the neighbor's payloads, every field in its spec 3.7 order.
    fn whole_payload_lines() -> Vec<String> {
        let card = HEXLOWER.encode(secret_key(NEIGHBOR_SEED).public().as_bytes());
        let payloads = neighbor_payloads();
        let [presence, departure, report, record, request] =
            payloads.each_ref().map(mac_and_signature_once_sealed);
        let certificate = HEXLOWER.encode(
            &crate::crypto::sign_host_certificate(
                &secret_key(OWNER_SEED),
                &secret_key(NEIGHBOR_SEED).public(),
            )
            .to_bytes(),
        );
        vec![
            format!(
                "presence\t1\t{card}\t{NEIGHBOR_HANDLE}\t{}\ttrue\t{{\"relays\":[\"{UNREACHABLE_RELAY}\"],\"direct\":[\"{NEIGHBOR_DIRECT_ADDRESS}\"]}}\t{NEIGHBOR_PRESENCE_SEQ}\t{}\t{}\n",
                String::from_utf8_lossy(NEIGHBOR_PUBLIC),
                presence.0,
                presence.1
            ),
            format!(
                "departure\t1\t{card}\t{NEIGHBOR_DEPARTURE_SEQ}\t{}\t{}\n",
                departure.0, departure.1
            ),
            format!(
                "unreachable\t1\t{}\t{card}\t{NEIGHBOR_REPORT_TS}\t{}\t{}\n",
                HEXLOWER.encode(REPORTED_CARD.as_bytes()),
                report.0,
                report.1
            ),
            format!(
                "infrastructure\t1\t{card}\t{UNREACHABLE_RELAY}\t{{\"relays\":[\"{UNREACHABLE_RELAY}\"],\"direct\":[]}}\t{NEIGHBOR_RECORD_TS}\t{certificate}\t{}\t{}\n",
                record.0, record.1
            ),
            format!(
                "presence-request\t1\t{card}\t{NEIGHBOR_REQUEST_SEQ}\t{}\t{}\n",
                request.0, request.1
            ),
        ]
    }

    /// Spec 3.13, tail: each gossip payload prints whole, `addr` and `relay` included, as it arrives.
    #[tokio::test]
    async fn spec_3_13_tail_prints_every_field_of_each_gossip_payload_as_it_arrives() {
        let lab = Lab::new("tail-whole").await;
        let mut neighbor = start_silent_neighbor().await;
        lab.write_network_config(&[NEIGHBOR_SEED]);
        let output = SharedOutput::default();
        let mut tail_output = output.clone();
        let (interrupt, interrupted) = tokio::sync::oneshot::channel::<()>();
        let wanted_lines = whole_payload_lines();
        let tail = ObserverCommand::Tail {
            cards_directory: CardsDirectoryArg::default(),
            network: NetworkFrom::FilesHere(NETWORK_NAME.parse().unwrap()),
            debug: DebugArgs::default(),
        };

        let (tail_result, ()) = tokio::join!(
            run(
                &tail,
                &lab.directories,
                operating_system_filesystem(),
                lab.effects(
                    vec![neighbor.address.clone()],
                    Box::pin(async move { drop(interrupted.await) }),
                ),
                &mut tail_output,
            ),
            async {
                observers_presence_request(&mut neighbor.topic).await;
                for payload in neighbor_payloads() {
                    neighbor
                        .topic
                        .broadcast(&secret_key(NEIGHBOR_SEED), payload)
                        .await
                        .unwrap();
                }
                tokio::time::timeout(
                    PAYLOAD_WAIT,
                    output.holds(|text| wanted_lines.iter().all(|line| text.contains(line))),
                )
                .await
                .unwrap_or_else(|_elapsed| {
                    panic!("not every payload line was printed within {PAYLOAD_WAIT:?}")
                });
                interrupt.send(()).unwrap_or_default();
            }
        );

        tail_result.unwrap();
        assert_eq!(output.text(), wanted_lines.concat());
        drop(lab);
    }

    /// The wall clock of the observer in the tests that read its gossip events, in milliseconds since the Unix epoch.
    const OBSERVER_CLOCK_MS: u64 = 1_800_000_000_000;
    const SPEC_ANNOUNCEMENT_MAX_AGE_MS: u64 = 300_000;
    /// Bytes no payload decodes from.
    const NOT_A_PAYLOAD: &[u8] = b"not a payload";

    /// The five-byte id of the neighbor's card as the events file writes it.
    fn neighbor_short_id() -> serde_json::Value {
        short_id_field(&secret_key(NEIGHBOR_SEED).public())
    }

    /// The fields of a payload the neighbor signed, named by its handle, with its stamp.
    fn neighbor_payload_fields(
        kind: &str,
        stamp: (&'static str, u64),
    ) -> crate::event::EventFields {
        vec![
            ("kind", serde_json::Value::from(kind)),
            ("peer", neighbor_short_id()),
            ("handle", serde_json::Value::from(NEIGHBOR_HANDLE)),
            (stamp.0, serde_json::Value::from(stamp.1)),
        ]
    }

    /// The neighbor's payloads the observer judges by its clock: a fresh Presence, a Departure past the announcement max age, its host record and a presence request.
    fn payloads_judged_at_the_observer_clock() -> [Payload; 4] {
        let [_, _, _, record, request] = neighbor_payloads();
        let card = wire::WirePublicKey::from(secret_key(NEIGHBOR_SEED).public());
        [
            Payload::Presence(wire::Presence {
                v: Version::CURRENT,
                card,
                handle: NEIGHBOR_HANDLE.to_owned(),
                public: NEIGHBOR_PUBLIC.to_vec(),
                attached: true,
                addr: neighbor_address(),
                seq: OBSERVER_CLOCK_MS - 1,
                mac: ZERO_MAC,
                sig: ZERO_SIGNATURE,
            }),
            Payload::Departure(wire::Departure {
                v: Version::CURRENT,
                card,
                seq: OBSERVER_CLOCK_MS - SPEC_ANNOUNCEMENT_MAX_AGE_MS - 1,
                mac: ZERO_MAC,
                sig: ZERO_SIGNATURE,
            }),
            record,
            request,
        ]
    }

    #[tokio::test]
    async fn observability_decision_9_tail_records_its_join_its_request_its_neighbor_and_each_payload_taken_or_dropped_by_rule()
     {
        let lab = Lab::new("tail-recorded").await;
        let mut neighbor = start_silent_neighbor().await;
        lab.write_network_config(&[NEIGHBOR_SEED]);
        let (record, mut recorded) = recorded_events();
        let (interrupt, interrupted) = tokio::sync::oneshot::channel::<()>();
        let (mut effects, operator_effects) = lab.effects(
            vec![neighbor.address.clone()],
            Box::pin(async move { drop(interrupted.await) }),
        );
        effects.clock = Arc::new(|| OBSERVER_CLOCK_MS);
        effects.report = record;
        let tail = ObserverCommand::Tail {
            cards_directory: CardsDirectoryArg::default(),
            network: NetworkFrom::FilesHere(NETWORK_NAME.parse().unwrap()),
            debug: DebugArgs::default(),
        };
        let expected = vec![
            ("gossip.topic_joined", Vec::new()),
            (
                "gossip.payload_broadcast",
                vec![
                    ("kind", serde_json::Value::from(PRESENCE_REQUEST_EVENT_KIND)),
                    ("seq", serde_json::Value::from(OBSERVER_CLOCK_MS)),
                ],
            ),
            ("gossip.neighbor_up", vec![("peer", neighbor_short_id())]),
            (
                PAYLOAD_ACCEPTED,
                neighbor_payload_fields(PRESENCE_EVENT_KIND, ("seq", OBSERVER_CLOCK_MS - 1)),
            ),
            ("gossip.payload_dropped", {
                let mut fields = neighbor_payload_fields(
                    "departure",
                    ("seq", OBSERVER_CLOCK_MS - SPEC_ANNOUNCEMENT_MAX_AGE_MS - 1),
                );
                fields.push(("rule", serde_json::Value::from("older_than_max_age")));
                fields
            }),
            (
                PAYLOAD_ACCEPTED,
                neighbor_payload_fields("infrastructure", ("ts", NEIGHBOR_RECORD_TS)),
            ),
            (
                PAYLOAD_ACCEPTED,
                neighbor_payload_fields(PRESENCE_REQUEST_EVENT_KIND, ("seq", NEIGHBOR_REQUEST_SEQ)),
            ),
            (
                "gossip.payload_dropped",
                vec![("rule", serde_json::Value::from("malformed"))],
            ),
        ];
        let mut printed = Vec::new();

        let (tail_result, gossip) = tokio::join!(
            run(
                &tail,
                &lab.directories,
                operating_system_filesystem(),
                (effects, operator_effects),
                &mut printed,
            ),
            async {
                observers_presence_request(&mut neighbor.topic).await;
                for payload in payloads_judged_at_the_observer_clock() {
                    neighbor
                        .topic
                        .broadcast(&secret_key(NEIGHBOR_SEED), payload)
                        .await
                        .unwrap();
                }
                neighbor
                    .topic
                    .broadcast_bytes(NOT_A_PAYLOAD.to_vec())
                    .await
                    .unwrap();
                let gossip = gossip_events_recorded_until(
                    &mut recorded,
                    |gathered| gathered.len() >= expected.len(),
                    PAYLOAD_WAIT,
                )
                .await
                .or_fail_the_test();
                interrupt.send(()).unwrap_or_default();
                gossip
            }
        );

        tail_result.unwrap();
        assert_eq!(gossip, expected);
        drop(lab);
    }

    #[tokio::test(start_paused = true)]
    async fn observability_decisions_9_and_13_tail_records_its_socket_and_gossip_counters_at_its_start_then_every_60_s_while_it_runs()
     {
        let lab = Lab::new("tail-counters").await;
        lab.write_network_config(&[NEIGHBOR_SEED]);
        let (record, mut recorded) = recorded_events();
        let (interrupt, interrupted) = tokio::sync::oneshot::channel::<()>();
        let (mut effects, operator_effects) =
            lab.effects(Vec::new(), Box::pin(async move { drop(interrupted.await) }));
        effects.report = record;
        let tail = ObserverCommand::Tail {
            cards_directory: CardsDirectoryArg::default(),
            network: NetworkFrom::FilesHere(NETWORK_NAME.parse().unwrap()),
            debug: DebugArgs::default(),
        };
        let mut printed = Vec::new();

        let (tail_result, (at_start, first, second)) = tokio::join!(
            run(
                &tail,
                &lab.directories,
                operating_system_filesystem(),
                (effects, operator_effects),
                &mut printed,
            ),
            async {
                let at_start =
                    crate::net::direct::tests::next_counters_snapshot(&mut recorded).await;
                let first = crate::net::direct::tests::next_counters_snapshot(&mut recorded).await;
                let second = crate::net::direct::tests::next_counters_snapshot(&mut recorded).await;
                interrupt.send(()).unwrap_or_default();
                (at_start, first, second)
            }
        );

        tail_result.unwrap();
        assert_eq!(
            second.0.duration_since(first.0),
            SPEC_STATE_SNAPSHOT_INTERVAL
        );
        for ((_at, fields), moment) in [
            (&at_start, START_MOMENT),
            (&first, INTERVAL_MOMENT),
            (&second, INTERVAL_MOMENT),
        ] {
            assert!(was_taken_at(fields, moment), "{fields:?}");
            let names: Vec<&str> = fields.iter().map(|(name, _)| *name).collect();
            assert!(names.contains(&"socket.recv_datagrams"), "{names:?}");
            assert!(names.contains(&"gossip.neighbor_up"), "{names:?}");
        }
        drop(lab);
    }

    /// The longest an observer takes to act once its handed clock reads a deadline, which the runtime's timer would never reach on a clock an hour ahead.
    const ONCE_THE_CLOCK_READS_IT_WITHIN: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn observability_decisions_9_and_13_tail_records_its_counters_once_its_handed_clock_reads_60_s_past_its_start_and_again_60_s_past_that_reading()
     {
        let lab = Lab::new("tail-counters-on-the-clock").await;
        lab.write_network_config(&[NEIGHBOR_SEED]);
        let clock = StandingClock::standing_an_hour_ahead();
        let (record, mut recorded) = recorded_events();
        let (interrupt, interrupted) = tokio::sync::oneshot::channel::<()>();
        let (mut effects, operator_effects) =
            lab.effects(Vec::new(), Box::pin(async move { drop(interrupted.await) }));
        effects.report = record;
        effects.monotonic = clock.monotonic();
        let tail = ObserverCommand::Tail {
            cards_directory: CardsDirectoryArg::default(),
            network: NetworkFrom::FilesHere(NETWORK_NAME.parse().unwrap()),
            debug: DebugArgs::default(),
        };
        let mut printed = Vec::new();

        let (tail_result, (before_the_first, at_the_intervals)) = tokio::join!(
            run(
                &tail,
                &lab.directories,
                operating_system_filesystem(),
                (effects, operator_effects),
                &mut printed,
            ),
            async {
                next_recorded_meeting(
                    &mut recorded,
                    STATE_COUNTERS,
                    |_fields| true,
                    ONCE_THE_CLOCK_READS_IT_WITHIN,
                )
                .await
                .or_fail_the_test();
                let mut asked = deadline_of_the_gossip_join_timeout(&clock);
                let (before_the_first, at_the_first_interval) = counters_snapshot_one_interval_on(
                    &clock,
                    &mut recorded,
                    "tail's first interval counters",
                    &mut asked,
                    |_fields| true,
                )
                .await;
                let (_, at_the_second_interval) = counters_snapshot_one_interval_on(
                    &clock,
                    &mut recorded,
                    "tail's second interval counters",
                    &mut asked,
                    |_fields| true,
                )
                .await;
                interrupt.send(()).unwrap_or_default();
                (
                    before_the_first,
                    [at_the_first_interval, at_the_second_interval],
                )
            }
        );

        tail_result.unwrap();
        let counters_before_the_first: Vec<&RecordedEvent> = before_the_first
            .iter()
            .filter(|(name, _fields)| *name == STATE_COUNTERS)
            .collect();
        assert!(
            counters_before_the_first.is_empty(),
            "counters recorded before the clock read the first interval due: {counters_before_the_first:?}"
        );
        for at_the_interval in at_the_intervals {
            assert!(
                was_taken_at(&at_the_interval, INTERVAL_MOMENT),
                "{at_the_interval:?}"
            );
        }
        drop(lab);
    }

    #[tokio::test]
    async fn spec_3_8_show_peers_ends_once_its_handed_clock_reads_the_observer_wait_past_its_join_timeout()
     {
        let lab = Lab::new("show-peers-on-the-clock").await;
        lab.write_network_config(&[NEIGHBOR_SEED]);
        let clock = StandingClock::standing_an_hour_ahead();
        let started = clock.now();
        let join_timed_out = later_by(started, SPEC_JOIN_TIMEOUT);
        let observer_wait_over = later_by(join_timed_out, SPEC_OBSERVER_WAIT);
        let (record, mut recorded) = recorded_events();
        let (mut effects, operator_effects) = lab.effects(Vec::new(), never_interrupted());
        effects.report = record;
        effects.monotonic = clock.monotonic();
        let show_peers = ObserverCommand::ShowPeers {
            cards_directory: CardsDirectoryArg::default(),
            network: NetworkFrom::FilesHere(Some(NETWORK_NAME.parse().unwrap())),
            debug: DebugArgs::default(),
        };
        let mut printed = Vec::new();

        let (shown, ()) = tokio::try_join!(
            answered_within(
                ONCE_THE_CLOCK_READS_IT_WITHIN,
                "end of show-peers once the clock read the observer wait past its join timeout",
                run(
                    &show_peers,
                    &lab.directories,
                    operating_system_filesystem(),
                    (effects, operator_effects),
                    &mut printed,
                ),
            ),
            async {
                next_recorded_meeting(
                    &mut recorded,
                    STATE_COUNTERS,
                    |_fields| true,
                    ONCE_THE_CLOCK_READS_IT_WITHIN,
                )
                .await?;
                clock.move_forward(SPEC_JOIN_TIMEOUT);
                clock
                    .asked_exactly(
                        "show-peers' observer wait",
                        &BTreeSet::from([
                            join_timed_out,
                            observer_wait_over,
                            later_by(started, SPEC_STATE_SNAPSHOT_INTERVAL),
                        ]),
                    )
                    .await;
                clock.move_forward(SPEC_OBSERVER_WAIT);
                Ok::<(), WaitMissed>(())
            }
        )
        .or_fail_the_test();

        shown.unwrap();
        drop(lab);
    }

    const CLOCK_STEP_PAST_ANY_SILENCE: Duration = Duration::from_secs(3600);
    const SUPERSEDED_CLOSE_WAIT: Duration = Duration::from_secs(5);
    /// How far past every `IntroduceAck` the observer's clock is moved before the member's next Presence, the span within which a drop at an ack would show.
    const ACK_DROP_WOULD_SHOW_WITHIN: Duration = Duration::from_millis(500);
    const CONNECTION_OPENED_EVENT: &str = "transport.connection_opened";
    const CONNECTION_CLOSED_EVENT: &str = "transport.connection_closed";
    const CONNECTION_FIELD: &str = "connection";
    const PATH_SELECTED_EVENT: &str = "transport.path_selected";
    const PATH_OPENED_EVENT: &str = "transport.path_opened";
    const PEER_FIELD: &str = "peer";
    const PROTOCOL_FIELD: &str = "protocol";
    const KIND_FIELD: &str = "kind";
    const SEQ_FIELD: &str = "seq";
    const CONNECTION_SOURCE_FIELD: &str = "connection_source";
    const DIRECT_PROTOCOL: &str = "direct";
    const HELD_CONNECTION_SOURCE: &str = "held";
    const PRESENCE_EVENT_KIND: &str = "presence";
    const PRESENCE_REQUEST_EVENT_KIND: &str = "presence_request";
    const OUTCOME_FIELD: &str = "outcome";
    const ACKNOWLEDGED_OUTCOME: &str = "acknowledged";
    /// The seq of the neighbor's presence request the observer takes once it has the answers of both its Introduces, before its clock moves.
    const REQUEST_SEQ_BEFORE_THE_MOVE: u64 = 1_000_006;
    /// The seq of the neighbor's presence request the observer takes once its clock has moved past every ack.
    const REQUEST_SEQ_AFTER_THE_MOVE: u64 = 1_000_007;
    const ONLINE_COLUMN: &str = "\tonline\t";
    const GONE_COLUMN: &str = "\tgone\t";

    const UNREACHABLE_COLUMN: &str = "\tunreachable\t";
    const SAME_ROWS_WAIT: Duration = Duration::from_secs(5);
    const SPEC_GONE_PROCESS_SILENCE: Duration = Duration::from_millis(1500);
    const HEARING_SAMPLE_INTERVAL: Duration = Duration::from_millis(250);

    /// A monotonic clock that stands still until released, then moves an hour on at every reading, so every connection the observer holds reads as long silent whenever it is judged once the connections have passed the gate.
    #[derive(Clone)]
    struct ClockLeapingOnceReleased {
        standing: StandingClock,
        leaping: Arc<OnceLock<LeapingClock>>,
    }

    impl ClockLeapingOnceReleased {
        /// The clock standing at the runtime's now, not yet released.
        fn standing() -> Self {
            Self {
                standing: StandingClock::standing_now(),
                leaping: Arc::default(),
            }
        }

        /// From the next reading on, the clock moves an hour on at every reading, starting at the runtime's now.
        fn release_into_leaping(&self) {
            assert!(
                self.leaping
                    .set(LeapingClock::leaping_by(CLOCK_STEP_PAST_ANY_SILENCE))
                    .is_ok(),
                "the clock was released twice"
            );
        }

        /// The clock as a node or a register takes it.
        fn monotonic(&self) -> MonotonicClock {
            Arc::new(self.clone())
        }
    }

    impl MonotonicTime for ClockLeapingOnceReleased {
        fn now(&self) -> tokio::time::Instant {
            self.leaping
                .get()
                .map_or_else(|| self.standing.now(), MonotonicTime::now)
        }

        fn reached(
            &self,
            deadline: tokio::time::Instant,
        ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            self.leaping.get().map_or_else(
                || self.standing.reached(deadline),
                |leaping| leaping.reached(deadline),
            )
        }

        fn slept(&self) -> Duration {
            self.leaping
                .get()
                .map_or_else(|| self.standing.slept(), MonotonicTime::slept)
        }

        fn world_reached(
            &self,
            deadline: WorldInstant,
        ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            self.leaping.get().map_or_else(
                || self.standing.world_reached(deadline),
                |leaping| leaping.world_reached(deadline),
            )
        }
    }

    /// The answer the connection gives to the sealed request, or the failure that ended the exchange first.
    async fn exchange_on(
        connection: &iroh::endpoint::Connection,
        request: wire::Request,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
        let sealed = crate::payload::seal_request(&network_keys(), request).unwrap();
        let (mut send, mut receive) = connection.open_bi().await?;
        send.write_all(&sealed).await?;
        send.finish()?;
        Ok(receive.read_to_end(wire::WIRE_LIMIT_BYTES).await?)
    }

    /// The answer the connection gives to the request, failing by name when the connection neither answers nor fails within the payload wait, and with the failure when it fails.
    async fn answer_on(connection: &iroh::endpoint::Connection, request: wire::Request) -> Vec<u8> {
        answered_within(
            PAYLOAD_WAIT,
            "answer of the connection to the request",
            exchange_on(connection, request),
        )
        .await
        .or_fail_the_test()
        .unwrap_or_else(|failure| panic!("the connection failed instead of answering: {failure}"))
    }

    /// Whether the connection carries the request and returns an answer, a closed connection answering nothing, failing by name when the connection neither answers nor fails within the payload wait.
    async fn probe_answered_on(
        connection: &iroh::endpoint::Connection,
        request: wire::Request,
    ) -> bool {
        answered_within(
            PAYLOAD_WAIT,
            "answer or failure of the probe on the live direct connection",
            exchange_on(connection, request),
        )
        .await
        .or_fail_the_test()
        .is_ok()
    }

    fn introduce_from_neighbor() -> wire::Request {
        wire::Request::Introduce(Introduce {
            v: Version::CURRENT,
            handle: Some(NEIGHBOR_HANDLE.to_owned()),
            public: NEIGHBOR_PUBLIC.to_vec(),
            attached: true,
            addr: Addr::from_endpoint_report(Vec::new(), Vec::new()),
            mac: ZERO_MAC,
        })
    }

    fn probe_from_neighbor() -> wire::Request {
        wire::Request::Probe(wire::Probe {
            v: Version::CURRENT,
            nonce: PROBE_NONCE,
            mac: ZERO_MAC,
        })
    }

    #[tokio::test]
    async fn spec_3_8_an_observer_judges_the_silence_of_its_accepted_connections_on_the_monotonic_clock_it_is_handed()
     {
        let lab = Lab::new("observer-clock").await;
        let mut neighbor = start_silent_neighbor().await;
        lab.write_network_config(&[NEIGHBOR_SEED]);
        let (interrupt, interrupted) = tokio::sync::oneshot::channel::<()>();
        let (mut effects, operator_effects) = lab.effects(
            vec![neighbor.address.clone()],
            Box::pin(async move { drop(interrupted.await) }),
        );
        let clock = ClockLeapingOnceReleased::standing();
        effects.monotonic = clock.monotonic();
        let tail = ObserverCommand::Tail {
            cards_directory: CardsDirectoryArg::default(),
            network: NetworkFrom::FilesHere(NETWORK_NAME.parse().unwrap()),
            debug: DebugArgs::default(),
        };
        let mut tail_output = Vec::new();

        let (tail_result, earlier_closed) = tokio::join!(
            run(
                &tail,
                &lab.directories,
                operating_system_filesystem(),
                (effects, operator_effects),
                &mut tail_output,
            ),
            async {
                observers_presence_request(&mut neighbor.topic).await;
                let observer = secret_key(OBSERVER_SEED).public();
                let earlier = neighbor
                    .endpoint
                    .connect(observer, crate::net::endpoint::DIRECT_ALPN)
                    .await
                    .unwrap();
                answer_on(&earlier, probe_from_neighbor()).await;
                let introducing = neighbor
                    .endpoint
                    .connect(observer, crate::net::endpoint::DIRECT_ALPN)
                    .await
                    .unwrap();
                clock.release_into_leaping();
                let closed = found_within(
                    SUPERSEDED_CLOSE_WAIT,
                    "close of the earlier connection at an Introduce that finds nothing come on it since the last sample",
                    async || {
                        answer_on(&introducing, introduce_from_neighbor()).await;
                        earlier.close_reason()
                    },
                )
                .await;
                interrupt.send(()).unwrap_or_default();
                closed
            }
        );

        tail_result.unwrap();
        let earlier_closed = earlier_closed.or_fail_the_test();
        let iroh::endpoint::ConnectionError::ApplicationClosed(close) = earlier_closed else {
            panic!("the observer did not close the earlier connection: {earlier_closed:?}");
        };
        assert_eq!(
            close.error_code,
            iroh::endpoint::VarInt::from_u32(crate::net::direct::SUPERSEDED_CONNECTION_CLOSE_CODE)
        );
        drop(lab);
    }

    /// A Presence of the neighbor carrying the address, newer than any it sent before.
    fn neighbor_presence_announcing(addr: Addr) -> Payload {
        neighbor_presence_announcing_at(addr, wall_clock_ms())
    }

    /// A Presence of the neighbor carrying the address and the seq.
    fn neighbor_presence_announcing_at(addr: Addr, seq: u64) -> Payload {
        Payload::Presence(wire::Presence {
            v: Version::CURRENT,
            card: wire::WirePublicKey::from(secret_key(NEIGHBOR_SEED).public()),
            handle: NEIGHBOR_HANDLE.to_owned(),
            public: NEIGHBOR_PUBLIC.to_vec(),
            attached: true,
            addr,
            seq,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    /// An Unreachable report the neighbor signs about itself, stamped now.
    fn neighbor_reporting_itself_unreachable() -> Payload {
        let neighbor = wire::WirePublicKey::from(secret_key(NEIGHBOR_SEED).public());
        Payload::Unreachable(wire::Unreachable {
            v: Version::CURRENT,
            card: neighbor,
            reporter: neighbor,
            ts: wall_clock_ms(),
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    /// The neighbor's Departure, its seq stamped now.
    fn neighbor_departing() -> Payload {
        Payload::Departure(wire::Departure {
            v: Version::CURRENT,
            card: wire::WirePublicKey::from(secret_key(NEIGHBOR_SEED).public()),
            seq: wall_clock_ms(),
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    /// A process under the neighbor's card that is gone the way a killed process is: the runtime it ran on is no longer driven, so its connection falls silent and no close is ever sent.
    struct GoneProcess {
        runtime: tokio::runtime::Runtime,
        endpoint: NodeEndpoint,
        connection: iroh::endpoint::Connection,
    }

    impl GoneProcess {
        /// Runs a second process under the neighbor's card on a runtime of its own, introduces it to the observer on a direct connection, then stops driving it.
        async fn introduced_to(observer: EndpointAddr) -> Self {
            tokio::task::spawn_blocking(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let (endpoint, connection) = runtime.block_on(async {
                    let endpoint = bind_endpoint(secret_key(NEIGHBOR_SEED)).await;
                    let observer_id = observer.id;
                    endpoint.replace_address(observer);
                    let connection = endpoint
                        .endpoint()
                        .connect(observer_id, crate::net::endpoint::DIRECT_ALPN)
                        .await
                        .unwrap();
                    answer_on(&connection, introduce_from_neighbor()).await;
                    (endpoint, connection)
                });
                Self {
                    runtime,
                    endpoint,
                    connection,
                }
            })
            .await
            .unwrap()
        }

        /// Drives the process again only to read how the observer ended its connection, none when it did not end within the wait.
        #[must_use]
        async fn connection_end_within(
            self,
            within: Duration,
        ) -> Option<iroh::endpoint::ConnectionError> {
            tokio::task::spawn_blocking(move || {
                let Self {
                    runtime,
                    endpoint,
                    connection,
                } = self;
                let ended = runtime.block_on(async {
                    tokio::time::timeout(within, connection.closed()).await.ok()
                });
                drop(runtime);
                drop((endpoint, connection));
                ended
            })
            .await
            .unwrap()
        }
    }

    /// Has the neighbor broadcast a Presence of that seq and waits until the observer records it as accepted, failing by the event's name when it does not within the payload wait, and returns every event recorded before the acceptance.
    async fn events_before_the_observer_accepts_the_neighbors_presence_at_seq(
        neighbor: &SilentNeighbor,
        recorded: &mut tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        seq: u64,
    ) -> Vec<RecordedEvent> {
        neighbor
            .topic
            .broadcast(
                &secret_key(NEIGHBOR_SEED),
                neighbor_presence_announcing_at(neighbor_address(), seq),
            )
            .await
            .unwrap();
        recorded_until(
            recorded,
            PAYLOAD_ACCEPTED,
            |fields| {
                field(fields, KIND_FIELD) == Some(&serde_json::Value::from(PRESENCE_EVENT_KIND))
                    && field(fields, SEQ_FIELD) == Some(&serde_json::Value::from(seq))
            },
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test()
        .0
    }

    /// Whether the events hold a path selected on the connection, which iroh records only when it moves its selection onto one of that connection's paths.
    fn selects_a_path_of(events: &[RecordedEvent], connection: ConnectionId) -> bool {
        events.iter().any(|(name, fields)| {
            *name == PATH_SELECTED_EVENT
                && field(fields, CONNECTION_FIELD)
                    == Some(&serde_json::Value::from(connection.value()))
        })
    }

    #[test]
    fn spec_3_8_selects_a_path_of_tells_the_connection_whose_path_was_selected_from_every_other_event()
     {
        const SELECTED_CONNECTION: ConnectionId = ConnectionId::numbered(7);
        const OTHER_CONNECTION: ConnectionId = ConnectionId::numbered(9);
        let selected = |connection: ConnectionId| {
            (
                PATH_SELECTED_EVENT,
                vec![(
                    CONNECTION_FIELD,
                    serde_json::Value::from(connection.value()),
                )],
            )
        };
        let other_event = (
            PATH_OPENED_EVENT,
            vec![(
                CONNECTION_FIELD,
                serde_json::Value::from(SELECTED_CONNECTION.value()),
            )],
        );

        assert!(selects_a_path_of(
            &[other_event.clone(), selected(SELECTED_CONNECTION)],
            SELECTED_CONNECTION
        ));
        assert!(!selects_a_path_of(
            &[other_event, selected(OTHER_CONNECTION)],
            SELECTED_CONNECTION
        ));
        assert!(!selects_a_path_of(&[], SELECTED_CONNECTION));
    }

    /// What the observer did and showed in one restart of the neighbor's process whose setup held: every live connection of the card reported a selected path and none was selected on the gone process's connection.
    struct RestartObserved {
        earlier_closed: Option<iroh::endpoint::ConnectionError>,
        live_direct_answered_after_the_close: bool,
        neighbor_events: Vec<GossipEvent>,
    }

    /// The card of the silent neighbor, the public key of its seed.
    fn neighbors_card() -> wire::WirePublicKey {
        wire::WirePublicKey::from(secret_key(NEIGHBOR_SEED).public())
    }

    /// The identifiers of the connections the register holds to or from the neighbor's card, in the order held.
    fn connections_held_of_the_neighbor(register: &HeldConnections) -> Vec<ConnectionId> {
        register
            .held_connection_facts_of(neighbors_card())
            .into_iter()
            .map(|held| held.id)
            .collect()
    }

    /// The one connection to or from the neighbor's card the register accepted since it held those before, failing by the setup's name when it accepted none or several.
    fn connection_accepted_since(
        register: &HeldConnections,
        before: &[ConnectionId],
    ) -> ConnectionId {
        let accepted: Vec<ConnectionId> = register
            .held_connection_facts_of(neighbors_card())
            .into_iter()
            .filter(|held| {
                !before.contains(&held.id) && held.direction == Some(Direction::Accepted)
            })
            .map(|held| held.id)
            .collect();
        let [gone_process_connection] = accepted.as_slice() else {
            panic!(
                "setup: the Introduce left the observer holding {} new accepted connections of the card, not one",
                accepted.len()
            )
        };
        *gone_process_connection
    }

    /// Whether every connection to or from the neighbor's card the register holds but the gone process's reports a path iroh selected.
    fn live_connections_report_a_selected_path(
        register: &HeldConnections,
        gone_process_connection: ConnectionId,
    ) -> bool {
        register
            .held_connection_facts_of(neighbors_card())
            .into_iter()
            .filter(|held| held.id != gone_process_connection)
            .all(|held| held.reports_a_selected_path)
    }

    /// Ends the observation of an attempt whose setup iroh left unfit, and drops the gone process on a thread that may block.
    async fn abandon_attempt(earlier: GoneProcess, interrupt: tokio::sync::oneshot::Sender<()>) {
        interrupt.send(()).unwrap_or_default();
        drop(earlier.connection_end_within(Duration::ZERO).await);
    }

    /// One restart of the neighbor's process observed from a fresh observer, none when iroh left a live connection of the card without a selected path before the clock moved or before the second Presence, or recorded a path selected on the gone process's connection before that Presence was accepted.
    async fn attempt_restart_observation() -> Option<RestartObserved> {
        let lab = Lab::new("observer-restart").await;
        let mut neighbor = start_silent_neighbor().await;
        lab.write_network_config(&[NEIGHBOR_SEED]);
        let (interrupt, interrupted) = tokio::sync::oneshot::channel::<()>();
        let (record, mut recorded) = recorded_events();
        let (mut effects, _operator_effects) = lab.effects_recording_every_event_to(
            vec![neighbor.address.clone()],
            Box::pin(async move { drop(interrupted.await) }),
            record,
        );
        let observer_clock = StandingClock::standing_an_hour_ahead();
        effects.monotonic = observer_clock.monotonic();
        let setup = setup_of(&lab, &effects);
        let observation = join_as_observer(setup, effects).await.unwrap();
        let observer_address = observation.endpoint.endpoint().addr();
        let register = observation.endpoint.held_connections();
        let mut tail_output = Vec::new();

        let (tail_result, observed) = tokio::join!(observation.tail(&mut tail_output), async {
            observers_presence_request(&mut neighbor.topic).await;
            let first_seq = wall_clock_ms();
            let observer = secret_key(OBSERVER_SEED).public();
            let held_before_the_gone_process = connections_held_of_the_neighbor(&register);
            let earlier = GoneProcess::introduced_to(observer_address).await;
            let gone_process_connection =
                connection_accepted_since(&register, &held_before_the_gone_process);
            let live_direct = neighbor
                .endpoint
                .connect(observer, crate::net::endpoint::DIRECT_ALPN)
                .await
                .unwrap();
            answer_on(&live_direct, probe_from_neighbor()).await;
            if !live_connections_report_a_selected_path(&register, gone_process_connection) {
                abandon_attempt(earlier, interrupt).await;
                return None;
            }
            observer_clock.move_forward(HEARING_SAMPLE_INTERVAL);
            observer_clock
                .asked_to_wake(
                    "the hearing sample after the first",
                    observer_clock
                        .monotonic()
                        .now()
                        .checked_add(HEARING_SAMPLE_INTERVAL)
                        .unwrap(),
                )
                .await;
            events_before_the_observer_accepts_the_neighbors_presence_at_seq(
                &neighbor,
                &mut recorded,
                first_seq,
            )
            .await;
            observer_clock
                .move_forward(SPEC_GONE_PROCESS_SILENCE.saturating_add(HEARING_SAMPLE_INTERVAL));
            answer_on(&live_direct, probe_from_neighbor()).await;
            if !live_connections_report_a_selected_path(&register, gone_process_connection) {
                abandon_attempt(earlier, interrupt).await;
                return None;
            }
            let recorded_before_the_second_presence_was_accepted =
                events_before_the_observer_accepts_the_neighbors_presence_at_seq(
                    &neighbor,
                    &mut recorded,
                    first_seq.saturating_add(1),
                )
                .await;
            if selects_a_path_of(
                &recorded_before_the_second_presence_was_accepted,
                gone_process_connection,
            ) {
                abandon_attempt(earlier, interrupt).await;
                return None;
            }
            let earlier_closed = earlier.connection_end_within(SUPERSEDED_CLOSE_WAIT).await;
            let live_direct_answered_after_the_close =
                probe_answered_on(&live_direct, probe_from_neighbor()).await;
            events_before_the_observer_accepts_the_neighbors_presence_at_seq(
                &neighbor,
                &mut recorded,
                first_seq.saturating_add(2),
            )
            .await;
            let mut neighbor_events = Vec::new();
            while let Ok(Some(Ok(event))) =
                tokio::time::timeout(Duration::ZERO, neighbor.topic.next_event()).await
            {
                neighbor_events.push(event);
            }
            interrupt.send(()).unwrap_or_default();
            Some(RestartObserved {
                earlier_closed,
                live_direct_answered_after_the_close,
                neighbor_events,
            })
        });

        tail_result.unwrap();
        drop(lab);
        observed
    }

    /// The restart observed from a fresh observer, set up again until a setup holds, failing by the setup's name after `RESTART_ATTEMPTS` attempts.
    async fn restart_observed_in_a_setup_that_held() -> RestartObserved {
        for _ in 0..RESTART_ATTEMPTS {
            if let Some(observed) = attempt_restart_observation().await {
                return observed;
            }
        }
        panic!(
            "setup: iroh left a live connection of the card without a selected path, or selected the gone process's path, in each of {RESTART_ATTEMPTS} attempts"
        )
    }

    #[tokio::test]
    async fn spec_3_8_an_observer_closes_the_connection_of_a_restarted_members_earlier_process_at_its_next_presence()
     {
        let RestartObserved {
            earlier_closed,
            live_direct_answered_after_the_close,
            neighbor_events,
        } = restart_observed_in_a_setup_that_held().await;

        let Some(iroh::endpoint::ConnectionError::ApplicationClosed(close)) = earlier_closed else {
            panic!("the observer kept the earlier process's connection: {earlier_closed:?}");
        };
        assert_eq!(
            close.error_code,
            iroh::endpoint::VarInt::from_u32(crate::net::direct::SUPERSEDED_CONNECTION_CLOSE_CODE)
        );
        assert!(
            live_direct_answered_after_the_close,
            "the live direct connection got no answer to its probe, sent once the earlier connection's close was seen"
        );
        assert!(
            !neighbor_events
                .iter()
                .any(|event| matches!(event, GossipEvent::NeighborDown(node) if *node == secret_key(OBSERVER_SEED).public())),
            "the observer closed its gossip connection to the restarted neighbor: {neighbor_events:?}"
        );
    }

    #[tokio::test]
    async fn spec_3_8_an_observer_keeps_its_connection_to_a_member_past_the_introduce_ack_and_drops_it_at_the_members_next_presence()
     {
        let lab = Lab::new("observer-held").await;
        let neighbor = start_silent_neighbor().await;
        lab.write_network_config(&[NEIGHBOR_SEED]);
        let (interrupt, interrupted) = tokio::sync::oneshot::channel::<()>();
        let (record, mut recorded) = recorded_events();
        let (mut effects, _operator_effects) = lab.effects_recording_every_event_to(
            vec![neighbor.address.clone()],
            Box::pin(async move { drop(interrupted.await) }),
            record,
        );
        let observer_clock = StandingClock::standing_an_hour_ahead();
        effects.monotonic = observer_clock.monotonic();
        let setup = setup_of(&lab, &effects);
        let observation = join_as_observer(setup, effects).await.unwrap();
        let observer_host = Arc::clone(&observation.host);
        let mut tail_output = Vec::new();

        let (tail_result, (recorded_before_the_close, closed_at_the_presence)) = tokio::join!(
            observation.tail(&mut tail_output),
            async {
                let introduced_on = first_connection_accepted(&neighbor, PAYLOAD_WAIT).await;
                neighbor_listed_by(&observer_host, PAYLOAD_WAIT).await;
                let introduction = next_recorded_meeting(
                    &mut recorded,
                    CONNECTION_OPENED_EVENT,
                    |fields| {
                        field(fields, PROTOCOL_FIELD)
                            == Some(&serde_json::Value::from(DIRECT_PROTOCOL))
                            && field(fields, PEER_FIELD) == Some(&neighbor_short_id())
                    },
                    PAYLOAD_WAIT,
                )
                .await
                .or_fail_the_test();
                let recorded_past_the_acks = recorded_once_the_clock_moves_past_every_ack(
                    &neighbor,
                    &mut recorded,
                    &observer_clock,
                )
                .await;
                assert!(
                    !recorded_past_the_acks.iter().any(|(name, fields)| {
                        *name == CONNECTION_CLOSED_EVENT
                            && field(fields, CONNECTION_FIELD)
                                == field(&introduction, CONNECTION_FIELD)
                    }),
                    "the observer closed the introduction's connection once its clock read {ACK_DROP_WOULD_SHOW_WITHIN:?} past every IntroduceAck, before any Presence: {recorded_past_the_acks:?}"
                );
                neighbor
                    .topic
                    .broadcast(
                        &secret_key(NEIGHBOR_SEED),
                        neighbor_presence_announcing(neighbor_address()),
                    )
                    .await
                    .unwrap();
                let closed_at_the_presence =
                    tokio::time::timeout(SUPERSEDED_CLOSE_WAIT, introduced_on.closed()).await;
                let (recorded_before_the_close, _closed) = recorded_until(
                    &mut recorded,
                    CONNECTION_CLOSED_EVENT,
                    |fields| {
                        field(fields, CONNECTION_FIELD) == field(&introduction, CONNECTION_FIELD)
                    },
                    SUPERSEDED_CLOSE_WAIT,
                )
                .await
                .or_fail_the_test();
                interrupt.send(()).unwrap_or_default();
                (recorded_before_the_close, closed_at_the_presence)
            }
        );

        tail_result.unwrap();
        assert!(
            kinds_and_peers_recorded_as(&recorded_before_the_close, PAYLOAD_ACCEPTED).contains(&(
                Some(serde_json::Value::from(PRESENCE_EVENT_KIND)),
                Some(neighbor_short_id())
            )),
            "the observer closed the introduction's connection before it took the member's next Presence, sent once its clock read {ACK_DROP_WOULD_SHOW_WITHIN:?} past every IntroduceAck: {recorded_before_the_close:?}"
        );
        assert!(
            matches!(
                closed_at_the_presence,
                Ok(iroh::endpoint::ConnectionError::ApplicationClosed(_))
            ),
            "the observer did not close the introduction's connection within {SUPERSEDED_CLOSE_WAIT:?} of the member's next Presence: {closed_at_the_presence:?}"
        );
        drop(lab);
    }

    /// Every event the observer records after the introduction's connection opened until it takes a presence request after its clock has moved past every ack, the clock moved only once it has taken a request sent after the answer to its second Introduce.
    async fn recorded_once_the_clock_moves_past_every_ack(
        neighbor: &SilentNeighbor,
        recorded: &mut tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        observer_clock: &StandingClock,
    ) -> Vec<RecordedEvent> {
        let (mut recorded_past_the_acks, _second_ack) = recorded_until(
            recorded,
            REQUEST_SENT,
            |fields| {
                field(fields, KIND_FIELD) == Some(&serde_json::Value::from(INTRODUCE_KIND))
                    && field(fields, CONNECTION_SOURCE_FIELD)
                        == Some(&serde_json::Value::from(HELD_CONNECTION_SOURCE))
            },
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        recorded_past_the_acks.extend(
            recorded_until_the_observer_takes_a_request(
                neighbor,
                recorded,
                REQUEST_SEQ_BEFORE_THE_MOVE,
            )
            .await,
        );
        observer_clock.move_forward(ACK_DROP_WOULD_SHOW_WITHIN);
        recorded_past_the_acks.extend(
            recorded_until_the_observer_takes_a_request(
                neighbor,
                recorded,
                REQUEST_SEQ_AFTER_THE_MOVE,
            )
            .await,
        );
        recorded_past_the_acks
    }

    /// Every event the observer records before it takes a presence request the neighbor broadcasts with the seq, failing when it takes none within the payload wait.
    async fn recorded_until_the_observer_takes_a_request(
        neighbor: &SilentNeighbor,
        recorded: &mut tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        seq: u64,
    ) -> Vec<RecordedEvent> {
        let requester = wire::WirePublicKey::from(secret_key(NEIGHBOR_SEED).public());
        neighbor
            .topic
            .broadcast(&secret_key(NEIGHBOR_SEED), presence_request(requester, seq))
            .await
            .unwrap();
        let (before, _taken) = recorded_until(
            recorded,
            PAYLOAD_ACCEPTED,
            |fields| {
                field(fields, KIND_FIELD)
                    == Some(&serde_json::Value::from(PRESENCE_REQUEST_EVENT_KIND))
                    && field(fields, SEQ_FIELD) == Some(&serde_json::Value::from(seq))
            },
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        before
    }

    /// What a node holds for the neighbor: its entry as show-peers lists it, the address it carries, and the lookup entry the node dials it by.
    #[derive(Debug, PartialEq, Eq)]
    struct HeldNeighbor {
        line: Option<String>,
        addr: Option<Addr>,
        lookup: Option<EndpointAddr>,
    }

    /// What a node listing the peers and dialing through the endpoint holds for the neighbor now.
    async fn held_neighbor(peers: &[Peer], endpoint: &BoundEndpoint) -> HeldNeighbor {
        let neighbor = secret_key(NEIGHBOR_SEED).public();
        let entry = peers
            .iter()
            .find(|peer| peer.card == wire::WirePublicKey::from(neighbor));
        let lookup = match endpoint.address_lookup() {
            Ok(lookups) => fed_address_looked_up(lookups, neighbor).await,
            Err(_closed) => None,
        };
        HeldNeighbor {
            line: entry.map(peer_line),
            addr: entry.and_then(|peer| peer.addr.clone()),
            lookup,
        }
    }

    /// What the observer holds for the neighbor now.
    async fn neighbor_held_by_observer(observer: &ObserverHost) -> HeldNeighbor {
        let peers: Vec<Peer> = observer
            .rows
            .read(|table| table.peers(wall_clock_ms()).cloned().collect());
        held_neighbor(&peers, &observer.endpoint).await
    }

    /// The ack of the one Introduce the observation has under way, not yet applied to its table, failing on any other event.
    async fn ack_not_yet_applied(observation: &mut Observation) -> ObserverEvent {
        let answered = answered_within(
            PAYLOAD_WAIT,
            "answer to the Introduce under way",
            observation.from_loop.recv(),
        )
        .await
        .or_fail_the_test()
        .unwrap();
        assert!(
            matches!(
                answered,
                ObserverEvent::Answered(DirectAnswer::Introduce { answer: Ok(_), .. })
            ),
            "the Introduce under way was not acknowledged"
        );
        answered
    }

    /// Has the observation take the neighbor's Presence of the address and the seq, which introduces it to the neighbor when it holds none yet.
    fn take_neighbor_presence(observation: &Observation, addr: Addr, seq: u64) {
        let Payload::Presence(presence) = neighbor_presence_announcing_at(addr, seq) else {
            panic!("the neighbor's Presence is another payload");
        };
        observation.take_payload(OpenedPayload::Presence(presence), seq);
    }

    #[tokio::test]
    async fn spec_3_8_an_observer_keeps_a_presence_taken_while_its_introduce_awaits_the_ack_and_takes_a_later_ack()
     {
        let lab = Lab::new("overtaken-ack").await;
        let neighbor = start_silent_neighbor().await;
        lab.write_network_config(&[NEIGHBOR_SEED]);
        let (effects, _operator_effects) =
            lab.effects(vec![neighbor.address.clone()], never_interrupted());
        let mut observation = join_as_observer(setup_of(&lab, &effects), effects)
            .await
            .unwrap();
        let neighbor_card = wire::WirePublicKey::from(secret_key(NEIGHBOR_SEED).public());
        let before_the_move = neighbor_announcing(&neighbor, false);
        let after_the_move = neighbor_announcing(&neighbor, true);
        *neighbor.announced.lock().unwrap() = before_the_move.clone();
        let first_seq = wall_clock_ms();

        take_neighbor_presence(&observation, before_the_move.clone(), first_seq);
        found_within(
            PAYLOAD_WAIT,
            "Introduce of the observer taken by the neighbor",
            async || (!neighbor.introduces.lock().unwrap().is_empty()).then_some(()),
        )
        .await
        .or_fail_the_test();
        take_neighbor_presence(&observation, after_the_move.clone(), first_seq + 1);
        let announced = neighbor_held_by_observer(&observation.host).await;
        let acked_before_the_move = ack_not_yet_applied(&mut observation).await;
        observation.take_loop_event(acked_before_the_move);

        assert_eq!(announced.addr, Some(after_the_move));
        assert_eq!(
            neighbor_held_by_observer(&observation.host).await,
            announced
        );

        observation.perform(vec![Effect::SendIntroduce(neighbor_card)]);
        let acked_after_the_presence = ack_not_yet_applied(&mut observation).await;
        observation.take_loop_event(acked_after_the_presence);

        assert_eq!(
            neighbor_held_by_observer(&observation.host).await.addr,
            Some(before_the_move)
        );
        drop(lab);
    }

    /// Has the observation take a Presence, sent now, of the session of the neighbor's key that joined then, reached at the address.
    fn take_presence_of_a_session(observation: &Observation, joined_ms: u64, addr: Addr) {
        let Payload::Presence(presence) = neighbor_presence_announcing(addr) else {
            panic!("the neighbor's Presence is another payload");
        };
        let seq = presence.seq;
        observation.take_payload(
            OpenedPayload::Presence(wire::Presence {
                public: PublicMapping::of(NEIGHBOR_PUBLIC).json_of_a_session(joined_ms),
                ..presence
            }),
            seq,
        );
    }

    #[tokio::test]
    async fn doubled_key_decision_11_an_observers_introduce_that_the_leaving_session_refuses_is_answered_by_the_later_one()
     {
        let lab = Lab::new("leaving-refuses").await;
        lab.write_network_config(&[FIRST_SEED]);
        let (effects, _operator_effects) = lab.effects(Vec::new(), never_interrupted());
        let mut observation = join_as_observer(setup_of(&lab, &effects), effects)
            .await
            .unwrap();
        let sessions = bind_endpoint(secret_key(NEIGHBOR_SEED)).await;
        let address = sessions.endpoint().wire_addr();
        let introduces = Arc::new(Mutex::new(Vec::new()));
        let later = DirectServer::new(
            network_keys(),
            RecordingNeighbor {
                card: wire::WirePublicKey::from(sessions.endpoint().id()),
                introduces: Arc::clone(&introduces),
                announced: Arc::new(Mutex::new(address.clone())),
            },
            &sessions,
        );
        let earlier_joined_ms = wall_clock_ms();
        let observers_sockets = observation.endpoint.endpoint().sockets_dialed_from();
        let next_dial = || sessions.endpoint().next_dial_from(&observers_sockets);

        take_presence_of_a_session(&observation, earlier_joined_ms, address.clone());
        let asked_of_the_leaving_session = answered_within(
            PAYLOAD_WAIT,
            "dial of the observer to the leaving session",
            next_dial(),
        )
        .await
        .or_fail_the_test()
        .unwrap();
        take_presence_of_a_session(&observation, earlier_joined_ms + 1, address);
        asked_of_the_leaving_session.refuse();
        let acked = tokio::select! {
            acked = ack_not_yet_applied(&mut observation) => acked,
            never = async {
                loop {
                    let let_in = next_dial().await.unwrap().await.unwrap();
                    later.accept(let_in).await.unwrap();
                }
            } => never,
        };
        observation.take_loop_event(acked);

        assert_eq!(introduces.lock().unwrap().len(), 1);
        assert_eq!(
            observation.host.rows.read(|table| table
                .peers(wall_clock_ms())
                .map(|peer| peer.status)
                .collect::<Vec<_>>()),
            [Status::Online]
        );
        drop(lab);
    }

    /// What the member and the observer hold for the neighbor once both hold what `settled` asks, failing with `awaited` and both holdings when the wait ends first.
    async fn held_by_member_and_observer(
        member: &Member,
        observer: &ObserverHost,
        awaited: &str,
        settled: impl Fn(&HeldNeighbor) -> bool + Send + Sync,
    ) -> (HeldNeighbor, HeldNeighbor) {
        let mut last_held = None;
        let awaited_holding = format!("member and observer both holding {awaited}");
        let settled_holdings = found_within(SAME_ROWS_WAIT, &awaited_holding, async || {
            let by_member = held_neighbor(&member.node.peers(), &member.endpoint).await;
            let by_observer = neighbor_held_by_observer(observer).await;
            if settled(&by_member) && settled(&by_observer) {
                return Some((by_member, by_observer));
            }
            last_held = Some((by_member, by_observer));
            None
        })
        .await;
        settled_holdings
            .unwrap_or_else(|missed| panic!("{missed}: (member, observer) {last_held:?}"))
    }

    /// Waits until the member holds the neighbor and the observer holds both, then until the member and the observer have applied the answer of every Introduce they sent the neighbor, so none can count as a contact later than a payload broadcast next, failing with what each holds when a wait ends first.
    async fn introduced_to_member_and_joined_observer(member: &Member, observer: &ObserverHost) {
        const AWAITED_INTRODUCTION: &str =
            "neighbor introduced to the member and the joined observer";
        let neighbor = wire::WirePublicKey::from(secret_key(NEIGHBOR_SEED).public());
        let mut last_held = None;
        found_within(SAME_ROWS_WAIT, AWAITED_INTRODUCTION, async || {
            let member_holds_neighbor =
                member.node.peers().iter().any(|peer| peer.card == neighbor);
            let held_by_observer: Vec<wire::WirePublicKey> = observer
                .rows
                .read(|table| table.peers(wall_clock_ms()).map(|peer| peer.card).collect());
            let observer_holds_neighbor = held_by_observer.contains(&neighbor);
            let observer_holds_member =
                held_by_observer.contains(&wire::WirePublicKey::from(member.address.id));
            let held = (
                member_holds_neighbor,
                observer_holds_neighbor,
                observer_holds_member,
            );
            last_held = Some(held);
            (held == (true, true, true)).then_some(())
        })
        .await
        .unwrap_or_else(|missed| {
            panic!("{missed}: (member holds the neighbor, observer holds the neighbor, observer holds the member) {last_held:?}")
        });
        for rows in [member.node.rows(), &observer.rows] {
            rows.settled_direct_answers(neighbor, DirectContact::Introduce)
                .await;
        }
    }

    /// The address the neighbor announces: every direct address its endpoint reports, and one more when it has moved.
    fn neighbor_announcing(neighbor: &SilentNeighbor, moved: bool) -> Addr {
        let extra: Option<std::net::SocketAddr> =
            moved.then(|| NEIGHBOR_DIRECT_ADDRESS.parse().unwrap());
        Addr::from_endpoint_report(
            Vec::new(),
            neighbor.endpoint.addr().ip_addrs().copied().chain(extra),
        )
    }

    #[tokio::test]
    async fn spec_3_8_an_observer_and_a_member_given_the_same_presences_unreachable_report_and_departure_hold_the_same_entry_and_lookup()
     {
        let lab = Lab::new("same-rows").await;
        let members = lab.start_members(two_members()).await;
        let member_addresses: Vec<EndpointAddr> = members
            .iter()
            .map(|member| member.address.clone())
            .collect();
        let neighbor = start_silent_neighbor_joined_through(member_addresses.clone()).await;
        lab.write_network_config(&[FIRST_SEED, SECOND_SEED, NEIGHBOR_SEED]);
        let (interrupt, interrupted) = tokio::sync::oneshot::channel::<()>();
        let (effects, _operator_effects) = lab.effects(
            member_addresses
                .into_iter()
                .chain([neighbor.address.clone()])
                .collect(),
            Box::pin(async move { drop(interrupted.await) }),
        );
        let setup = setup_of(&lab, &effects);
        let observation = join_as_observer(setup, effects).await.unwrap();
        let observer_host = Arc::clone(&observation.host);
        let neighbor_key = secret_key(NEIGHBOR_SEED);
        let mut tail_output = Vec::new();

        let (tail_result, held) = tokio::join!(observation.tail(&mut tail_output), async {
            introduced_to_member_and_joined_observer(&members[0], &observer_host).await;
            let mut held = Vec::new();
            for moved in [false, true] {
                let announced = neighbor_announcing(&neighbor, moved);
                *neighbor.announced.lock().unwrap() = announced.clone();
                neighbor
                    .topic
                    .broadcast(
                        &neighbor_key,
                        neighbor_presence_announcing(announced.clone()),
                    )
                    .await
                    .unwrap();
                let announced_holdings = held_by_member_and_observer(
                    &members[0],
                    &observer_host,
                    "the announced address",
                    |held| held.addr.as_ref() == Some(&announced),
                )
                .await;
                assert!(
                    [&announced_holdings.0, &announced_holdings.1]
                        .iter()
                        .all(|holding| holding
                            .line
                            .as_deref()
                            .is_some_and(|line| line.contains(ONLINE_COLUMN))),
                    "the neighbor is not listed online after its Presence: {announced_holdings:?}"
                );
                held.push(announced_holdings);
            }
            neighbor
                .topic
                .broadcast(&neighbor_key, neighbor_reporting_itself_unreachable())
                .await
                .unwrap();
            held.push(
                held_by_member_and_observer(
                    &members[0],
                    &observer_host,
                    "the neighbor listed unreachable",
                    |held| {
                        held.line
                            .as_deref()
                            .is_some_and(|line| line.contains(UNREACHABLE_COLUMN))
                    },
                )
                .await,
            );
            neighbor
                .topic
                .broadcast(&neighbor_key, neighbor_departing())
                .await
                .unwrap();
            held.push(
                held_by_member_and_observer(
                    &members[0],
                    &observer_host,
                    "the neighbor listed gone",
                    |held| {
                        held.line
                            .as_deref()
                            .is_some_and(|line| line.contains(GONE_COLUMN))
                    },
                )
                .await,
            );
            interrupt.send(()).unwrap_or_default();
            held
        });

        tail_result.unwrap();
        for (by_member, by_observer) in held {
            assert_eq!(by_member, by_observer);
        }
        drop(lab);
    }

    const OBSERVER_JOINED_WITHIN: Duration = Duration::from_secs(10);
    const OBSERVER_TAKES_THE_TOPIC_FAILURE_WITHIN: Duration = Duration::from_secs(120);
    /// The peer the show-peers test holds before its topic lags, which the lag must leave out of the printed lines.
    const PEER_HELD_BEFORE_THE_LAG: &str = "amy";
    /// How long past the shutdown bound a command may take to end, the allowance for a loaded machine.
    const SHUTDOWN_END_MARGIN: Duration = Duration::from_secs(5);
    const OBSERVER_ENDS_AFTER_ITS_TOPIC_FAILURE_WITHIN: Duration =
        SHUTDOWN_BOUND.saturating_add(SHUTDOWN_END_MARGIN);

    /// The outcome of a command whose topic lagged, awaited until it begins shutting its router down and then until it ends within the shutdown bound and a margin.
    pub async fn outcome_after_the_topic_failure<Outcome>(
        router: &StartedRouter,
        command_name: &str,
        command: impl Future<Output = Outcome>,
    ) -> Outcome {
        let mut command = std::pin::pin!(command);
        let awaited_failure = format!("{command_name} to take its topic's failure");
        let taken = tokio::select! {
            biased;
            taken = found_within(
                OBSERVER_TAKES_THE_TOPIC_FAILURE_WITHIN,
                &awaited_failure,
                async || router.is_shut_down().then_some(()),
            ) => taken,
            outcome = &mut command => return outcome,
        };
        taken.or_fail_the_test();
        answered_within(
            OBSERVER_ENDS_AFTER_ITS_TOPIC_FAILURE_WITHIN,
            &format!("end of {command_name} after it took its topic's failure"),
            command,
        )
        .await
        .or_fail_the_test()
    }
    pub const LAGGED_TOPIC_MESSAGE: &str =
        "the gossip topic failed: the topic dropped this node for reading its events too slowly";

    /// An observation whose topic lagged, with the router to await its failure on and the lab and neighbor that keep it alive.
    pub struct LaggedObservation {
        pub observation: Observation,
        pub router: StartedRouter,
        pub keepers: ObservationKeepers,
    }

    /// What keeps an observation alive: the lab and the silent neighbor it runs against, until dropped.
    pub struct ObservationKeepers {
        _lab: Lab,
        _neighbor: SilentNeighbor,
    }

    /// Starts a silent neighbor and an observation joined through it whose topic the neighbor flooded.
    pub async fn lagged_observation(tag: &str) -> LaggedObservation {
        let lab = Lab::new(tag).await;
        let mut neighbor = start_silent_neighbor().await;
        let observation = observation_whose_topic_lagged(&lab, &mut neighbor).await;
        LaggedObservation {
            router: observation.router.clone(),
            observation,
            keepers: ObservationKeepers {
                _lab: lab,
                _neighbor: neighbor,
            },
        }
    }

    /// An observation joined through the neighbor, its loop not yet running, whose topic the neighbor has flooded with more Presences than a subscription holds unread.
    async fn observation_whose_topic_lagged(
        lab: &Lab,
        neighbor: &mut SilentNeighbor,
    ) -> Observation {
        observation_whose_topic_lagged_reporting_to(lab, neighbor, record_dropping_every_event())
            .await
    }

    /// An observation whose topic lagged as above, handing every event the command records to the report.
    async fn observation_whose_topic_lagged_reporting_to(
        lab: &Lab,
        neighbor: &mut SilentNeighbor,
        report: RunRecord,
    ) -> Observation {
        lab.write_network_config(&[NEIGHBOR_SEED]);
        let (mut effects, _operator_effects) =
            lab.effects(vec![neighbor.address.clone()], never_interrupted());
        effects.monotonic = StandingClock::standing_an_hour_ahead().monotonic();
        effects.report = report;
        let observation = join_as_observer(setup_of(lab, &effects), effects)
            .await
            .unwrap();
        found_within(
            OBSERVER_JOINED_WITHIN,
            "join of the observer reported to the neighbor",
            async || {
                matches!(
                    neighbor.topic.next_event().await,
                    Some(Ok(GossipEvent::Joined))
                )
                .then_some(())
            },
        )
        .await
        .or_fail_the_test();
        presence_flood_below(wall_clock_ms(), async |seq| {
            neighbor
                .topic
                .broadcast(
                    &secret_key(NEIGHBOR_SEED),
                    neighbor_presence_announcing_at(neighbor_address(), seq),
                )
                .await
                .unwrap();
        })
        .await;
        flood_received_by(&observation.gossip).await;
        observation
    }

    const STAND_IN_ROUTER_SEED: u8 = 91;

    /// The router the stand-in builds on an endpoint of its own.
    async fn router_on_an_endpoint_of_its_own(
        router_on: impl FnOnce(&BoundEndpoint) -> StartedRouter,
    ) -> StartedRouter {
        router_on(
            bind_endpoint(secret_key(STAND_IN_ROUTER_SEED))
                .await
                .endpoint(),
        )
    }

    /// Fails unless the events hold the router's shutdown left at its bound exactly once, with the bound and the line.
    fn assert_router_shutdown_left_at_its_bound_once(events: &Mutex<Vec<KeptEvent>>) {
        let left: Vec<KeptEvent> = events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(name, _fields, _line)| *name == ROUTER_SHUTDOWN_LEFT_AT_ITS_BOUND)
            .cloned()
            .collect();
        assert_eq!(
            left,
            vec![(
                ROUTER_SHUTDOWN_LEFT_AT_ITS_BOUND,
                vec![(
                    BOUND_FIELD,
                    serde_json::Value::from(shutdown_bound_milliseconds())
                )],
                Some(router_shutdown_unfinished_line())
            )]
        );
    }

    #[tokio::test]
    async fn spec_3_13_show_peers_whose_router_shutdown_never_ends_ends_at_the_bound_in_the_topic_failure_and_records_the_bound_once()
     {
        let lab = Lab::new("hanging-show-peers").await;
        let mut neighbor = start_silent_neighbor().await;
        let (report, events) = events_kept();
        let mut observation =
            observation_whose_topic_lagged_reporting_to(&lab, &mut neighbor, report).await;
        observation.router =
            router_on_an_endpoint_of_its_own(router_whose_shutdown_never_ends).await;
        let router = observation.router.clone();

        let outcome =
            outcome_after_the_topic_failure(&router, "show-peers", observation.collect_peers())
                .await;

        let Err(failure) = outcome else {
            panic!("show-peers ended with a peer list after its topic lagged");
        };
        assert!(
            matches!(failure, Failure::Topic(GossipError::Lagged)),
            "{failure}"
        );
        assert_router_shutdown_left_at_its_bound_once(&events);
        drop(lab);
    }

    #[tokio::test]
    async fn spec_3_13_tail_whose_router_shutdown_never_ends_ends_at_the_bound_in_the_topic_failure_and_records_the_bound_once()
     {
        let lab = Lab::new("hanging-tail").await;
        let mut neighbor = start_silent_neighbor().await;
        let (report, events) = events_kept();
        let mut observation =
            observation_whose_topic_lagged_reporting_to(&lab, &mut neighbor, report).await;
        observation.router =
            router_on_an_endpoint_of_its_own(router_whose_shutdown_never_ends).await;
        let router = observation.router.clone();
        let mut tail_output = Vec::new();

        let outcome =
            outcome_after_the_topic_failure(&router, "tail", observation.tail(&mut tail_output))
                .await;

        let Err(failure) = outcome else {
            panic!("tail ended without failing after its topic lagged");
        };
        assert!(
            matches!(failure, Failure::Topic(GossipError::Lagged)),
            "{failure}"
        );
        assert_router_shutdown_left_at_its_bound_once(&events);
        drop(lab);
    }

    #[tokio::test]
    async fn spec_3_13_tail_whose_topic_lagged_ends_in_the_topic_failure() {
        let LaggedObservation {
            observation,
            router,
            keepers,
        } = lagged_observation("lagged-tail").await;
        let mut tail_output = Vec::new();

        let outcome =
            outcome_after_the_topic_failure(&router, "tail", observation.tail(&mut tail_output))
                .await;

        let Err(failure) = outcome else {
            panic!("tail ended without failing after its topic lagged");
        };
        assert!(
            matches!(failure, Failure::Topic(GossipError::Lagged)),
            "{failure}"
        );
        assert_eq!(
            ObserverCommandError(failure).to_string(),
            LAGGED_TOPIC_MESSAGE
        );
        drop(keepers);
    }

    #[tokio::test]
    async fn spec_3_13_show_peers_whose_topic_lagged_after_it_held_a_peer_prints_no_peer_line_and_ends_in_the_topic_failure()
     {
        let LaggedObservation {
            observation,
            router,
            keepers,
        } = lagged_observation("lagged-show-peers-held-peer").await;
        let now_ms = observation.host.now_ms();
        drop(observation.host.rows.change(|table| {
            table.receive_message(
                card_of(1),
                &message_from(PEER_HELD_BEFORE_THE_LAG, true),
                now_ms,
            )
        }));
        assert_eq!(
            observation
                .host
                .rows
                .read(|table| table.peers(now_ms).count()),
            1
        );
        let mut stdout = Vec::new();

        let outcome = outcome_after_the_topic_failure(
            &router,
            "show-peers",
            print_peers_of(observation, &mut stdout),
        )
        .await;
        drop(keepers);

        let Err(failure) = outcome else {
            panic!("show-peers ended without failing after its topic lagged");
        };
        assert!(
            matches!(failure, Failure::Topic(GossipError::Lagged)),
            "{failure}"
        );
        assert_eq!(
            ObserverCommandError(failure).to_string(),
            LAGGED_TOPIC_MESSAGE
        );
        assert_eq!(stdout, Vec::<u8>::new());
    }

    fn shutdown_bound_milliseconds() -> u64 {
        u64::try_from(SHUTDOWN_BOUND.as_millis()).unwrap()
    }

    fn router_shutdown_unfinished_line() -> String {
        format!(
            "the router did not finish shutting down within {} ms",
            shutdown_bound_milliseconds()
        )
    }

    const ROUTER_SHUTDOWN_LEFT_AT_ITS_BOUND: &str = "transport.router_shutdown_left_at_its_bound";
    const BOUND_FIELD: &str = "bound_ms";

    #[tokio::test]
    async fn spec_3_13_show_peers_whose_router_task_failed_ends_in_that_failure_and_records_no_bound()
     {
        let lab = Lab::new("failed-router-show-peers").await;
        lab.write_network_config(&[]);
        let (report, events) = events_kept();
        let (mut effects, _operator_effects) =
            lab.effects(Vec::new(), Box::pin(std::future::ready(())));
        effects.report = report;
        let mut observation = join_as_observer(setup_of(&lab, &effects), effects)
            .await
            .unwrap();
        observation.router = router_on_an_endpoint_of_its_own(router_whose_shutdown_panics).await;

        let outcome = observation.collect_peers().await;

        let Err(Failure::RouterShutdown(failure)) = outcome else {
            panic!("show-peers did not end in the router's failure: {outcome:?}");
        };
        assert!(failure.is_panic(), "{failure}");
        assert!(
            events
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .all(|(name, _fields, _line)| *name != ROUTER_SHUTDOWN_LEFT_AT_ITS_BOUND)
        );
        drop(lab);
    }

    #[tokio::test]
    async fn spec_3_13_a_network_without_a_configuration_file_is_refused_with_the_commands_that_get_one()
     {
        let lab = Lab::new("no-network").await;
        let mut output = Vec::new();
        let show_peers = ObserverCommand::ShowPeers {
            cards_directory: CardsDirectoryArg::default(),
            network: NetworkFrom::FilesHere(Some(NETWORK_NAME.parse().unwrap())),
            debug: DebugArgs::default(),
        };

        let refusal = run(
            &show_peers,
            &lab.directories,
            operating_system_filesystem(),
            lab.effects(Vec::new(), never_interrupted()),
            &mut output,
        )
        .await
        .unwrap_err();

        assert_eq!(
            refusal.to_string(),
            format!(
                "there is no network {NETWORK_NAME} here: `estafette network create {NETWORK_NAME}` makes it, `estafette network join '<invitation>'` joins one"
            )
        );
        assert_eq!(String::from_utf8(output).unwrap(), "");
        drop(lab);
    }

    const LINE_CLOCK_MS: u64 = 1_000_000;
    const PROPERTY_CASES: usize = 64;
    const HOSTILE_STRIDE: usize = 3;
    const HOSTILE_LENGTHS: usize = 12;
    const HOSTILE_BYTES: [u8; 7] = [b'a', b'\t', b'\n', b'\r', 0x1b, 0xff, b'{'];
    const PRESENCE_FIELD_COUNT: usize = 10;
    const PEER_FIELD_COUNT: usize = 4;

    fn card_of(seed: u8) -> wire::WirePublicKey {
        wire::WirePublicKey::from_bytes([seed; 32])
    }

    fn message_from(handle: &str, attached: bool) -> Message {
        Message {
            v: Version::CURRENT,
            id: [0; 16],
            to: card_of(0),
            handle: handle.to_owned(),
            attached,
            sent_at: LINE_CLOCK_MS,
            body: String::new(),
            mac: ZERO_MAC,
        }
    }

    fn presence_of(seed: u8, handle: &str, public: Vec<u8>) -> wire::Presence {
        wire::Presence {
            v: Version::CURRENT,
            card: card_of(seed),
            handle: handle.to_owned(),
            public,
            attached: true,
            addr: Addr::from_endpoint_report(Vec::new(), Vec::new()),
            seq: LINE_CLOCK_MS,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        }
    }

    fn hostile_text(index: usize) -> Vec<u8> {
        HOSTILE_BYTES
            .iter()
            .cycle()
            .skip(index)
            .step_by(HOSTILE_STRIDE)
            .take(index % HOSTILE_LENGTHS)
            .copied()
            .collect()
    }

    #[test]
    fn spec_3_13_a_peer_line_names_its_status_and_prints_a_dash_for_an_unknown_public() {
        let mut table = PeerTable::new(card_of(0));
        let sent = [(1, "amy", true), (2, "bob", false), (3, "cat", true)];
        for (seed, handle, attached) in sent {
            drop(table.receive_message(
                card_of(seed),
                &message_from(handle, attached),
                LINE_CLOCK_MS,
            ));
        }
        let words_taken_at_send = table.words_taken();
        drop(table.direct_contact_failed(
            card_of(2),
            LINE_CLOCK_MS,
            FailedContactKind::Send,
            words_taken_at_send,
        ));
        table
            .admit_departure(
                &wire::Departure {
                    v: Version::CURRENT,
                    card: card_of(3),
                    seq: LINE_CLOCK_MS,
                    mac: ZERO_MAC,
                    sig: ZERO_SIGNATURE,
                },
                LINE_CLOCK_MS,
            )
            .value
            .unwrap_or_default();

        let lines: Vec<String> = table.peers(LINE_CLOCK_MS).map(peer_line).collect();

        assert_eq!(
            lines,
            [
                "amy\tonline\ttrue\t-\n",
                "bob\tunreachable\tfalse\t-\n",
                "cat\tgone\ttrue\t-\n"
            ]
        );
    }

    #[test]
    fn spec_3_13_no_field_of_a_presence_line_and_no_public_value_of_a_peer_line_breaks_its_columns_or_its_line()
     {
        for index in 0..PROPERTY_CASES {
            let hostile = hostile_text(index);
            let handle = String::from_utf8_lossy(&hostile).into_owned();
            let presence = presence_of(1, &handle, hostile.clone());
            let presence_line = payload_line(&OpenedPayload::Presence(presence.clone())).unwrap();
            let mut table = PeerTable::new(card_of(0));
            drop(
                table
                    .admit_presence(&presence_of(1, "amy", hostile), LINE_CLOCK_MS)
                    .value
                    .unwrap_or_default(),
            );
            let peer_lines: Vec<String> = table.peers(LINE_CLOCK_MS).map(peer_line).collect();

            assert_eq!(
                presence_line.matches('\t').count(),
                PRESENCE_FIELD_COUNT - 1
            );
            assert_eq!(presence_line.matches('\n').count(), 1);
            assert!(presence_line.ends_with('\n'));
            assert_eq!(peer_lines.len(), 1);
            assert_eq!(peer_lines[0].matches('\t').count(), PEER_FIELD_COUNT - 1);
            assert_eq!(peer_lines[0].matches('\n').count(), 1);
            assert!(peer_lines[0].ends_with('\n'));
        }
    }
}
