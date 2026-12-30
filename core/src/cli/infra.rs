use std::fmt;
use std::future::Future;
use std::io::{self, Write};
#[cfg(feature = "relay")]
use std::net::Ipv4Addr;
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use clap::Subcommand;
use clap::builder::TypedValueParser;
use iroh::{EndpointId, RelayUrl, SecretKey, Signature};
use iroh_gossip::Gossip;
#[cfg(feature = "relay")]
use iroh_relay::server::{
    AcmeConfig, CertConfig, QuicConfig, RelayConfig, Server, ServerConfig, TlsConfig,
};
use tokio::time::Instant;

use super::debug::DebugArgs;
use super::host_setup::RUN_PREPARED_HOST_COMMAND;
use super::keeper::{HandedBy, NetworkFrom, network_described, network_handed_over};
use super::network::{
    HandedInvitation, NetworkFilesystem, NetworkToServeError, read_network_config,
};
use super::own_relay::OwnRelay;
use crate::cli::lines::HOST_LINE_PLACEHOLDER;
use crate::clock::{MILLIS_PER_SECOND, MonotonicClock, MonotonicTime, deadline_reached, later_by};
use crate::config::{ConfigError, NetworkConfig};
use crate::crypto::{
    GateKey, HOST_CERTIFICATE_HEX_CHARS, KEY_LEN, parse_host_certificate, verify_host_certificate,
};
use crate::dirs::{
    Directories, OperatingSystemFilesystem, network_config_file_name, owner_key_file_name,
};
use crate::event::{ExitStatus, ProcessEvent, RunRecord, TransportEvent};
use crate::handle::Handle;
use crate::invite::{InviteError, render_host_line};
use crate::keeper::Keeper;
use crate::keys::{KeyError, generate_secret_key, parse_secret_key, render_secret_key};
use crate::net::direct::{AckRefusal, DirectHost};
use crate::net::endpoint::{
    BoundEndpoint, EndpointBinding, NodeEndpoint, RouterShutdownFailure, SnapshotMoment,
    StartedRouter, within_the_bound,
};
use crate::net::gossip::{GossipError, GossipEvent, NetworkTopic};
use crate::net::placement::EndpointNotBound;
use crate::net::relay_check::RelayCheck;
use crate::net::way_to_relays::{LONGEST_LABEL, has_labels_of_a_name};
use crate::node::{
    Clock, INFRASTRUCTURE_RECORD_INTERVAL, KnownHostAddress, KnownHosts, Network, NodeError,
    SavesWith, SilentHostSearch, broadcast_recording_outcome, known_host_addresses,
    next_recorded_gossip_event, record_counters, seed_lookup_with_known_hosts, serve,
    snapshot_due_after, taken_without_a_row_record,
};
use crate::payload::{DescribedPayload, OpenedPayload, ZERO_MAC, ZERO_SIGNATURE};
use crate::program::{Program, ToldByAProgram};
use crate::session_start::SessionNetwork;
use crate::wire::{
    self, Addr, HostAddr, Infrastructure, IntroduceAck, MAX_RELAY_URL_BYTES, Message, Payload,
    SignatureBytes, Version,
};
use estafette_private_entry::{shell_word, write_atomically};
use estafette_trace::Variable;

/// The name the command line parses the infrastructure command by and its trace writes.
pub const RUN_INFRASTRUCTURE_COMMAND: &str = "run-infrastructure";
const HTTPS_PORT: u16 = 443;
const QUIC_ADDRESS_DISCOVERY_PORT: u16 = 7842;
const LOST_RECORD_COUNTER: u64 = 0;
const RELAY_URL_SCHEME_PREFIX: &str = "https://";
const RELAY_URL_ROOT_PATH: &str = "/";
const LINE_END: char = '\n';
#[cfg(feature = "relay")]
const PORT_CHOSEN_BY_OS: u16 = 0;
#[cfg(feature = "relay")]
const LETS_ENCRYPT_PRODUCTION_DIRECTORY: bool = true;
pub(super) const NETWORK_PLACEHOLDER: &str = "<network>";
pub(super) const DOMAIN_PLACEHOLDER: &str = "<domain>";
pub(super) const CERTIFYING_PLACE: &str = "where the network's owner key is kept";
const NETWORK_INPUT_HELP: &str = "The network whose configuration file this host reads and joins";
const RUN_ABOUT: &str = "Run this host's relay and bootstrap node for a network";
pub(super) const BEHIND_PROXY_SUMMARY: &str = "Serve the relay as plain HTTP on this TCP port of the bind address, behind a reverse proxy that holds the certificate";

/// The command that starts a host of the network at the domain again from the files it wrote when it ran.
pub(super) fn start_from_the_hosts_files(network: &str, domain: &str) -> String {
    format!(
        "`{} {RUN_INFRASTRUCTURE_COMMAND} {network} <bind IP> {domain}`, with `--behind-proxy <port>` if it had that",
        Program::Estafette
    )
}

/// The long help of `--behind-proxy`: what the host then does, and what the proxy must do.
pub(super) fn behind_proxy_long_help() -> String {
    format!(
        "{BEHIND_PROXY_SUMMARY}.\n\nThe host then orders no certificate and serves no QUIC address discovery, listens on no other TCP port, and announces https://<domain>/ all the same. Port 0 is refused.\n\nSuch a host cannot tell members their public addresses, so two members behind different routers mostly talk through it for good, where a host without a proxy could have let them meet directly. That costs time, not messages. Two members in one home network still reach each other directly.\n\nThe proxy must hold the certificate of the domain, pass every path at the root of that domain to this port, and pass WebSocket upgrades. A path below the root cannot work, since iroh always connects to /relay."
    )
}

/// The command that certifies the host of that address line for the network, as it is typed.
fn certify_command(network: &str, host_line: &str) -> String {
    Program::Estafette.network_command(&format!("certify {network} '{host_line}'"))
}

/// Reads the port a proxy is told to send to, which is never 0.
pub(super) fn proxy_port_parser() -> impl TypedValueParser<Value = NonZeroU16> {
    clap::value_parser!(u16)
        .range(1..)
        .try_map(NonZeroU16::try_from)
}

/// The long help of the run command.
fn run_long_about() -> String {
    format!(
        "Run this host's embedded relay and bootstrap node for a network until interrupted.\n\nReads: the network, from its configuration file or, with --keeper, from the keeper or, with --keeper beside an invitation in {}, the network it invites to, with the hosts that the keeper has of that one; the host key, created on the first run, the host certificate, written from the output of {}, and the last record counter, which are files of this machine under the network's name either way.\nProduces: the host address line on stdout at start; HTTPS on TCP {HTTPS_PORT}, which also answers the ACME challenge, and QUIC address discovery on UDP {QUIC_ADDRESS_DISCOVERY_PORT} of the bind address, and an ephemeral loopback HTTP port for the relay library's captive-portal check, with a Let's Encrypt certificate for the domain, or, with --behind-proxy, plain HTTP on that TCP port of the bind address alone, with no certificate ordered; this host's signed record on the network when it joins and every {} seconds after; the hosts it learns, saved to the configuration file or, with --keeper, handed to the keeper, and nowhere where the keeper does not have the network of the invitation; the run record on stderr.\nRefuses: a network with no configuration file here or, with --keeper, an invitation that cannot be read and, where none is set, a network that the keeper refuses or tells without its name; a missing certificate, or one the owner key did not sign for this host, after printing the host address line; a domain {RelayDomainRefused}.",
        Variable::Invitation,
        certify_command(NETWORK_PLACEHOLDER, HOST_LINE_PLACEHOLDER),
        INFRASTRUCTURE_RECORD_INTERVAL.as_secs()
    )
}

/// A cryptographically secure source of 32 random bytes.
type FillFromSecureSource = Box<dyn FnOnce(&mut [u8; KEY_LEN]) + Send>;

/// Resolves when the process is to stop.
pub type StopRequested = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Binds the host's endpoint under its key and the network's gate key, with its own relay alone in the relay map.
type BindHostEndpoint =
    Box<dyn FnOnce(SecretKey, GateKey, RelayUrl, MonotonicClock) -> EndpointBinding + Send>;

/// What the relay library reported when the embedded relay did not start or did not shut down cleanly.
type RelayFailure = Box<dyn std::error::Error + Send + Sync>;

/// Shuts the embedded relay down, with the relay library's failure when it did not stop cleanly.
type RelayShutdown = Pin<Box<dyn Future<Output = Result<(), RelayFailure>> + Send>>;

/// Shuts the serving embedded relay down when called.
type RunningRelay = Box<dyn FnOnce() -> RelayShutdown + Send>;

/// Starts the embedded relay at the site and returns what shuts it down.
type StartRelay = Box<
    dyn FnOnce(
            RelaySite,
        ) -> Pin<Box<dyn Future<Output = Result<RunningRelay, RelayFailure>> + Send>>
        + Send,
>;

/// The infrastructure command of spec 3.13.
#[derive(Debug, Clone, Subcommand)]
pub enum InfrastructureCommand {
    #[command(name = RUN_INFRASTRUCTURE_COMMAND, about = RUN_ABOUT, long_about = run_long_about(), mut_args(network_described(NETWORK_INPUT_HELP)))]
    RunInfrastructure {
        #[command(flatten)]
        network: NetworkFrom<Handle>,
        /// The IP address the embedded relay binds for HTTPS (which also answers the ACME challenge) and QUIC address discovery, or for plain HTTP alone with --behind-proxy
        bind_address: IpAddr,
        /// The domain name of the relay, whose Let's Encrypt certificate it obtains, unless --behind-proxy is given, and whose URL https://<domain>/ it announces
        #[arg(value_parser = parse_relay_domain)]
        domain: RelayDomain,
        #[arg(long, value_name = "PORT", help = BEHIND_PROXY_SUMMARY, long_help = behind_proxy_long_help(), value_parser = proxy_port_parser())]
        behind_proxy: Option<NonZeroU16>,
        #[command(flatten)]
        debug: DebugArgs,
    },
}

impl InfrastructureCommand {
    /// The `--debug` and `--no-debug` pair the command was given.
    #[must_use]
    pub const fn debug(&self) -> &DebugArgs {
        let Self::RunInfrastructure { debug, .. } = self;
        debug
    }

    /// The keeper the command was told of, none where the host reads the network's file.
    #[must_use]
    pub const fn keeper(&self) -> Option<&Keeper> {
        let Self::RunInfrastructure { network, .. } = self;
        network.keeper()
    }
}

/// The domain name of this host's relay and the relay URL `https://<domain>/` it gives, within the wire's relay URL limit.
#[derive(Debug, Clone)]
pub struct RelayDomain {
    name: String,
    url: RelayUrl,
    wire_url: wire::WireRelayUrl,
}

impl RelayDomain {
    /// The domain name as it was read.
    pub(super) fn name(&self) -> &str {
        &self.name
    }

    /// The relay URL the domain gives.
    pub(super) const fn url(&self) -> &RelayUrl {
        &self.url
    }

    /// The relay URL the domain gives, as the wire carries it.
    pub(super) const fn wire_url(&self) -> &wire::WireRelayUrl {
        &self.wire_url
    }
}

/// A domain name refused because it is not the whole host of its relay URL, one of its labels is too long for a name, or that URL is over the wire's limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RelayDomainRefused;

impl fmt::Display for RelayDomainRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "must be a lowercase host name with no port or path, each label of at most {LONGEST_LABEL} characters, whose relay URL {RELAY_URL_SCHEME_PREFIX}<domain>{RELAY_URL_ROOT_PATH} is at most {MAX_RELAY_URL_BYTES} bytes"
        )
    }
}

impl std::error::Error for RelayDomainRefused {}

/// Where the embedded relay serves, in one of the two forms a host takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelaySite {
    /// The host holds the certificate of its domain itself.
    Https(HttpsSite),
    /// A reverse proxy holds the certificate, and the relay takes plain HTTP from it on the port of the bind address alone.
    BehindProxy {
        bind_address: IpAddr,
        port: NonZeroU16,
    },
}

impl RelaySite {
    /// The directory the relay keeps its certificate in, none behind a proxy.
    fn certificate_cache(&self) -> Option<&Path> {
        match self {
            Self::Https(site) => Some(&site.certificate_cache),
            Self::BehindProxy { .. } => None,
        }
    }
}

/// Where a relay that holds its own certificate serves: HTTPS, which also answers the ACME challenge, and QUIC address discovery on the bind address, for the domain, caching its certificate in the directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpsSite {
    pub https: SocketAddr,
    pub quic_address_discovery: SocketAddr,
    pub domain: String,
    pub certificate_cache: PathBuf,
}

/// The side effects the infrastructure command runs on, initialized by the composition root.
pub struct InfrastructureEffects {
    /// Makes the host key on the first run.
    pub fill_from_secure_source: FillFromSecureSource,
    /// Stamps each record counter and each host learned.
    pub clock: Clock,
    /// Binds the endpoint, with the gate's nonce source and closing sink the composition root chose.
    pub bind_endpoint: BindHostEndpoint,
    /// The monotonic clock the register of the endpoint's connections measures their silence on.
    pub monotonic: MonotonicClock,
    /// Asks what answers at the host's own relay, as a member asks.
    pub check_relay: RelayCheck,
    /// Starts the embedded relay.
    pub start_relay: StartRelay,
    /// Ends the run.
    pub stopped: StopRequested,
    /// Receives every failure met while serving.
    pub report: RunRecord,
}

/// The file operations of the infrastructure command beyond those of the network commands, supplied by the composition root.
pub trait InfrastructureFilesystem: NetworkFilesystem + Sync {
    /// Writes the contents to a new file readable by its owner alone and renames it over the path.
    ///
    /// # Errors
    ///
    /// Fails with the operating system's error when the file cannot be written or renamed.
    fn replace_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()>;

    /// Refuses an existing entry at the path that is not a private directory of the user, creating nothing, and passes a path where nothing exists.
    ///
    /// # Errors
    ///
    /// Fails with the refusal when the entry is unsafe, or with the operating system's error when it cannot be inspected.
    fn require_absent_or_private_directory(&self, path: &Path) -> io::Result<()>;
}

impl InfrastructureFilesystem for OperatingSystemFilesystem {
    fn replace_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()> {
        write_atomically(path, contents)
    }

    fn require_absent_or_private_directory(&self, path: &Path) -> io::Result<()> {
        Self::require_absent_or_private_directory(*self, path)
    }
}

/// Why the host command failed, printed as its message alone.
#[derive(Debug)]
enum Failure {
    NetworkNotConfigured {
        network: Handle,
        config_file: PathBuf,
    },
    NetworkToServe(NetworkToServeError),
    NetworkWithoutAName,
    Config(ConfigError),
    Node(NodeError),
    Io {
        path: PathBuf,
        source: io::Error,
    },
    HostKeyUnreadable {
        path: PathBuf,
        source: KeyError,
    },
    HostLine(InviteError),
    CertificateRefused {
        path: PathBuf,
        key_file: PathBuf,
        fault: CertificateFault,
        certify_command: String,
    },
    LastRecordUnreadable {
        path: PathBuf,
    },
    RelayNotStarted(RelayFailure),
    RelayNotShutDown(RelayFailure),
    TopicClosed(TopicClosed),
    TopicClosedAndRelayNotShutDown {
        closed: TopicClosed,
        relay: RelayFailure,
    },
    EndpointNotBound(EndpointNotBound),
}

/// The gossip topic closed, which alone ends the serving of a host that was not told to stop.
#[derive(Debug)]
struct TopicClosed;

impl fmt::Display for TopicClosed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the gossip topic closed, so this host announces nothing more")
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NetworkNotConfigured {
                network,
                config_file,
            } => write!(
                formatter,
                "network {} has no configuration file here: run `mkdir -p -m 700 {}` and copy {} there from where the network was made, leaving {} where it is",
                network.as_str(),
                shell_word(config_file.parent().unwrap_or(config_file)),
                network_config_file_name(network),
                owner_key_file_name(network)
            ),
            Self::NetworkToServe(source) => source.tell(Program::Estafette, formatter),
            Self::NetworkWithoutAName => formatter.write_str(
                "the keeper told a network without its name, by which this host finds its own key, certificate and record counter, so the host was not started",
            ),
            Self::Config(source) => source.tell(Program::Estafette, formatter),
            Self::Node(source) => write!(formatter, "{source}"),
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::HostKeyUnreadable { path, source } => write!(
                formatter,
                "{}: the host key is not usable: {source}",
                path.display()
            ),
            Self::HostLine(source) => {
                write!(formatter, "cannot render the host address line: {source}")
            }
            Self::CertificateRefused {
                path,
                key_file,
                fault,
                certify_command,
            } => {
                let path = path.display();
                let remedy = format!(
                    "run {certify_command} {CERTIFYING_PLACE} and write its output to that file"
                );
                match fault {
                    CertificateFault::Missing => {
                        write!(formatter, "{path} holds no certificate: {remedy}")
                    }
                    CertificateFault::Malformed => write!(
                        formatter,
                        "{path}: the certificate must be {HOST_CERTIFICATE_HEX_CHARS} lowercase hexadecimal characters and one newline, as {certify_command} prints it {CERTIFYING_PLACE}"
                    ),
                    CertificateFault::NotForThisHost => write!(
                        formatter,
                        "{path}: the certificate is not the network owner's signature of this host's node id. If the host ran with another key before, put {} back from your backup, or move both files away and start the host from its setup line with `{program} {RUN_PREPARED_HOST_COMMAND} <bind IP>`: with the key it has now it is a new host to the members. To go on with this key, {remedy}",
                        key_file.display(),
                        program = Program::Estafette
                    ),
                }
            }
            Self::LastRecordUnreadable { path } => write!(
                formatter,
                "{}: the last record counter must be a decimal integer and one newline: restore it, or remove the file to count on from the clock",
                path.display()
            ),
            Self::RelayNotStarted(source) => {
                write!(formatter, "the embedded relay did not start: {source}")
            }
            Self::RelayNotShutDown(source) => write!(
                formatter,
                "the embedded relay did not shut down cleanly: {source}"
            ),
            Self::TopicClosed(closed) => write!(formatter, "{closed}"),
            Self::TopicClosedAndRelayNotShutDown { closed, relay } => write!(
                formatter,
                "{closed}; the embedded relay also did not shut down cleanly: {relay}"
            ),
            Self::EndpointNotBound(source) => write!(
                formatter,
                "the bootstrap node's endpoint was not bound: {source}"
            ),
        }
    }
}

/// An infrastructure command that could not run or stopped running, stated for whoever ran it.
#[derive(Debug)]
pub struct InfrastructureCommandError(Failure);

impl fmt::Display for InfrastructureCommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for InfrastructureCommandError {}

impl InfrastructureCommandError {
    /// How a process ends that this stops: as a usage error when what it was handed for its network is at fault.
    #[must_use]
    pub const fn exit_status(&self) -> ExitStatus {
        match &self.0 {
            Failure::NetworkToServe(source) => source.exit_status(),
            Failure::NetworkNotConfigured { .. }
            | Failure::NetworkWithoutAName
            | Failure::Config(_)
            | Failure::Node(_)
            | Failure::Io { .. }
            | Failure::HostKeyUnreadable { .. }
            | Failure::HostLine(_)
            | Failure::CertificateRefused { .. }
            | Failure::LastRecordUnreadable { .. }
            | Failure::RelayNotStarted(_)
            | Failure::RelayNotShutDown(_)
            | Failure::TopicClosed(_)
            | Failure::TopicClosedAndRelayNotShutDown { .. }
            | Failure::EndpointNotBound(_) => ExitStatus::Failure,
        }
    }
}

/// Runs this host's relay and bootstrap node until stopped, printing its address line to `result` at start (spec 3.14) and taking the invitation handed over beside a keeper alone.
///
/// # Errors
///
/// Returns [`InfrastructureCommandError`] naming what the operator must change, the missing or invalid certificate included.
pub async fn run(
    command: InfrastructureCommand,
    directories: &Directories,
    filesystem: &impl InfrastructureFilesystem,
    handed: Option<HandedInvitation>,
    mut effects: InfrastructureEffects,
    result: &mut (impl Write + Send),
) -> Result<(), InfrastructureCommandError> {
    let InfrastructureCommand::RunInfrastructure {
        network,
        bind_address,
        domain,
        behind_proxy,
        ..
    } = command;
    let told = network_to_host(
        network,
        handed,
        directories,
        filesystem,
        &*effects.monotonic,
        &effects.report,
    );
    let network = tokio::select! {
        biased;
        told = told => told.map_err(InfrastructureCommandError)?,
        () = &mut effects.stopped => return Ok(()),
    };
    let host = HostToServe {
        network,
        domain,
        bind_address,
        behind_proxy,
    };
    serve_until_stopped(host, directories, filesystem, effects, result).await
}

/// Runs the relay and the bootstrap node of a host whose network is known until stopped, printing its address line to `result` at start (spec 3.14).
///
/// # Errors
///
/// Returns [`InfrastructureCommandError`] naming what the operator must change, the missing or invalid certificate included.
pub async fn serve_until_stopped(
    host: HostToServe,
    directories: &Directories,
    filesystem: &impl InfrastructureFilesystem,
    effects: InfrastructureEffects,
    result: &mut (impl Write + Send),
) -> Result<(), InfrastructureCommandError> {
    let HostToServe {
        network,
        domain,
        bind_address,
        behind_proxy,
    } = host;
    let site = match behind_proxy {
        Some(port) => RelaySite::BehindProxy { bind_address, port },
        None => RelaySite::Https(https_site(
            bind_address,
            &domain.name,
            directories.infrastructure_certificate_cache_directory(&network.name),
        )),
    };
    serve_host(
        network,
        site,
        &domain,
        directories,
        filesystem,
        effects,
        result,
    )
    .await
    .map_err(InfrastructureCommandError)
}

/// A host with the network it serves, the domain of its relay, and where that relay binds: a port for a proxy, or none where the host holds its certificate itself.
pub struct HostToServe {
    pub(super) network: HostNetwork,
    pub(super) domain: RelayDomain,
    pub(super) bind_address: IpAddr,
    pub(super) behind_proxy: Option<NonZeroU16>,
}

/// The network that a host serves, with the name that the host's own files bear.
pub(super) struct HostNetwork {
    pub(super) name: Handle,
    pub(super) kept: SessionNetwork,
}

/// The network a host is told of: the one handed over where the command line names a keeper, else the one of the name whose file stands here.
async fn network_to_host(
    network: NetworkFrom<Handle>,
    handed: Option<HandedInvitation>,
    directories: &Directories,
    filesystem: &impl InfrastructureFilesystem,
    clock: &dyn MonotonicTime,
    record: &RunRecord,
) -> Result<HostNetwork, Failure> {
    match network {
        NetworkFrom::FilesHere(name) => network_of_the_file(name, directories, filesystem),
        NetworkFrom::AKeeper(keeper) => {
            let handed_over = network_handed_over(handed, &keeper, clock, record)
                .await
                .map_err(|refused| Failure::NetworkToServe(refused.into()))?;
            handed_over.record_hosts_not_moved(&**record);
            let name = match &handed_over.by {
                HandedBy::TheInvitation(name)
                | HandedBy::Both { name, .. }
                | HandedBy::TheKeeper {
                    name: Some(name), ..
                } => name.clone(),
                HandedBy::TheKeeper { name: None, .. } => {
                    return Err(Failure::NetworkWithoutAName);
                }
            };
            Ok(HostNetwork {
                name,
                kept: handed_over.into(),
            })
        }
    }
}

/// The network of the name whose file stands here.
fn network_of_the_file(
    name: Handle,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
) -> Result<HostNetwork, Failure> {
    let config_file = directories.network_config_file(&name);
    Ok(HostNetwork {
        kept: SessionNetwork {
            config: load_configured_network(&name, &config_file, filesystem)?,
            keeping: config_file.into(),
        },
        name,
    })
}

/// Reads the host's files, starts the relay and the bootstrap node, and serves until stopped.
async fn serve_host(
    network: HostNetwork,
    site: RelaySite,
    domain: &RelayDomain,
    directories: &Directories,
    filesystem: &impl InfrastructureFilesystem,
    effects: InfrastructureEffects,
    result: &mut (impl Write + Send),
) -> Result<(), Failure> {
    if let Some(certificate_cache) = site.certificate_cache() {
        filesystem
            .require_absent_or_private_directory(certificate_cache)
            .map_err(io_failure(certificate_cache))?;
    }
    let files = read_host_files(
        network,
        &domain.wire_url,
        directories,
        filesystem,
        effects.fill_from_secure_source,
        result,
        &effects.report,
    )?;
    if let Some(certificate_cache) = site.certificate_cache() {
        filesystem
            .create_private_directory(certificate_cache)
            .map_err(io_failure(certificate_cache))?;
    }
    let relay = (effects.start_relay)(site)
        .await
        .map_err(Failure::RelayNotStarted)?;
    let mut node = start_bootstrap_node(
        files,
        domain,
        effects.bind_endpoint,
        effects.clock,
        effects.monotonic,
        effects.report,
        effects.check_relay,
    )
    .await?;
    let outcome = node.serve_until(effects.stopped, filesystem).await;
    match (outcome, node.stop(filesystem, relay).await) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(closed), Ok(())) => Err(Failure::TopicClosed(closed)),
        (Ok(()), Err(relay)) => Err(Failure::RelayNotShutDown(relay)),
        (Err(closed), Err(relay)) => Err(Failure::TopicClosedAndRelayNotShutDown { closed, relay }),
    }
}

/// Binds the host's endpoint for the relay domain and starts the bootstrap node on it, its loop not yet running.
async fn start_bootstrap_node(
    files: HostFiles,
    domain: &RelayDomain,
    bind_endpoint: BindHostEndpoint,
    clock: Clock,
    monotonic: MonotonicClock,
    report: RunRecord,
    check_relay: RelayCheck,
) -> Result<BootstrapNode, Failure> {
    let endpoint = bind_endpoint(
        files.key.clone(),
        files.gate_key(),
        domain.url.clone(),
        Arc::clone(&monotonic),
    )
    .await
    .map_err(Failure::EndpointNotBound)?;
    BootstrapNode::start(
        files,
        endpoint,
        domain,
        clock,
        monotonic,
        report,
        check_relay,
    )
    .await
}

/// Reads a domain name that is the whole host of its relay URL `https://<domain>/`, which fits the wire's relay URL limit.
pub(super) fn parse_relay_domain(text: &str) -> Result<RelayDomain, RelayDomainRefused> {
    let written = format!("{RELAY_URL_SCHEME_PREFIX}{text}{RELAY_URL_ROOT_PATH}");
    let url: RelayUrl = written.parse().map_err(|_unparsed| RelayDomainRefused)?;
    if url.domain() != Some(text) || !has_labels_of_a_name(text) {
        return Err(RelayDomainRefused);
    }
    let wire_url =
        wire::WireRelayUrl::try_from(written).map_err(|_over_limit| RelayDomainRefused)?;
    Ok(RelayDomain {
        name: text.to_owned(),
        url,
        wire_url,
    })
}

/// What a host reads before it serves: its key and certificate, its network, the other hosts it joins through, and its last record counter.
struct HostFiles {
    key: SecretKey,
    certificate: Signature,
    network: Network,
    other_hosts: Vec<KnownHostAddress>,
    last_record: LastRecord,
}

impl HostFiles {
    /// The gate key derived from the network secret.
    const fn gate_key(&self) -> GateKey {
        *self.network.keys().gate_key()
    }
}

/// Reads the host key and the certificate of the network's name, printing the host address line once the key is known and before the certificate is read.
fn read_host_files(
    network: HostNetwork,
    relay: &wire::WireRelayUrl,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    fill_from_secure_source: FillFromSecureSource,
    result: &mut impl Write,
    report: &RunRecord,
) -> Result<HostFiles, Failure> {
    let HostNetwork { name, kept } = network;
    let known_hosts = known_host_addresses(&kept.config).map_err(Failure::Node)?;
    let network_keys = Network::new(kept.config, kept.keeping).map_err(Failure::Node)?;
    let key_file = directories.infrastructure_key_file(&name);
    let key = host_key(&key_file, filesystem, fill_from_secure_source)?;
    let host_line = print_host_line(&key.public(), relay, result, report)?;
    let certificate_file = directories.infrastructure_certificate_file(&name);
    let certificate = certifying_certificate(
        &certificate_file,
        filesystem,
        &network_keys.owner(),
        &key.public(),
    )?
    .map_err(|fault| Failure::CertificateRefused {
        path: certificate_file,
        key_file,
        fault,
        certify_command: certify_command(name.as_str(), &host_line),
    })?;
    let counter_file = directories.infrastructure_last_record_timestamp_file(&name);
    let last_record = LastRecord::read(counter_file, filesystem)?;
    let other_hosts = known_hosts
        .into_iter()
        .filter(|host| host.id != key.public())
        .collect();
    Ok(HostFiles {
        key,
        certificate,
        network: network_keys,
        other_hosts,
        last_record,
    })
}

/// The network's configuration, refusing a network with no configuration file here.
fn load_configured_network(
    network: &Handle,
    config_file: &Path,
    filesystem: &impl NetworkFilesystem,
) -> Result<NetworkConfig, Failure> {
    read_network_config(filesystem, config_file).map_err(|refusal| match refusal {
        ConfigError::Read { source, .. } if source.kind() == io::ErrorKind::NotFound => {
            Failure::NetworkNotConfigured {
                network: network.clone(),
                config_file: config_file.to_owned(),
            }
        }
        refusal => Failure::Config(refusal),
    })
}

/// The host key from its file, or a new one written there readable by its owner alone when the file is missing.
fn host_key(
    path: &Path,
    filesystem: &impl NetworkFilesystem,
    fill_from_secure_source: FillFromSecureSource,
) -> Result<SecretKey, Failure> {
    match filesystem.read_text(path) {
        Ok(text) => parse_secret_key(&text).map_err(|source| Failure::HostKeyUnreadable {
            path: path.to_owned(),
            source,
        }),
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            create_host_key(path, filesystem, fill_from_secure_source)
        }
        Err(source) => Err(io_failure(path)(source)),
    }
}

/// Makes a host key from the secure source and writes it to a new file readable by its owner alone.
fn create_host_key(
    path: &Path,
    filesystem: &impl NetworkFilesystem,
    fill_from_secure_source: FillFromSecureSource,
) -> Result<SecretKey, Failure> {
    if let Some(directory) = path.parent() {
        filesystem
            .create_private_directory(directory)
            .map_err(io_failure(directory))?;
    }
    let key = generate_secret_key(fill_from_secure_source);
    filesystem
        .create_new_owner_only_file(path, &render_secret_key(&key))
        .map_err(io_failure(path))?;
    Ok(key)
}

/// Writes the host address line of the host's node id and relay, telling the run record where the output does not take it, and returns it.
fn print_host_line(
    host: &iroh::PublicKey,
    relay: &wire::WireRelayUrl,
    result: &mut impl Write,
    report: &RunRecord,
) -> Result<String, Failure> {
    let line = render_host_line(&HostAddr {
        v: Version::CURRENT,
        id: wire::WirePublicKey::from(*host),
        relay: relay.clone(),
    })
    .map_err(Failure::HostLine)?;
    if let Err(source) = writeln!(result, "{line}") {
        report(ProcessEvent::HostLineNotWritten(source).into());
    }
    Ok(line)
}

/// What keeps a certificate file from certifying this host.
#[derive(Debug, Clone, Copy)]
enum CertificateFault {
    Missing,
    Malformed,
    NotForThisHost,
}

/// The certificate from its file, or the fault of one that is missing, malformed, or not the owner's signature of this host's node id.
fn certifying_certificate(
    path: &Path,
    filesystem: &impl NetworkFilesystem,
    owner: &iroh::PublicKey,
    host: &iroh::PublicKey,
) -> Result<Result<Signature, CertificateFault>, Failure> {
    let text = match filesystem.read_text(path) {
        Ok(text) => text,
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            return Ok(Err(CertificateFault::Missing));
        }
        Err(source) => return Err(io_failure(path)(source)),
    };
    let Some(certificate) = parse_host_certificate(&text) else {
        return Ok(Err(CertificateFault::Malformed));
    };
    if verify_host_certificate(owner, host, &certificate).is_err() {
        return Ok(Err(CertificateFault::NotForThisHost));
    }
    Ok(Ok(certificate))
}

/// The last record counter this host sent and the file that keeps it for the next start, starting from zero when the file is lost.
struct LastRecord {
    ts: u64,
    file: PathBuf,
    is_unsaved: bool,
}

impl LastRecord {
    /// Reads the counter from its file, refusing content that is not a decimal integer and one newline.
    fn read(file: PathBuf, filesystem: &impl NetworkFilesystem) -> Result<Self, Failure> {
        let ts = match filesystem.read_text(&file) {
            Ok(text) => text
                .strip_suffix(LINE_END)
                .filter(|digits| {
                    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
                })
                .and_then(|digits| digits.parse().ok())
                .ok_or_else(|| Failure::LastRecordUnreadable { path: file.clone() })?,
            Err(source) if source.kind() == io::ErrorKind::NotFound => LOST_RECORD_COUNTER,
            Err(source) => return Err(io_failure(&file)(source)),
        };
        Ok(Self {
            ts,
            file,
            is_unsaved: false,
        })
    }

    /// The `ts` of the next record: one above the last, or the wall clock in seconds when that is later (spec 3.14).
    fn next_ts(&self, now_seconds: u64) -> u64 {
        self.ts.saturating_add(1).max(now_seconds)
    }

    /// Holds the counter as the last sent and saves it to its file, returning what there is to tell where saving it began to fail or succeeded again.
    fn keep(
        &mut self,
        ts: u64,
        filesystem: &impl InfrastructureFilesystem,
    ) -> Option<crate::event::GossipEvent> {
        self.ts = ts;
        let saved = filesystem.replace_owner_only_file(&self.file, &format!("{ts}{LINE_END}"));
        let was_unsaved = std::mem::replace(&mut self.is_unsaved, saved.is_err());
        match saved {
            Err(source) if !was_unsaved => Some(crate::event::GossipEvent::RecordCounterNotSaved {
                path: self.file.clone(),
                source,
            }),
            Ok(()) if was_unsaved => Some(crate::event::GossipEvent::RecordCounterSavedAgain {
                path: self.file.clone(),
            }),
            Err(_) | Ok(()) => None,
        }
    }
}

/// Where the relay serves on the bind address for the domain, caching its certificate in the directory.
fn https_site(bind_address: IpAddr, domain: &str, certificate_cache: PathBuf) -> HttpsSite {
    HttpsSite {
        https: SocketAddr::new(bind_address, HTTPS_PORT),
        quic_address_discovery: SocketAddr::new(bind_address, QUIC_ADDRESS_DISCOVERY_PORT),
        domain: domain.to_owned(),
        certificate_cache,
    }
}

/// What the bootstrap node answers on the direct protocol: no card, never attached, its own relay in every address.
#[derive(Clone)]
struct HostAnswers {
    endpoint: BoundEndpoint,
    relay: wire::WireRelayUrl,
}

impl HostAnswers {
    /// This host's address: its own relay alone, whatever the endpoint reports, and the endpoint's direct addresses.
    fn address(&self) -> Addr {
        Addr::from_endpoint_report(
            [self.relay.as_str().to_owned()],
            self.endpoint.direct_addresses(),
        )
    }
}

impl DirectHost for HostAnswers {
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

    fn receive_introduce(
        &self,
        _sender: wire::WirePublicKey,
        _introduce: wire::Introduce,
    ) -> IntroduceAck {
        IntroduceAck {
            v: Version::CURRENT,
            handle: None,
            public: Vec::new(),
            attached: false,
            addr: self.address(),
            mac: ZERO_MAC,
        }
    }
}

/// What woke the bootstrap node.
enum Wake {
    Stopped,
    Topic(Option<Result<GossipEvent, GossipError>>),
    RecordDue,
    SnapshotDue,
    ToldOfOwnRelay(TransportEvent),
    SilentHostsLookedFor(Vec<EndpointId>),
}

/// The bootstrap node of spec 3.14: joined to the topic, broadcasting this host's record, learning other hosts and looking for those it no longer hears, never rebinding.
struct BootstrapNode {
    key: SecretKey,
    certificate: Signature,
    answers: HostAnswers,
    endpoint: NodeEndpoint,
    router: StartedRouter,
    gossip: Gossip,
    topic: NetworkTopic,
    known_hosts: Arc<KnownHosts>,
    last_record: LastRecord,
    records_due: Option<Instant>,
    snapshot_due: Instant,
    own_relay: OwnRelay,
    silent_hosts: SilentHostSearch,
    clock: Clock,
    monotonic: MonotonicClock,
    report: RunRecord,
}

impl BootstrapNode {
    /// This host's node id in wire form.
    fn host(&self) -> wire::WirePublicKey {
        wire::WirePublicKey::from(self.key.public())
    }

    /// Serves the direct protocol and gossip on the endpoint and joins the topic through the other hosts, or alone.
    async fn start(
        files: HostFiles,
        endpoint: NodeEndpoint,
        domain: &RelayDomain,
        clock: Clock,
        monotonic: MonotonicClock,
        report: RunRecord,
        check_relay: RelayCheck,
    ) -> Result<Self, Failure> {
        let keys = files.network.keys().clone();
        let owner = files.network.owner();
        seed_lookup_with_known_hosts(&endpoint, &files.other_hosts);
        let answers = HostAnswers {
            endpoint: endpoint.endpoint().clone(),
            relay: domain.wire_url.clone(),
        };
        let own_relay = OwnRelay::watched_through(
            &endpoint,
            domain.url.clone(),
            Arc::clone(&check_relay),
            Arc::clone(&monotonic),
        );
        let silent_hosts = SilentHostSearch::of_the_host_on(
            &endpoint,
            domain.url.clone(),
            check_relay,
            Arc::clone(&monotonic),
        );
        let (router, gossip) = serve(&endpoint, &keys, &answers);
        let bootstrap = files.other_hosts.iter().map(|host| host.id).collect();
        let topic = NetworkTopic::join(&gossip, keys, owner, bootstrap, Arc::clone(&monotonic))
            .await
            .map_err(|source| Failure::Node(NodeError::Topic(source)))?;
        let known_hosts = Arc::new(files.network.into_known_hosts());
        known_hosts.listen_from(monotonic.world_now());
        Ok(Self {
            key: files.key,
            certificate: files.certificate,
            answers,
            endpoint,
            router,
            gossip,
            topic,
            known_hosts,
            last_record: files.last_record,
            records_due: None,
            snapshot_due: snapshot_due_after(monotonic.now()),
            own_relay,
            silent_hosts,
            clock,
            monotonic,
            report,
        })
    }

    /// Handles every wake until the process is to stop, failing once the topic closes.
    async fn serve_until(
        &mut self,
        mut stopped: StopRequested,
        filesystem: &impl InfrastructureFilesystem,
    ) -> Result<(), TopicClosed> {
        loop {
            match self.next_wake(&mut stopped).await {
                Wake::Stopped => return Ok(()),
                Wake::Topic(event) => self.take_topic_event(event, filesystem)?,
                Wake::RecordDue => self.broadcast_record(filesystem).await,
                Wake::SnapshotDue => self.record_counters(),
                Wake::ToldOfOwnRelay(told) => (self.report)(told.into()),
                Wake::SilentHostsLookedFor(hosts) => self.join_through(hosts).await,
            }
        }
    }

    /// Waits for the stop, the next record due, the next counters snapshot, something to tell of the host's own relay, a look for silent hosts that has ended, or the next topic event, in that order of precedence so a busy topic never delays any other.
    async fn next_wake(&mut self, stopped: &mut StopRequested) -> Wake {
        tokio::select! {
            biased;
            () = stopped => Wake::Stopped,
            () = deadline_reached(&*self.monotonic, self.records_due) => Wake::RecordDue,
            () = self.monotonic.reached(self.snapshot_due) => Wake::SnapshotDue,
            told = self.own_relay.next_told() => Wake::ToldOfOwnRelay(told),
            hosts = self.silent_hosts.next_found(&self.known_hosts, &self.endpoint) => Wake::SilentHostsLookedFor(hosts),
            event = next_recorded_gossip_event(&mut self.topic, None, &*self.report) => Wake::Topic(event),
        }
    }

    /// Starts the record broadcasts at the join, takes each payload, and ignores every other event.
    fn take_topic_event(
        &mut self,
        event: Option<Result<GossipEvent, GossipError>>,
        filesystem: &impl InfrastructureFilesystem,
    ) -> Result<(), TopicClosed> {
        match event {
            None => return Err(TopicClosed),
            Some(Err(failure)) => {
                (self.report)(crate::event::GossipEvent::TopicFailed(failure).into());
            }
            Some(Ok(GossipEvent::Joined)) => self.records_due = Some(self.monotonic.now()),
            Some(Ok(GossipEvent::Payload(payload))) => {
                self.take_payload(*payload, filesystem);
            }
            Some(Ok(
                GossipEvent::JoinTimedOut
                | GossipEvent::NeighborUp(_)
                | GossipEvent::NeighborDown(_),
            )) => {}
        }
        Ok(())
    }

    /// Joins the topic through the hosts too, recording why the topic failed if it did.
    async fn join_through(&self, hosts: Vec<EndpointId>) {
        if let Err(failure) = self.topic.join_through(hosts).await {
            (self.report)(crate::event::GossipEvent::TopicFailed(failure).into());
        }
    }

    /// Learns from another host's record, its own relay staying alone in its relay map (spec 3.14), and records every other payload as taken without a row, since a host holds no peer table.
    fn take_payload(&self, payload: OpenedPayload, filesystem: &impl InfrastructureFilesystem) {
        let now_ms = (self.clock)();
        match payload {
            OpenedPayload::Infrastructure(record) if record.record().host != self.host() => {
                self.known_hosts.take_infrastructure(
                    &record,
                    now_ms,
                    &self.endpoint,
                    &SavesWith {
                        files: filesystem,
                        monotonic: &self.monotonic,
                        report: &self.report,
                    },
                );
            }
            unapplied @ (OpenedPayload::Infrastructure(_)
            | OpenedPayload::Presence(_)
            | OpenedPayload::Departure(_)
            | OpenedPayload::Unreachable(_)
            | OpenedPayload::PresenceRequest(_)) => {
                (self.report)(taken_without_a_row_record(unapplied.facts(), None));
            }
        }
    }

    /// Records the socket and gossip counters at an interval, so the events file is written at least that often while the host serves.
    fn record_counters(&mut self) {
        self.snapshot_due = snapshot_due_after(self.monotonic.now());
        record_counters(
            SnapshotMoment::Interval,
            self.endpoint.endpoint(),
            &self.gossip,
            &*self.report,
        );
    }

    /// Keeps the next record counter, then broadcasts this host's record carrying it, and sets the next record due one interval after this reading of the clock.
    async fn broadcast_record(&mut self, filesystem: &impl InfrastructureFilesystem) {
        self.records_due = Some(later_by(
            self.monotonic.now(),
            INFRASTRUCTURE_RECORD_INTERVAL,
        ));
        let ts = self.last_record.next_ts((self.clock)() / MILLIS_PER_SECOND);
        if let Some(told) = self.last_record.keep(ts, filesystem) {
            (self.report)(told.into());
        }
        let record = Payload::Infrastructure(Infrastructure {
            v: Version::CURRENT,
            host: self.host(),
            relay: self.answers.relay.clone(),
            addr: self.answers.address(),
            ts,
            cert: SignatureBytes(self.certificate.to_bytes()),
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        });
        broadcast_recording_outcome(&self.topic, &self.key, record, &*self.report).await;
    }

    /// Ends the host's part in the network, while the known hosts are kept once more where a held record is newer than the kept one, so that whoever keeps them slowly holds up neither, and says how the relay's shutdown ended.
    async fn stop(
        self,
        filesystem: &impl InfrastructureFilesystem,
        relay: RunningRelay,
    ) -> Result<(), RelayFailure> {
        let ((), relay_ended) = tokio::join!(
            biased;
            self.keep_newer_known_hosts(filesystem),
            async {
                self.shut_router_down().await;
                shut_relay_down_within_bound(relay).await
            }
        );
        relay_ended
    }

    /// Has the known hosts kept when a held record is newer than the kept one.
    async fn keep_newer_known_hosts(&self, filesystem: &impl InfrastructureFilesystem) {
        self.known_hosts
            .save_if_newer_than_kept(
                (self.clock)(),
                SavesWith {
                    files: filesystem,
                    monotonic: &self.monotonic,
                    report: &self.report,
                },
            )
            .await;
    }

    /// Shuts the endpoint's listeners down within the bound, recording a shutdown that failed.
    async fn shut_router_down(&self) {
        if let Err(failure) = self.router.shut_down_within_bound().await {
            (self.report)(TransportEvent::RouterShutdownFailed(failure).into());
        }
    }
}

/// Starts iroh-relay at the site in the form the site names.
///
/// # Errors
///
/// Returns the relay library's error when TLS cannot be configured or a listener cannot be bound.
#[cfg(feature = "relay")]
pub async fn start_embedded_relay(site: RelaySite) -> Result<RunningRelay, RelayFailure> {
    let server = match site {
        RelaySite::Https(site) => spawn_https_relay(site).await?,
        RelaySite::BehindProxy { bind_address, port } => {
            spawn_plain_http_relay(SocketAddr::new(bind_address, port.get())).await?
        }
    };
    Ok(Box::new(move || {
        Box::pin(async move { server.shutdown().await.map_err(RelayFailure::from) })
    }))
}

/// Starts iroh-relay on the address, serving plain HTTP alone, with a failure that states the relay library's error and each cause beneath it.
#[cfg(feature = "relay")]
async fn spawn_plain_http_relay(address: SocketAddr) -> Result<Server, RelayFailure> {
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new(address));
    Server::spawn(config)
        .await
        .map_err(|failure| RelayFailure::from(format!("{failure:#}")))
}

/// Starts iroh-relay at the site, serving HTTPS alone with a Let's Encrypt certificate for the domain, and QUIC address discovery (spec 3.14, D51).
#[cfg(feature = "relay")]
async fn spawn_https_relay(site: HttpsSite) -> Result<Server, RelayFailure> {
    let server_config_builder = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth();
    let acme_config = AcmeConfig::letsencrypt(LETS_ENCRYPT_PRODUCTION_DIRECTORY)
        .domains(vec![site.domain])
        .cache_path(site.certificate_cache);
    let mut relay = RelayConfig::new(SocketAddr::from((Ipv4Addr::LOCALHOST, PORT_CHOSEN_BY_OS)));
    relay.tls = Some(TlsConfig::new(
        site.https,
        CertConfig::LetsEncrypt {
            acme_config,
            server_config_builder,
        },
    ));
    let mut config = ServerConfig::default();
    config.relay = Some(relay);
    config.quic = Some(QuicConfig::new(site.quic_address_discovery));
    Ok(Server::spawn(config).await?)
}

/// Shuts the embedded relay down, giving the wait up at the shutdown bound with a failure that states the bound.
async fn shut_relay_down_within_bound(relay: RunningRelay) -> Result<(), RelayFailure> {
    within_the_bound(relay()).await.unwrap_or_else(|| {
        Err(RelayFailure::from(
            RouterShutdownFailure::left_at_its_bound().to_string(),
        ))
    })
}

/// The failure of an operation on the file at the path.
fn io_failure(path: &Path) -> impl FnOnce(io::Error) -> Failure {
    |source| Failure::Io {
        path: path.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::future::Future;
    use std::net::Ipv4Addr;
    use std::os::unix::fs::PermissionsExt;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, PoisonError};
    use std::time::Duration;

    use iroh::TransportAddr;
    #[cfg(feature = "relay")]
    use iroh::Watcher;
    use iroh::address_lookup::MemoryLookup;
    use iroh::dns::DnsResolver;
    use iroh_gossip::{ALPN as GOSSIP_ALPN, Gossip};
    use iroh_relay::tls::CaTlsConfig;
    use rustls_native_certs::CertificateResult;
    use tokio::time::timeout;

    use super::*;
    use crate::clock::{MonotonicClock, MonotonicTime, RuntimeClock, WorldInstant};
    use crate::config::{Host, HostOrigin, NetworkConfig};
    use crate::crypto::{
        NetworkKeys, NetworkSecret, render_host_certificate, sign_host_certificate,
    };
    use crate::dirs::scratch::create_private_directory_of_this_process;
    use crate::dirs::{
        CONFIG_HOME_VARIABLE, CardsDirectoryOverride, DATA_HOME_VARIABLE,
        OperatingSystemFilesystem, RUNTIME_DIRECTORY_VARIABLE,
    };
    use crate::inbox::socket::{InboxSocket, ProcessTable};
    use crate::invite::render_host_line;
    use crate::keys::{render_public_key, render_secret_key};
    use crate::net::direct::tests::{
        INTERVAL_MOMENT, PAYLOAD_ACCEPTED, SPEC_STATE_SNAPSHOT_INTERVAL, STATE_COUNTERS,
        connections_open_with, counters_snapshot_one_interval_on,
        deadline_of_the_gossip_join_timeout, every_connection_reads_as_gone, register_recording_to,
        test_salt, was_taken_at,
    };
    use crate::net::direct::{
        ClientTimeouts, DirectClient, HEARING_SAMPLE_INTERVAL, HeldConnections,
    };
    use crate::net::endpoint::tests::{
        ROUTER_SHUTDOWN_FAILED_EVENT, assert_ended_at_the_shutdown_bound, fed_address_looked_up,
        router_shutdown_left_at_its_bound_line, router_whose_shutdown_never_ends,
    };
    use crate::net::endpoint::{LocationHash, NodeEndpoint, SHUTDOWN_BOUND};
    use crate::net::gossip::tests::{SPEC_JOIN_TIMEOUT, flood_received_by, presence_flood_below};
    #[cfg(feature = "relay")]
    use crate::net::relay_check::CertificateFault;
    use crate::net::relay_check::{RelayAnswer, relay_check_as_a_member};
    use crate::net::way_to_relays::{WayOut, WayToRelays};
    use crate::node::{Identity, MembersHere, Node, NodeEffects};
    use crate::received_files::ReceivedFiles;
    use crate::test_clocks::{ShiftedClock, StandingClock};
    #[cfg(feature = "relay")]
    use crate::test_relays::RelayBehindAPort;
    use crate::test_relays::{
        LOOPBACK_NAME, answered_by, every_relay_answers, web_server_certified_for,
    };
    use crate::test_vanished::Vanished;
    use crate::test_waits::{
        EventsOfEachEnd, KeptEvent, OrFailTheTest, PROBE_NONCE, RecordedEvent, TOPIC_FAILED,
        TOPIC_JOINED, WaitMissed, answered_within, events_kept, found_within,
        gossip_events_recorded_until, next_recorded_meeting, record_dropping_every_event,
        recorded_events, recorded_until, secret_key, short_id_field, unexpectedly_found_within,
    };
    use crate::wire::{HostAddr, Version};

    const NETWORK: &str = "lab";
    const DOMAIN: &str = "relay-a.estafette.invalid";
    const SPEC_RELAY_URL: &str = "https://relay-a.estafette.invalid/";
    const BIND_ADDRESS: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7));
    const NETWORK_SECRET: [u8; KEY_LEN] = [57; KEY_LEN];
    const OWNER_SEED: u8 = 120;
    const HOST_SEED: u8 = 121;
    const SECOND_RUN_SEED: u8 = 122;
    const IMPOSTOR_OWNER_SEED: u8 = 123;
    const OTHER_HOST_SEED: u8 = 124;
    const LOOSE_DIRECTORY_MODE: u32 = 0o755;
    const SPEC_PRIVATE_DIRECTORY_MODE: u32 = 0o700;
    const READ_ONLY_DIRECTORY_MODE: u32 = 0o500;
    const RELAY_SHUTDOWN_FAILURE: &str = "the relay supervisor ended with an error";
    const SPEC_HTTPS_ADDRESS: &str = "192.0.2.7:443";
    const SPEC_QUIC_ADDRESS_DISCOVERY_ADDRESS: &str = "192.0.2.7:7842";
    const FROZEN_CLOCK_SECONDS: u64 = FROZEN_CLOCK_MS / MILLIS_PER_SECOND;
    const SCRATCH_PREFIX: &str = "estafette-infra";
    const PEER_SEED: u8 = 125;
    const HOST_END: &str = "host";
    const MEMBER_END: &str = "member";
    const STRANGER_SEED: u8 = 129;
    const OTHER_NETWORK_SECRET: [u8; KEY_LEN] = [58; KEY_LEN];
    const GATE_CLOSED_EVENT: &str = "transport.gate_closed";
    const CONNECTION_OPENED_EVENT: &str = "transport.connection_opened";
    const NEIGHBOR_UP_EVENT: &str = "gossip.neighbor_up";
    const TOPIC_CLOSED_EVENT: &str = "gossip.topic_closed";
    const TOPIC_END_TOLD_WITHIN: Duration = Duration::from_secs(60);
    const PAST_THE_TOPIC_END_BOUND: Duration =
        TOPIC_END_TOLD_WITHIN.saturating_add(Duration::from_secs(1));
    const SECOND_PEER_SEED: u8 = 126;
    const BIND_WAIT: Duration = Duration::from_secs(5);
    const KIND_FIELD: &str = "kind";
    const PEER_FIELD: &str = "peer";
    const INFRASTRUCTURE_KIND: &str = "infrastructure";
    const PRESENCE_REQUEST_KIND: &str = "presence_request";
    const TIMESTAMP_FIELD: &str = "ts";
    /// The second record a host takes from another: the one its record interval brings after the one it learned the host from.
    const SECOND_RECORD: usize = 2;
    const PEER_JOIN_WAIT: Duration = Duration::from_secs(8);
    const RECORD_AT_JOIN_WAIT: Duration = Duration::from_millis(4000);
    const SPEC_RECORD_INTERVAL: Duration = Duration::from_secs(5);
    const SPAN_LEFT_BEFORE_THE_JOIN_TIMEOUT: Duration = Duration::from_millis(2500);
    const CLOCK_MOVED_OFF_THE_JOIN_TIMEOUT: Duration =
        SPEC_JOIN_TIMEOUT.saturating_sub(SPAN_LEFT_BEFORE_THE_JOIN_TIMEOUT);
    const SPEC_RECORD_INTERVAL_LATEST: Duration = Duration::from_millis(6500);
    const SPAN_PAST_THE_JOIN_TIMEOUT: Duration = Duration::from_secs(1);
    const SPEC_JOIN_TIMEOUT_PAST: Duration =
        SPEC_JOIN_TIMEOUT.saturating_add(SPAN_PAST_THE_JOIN_TIMEOUT);
    const MESSAGE_ID: wire::MessageId = [5; 16];
    const PEER_HANDLE: &str = "pat";
    const PEER_PUBLIC: &[u8] = br#"{"role":"peer"}"#;
    const MESSAGE_BODY: &str = "a message to a host, which holds no card";
    const SPEC_REFUSED_REASON: &str = "refused";
    const SECOND_HOST_SEED: u8 = 127;
    const SECOND_DOMAIN: &str = "relay-b.estafette.invalid";
    const SPEC_SECOND_RELAY_URL: &str = "https://relay-b.estafette.invalid/";
    const HOST_LEARNED_WAIT: Duration = Duration::from_secs(12);
    const MEMBER_SEED: u8 = 128;
    const THIRD_HOST_SEED: u8 = 130;
    const MEMBER_HANDLE: &str = "mia";
    const MEMBER_PUBLIC: &[u8] = br#"{"role":"member"}"#;
    const MEMBER_CONFIG_FILE: &str = "member-network.toml";
    const KNOWN_HOSTS_NOT_SAVED: &str = "gossip.known_hosts_not_saved";
    const REPLAYED_OWN_TS: u64 = FROZEN_CLOCK_SECONDS + 100;
    const SECOND_RUN_TS: u64 = FROZEN_CLOCK_SECONDS + 1;
    const OTHER_HOST_RELAY_URL: &str = "https://relay-c.estafette.invalid/";
    const SPEC_BIND_ADDRESS_TEXT: &str = "192.0.2.7";
    const SPEC_COMMAND_NAME: &str = "run-infrastructure";
    const LONGEST_LABEL: usize = 63;
    const LONGEST_DOMAIN: usize = 119;
    const SPEC_OWNER_ONLY_MODE: u32 = 0o600;
    const FILE_MODE_BITS: u32 = 0o777;
    const FROZEN_CLOCK_MS: u64 = 1_800_000_000_000;
    const NETWORK_INPUT_HELP: &str = "The network whose configuration file this host reads and joins; with `--keeper` the network is the one that the invitation in `ESTAFETTE_INVITATION` names, else the keeper's, who makes `local` where it keeps none, and is not named";
    const BIND_ADDRESS_INPUT_HELP: &str = "The IP address the embedded relay binds for HTTPS (which also answers the ACME challenge) and QUIC address discovery, or for plain HTTP alone with --behind-proxy";
    const DOMAIN_INPUT_HELP: &str = "The domain name of the relay, whose Let's Encrypt certificate it obtains, unless --behind-proxy is given, and whose URL https://<domain>/ it announces";
    /// What decision 7 of `spec/host-behind-a-proxy.md` has the help say of the option and of the proxy.
    const SPEC_BEHIND_PROXY_HELP_STATEMENTS: [&str; 8] = [
        "or, with --behind-proxy, plain HTTP on that TCP port of the bind address alone, with no certificate ordered",
        "Serve the relay as plain HTTP on this TCP port of the bind address, behind a reverse proxy that holds the certificate",
        "orders no certificate and serves no QUIC address discovery",
        "Port 0 is refused",
        "hold the certificate of the domain",
        "pass every path at the root of that domain to this port",
        "pass WebSocket upgrades",
        "A path below the root cannot work, since iroh always connects to /relay",
    ];

    /// What the help says of a host that is told of its network by its file, by a keeper or by an invitation.
    const HELP_ON_EACH_WAY_TO_THE_NETWORK: [&str; 5] = [
        "from its configuration file or, with --keeper, from the keeper",
        "or, with --keeper beside an invitation in ESTAFETTE_INVITATION, the network it invites to, with the hosts that the keeper has of that one",
        "which are files of this machine under the network's name either way",
        "saved to the configuration file or, with --keeper, handed to the keeper, and nowhere where the keeper does not have the network of the invitation",
        "a network with no configuration file here or, with --keeper, an invitation that cannot be read and, where none is set, a network that the keeper refuses or tells without its name",
    ];

    struct Scratch {
        root: PathBuf,
        directories: Directories,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let root = crate::this_process_directory::fresh_directory_of_this_process_in(
                &std::env::temp_dir(),
                &format!("{SCRATCH_PREFIX}-{tag}"),
            )
            .unwrap();
            let base = root.clone();
            let environment = move |variable: Variable| match variable {
                CONFIG_HOME_VARIABLE => Some(base.join("c").into_os_string()),
                DATA_HOME_VARIABLE => Some(base.join("d").into_os_string()),
                RUNTIME_DIRECTORY_VARIABLE => Some(base.join("r").into_os_string()),
                _ => None::<OsString>,
            };
            let directories = Directories::establish(
                environment,
                &OperatingSystemFilesystem::of_this_process().unwrap(),
                CardsDirectoryOverride::Offered(None),
            )
            .unwrap();
            Self { root, directories }
        }

        fn configure_network(&self) {
            self.configure_network_with(Vec::new());
        }

        fn configure_network_with(&self, hosts: Vec<Host>) {
            let path = self.config_file();
            create_private_directory_of_this_process(path.parent().unwrap()).unwrap();
            NetworkConfig {
                secret: data_encoding::HEXLOWER.encode(&NETWORK_SECRET),
                owner: render_public_key(&secret_key(OWNER_SEED).public()),
                hosts,
            }
            .write_over(&path);
        }

        fn config_file(&self) -> PathBuf {
            self.directories
                .network_config_file(&NETWORK.parse().unwrap())
        }

        fn saved_host(&self, host_seed: u8) -> Option<Host> {
            let id = crate::wire::WirePublicKey::from(secret_key(host_seed).public());
            NetworkConfig::load(&self.config_file())
                .unwrap()
                .hosts
                .into_iter()
                .find(|host| host.id == id)
        }

        fn key_file(&self) -> PathBuf {
            self.directories
                .infrastructure_key_file(&NETWORK.parse().unwrap())
        }

        fn certificate_file(&self) -> PathBuf {
            self.directories
                .infrastructure_certificate_file(&NETWORK.parse().unwrap())
        }

        fn certify(&self, host_seed: u8) {
            let path = self.certificate_file();
            create_private_directory_of_this_process(path.parent().unwrap()).unwrap();
            fs::write(path, certificate_line(OWNER_SEED, host_seed)).unwrap();
        }

        fn certificate_cache(&self) -> PathBuf {
            self.directories
                .infrastructure_certificate_cache_directory(&NETWORK.parse().unwrap())
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            crate::scratch_removal::remove_when_the_test_ends(&self.root);
        }
    }

    fn command_for(domain: &str) -> InfrastructureCommand {
        InfrastructureCommand::RunInfrastructure {
            network: NetworkFrom::FilesHere(NETWORK.parse().unwrap()),
            bind_address: BIND_ADDRESS,
            domain: parse_relay_domain(domain).unwrap(),
            behind_proxy: None,
            debug: DebugArgs::default(),
        }
    }

    /// The site a stand-in relay was started at, with the mode of its certificate cache at that moment, none when the site has no cache.
    #[derive(Debug, PartialEq, Eq)]
    struct StartedRelay {
        site: RelaySite,
        certificate_cache_mode: Option<u32>,
    }

    #[derive(Clone, Default)]
    struct Seen {
        relay_sites: Arc<Mutex<Vec<StartedRelay>>>,
        bound: tokio::sync::watch::Sender<Vec<Bound>>,
        relay_shut_down_after_endpoint_closed: Arc<Mutex<Vec<bool>>>,
    }

    #[derive(Clone)]
    struct Bound {
        host: iroh::PublicKey,
        gate_key: GateKey,
        relay: RelayUrl,
        endpoint: BoundEndpoint,
        relay_map: iroh::RelayMap,
        register: HeldConnections,
        fed_lookup: MemoryLookup,
    }

    struct Plan {
        seed: u8,
        domain: &'static str,
        clock: Clock,
        reachable: Vec<iroh::EndpointAddr>,
        stopped: StopRequested,
        relay_shutdown: RelayShutdownOutcome,
        transport: crate::net::endpoint::TransportRecord,
        report: RunRecord,
        monotonic: MonotonicClock,
        check_relay: RelayCheck,
        way_out: Option<WayOut>,
    }

    /// How the stand-in relay's shutdown ends: in time, in a failure, or never, in which case it pauses the clock and sends the instant it began.
    enum RelayShutdownOutcome {
        InTime,
        Failed(&'static str),
        NeverEnds(tokio::sync::oneshot::Sender<Instant>),
    }

    impl Plan {
        fn new(seed: u8) -> Self {
            Self {
                seed,
                domain: DOMAIN,
                clock: Arc::new(|| FROZEN_CLOCK_MS),
                reachable: Vec::new(),
                stopped: Box::pin(std::future::ready(())),
                relay_shutdown: RelayShutdownOutcome::InTime,
                transport: crate::net::direct::tests::dropping_transport(),
                report: Arc::new(|_record| {}),
                monotonic: Arc::new(RuntimeClock),
                check_relay: every_relay_answers(),
                way_out: None,
            }
        }

        /// The plan of a host that hands its run record and its transport events to the record.
        fn reporting_to(self, report: RunRecord) -> Self {
            Self {
                transport: crate::net::endpoint::TransportRecord::new(
                    Arc::clone(&report),
                    test_salt(),
                ),
                report,
                ..self
            }
        }

        fn effects(self, seen: &Seen) -> InfrastructureEffects {
            let Self {
                seed,
                domain: _,
                clock,
                reachable,
                stopped,
                relay_shutdown,
                transport,
                report,
                monotonic,
                check_relay,
                way_out,
            } = self;
            let relay_sites = Arc::clone(&seen.relay_sites);
            let bound = seen.bound.clone();
            let bound_at_shutdown = seen.bound.clone();
            let shut_down = Arc::clone(&seen.relay_shut_down_after_endpoint_closed);
            InfrastructureEffects {
                fill_from_secure_source: Box::new(move |bytes| *bytes = [seed; KEY_LEN]),
                clock,
                bind_endpoint: Box::new(move |key, gate_key, relay, monotonic| {
                    Box::pin(async move {
                        let host = key.public();
                        let endpoint = NodeEndpoint::bind(
                            key,
                            gate_key,
                            way_out.unwrap_or_else(|| WayOut {
                                relays: vec![relay.clone()],
                                way_to_relays: Arc::default(),
                            }),
                            move |nonce: &mut [u8; KEY_LEN]| *nonce = [seed; KEY_LEN],
                            {
                                let gate_record = transport.clone();
                                move |failure| {
                                    gate_record.record(TransportEvent::GateClosed(failure));
                                }
                            },
                            crate::net::direct::HeldConnections::new(monotonic, transport),
                            crate::net::placement::EndpointPlacement::default(),
                        )
                        .await?;
                        for address in reachable {
                            endpoint.replace_address(address);
                        }
                        bound.send_modify(|bound_so_far| {
                            bound_so_far.push(Bound {
                                host,
                                gate_key,
                                relay,
                                endpoint: endpoint.endpoint().clone(),
                                relay_map: endpoint.relay_map(),
                                register: endpoint.held_connections(),
                                fed_lookup: endpoint.fed_lookup(),
                            });
                        });
                        Ok(endpoint)
                    })
                }),
                monotonic,
                check_relay,
                start_relay: Box::new(move |site| {
                    Box::pin(async move {
                        let certificate_cache_mode = site.certificate_cache().map(mode_of);
                        relay_sites.lock().unwrap().push(StartedRelay {
                            site,
                            certificate_cache_mode,
                        });
                        let serving: RunningRelay = Box::new(move || {
                            let ended: RelayShutdown = match relay_shutdown {
                                RelayShutdownOutcome::InTime => Box::pin(async { Ok(()) }),
                                RelayShutdownOutcome::Failed(failure) => {
                                    Box::pin(async move { Err(RelayFailure::from(failure)) })
                                }
                                RelayShutdownOutcome::NeverEnds(began) => {
                                    tokio::time::pause();
                                    began.send(Instant::now()).unwrap();
                                    Box::pin(std::future::pending())
                                }
                            };
                            Box::pin(async move {
                                let endpoint_closed = bound_at_shutdown
                                    .borrow()
                                    .iter()
                                    .all(|bound| bound.endpoint.is_closed());
                                shut_down.lock().unwrap().push(endpoint_closed);
                                ended.await
                            })
                        });
                        Ok(serving)
                    })
                }),
                stopped,
                report,
            }
        }
    }

    fn spec_host_line(seed: u8) -> String {
        let host = HostAddr {
            v: Version::CURRENT,
            id: wire::WirePublicKey::from(secret_key(seed).public()),
            relay: wire::WireRelayUrl::try_from(SPEC_RELAY_URL.to_owned()).unwrap(),
        };
        format!("{}\n", render_host_line(&host).unwrap())
    }

    fn mode_of(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & FILE_MODE_BITS
    }

    async fn run_once(
        scratch: &Scratch,
        host_seed: u8,
        seen: &Seen,
    ) -> (String, Result<(), InfrastructureCommandError>) {
        run_planned(scratch, Plan::new(host_seed), seen).await
    }

    async fn run_planned(
        scratch: &Scratch,
        plan: Plan,
        seen: &Seen,
    ) -> (String, Result<(), InfrastructureCommandError>) {
        let mut printed = Vec::new();
        let outcome = run(
            command_for(plan.domain),
            &scratch.directories,
            &OperatingSystemFilesystem::of_this_process().unwrap(),
            None,
            plan.effects(seen),
            &mut printed,
        )
        .await;
        (String::from_utf8(printed).unwrap(), outcome)
    }

    async fn bound_endpoint(seen: &Seen, index: usize) -> BoundEndpoint {
        bound_host(seen, index).await.endpoint
    }

    async fn bound_host(seen: &Seen, index: usize) -> Bound {
        let mut bound_receiver = seen.bound.subscribe();
        let bound = tokio::time::timeout(
            BIND_WAIT,
            bound_receiver.wait_for(|bound| bound.len() > index),
        )
        .await
        .unwrap_or_else(|_elapsed| {
            panic!("endpoint {index} of the host not bound within {BIND_WAIT:?}")
        })
        .unwrap();
        bound.get(index).cloned().unwrap()
    }

    fn network_keys() -> NetworkKeys {
        NetworkKeys::derive(&NetworkSecret::from_bytes(NETWORK_SECRET))
    }

    struct Peer {
        endpoint: NodeEndpoint,
        topic: NetworkTopic,
        gossip: Gossip,
        _router: StartedRouter,
        report: RunRecord,
        has_closed_topic: bool,
    }

    impl Peer {
        async fn joined_through(seed: u8, host: &BoundEndpoint) -> Self {
            Self::joined_through_reporting(seed, host, record_dropping_every_event()).await
        }

        /// A peer joined through the host that reports its events to the record.
        async fn joined_through_reporting(
            seed: u8,
            host: &BoundEndpoint,
            report: RunRecord,
        ) -> Self {
            let mut peer = Self::subscribed_through_reporting(seed, host, report).await;
            assert!(peer.joined_within(PEER_JOIN_WAIT).await);
            peer
        }

        /// Whether the peer's topic reports the join within the wait.
        #[must_use]
        async fn joined_within(&mut self, within: Duration) -> bool {
            tokio::time::timeout(within, async {
                while self.next_reported_event().await.unwrap().unwrap() != GossipEvent::Joined {}
            })
            .await
            .is_ok()
        }

        async fn subscribed_through(seed: u8, host: &BoundEndpoint) -> Self {
            Self::subscribed_through_reporting(seed, host, record_dropping_every_event()).await
        }

        /// A peer subscribed to the topic through the host that reports its events to the record.
        async fn subscribed_through_reporting(
            seed: u8,
            host: &BoundEndpoint,
            report: RunRecord,
        ) -> Self {
            Self::subscribed(seed, Some(host), report).await
        }

        /// A peer subscribed to the topic through nobody that reports its events to the record.
        async fn alone(seed: u8, report: RunRecord) -> Self {
            Self::subscribed(seed, None, report).await
        }

        /// A peer subscribed to the topic through the host, if one is given, that reports its events to the record.
        async fn subscribed(seed: u8, host: Option<&BoundEndpoint>, report: RunRecord) -> Self {
            let endpoint = NodeEndpoint::bind(
                secret_key(seed),
                *network_keys().gate_key(),
                WayOut::default(),
                move |nonce: &mut [u8; KEY_LEN]| *nonce = [seed; KEY_LEN],
                {
                    let gate_report = Arc::clone(&report);
                    move |failure| gate_report(TransportEvent::GateClosed(failure).into())
                },
                register_recording_to(Arc::clone(&report)),
                crate::net::placement::EndpointPlacement::default(),
            )
            .await
            .unwrap();
            if let Some(host) = host {
                endpoint.replace_address(host.addr());
            }
            let gossip = endpoint.endpoint().spawn_gossip();
            let router = endpoint
                .endpoint()
                .start_router(|protocols| protocols.accept(GOSSIP_ALPN, gossip.clone()));
            let topic = NetworkTopic::join(
                &gossip,
                network_keys(),
                secret_key(OWNER_SEED).public(),
                host.map(BoundEndpoint::id).into_iter().collect(),
                Arc::new(RuntimeClock),
            )
            .await
            .unwrap();
            Self {
                endpoint,
                topic,
                gossip,
                _router: router,
                report,
                has_closed_topic: false,
            }
        }

        /// The next event of the peer's topic, reported as a member records it: the join, each neighbor up and down and each payload dropped or taken.
        async fn next_reported_event(&mut self) -> Option<Result<GossipEvent, GossipError>> {
            let event = next_recorded_gossip_event(&mut self.topic, None, &*self.report).await;
            if let Some(Ok(GossipEvent::Payload(payload))) = &event {
                (self.report)(taken_without_a_row_record(payload.facts(), None));
            }
            event
        }

        /// The next event of the peer's topic, or none for a failure of the topic, reported each time, and for its close, reported once.
        async fn next_heard_event(&mut self) -> Option<GossipEvent> {
            if self.has_closed_topic {
                return None;
            }
            match self.next_reported_event().await {
                Some(Ok(event)) => Some(event),
                Some(Err(failure)) => {
                    (self.report)(crate::event::GossipEvent::TopicFailed(failure).into());
                    None
                }
                None => {
                    self.has_closed_topic = true;
                    (self.report)(crate::event::GossipEvent::TopicClosed.into());
                    None
                }
            }
        }

        /// The payloads the peer hears before the next host record, and that record unless the wait runs out first.
        async fn hearing_until_the_next_host_record(
            &mut self,
            within: Duration,
        ) -> (Vec<Payload>, Result<Infrastructure, WaitMissed>) {
            let mut heard_before = Vec::new();
            let next_record = found_within(within, "host record heard at the peer", async || {
                let payload = match self.next_heard_event().await {
                    Some(GossipEvent::Payload(payload)) => payload,
                    Some(
                        GossipEvent::Joined
                        | GossipEvent::JoinTimedOut
                        | GossipEvent::NeighborUp(_)
                        | GossipEvent::NeighborDown(_),
                    )
                    | None => return None,
                };
                match Payload::from(*payload) {
                    Payload::Infrastructure(record) => Some(record),
                    other => {
                        heard_before.push(other);
                        None
                    }
                }
            })
            .await;
            (heard_before, next_record)
        }

        /// The payloads the peer hears before the next host record, with that record, failing by name when no host record comes within the wait.
        async fn payloads_before_the_next_host_record(
            &mut self,
            within: Duration,
        ) -> (Vec<Payload>, Infrastructure) {
            let (heard_before, next_record) = self.hearing_until_the_next_host_record(within).await;
            let next_record =
                next_record.unwrap_or_else(|missed| panic!("{missed}; heard {heard_before:?}"));
            (heard_before, next_record)
        }

        async fn next_host_record(
            &mut self,
            within: Duration,
        ) -> Result<Infrastructure, WaitMissed> {
            self.hearing_until_the_next_host_record(within).await.1
        }
    }

    async fn record_heard_in_one_run(scratch: &Scratch, peer_seed: u8) -> Infrastructure {
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let plan = Plan {
            stopped,
            ..Plan::new(HOST_SEED)
        };
        let ((_printed, outcome), record) =
            tokio::join!(run_planned(scratch, plan, &seen), async {
                let host = bound_endpoint(&seen, 0).await;
                let mut peer = Peer::joined_through(peer_seed, &host).await;
                let record = peer.next_host_record(RECORD_AT_JOIN_WAIT).await;
                stop.send(()).unwrap();
                record
            });
        outcome.unwrap();
        record.or_fail_the_test()
    }

    fn spec_certificate_bytes(host_seed: u8) -> SignatureBytes {
        SignatureBytes(
            sign_host_certificate(&secret_key(OWNER_SEED), &secret_key(host_seed).public())
                .to_bytes(),
        )
    }

    #[tokio::test]
    async fn spec_3_14_the_record_sent_at_the_join_carries_a_ts_written_first_and_increasing_across_runs()
     {
        let scratch = Scratch::new("record-counter");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let counter_file = scratch
            .directories
            .infrastructure_last_record_timestamp_file(&NETWORK.parse().unwrap());

        let first = Box::pin(record_heard_in_one_run(&scratch, PEER_SEED)).await;
        let first_file = fs::read_to_string(&counter_file).unwrap();
        let second = Box::pin(record_heard_in_one_run(&scratch, SECOND_PEER_SEED)).await;
        let second_file = fs::read_to_string(&counter_file).unwrap();

        assert_eq!(first.ts, FROZEN_CLOCK_SECONDS);
        assert_eq!(first_file, format!("{FROZEN_CLOCK_SECONDS}\n"));
        assert_eq!(second.ts, SECOND_RUN_TS);
        assert_eq!(second_file, format!("{SECOND_RUN_TS}\n"));
        assert_eq!(mode_of(&counter_file), SPEC_OWNER_ONLY_MODE);
        for record in [first, second] {
            assert_eq!(
                record.host,
                wire::WirePublicKey::from(secret_key(HOST_SEED).public())
            );
            assert_eq!(record.relay.as_str(), SPEC_RELAY_URL);
            assert_eq!(
                record
                    .addr
                    .relays()
                    .iter()
                    .map(wire::WireRelayUrl::as_str)
                    .collect::<Vec<_>>(),
                vec![SPEC_RELAY_URL]
            );
            assert_eq!(record.cert, spec_certificate_bytes(HOST_SEED));
        }
    }

    #[tokio::test]
    async fn spec_3_14_the_first_run_creates_the_host_key_owner_only_and_a_later_run_keeps_it() {
        let scratch = Scratch::new("first-run");
        scratch.configure_network();
        let seen = Seen::default();

        let (first_line, first) = run_once(&scratch, HOST_SEED, &seen).await;
        let (second_line, second) = run_once(&scratch, SECOND_RUN_SEED, &seen).await;

        assert_eq!(
            fs::read_to_string(scratch.key_file()).unwrap(),
            render_secret_key(&secret_key(HOST_SEED))
        );
        assert_eq!(mode_of(&scratch.key_file()), SPEC_OWNER_ONLY_MODE);
        assert_eq!(first_line, spec_host_line(HOST_SEED));
        assert_eq!(second_line, spec_host_line(HOST_SEED));
        for outcome in [first, second] {
            let refusal = outcome.unwrap_err().to_string();
            assert!(refusal.contains(&scratch.certificate_file().display().to_string()));
        }
    }

    fn certificate_line(owner_seed: u8, host_seed: u8) -> String {
        let certificate =
            sign_host_certificate(&secret_key(owner_seed), &secret_key(host_seed).public());
        format!("{}\n", render_host_certificate(&certificate))
    }

    #[tokio::test]
    async fn spec_3_14_without_a_valid_certificate_the_host_line_is_printed_and_the_run_fails_before_serving()
     {
        let filled_certify_command = format!(
            "`estafette network certify lab '{}'`",
            spec_host_line(HOST_SEED).trim_end()
        );
        let scratch = Scratch::new("invalid-certificate");
        scratch.configure_network();
        let seen = Seen::default();
        let refusal_of_another_hosts_certificate = format!(
            "the certificate is not the network owner's signature of this host's node id. If the host ran with another key before, put {} back from your backup, or move both files away and start the host from its setup line with `estafette run-prepared-host <bind IP>`: with the key it has now it is a new host to the members. To go on with this key, run `",
            scratch.key_file().display()
        );
        let invalid_certificates = [
            (
                None,
                "where the network's owner key is kept and write its output to that file",
            ),
            (
                Some(certificate_line(OWNER_SEED, HOST_SEED).to_uppercase()),
                "lowercase hexadecimal",
            ),
            (
                Some("not a certificate\n".to_owned()),
                "lowercase hexadecimal",
            ),
            (
                Some(certificate_line(IMPOSTOR_OWNER_SEED, HOST_SEED)),
                &refusal_of_another_hosts_certificate,
            ),
            (
                Some(certificate_line(OWNER_SEED, OTHER_HOST_SEED)),
                &refusal_of_another_hosts_certificate,
            ),
        ];

        for (certificate, refusal_names) in invalid_certificates {
            if scratch.certificate_file().exists() {
                crate::remove_scratch::remove_scratch(&scratch.certificate_file()).unwrap();
            }
            if let Some(certificate) = certificate {
                create_private_directory_of_this_process(
                    scratch.certificate_file().parent().unwrap(),
                )
                .unwrap();
                fs::write(scratch.certificate_file(), certificate).unwrap();
            }

            let (printed, outcome) = run_once(&scratch, HOST_SEED, &seen).await;

            assert_eq!(printed, spec_host_line(HOST_SEED));
            let refusal = outcome.unwrap_err().to_string();
            assert!(refusal.contains(refusal_names), "{refusal}");
            assert!(refusal.contains(&filled_certify_command), "{refusal}");
            assert!(
                refusal.contains("where the network's owner key is kept"),
                "{refusal}"
            );
        }
        assert!(seen.relay_sites.lock().unwrap().is_empty());
        assert!(seen.bound.borrow().is_empty());
    }

    fn spec_gate_key() -> GateKey {
        *NetworkKeys::derive(&NetworkSecret::from_bytes(NETWORK_SECRET)).gate_key()
    }

    #[tokio::test]
    async fn spec_3_14_a_certified_host_serves_its_relay_on_443_and_7842_with_a_private_cache_and_binds_with_its_own_relay_alone()
     {
        let scratch = Scratch::new("serving");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();

        let (printed, outcome) = run_once(&scratch, HOST_SEED, &seen).await;

        outcome.unwrap();
        assert_eq!(printed, spec_host_line(HOST_SEED));
        let site = RelaySite::Https(HttpsSite {
            https: SPEC_HTTPS_ADDRESS.parse().unwrap(),
            quic_address_discovery: SPEC_QUIC_ADDRESS_DISCOVERY_ADDRESS.parse().unwrap(),
            domain: DOMAIN.to_owned(),
            certificate_cache: scratch.certificate_cache(),
        });
        assert_eq!(
            *seen.relay_sites.lock().unwrap(),
            vec![StartedRelay {
                site,
                certificate_cache_mode: Some(SPEC_PRIVATE_DIRECTORY_MODE)
            }]
        );
        let bound = seen.bound.borrow();
        assert_eq!(bound.len(), 1);
        assert_eq!(bound[0].host, secret_key(HOST_SEED).public());
        assert_eq!(bound[0].gate_key.as_bytes(), spec_gate_key().as_bytes());
        assert_eq!(bound[0].relay, SPEC_RELAY_URL.parse().unwrap());
        assert_eq!(
            *seen.relay_shut_down_after_endpoint_closed.lock().unwrap(),
            vec![true]
        );
    }

    #[tokio::test]
    async fn spec_3_3_a_certificate_cache_granting_access_to_group_or_other_refuses_the_start_before_the_relay_starts_or_the_endpoint_binds()
     {
        let scratch = Scratch::new("loose-cache");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let cache = scratch.certificate_cache();
        fs::create_dir_all(&cache).unwrap();
        fs::set_permissions(&cache, fs::Permissions::from_mode(LOOSE_DIRECTORY_MODE)).unwrap();
        let seen = Seen::default();

        let (_printed, outcome) = run_once(&scratch, HOST_SEED, &seen).await;

        let refusal = outcome.unwrap_err().to_string();
        assert!(refusal.contains(&cache.display().to_string()), "{refusal}");
        assert!(
            refusal.contains("mode 0755, which grants access to group or other"),
            "{refusal}"
        );
        assert_eq!(mode_of(&cache), LOOSE_DIRECTORY_MODE);
        assert!(seen.relay_sites.lock().unwrap().is_empty());
        assert!(seen.bound.borrow().is_empty());
    }

    #[tokio::test]
    async fn spec_3_3_a_certificate_cache_granting_access_to_group_or_other_refuses_a_first_start_before_the_host_line_is_printed_or_a_host_key_made()
     {
        let scratch = Scratch::new("loose-cache-first-start");
        scratch.configure_network();
        let cache = scratch.certificate_cache();
        create_private_directory_of_this_process(cache.parent().unwrap()).unwrap();
        fs::create_dir(&cache).unwrap();
        fs::set_permissions(&cache, fs::Permissions::from_mode(LOOSE_DIRECTORY_MODE)).unwrap();
        let seen = Seen::default();

        let (printed, outcome) = run_once(&scratch, HOST_SEED, &seen).await;

        let refusal = outcome.unwrap_err().to_string();
        assert_eq!(
            refusal,
            format!(
                "{cache}: {cache} already exists and is mode 0755, which grants access to group or other; it must be a directory of yours with no access for group or other: run `chmod 700 '{cache}'`",
                cache = cache.display()
            )
        );
        assert_eq!(printed, "");
        assert!(!scratch.key_file().exists());
        assert_eq!(mode_of(&cache), LOOSE_DIRECTORY_MODE);
    }

    #[tokio::test]
    async fn spec_3_3_a_certificate_cache_already_private_is_used_as_it_stands() {
        let scratch = Scratch::new("private-cache");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        create_private_directory_of_this_process(&scratch.certificate_cache()).unwrap();
        let seen = Seen::default();

        let (_printed, outcome) = run_once(&scratch, HOST_SEED, &seen).await;

        outcome.unwrap();
        let relay_sites = seen.relay_sites.lock().unwrap();
        assert_eq!(relay_sites.len(), 1);
        assert_eq!(
            relay_sites[0].certificate_cache_mode,
            Some(SPEC_PRIVATE_DIRECTORY_MODE)
        );
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn spec_3_14_the_embedded_relay_starts_with_tcp_80_taken() {
        const TCP_PORT_80: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 80);
        let scratch = Scratch::new("relay-without-port-80");
        let port_80_holder = std::net::TcpListener::bind(TCP_PORT_80)
            .expect("this test needs TCP port 80 bindable: lower net.ipv4.ip_unprivileged_port_start or run as root");
        let site = RelaySite::Https(HttpsSite {
            https: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            quic_address_discovery: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            domain: DOMAIN.to_owned(),
            certificate_cache: scratch.certificate_cache(),
        });

        let shut_down = start_embedded_relay(site).await.unwrap();

        shut_down().await.unwrap();
        drop(port_80_holder);
    }

    #[tokio::test]
    async fn spec_3_14_a_relay_that_fails_to_shut_down_fails_the_run_naming_why() {
        let scratch = Scratch::new("relay-shutdown");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let plan = Plan {
            relay_shutdown: RelayShutdownOutcome::Failed(RELAY_SHUTDOWN_FAILURE),
            ..Plan::new(HOST_SEED)
        };

        let (_printed, outcome) = run_planned(&scratch, plan, &seen).await;

        let refusal = outcome.unwrap_err().to_string();
        assert!(refusal.contains("the embedded relay did not shut down cleanly"));
        assert!(refusal.contains(RELAY_SHUTDOWN_FAILURE));
    }

    const RELAY_SHUTDOWN_BEGUN_WITHIN: Duration = Duration::from_secs(30);

    #[tokio::test]
    async fn spec_3_14_a_host_whose_relay_shutdown_never_ends_ends_its_run_at_the_bound_and_fails_naming_the_bound()
     {
        let scratch = Scratch::new("hung-relay-stop");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let (relay_shutdown_began, began) = tokio::sync::oneshot::channel();
        let plan = Plan {
            relay_shutdown: RelayShutdownOutcome::NeverEnds(relay_shutdown_began),
            ..Plan::new(HOST_SEED)
        };
        let seen = Seen::default();
        let mut run = std::pin::pin!(run_planned(&scratch, plan, &seen));

        let started = tokio::select! {
            _ended = &mut run => panic!("the host's run ended before its relay's shutdown began"),
            began = answered_within(RELAY_SHUTDOWN_BEGUN_WITHIN, "begin of the relay's shutdown", began) => began.or_fail_the_test().unwrap(),
        };
        let (_printed, outcome) = timeout(STOP_ENDS_WITHIN, run)
            .await
            .unwrap_or_else(|_elapsed| {
                panic!("no end of the host's run within {STOP_ENDS_WITHIN:?} of its relay's shutdown beginning")
            });

        assert_ended_at_the_shutdown_bound(started.elapsed());
        assert_eq!(
            outcome.unwrap_err().to_string(),
            format!(
                "the embedded relay did not shut down cleanly: the shutdown was still running at its bound of {} ms",
                SHUTDOWN_BOUND.as_millis()
            )
        );
    }

    fn stopped_on_signal() -> (tokio::sync::oneshot::Sender<()>, StopRequested) {
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        (stop, Box::pin(async move { stopped.await.unwrap_or(()) }))
    }

    #[tokio::test]
    async fn spec_3_14_a_host_whose_record_counter_cannot_be_saved_goes_on_sending_records_and_says_so_once()
     {
        let scratch = Scratch::new("unsaved-counter");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        fs::write(
            scratch.key_file(),
            render_secret_key(&secret_key(HOST_SEED)),
        )
        .unwrap();
        create_private_directory_of_this_process(&scratch.certificate_cache()).unwrap();
        let counter_file = scratch
            .directories
            .infrastructure_last_record_timestamp_file(&NETWORK.parse().unwrap());
        let counter_directory = counter_file.parent().unwrap().to_owned();
        let set_directory_mode = |mode| {
            fs::set_permissions(&counter_directory, fs::Permissions::from_mode(mode)).unwrap();
        };
        set_directory_mode(READ_ONLY_DIRECTORY_MODE);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (report, kept) = events_kept();
        let clock = StandingClock::standing_an_hour_ahead();
        let plan = Plan {
            stopped,
            report,
            monotonic: clock.monotonic(),
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), sent) = tokio::join!(run_planned(&scratch, plan, &seen), async {
            let mut peer =
                peer_joined_to_a_host_on_a_clock_standing_off_its_join_timeout(&seen, &clock).await;
            let at_the_join = peer.next_host_record(RECORD_AT_JOIN_WAIT).await;
            let mut sent = vec![at_the_join.or_fail_the_test().ts];
            for mode in [
                READ_ONLY_DIRECTORY_MODE,
                SPEC_PRIVATE_DIRECTORY_MODE,
                SPEC_PRIVATE_DIRECTORY_MODE,
            ] {
                set_directory_mode(mode);
                clock_moved_to_the_next_record_due(&clock).await;
                sent.push(
                    peer.next_host_record(RECORD_AT_JOIN_WAIT)
                        .await
                        .or_fail_the_test()
                        .ts,
                );
            }
            stop.send(()).unwrap();
            sent
        });

        outcome.unwrap();
        let counted_on: Vec<u64> = (FROZEN_CLOCK_SECONDS..).take(sent.len()).collect();
        assert_eq!(sent, counted_on);
        assert_eq!(
            fs::read_to_string(&counter_file).unwrap(),
            format!("{}\n", counted_on.last().unwrap())
        );
        assert_eq!(
            told_of(&kept, RECORD_COUNTER_EVENTS_PREFIX),
            [
                (
                    "gossip.record_counter_not_saved",
                    Some(format!(
                        "the record counter was not saved: {}: Permission denied (os error 13); the host goes on, and tries again with its next record",
                        counter_file.display()
                    ))
                ),
                (
                    "gossip.record_counter_saved_again",
                    Some(format!(
                        "the record counter is saved again: {}",
                        counter_file.display()
                    ))
                ),
            ]
        );
    }

    #[tokio::test]
    async fn spec_3_14_a_record_is_broadcast_once_its_counter_stands_in_the_file() {
        let scratch = Scratch::new("counter-before-record");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let counter_file = scratch
            .directories
            .infrastructure_last_record_timestamp_file(&NETWORK.parse().unwrap());
        let sent_beside_the_file = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&sent_beside_the_file);
        let report: RunRecord = Arc::new(move |event| {
            if event.name() == BROADCAST_EVENT {
                let ts = crate::net::direct::tests::field(&event.fields(), TIMESTAMP_FIELD)
                    .and_then(serde_json::Value::as_u64);
                kept.lock()
                    .unwrap()
                    .push((ts, fs::read_to_string(&counter_file).ok()));
            }
        });
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let plan = Plan {
            stopped,
            report,
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), record) =
            tokio::join!(run_planned(&scratch, plan, &seen), async {
                let host = bound_endpoint(&seen, 0).await;
                let mut peer = Peer::joined_through(PEER_SEED, &host).await;
                let record = peer.next_host_record(RECORD_AT_JOIN_WAIT).await;
                stop.send(()).unwrap();
                record
            });

        outcome.unwrap();
        let ts = record.or_fail_the_test().ts;
        assert_eq!(
            *sent_beside_the_file.lock().unwrap(),
            [(Some(ts), Some(format!("{ts}\n")))]
        );
    }

    /// The names that begin with the prefix among the events a run record kept, with the lines they write.
    fn told_of(kept: &Mutex<Vec<KeptEvent>>, prefix: &str) -> Vec<(&'static str, Option<String>)> {
        kept.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(name, _fields, _line)| name.starts_with(prefix))
            .map(|(name, _fields, line)| (*name, line.clone()))
            .collect()
    }

    #[tokio::test]
    async fn spec_3_14_a_relay_that_fails_to_shut_down_after_the_run_failed_is_named_beside_that_failure()
     {
        let scratch = Scratch::new("topic-closed-and-relay-shutdown");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let plan = Plan {
            stopped,
            relay_shutdown: RelayShutdownOutcome::Failed(RELAY_SHUTDOWN_FAILURE),
            ..Plan::new(HOST_SEED)
        };

        let (run_answered, _peer) = tokio::join!(
            answered_within(
                PEER_JOIN_WAIT,
                "end of the host's run once its endpoint closed",
                run_planned(&scratch, plan, &seen),
            ),
            async {
                let host = bound_endpoint(&seen, 0).await;
                let peer = Peer::joined_through(PEER_SEED, &host).await;
                host.close().await;
                peer
            }
        );

        drop(stop);
        let (_printed, outcome) = run_answered.or_fail_the_test();
        let refusal = outcome.unwrap_err().to_string();
        assert!(
            refusal.starts_with("the gossip topic closed, so this host announces nothing more; "),
            "{refusal}"
        );
        assert!(refusal.contains("did not shut down cleanly"), "{refusal}");
        assert!(refusal.contains(RELAY_SHUTDOWN_FAILURE), "{refusal}");
    }

    /// A peer joined to the host through its endpoint, once the host has asked its clock to wake it at its gossip join timeout and the clock has moved off that instant, so no deadline the host asks later can be taken for it.
    async fn peer_joined_to_a_host_on_a_clock_standing_off_its_join_timeout(
        seen: &Seen,
        clock: &StandingClock,
    ) -> Peer {
        let host = host_on_a_clock_standing_off_its_join_timeout(seen, clock).await;
        Peer::joined_through(PEER_SEED, &host).await
    }

    /// The host's endpoint once its clock stands off the timeout of its gossip join, so that a wake asked for its next record is told from one asked for that timeout.
    async fn host_on_a_clock_standing_off_its_join_timeout(
        seen: &Seen,
        clock: &StandingClock,
    ) -> BoundEndpoint {
        let host = bound_endpoint(seen, 0).await;
        let join_timeout = deadline_of_the_gossip_join_timeout(clock)
            .first()
            .copied()
            .unwrap();
        clock
            .asked_to_wake("the host's gossip join timeout", join_timeout)
            .await;
        clock.move_forward(CLOCK_MOVED_OFF_THE_JOIN_TIMEOUT);
        host
    }

    /// Moves the host's clock to the reading one record interval past the one it stands at, once the host has asked to be woken at exactly that reading.
    async fn clock_moved_to_the_next_record_due(clock: &StandingClock) {
        let record_due = clock.now().checked_add(SPEC_RECORD_INTERVAL).unwrap();
        clock
            .asked_to_wake("the host's next record", record_due)
            .await;
        clock.move_forward(SPEC_RECORD_INTERVAL);
    }

    /// Every event the host recorded until it took the peer's presence request of the sequence number, that event included.
    async fn presence_request_taken_by_the_host(
        peer: &Peer,
        recorded: &mut tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        seq: u64,
    ) -> Vec<RecordedEvent> {
        peer.topic
            .broadcast(
                &secret_key(PEER_SEED),
                Payload::PresenceRequest(wire::PresenceRequest {
                    v: Version::CURRENT,
                    requester: wire::WirePublicKey::from(secret_key(PEER_SEED).public()),
                    seq,
                    mac: ZERO_MAC,
                    sig: ZERO_SIGNATURE,
                }),
            )
            .await
            .unwrap();
        let (mut recorded_before_it_was_taken, request) = recorded_until(
            recorded,
            PAYLOAD_ACCEPTED,
            |fields| {
                crate::net::direct::tests::field(fields, KIND_FIELD)
                    == Some(&serde_json::Value::from(PRESENCE_REQUEST_KIND))
                    && crate::net::direct::tests::field(fields, PEER_FIELD)
                        == Some(&short_id(PEER_SEED))
            },
            PEER_JOIN_WAIT,
        )
        .await
        .or_fail_the_test();
        recorded_before_it_was_taken.push((PAYLOAD_ACCEPTED, request));
        recorded_before_it_was_taken
    }

    #[tokio::test]
    async fn spec_3_14_a_host_answers_a_presence_request_with_nothing_but_its_records() {
        let scratch = Scratch::new("presence-request");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (record, mut recorded) = recorded_events();
        let clock = StandingClock::standing_an_hour_ahead();
        let plan = Plan {
            stopped,
            report: record,
            monotonic: clock.monotonic(),
            ..Plan::new(HOST_SEED)
        };

        let (
            (_printed, outcome),
            (
                last_record,
                recorded_through_the_requests,
                (heard_before_the_next_record, next_record),
            ),
        ) = tokio::join!(run_planned(&scratch, plan, &seen), async {
            let mut peer =
                peer_joined_to_a_host_on_a_clock_standing_off_its_join_timeout(&seen, &clock).await;
            let last_record = peer
                .next_host_record(RECORD_AT_JOIN_WAIT)
                .await
                .or_fail_the_test();
            let mut recorded_through_the_requests = Vec::new();
            for seq in [FROZEN_CLOCK_MS, FROZEN_CLOCK_MS + 1] {
                recorded_through_the_requests
                    .extend(presence_request_taken_by_the_host(&peer, &mut recorded, seq).await);
            }
            clock_moved_to_the_next_record_due(&clock).await;
            let heard_through_the_next_record = peer
                .payloads_before_the_next_host_record(RECORD_AT_JOIN_WAIT)
                .await;
            drop(stop);
            (
                last_record,
                recorded_through_the_requests,
                heard_through_the_next_record,
            )
        });

        outcome.unwrap();
        let records_sent_before_the_clock_moved: Vec<&serde_json::Value> =
            recorded_through_the_requests
                .iter()
                .filter(|(name, fields)| {
                    *name == BROADCAST_EVENT
                        && fields
                            .contains(&(KIND_FIELD, serde_json::Value::from(INFRASTRUCTURE_KIND)))
                })
                .filter_map(|(_name, fields)| {
                    crate::net::direct::tests::field(fields, TIMESTAMP_FIELD)
                })
                .collect();
        assert_eq!(
            records_sent_before_the_clock_moved,
            [&serde_json::Value::from(last_record.ts)],
            "the host sent a record in answer to a presence request, before its record interval"
        );
        let recorded_through_the_end = [
            recorded_through_the_requests,
            crate::net::direct::tests::recorded_so_far(&mut recorded),
        ]
        .concat();
        let request_taken_at = recorded_through_the_end.iter().position(|(name, fields)| {
            *name == PAYLOAD_ACCEPTED
                && crate::net::direct::tests::field(fields, KIND_FIELD)
                    == Some(&serde_json::Value::from(PRESENCE_REQUEST_KIND))
                && crate::net::direct::tests::field(fields, PEER_FIELD)
                    == Some(&short_id(PEER_SEED))
        });
        let next_record_sent_at = recorded_through_the_end.iter().position(|(name, fields)| {
            *name == BROADCAST_EVENT
                && crate::net::direct::tests::field(fields, TIMESTAMP_FIELD)
                    == Some(&serde_json::Value::from(next_record.ts))
        });
        assert!(
            request_taken_at.is_some() && request_taken_at < next_record_sent_at,
            "the host had not taken the peer's presence request when it sent its next record: request at {request_taken_at:?}, record at {next_record_sent_at:?} in {recorded_through_the_end:?}"
        );
        assert_eq!(
            heard_before_the_next_record,
            Vec::new(),
            "the host answered the presence request with these payloads before its next record"
        );
        assert_eq!(
            (next_record.host, next_record.ts),
            (last_record.host, last_record.ts.saturating_add(1))
        );
    }

    #[tokio::test]
    async fn spec_3_14_a_joined_host_broadcasts_its_record_again_every_infrastructure_record_interval()
     {
        let scratch = Scratch::new("record-interval");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let clock = StandingClock::standing_an_hour_ahead();
        let plan = Plan {
            stopped,
            monotonic: clock.monotonic(),
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), (first, second)) =
            tokio::join!(run_planned(&scratch, plan, &seen), async {
                let mut peer =
                    peer_joined_to_a_host_on_a_clock_standing_off_its_join_timeout(&seen, &clock)
                        .await;
                let first = peer
                    .next_host_record(RECORD_AT_JOIN_WAIT)
                    .await
                    .or_fail_the_test();
                clock_moved_to_the_next_record_due(&clock).await;
                let second = peer
                    .next_host_record(RECORD_AT_JOIN_WAIT)
                    .await
                    .or_fail_the_test();
                stop.send(()).unwrap();
                (first, second)
            });

        outcome.unwrap();
        assert_eq!(Some(second.ts), first.ts.checked_add(1));
    }

    #[tokio::test]
    async fn observability_decision_9_the_host_records_a_members_gossip_connection_as_accepted() {
        let scratch = Scratch::new("connection-accepted");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (record, mut recorded) = recorded_events();
        let plan = Plan {
            stopped,
            transport: crate::net::endpoint::TransportRecord::new(
                record,
                crate::net::direct::tests::test_salt(),
            ),
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), ()) = tokio::join!(run_planned(&scratch, plan, &seen), async {
            let host = bound_endpoint(&seen, 0).await;
            let _peer = Peer::joined_through(PEER_SEED, &host).await;
            stop.send(()).unwrap();
        });

        outcome.unwrap();
        let member_short = short_id(PEER_SEED);
        let opened_with_the_member: Vec<_> =
            crate::net::direct::tests::recorded_so_far(&mut recorded)
                .into_iter()
                .filter(|(name, fields)| {
                    *name == "transport.connection_opened"
                        && crate::net::direct::tests::field(fields, PEER_FIELD)
                            == Some(&member_short)
                })
                .map(|(_, fields)| {
                    (
                        crate::net::direct::tests::field(&fields, "direction").cloned(),
                        crate::net::direct::tests::field(&fields, "protocol").cloned(),
                    )
                })
                .collect();
        assert!(
            opened_with_the_member.contains(&(
                Some(serde_json::Value::from("accepted")),
                Some(serde_json::Value::from("gossip"))
            )),
            "connections recorded as opened with the member: {opened_with_the_member:?}"
        );
    }

    /// The runtime's clock, noting on the channel each time it is read.
    struct RuntimeClockNotingReads(tokio::sync::watch::Sender<bool>);

    impl MonotonicTime for RuntimeClockNotingReads {
        fn now(&self) -> Instant {
            self.0.send_replace(true);
            RuntimeClock.now()
        }

        fn reached(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            RuntimeClock.reached(deadline)
        }

        fn slept(&self) -> Duration {
            RuntimeClock.slept()
        }

        fn world_reached(
            &self,
            deadline: WorldInstant,
        ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            RuntimeClock.world_reached(deadline)
        }
    }

    #[tokio::test]
    async fn spec_3_14_a_host_alone_past_the_join_timeout_neither_rebinds_nor_gives_up_and_announces_at_the_first_join()
     {
        let scratch = Scratch::new("no-join-timeout");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (clock_read, mut clock_reads) = tokio::sync::watch::channel(false);
        let plan = Plan {
            stopped,
            monotonic: Arc::new(RuntimeClockNotingReads(clock_read)),
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), (joined_through_the_first_endpoint, record)) = tokio::join!(
            run_planned(&scratch, plan, &seen),
            async {
                let host = bound_endpoint(&seen, 0).await;
                let join_started = matches!(
                    tokio::time::timeout(BIND_WAIT, clock_reads.wait_for(|read| *read)).await,
                    Ok(Ok(_))
                );
                assert!(
                    join_started,
                    "the host did not read its monotonic clock after starting its join within {BIND_WAIT:?}"
                );
                tokio::time::pause();
                tokio::time::advance(SPEC_JOIN_TIMEOUT_PAST).await;
                tokio::time::resume();
                let mut peer = Peer::subscribed_through(PEER_SEED, &host).await;
                let joined_through_the_first_endpoint = peer.joined_within(PEER_JOIN_WAIT).await;
                let record = peer.next_host_record(RECORD_AT_JOIN_WAIT).await;
                stop.send(()).unwrap_or_default();
                (joined_through_the_first_endpoint, record)
            }
        );

        assert!(joined_through_the_first_endpoint);
        assert_eq!(record.or_fail_the_test().ts, FROZEN_CLOCK_SECONDS);
        outcome.unwrap();
    }

    fn message_to(card: wire::WirePublicKey) -> Message {
        Message {
            v: Version::CURRENT,
            id: MESSAGE_ID,
            to: card,
            handle: PEER_HANDLE.to_owned(),
            attached: true,
            sent_at: FROZEN_CLOCK_MS,
            body: MESSAGE_BODY.to_owned(),
            mac: ZERO_MAC,
        }
    }

    fn introduction_from_peer() -> wire::Introduce {
        wire::Introduce {
            v: Version::CURRENT,
            handle: Some(PEER_HANDLE.to_owned()),
            public: PEER_PUBLIC.to_vec(),
            attached: true,
            addr: Addr::from_endpoint_report([], []),
            mac: ZERO_MAC,
        }
    }

    #[tokio::test]
    async fn spec_3_14_the_host_refuses_every_message_answers_probe_and_answers_introduce_without_a_handle()
     {
        let scratch = Scratch::new("direct");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let plan = Plan {
            stopped,
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), answers) =
            tokio::join!(run_planned(&scratch, plan, &seen), async {
                let host = bound_endpoint(&seen, 0).await;
                let peer = Peer::joined_through(PEER_SEED, &host).await;
                let client = DirectClient::new(
                    peer.endpoint.endpoint().clone(),
                    network_keys(),
                    ClientTimeouts::SPEC,
                    crate::net::direct::tests::unrecorded_register(),
                );
                let to_host = client
                    .send_transfer(host.id(), message_to(wire::WirePublicKey::from(host.id())))
                    .await;
                let to_peer_card = client
                    .send_transfer(
                        host.id(),
                        message_to(wire::WirePublicKey::from(secret_key(PEER_SEED).public())),
                    )
                    .await;
                let probed = client.probe(host.id(), PROBE_NONCE).await;
                let introduced = client.introduce(host.id(), introduction_from_peer()).await;
                stop.send(()).unwrap();
                (to_host, to_peer_card, probed, introduced)
            });

        outcome.unwrap();
        let (to_host, to_peer_card, probed, introduced) = answers;
        for refused in [to_host.unwrap(), to_peer_card.unwrap()] {
            assert!(!refused.accepted);
            assert_eq!(refused.reason.as_deref(), Some(SPEC_REFUSED_REASON));
        }
        let probed = probed.unwrap();
        assert_eq!(probed.nonce, PROBE_NONCE);
        assert!(!probed.attached);
        let introduced = introduced.unwrap();
        assert_eq!(introduced.handle, None);
        assert_eq!(introduced.public, Vec::<u8>::new());
        assert!(!introduced.attached);
        assert_eq!(
            introduced
                .addr
                .relays()
                .iter()
                .map(wire::WireRelayUrl::as_str)
                .collect::<Vec<_>>(),
            vec![SPEC_RELAY_URL]
        );
    }

    /// Joins a peer through the host from a runtime of its own and stops driving that runtime.
    async fn peer_vanished_once_joined_through(seed: u8, host: &BoundEndpoint) -> Vanished<Peer> {
        let host = host.clone();
        tokio::task::spawn_blocking(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let held = runtime.block_on(Peer::joined_through(seed, &host));
            Vanished { runtime, held }
        })
        .await
        .unwrap()
    }

    /// Moves the host's clock by a record interval at a time until the host, having read what its connections heard, would close every connection of the card as a gone process's.
    async fn moved_until_the_host_reads_the_card_as_gone(
        clock: &StandingClock,
        register: &HeldConnections,
        seed: u8,
    ) {
        let card = wire::WirePublicKey::from(secret_key(seed).public());
        found_within(
            HOST_LEARNED_WAIT,
            "the card of the killed peer read as gone by the host",
            async || {
                clock_moved_to_the_next_record_due(clock).await;
                hearing_read_at_the_clocks_reading(clock).await;
                every_connection_reads_as_gone(register, card).then_some(())
            },
        )
        .await
        .or_fail_the_test();
    }

    /// Moves the host's clock by a record interval at a time, the peer hearing each record, until the host, having read what its connections heard, would keep a connection of the card.
    async fn moved_until_the_host_reads_the_card_as_heard(
        clock: &StandingClock,
        register: &HeldConnections,
        seed: u8,
        peer: &mut Peer,
    ) {
        let card = wire::WirePublicKey::from(secret_key(seed).public());
        found_within(
            HOST_LEARNED_WAIT,
            "the card of the restarted peer read as heard by the host",
            async || {
                clock_moved_to_the_next_record_due(clock).await;
                hearing_read_at_the_clocks_reading(clock).await;
                record_broadcast_at_the_clocks_reading(clock).await;
                peer.next_host_record(HOST_LEARNED_WAIT)
                    .await
                    .or_fail_the_test();
                (!every_connection_reads_as_gone(register, card)).then_some(())
            },
        )
        .await
        .or_fail_the_test();
    }

    /// Waits until the host has read what its connections heard at the reading its clock stands at, then asked to read them again.
    async fn hearing_read_at_the_clocks_reading(clock: &StandingClock) {
        clock
            .asked_to_wake(
                "the host's next look at what its connections heard",
                later_by(clock.now(), HEARING_SAMPLE_INTERVAL),
            )
            .await;
    }

    /// Waits until the host has broadcast the record due at the reading its clock stands at, then asked to be woken for the next one.
    async fn record_broadcast_at_the_clocks_reading(clock: &StandingClock) {
        clock
            .asked_to_wake(
                "the host's record after the one due now",
                later_by(clock.now(), SPEC_RECORD_INTERVAL),
            )
            .await;
    }

    /// Has an endpoint that holds another network's secret dial the target for gossip, which the target's gate closes.
    async fn dialed_by_a_stranger(target: &BoundEndpoint) {
        let other_network = NetworkKeys::derive(&NetworkSecret::from_bytes(OTHER_NETWORK_SECRET));
        let stranger = NodeEndpoint::bind(
            secret_key(STRANGER_SEED),
            *other_network.gate_key(),
            WayOut::default(),
            |nonce: &mut [u8; KEY_LEN]| *nonce = [STRANGER_SEED; KEY_LEN],
            |_ignored| {},
            crate::net::direct::tests::unrecorded_register(),
            crate::net::placement::EndpointPlacement::default(),
        )
        .await
        .unwrap();
        drop(
            stranger
                .endpoint()
                .connect(target.addr(), GOSSIP_ALPN)
                .await,
        );
    }

    #[tokio::test]
    async fn observability_decision_14_a_reporting_host_hands_its_broadcast_its_connection_and_its_gate_closing_to_its_record()
     {
        let scratch = Scratch::new("reporting-host");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (record, mut recorded) = recorded_events();
        let plan = Plan {
            stopped,
            ..Plan::new(HOST_SEED).reporting_to(record)
        };

        let ((_printed, outcome), through_the_gate_closing) =
            tokio::join!(run_planned(&scratch, plan, &seen), async {
                let host = bound_endpoint(&seen, 0).await;
                let mut peer = Peer::joined_through(PEER_SEED, &host).await;
                peer.next_host_record(RECORD_AT_JOIN_WAIT)
                    .await
                    .or_fail_the_test();
                dialed_by_a_stranger(&host).await;
                let through_the_gate_closing =
                    recorded_until(&mut recorded, GATE_CLOSED_EVENT, |_| true, PEER_JOIN_WAIT)
                        .await;
                stop.send(()).unwrap_or_default();
                through_the_gate_closing
            });

        outcome.unwrap();
        let (before_the_gate_closing, _fields) = through_the_gate_closing.or_fail_the_test();
        assert_names_among(
            &before_the_gate_closing,
            &[BROADCAST_EVENT, CONNECTION_OPENED_EVENT],
        );
    }

    #[tokio::test]
    async fn observability_decision_14_a_reporting_peer_hands_what_it_joins_hears_and_refuses_to_its_record()
     {
        let scratch = Scratch::new("reporting-peer");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (record, mut recorded) = recorded_events();
        let plan = Plan {
            stopped,
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), through_the_gate_closing) =
            tokio::join!(run_planned(&scratch, plan, &seen), async {
                let host = bound_endpoint(&seen, 0).await;
                let mut peer = Peer::joined_through_reporting(PEER_SEED, &host, record).await;
                peer.next_host_record(RECORD_AT_JOIN_WAIT)
                    .await
                    .or_fail_the_test();
                dialed_by_a_stranger(peer.endpoint.endpoint()).await;
                let through_the_gate_closing =
                    recorded_until(&mut recorded, GATE_CLOSED_EVENT, |_| true, PEER_JOIN_WAIT)
                        .await;
                stop.send(()).unwrap_or_default();
                through_the_gate_closing
            });

        outcome.unwrap();
        let (before_the_gate_closing, _fields) = through_the_gate_closing.or_fail_the_test();
        assert_names_among(
            &before_the_gate_closing,
            &[
                TOPIC_JOINED,
                NEIGHBOR_UP_EVENT,
                PAYLOAD_ACCEPTED,
                CONNECTION_OPENED_EVENT,
            ],
        );
    }

    #[tokio::test]
    async fn observability_decision_14_a_reporting_peer_hands_the_close_of_its_topic_to_its_record_once()
     {
        let scratch = Scratch::new("closed-topic");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (record, mut recorded) = recorded_events();
        let plan = Plan {
            stopped,
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), (told_through_the_close, told_after_the_close)) =
            tokio::join!(run_planned(&scratch, plan, &seen), async {
                let host = bound_endpoint(&seen, 0).await;
                let mut peer = Peer::joined_through_reporting(PEER_SEED, &host, record).await;
                peer.gossip.shutdown().await.unwrap();
                let told_through_the_close =
                    told_while_hearing_until(&mut peer, &mut recorded, TOPIC_CLOSED_EVENT).await;
                drop(peer.next_heard_event().await);
                let told_after_the_close =
                    crate::net::direct::tests::recorded_so_far(&mut recorded);
                stop.send(()).unwrap_or_default();
                (told_through_the_close, told_after_the_close)
            });

        outcome.unwrap();
        let closes = told_through_the_close
            .or_fail_the_test()
            .into_iter()
            .chain(told_after_the_close.into_iter().map(|(name, _fields)| name))
            .filter(|name| *name == TOPIC_CLOSED_EVENT)
            .count();
        assert_eq!(closes, 1);
    }

    #[tokio::test]
    async fn observability_decision_14_a_reporting_peer_hands_the_failure_of_its_topic_to_its_record()
     {
        let scratch = Scratch::new("failed-topic");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (record, mut recorded) = recorded_events();
        let plan = Plan {
            stopped,
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), told_through_the_failure) =
            tokio::join!(run_planned(&scratch, plan, &seen), async {
                let host = bound_endpoint(&seen, 0).await;
                let publisher = Peer::joined_through(SECOND_PEER_SEED, &host).await;
                let mut peer = Peer::joined_through_reporting(PEER_SEED, &host, record).await;
                presence_flood_below(FROZEN_CLOCK_MS, async |seq| {
                    publisher
                        .topic
                        .broadcast(&secret_key(PEER_SEED), peer_presence_at(seq))
                        .await
                        .unwrap();
                })
                .await;
                flood_received_by(&peer.gossip).await;
                let told_through_the_failure =
                    told_while_hearing_until(&mut peer, &mut recorded, TOPIC_FAILED).await;
                stop.send(()).unwrap_or_default();
                told_through_the_failure
            });

        outcome.unwrap();
        told_through_the_failure.or_fail_the_test();
    }

    #[tokio::test]
    async fn observability_decision_14_a_hearing_whose_closed_topic_never_brings_the_awaited_line_misses_it_by_name()
     {
        let scratch = Scratch::new("closed-before");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (record, mut recorded) = recorded_events();
        let plan = Plan {
            stopped,
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), missed) =
            tokio::join!(run_planned(&scratch, plan, &seen), async {
                let host = bound_endpoint(&seen, 0).await;
                let mut peer = Peer::joined_through_reporting(PEER_SEED, &host, record).await;
                peer.gossip.shutdown().await.unwrap();
                tokio::time::pause();
                let (told, ()) = tokio::join!(
                    told_while_hearing_until(&mut peer, &mut recorded, TOPIC_FAILED),
                    tokio::time::advance(PAST_THE_TOPIC_END_BOUND),
                );
                tokio::time::resume();
                stop.send(()).unwrap_or_default();
                told.map_err(|missed| missed.to_string())
            });

        outcome.unwrap();
        assert_eq!(
            missed,
            Err(format!(
                "no {TOPIC_FAILED} told by the peer within {TOPIC_END_TOLD_WITHIN:?}"
            ))
        );
    }

    /// The names the peer hands to its record as it hears its topic event by event, through the event that brings the awaited one.
    async fn told_while_hearing_until(
        peer: &mut Peer,
        recorded: &mut tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        awaited: &str,
    ) -> Result<Vec<&'static str>, WaitMissed> {
        let mut told = Vec::new();
        found_within(
            TOPIC_END_TOLD_WITHIN,
            &format!("{awaited} told by the peer"),
            async || {
                drop(peer.next_heard_event().await);
                told.extend(
                    crate::net::direct::tests::recorded_so_far(recorded)
                        .into_iter()
                        .map(|(name, _fields)| name),
                );
                told.contains(&awaited).then_some(())
            },
        )
        .await
        .map(|()| told)
    }

    /// Fails the test, naming the events, when one of the names is borne by none of them.
    fn assert_names_among(events: &[RecordedEvent], names: &[&str]) {
        for name in names {
            assert!(
                events.iter().any(|(recorded, _fields)| recorded == name),
                "no {name} among {events:?}"
            );
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_host_goes_on_reaching_a_card_killed_and_started_again_after_its_introduce()
    {
        let scratch = Scratch::new("restarted");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let clock = StandingClock::standing_now();
        let events = EventsOfEachEnd::told_on_failure(Arc::new(RuntimeClock), |told| {
            eprintln!(
                "events since the member's second start; a gossip line of the member is timed when the test read it, and closes after the last wait come from the test ending:\n{told}"
            );
        });
        let plan = Plan {
            stopped,
            monotonic: clock.monotonic(),
            ..Plan::new(HOST_SEED).reporting_to(events.record_of(HOST_END))
        };

        let ((), (introduced, heard_after_the_introduce)) = tokio::join!(
            async {
                let (_printed, outcome) = run_planned(&scratch, plan, &seen).await;
                outcome.unwrap_or_else(|failure| {
                    panic!("the host's run ended in a failure: {failure}")
                });
            },
            async {
                let host = host_on_a_clock_standing_off_its_join_timeout(&seen, &clock).await;
                let killed = peer_vanished_once_joined_through(PEER_SEED, &host).await;
                let register = bound_host(&seen, 0).await.register;
                moved_until_the_host_reads_the_card_as_gone(&clock, &register, PEER_SEED).await;
                record_broadcast_at_the_clocks_reading(&clock).await;
                events.keep_from_now();
                let mut restarted =
                    Peer::joined_through_reporting(PEER_SEED, &host, events.record_of(MEMBER_END))
                        .await;
                moved_until_the_host_reads_the_card_as_heard(
                    &clock,
                    &register,
                    PEER_SEED,
                    &mut restarted,
                )
                .await;

                let introduced = DirectClient::new(
                    restarted.endpoint.endpoint().clone(),
                    network_keys(),
                    ClientTimeouts::SPEC,
                    register_recording_to(events.record_of(MEMBER_END)),
                )
                .introduce(host.id(), introduction_from_peer())
                .await;
                clock_moved_to_the_next_record_due(&clock).await;
                let heard = restarted.next_host_record(HOST_LEARNED_WAIT).await;
                killed.forget().await;
                stop.send(()).unwrap_or_default();
                (introduced, heard)
            }
        );

        assert!(introduced.is_ok(), "{:?}", introduced.err());
        heard_after_the_introduce.or_fail_the_test();
    }

    fn configured_host(seed: u8, relay: &str) -> Host {
        Host {
            id: crate::wire::WirePublicKey::from(secret_key(seed).public()),
            relay: relay.to_owned(),
            ts: None,
            origin: HostOrigin::Configured,
        }
    }

    fn relay_map_holds(relay_map: &iroh::RelayMap, relay: &str) -> bool {
        let relay: RelayUrl = relay.parse().unwrap();
        relay_map.contains(&relay)
    }

    async fn lookup_relays(endpoint: &BoundEndpoint, seed: u8) -> Vec<String> {
        let lookups = endpoint.address_lookup().unwrap();
        fed_address_looked_up(lookups, secret_key(seed).public())
            .await
            .map(|fed| fed.relay_urls().map(ToString::to_string).collect())
            .unwrap_or_default()
    }

    /// Whether the event's fields are those of an Infrastructure record the host of the seed signed.
    fn is_a_record_of(fields: &crate::event::EventFields, seed: u8) -> bool {
        fields.contains(&(KIND_FIELD, serde_json::Value::from(INFRASTRUCTURE_KIND)))
            && fields.contains(&(PEER_FIELD, short_id(seed)))
    }

    /// Whether the event's fields are those of an Infrastructure record the second host signed.
    fn is_the_second_hosts_record(fields: &crate::event::EventFields) -> bool {
        is_a_record_of(fields, SECOND_HOST_SEED)
    }

    async fn saved_within(
        scratch: &Scratch,
        host_seed: u8,
        within: Duration,
    ) -> Result<Host, WaitMissed> {
        found_within(
            within,
            &format!("host of seed {host_seed} in the host's network file"),
            async || scratch.saved_host(host_seed),
        )
        .await
    }

    #[tokio::test]
    async fn spec_3_14_a_host_learns_a_host_joining_through_it_saves_it_and_keeps_its_relay_map_to_its_own_relay()
     {
        let first_scratch = Scratch::new("first-host");
        first_scratch.configure_network();
        first_scratch.certify(HOST_SEED);
        let second_scratch = Scratch::new("second-host");
        second_scratch.configure_network_with(vec![configured_host(HOST_SEED, SPEC_RELAY_URL)]);
        second_scratch.certify(SECOND_HOST_SEED);
        let (first_seen, second_seen) = (Seen::default(), Seen::default());
        let (stop_first, first_stopped) = stopped_on_signal();
        let (first_record, mut first_recorded) = recorded_events();
        let first_plan = Plan {
            stopped: first_stopped,
            report: first_record,
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, first_outcome), observed) = tokio::join!(
            run_planned(&first_scratch, first_plan, &first_seen),
            async {
                let first = bound_host(&first_seen, 0).await;
                let (stop_second, second_stopped) = stopped_on_signal();
                let second_plan = Plan {
                    domain: SECOND_DOMAIN,
                    reachable: vec![first.endpoint.addr()],
                    stopped: second_stopped,
                    ..Plan::new(SECOND_HOST_SEED)
                };
                let ((_printed, second_outcome), observed) = tokio::join!(
                    run_planned(&second_scratch, second_plan, &second_seen),
                    async {
                        let learned =
                            saved_within(&first_scratch, SECOND_HOST_SEED, HOST_LEARNED_WAIT).await;
                        let second_record_due = Instant::now() + SPEC_RECORD_INTERVAL_LATEST;
                        for _ in 0..SECOND_RECORD {
                            next_recorded_meeting(
                                &mut first_recorded,
                                PAYLOAD_ACCEPTED,
                                is_the_second_hosts_record,
                                second_record_due.saturating_duration_since(Instant::now()),
                            )
                            .await
                            .or_fail_the_test();
                        }
                        let first_holds_own = relay_map_holds(&first.relay_map, SPEC_RELAY_URL);
                        let first_holds_second =
                            relay_map_holds(&first.relay_map, SPEC_SECOND_RELAY_URL);
                        let looked_up = lookup_relays(&first.endpoint, SECOND_HOST_SEED).await;
                        stop_second.send(()).unwrap();
                        (learned, first_holds_own, first_holds_second, looked_up)
                    }
                );
                second_outcome.unwrap();
                stop_first.send(()).unwrap();
                observed
            }
        );

        first_outcome.unwrap();
        let (learned, first_holds_own, first_holds_second, looked_up) = observed;
        let learned = learned.or_fail_the_test();
        assert_eq!(learned.relay, SPEC_SECOND_RELAY_URL);
        assert_eq!(learned.ts, Some(FROZEN_CLOCK_SECONDS));
        assert_eq!(
            learned.origin,
            HostOrigin::Learned {
                heard: crate::config::UnixMillis(FROZEN_CLOCK_MS)
            }
        );
        assert!(first_holds_own);
        assert!(!first_holds_second);
        assert_eq!(looked_up, vec![SPEC_SECOND_RELAY_URL]);
        let kept = second_scratch.saved_host(HOST_SEED).unwrap();
        assert_eq!(kept.origin, HostOrigin::Configured);
        assert!(kept.ts.is_some_and(|ts| ts >= FROZEN_CLOCK_SECONDS));
    }

    /// How long a host hears nothing of another before it looks for it, and how long from one such look to the next (point 6 of `spec/each-host-is-known-by-itself.md`).
    const SPEC_SILENT_AFTER: Duration = Duration::from_secs(10);
    const SPEC_LOOKED_FOR_EVERY: Duration = Duration::from_secs(30);
    /// How long a look for a silent host waits for its relay (point 6 there).
    const SPEC_LOOK_BOUND: Duration = Duration::from_secs(10);
    const NEIGHBOR_DOWN_EVENT: &str = "gossip.neighbor_down";
    const RELAY_PROBED_EVENT: &str = "transport.relay_probed";
    const ANSWERED_FIELD: &str = "answered";
    /// How long a test looks for a join that is not to come.
    const NOBODY_JOINS_WITHIN: Duration = Duration::from_millis(500);

    /// Two running hosts that each found the other at its address, the way between them open until the test closes it.
    struct TwoHosts {
        first: Bound,
        second: Bound,
        first_recorded: tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        second_recorded: tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        clock: ShiftedClock,
        way_is_open: Arc<AtomicBool>,
    }

    impl TwoHosts {
        /// Waits until each host has taken a record of the other.
        async fn hear_each_other(&mut self) {
            for (recorded, other) in [
                (&mut self.first_recorded, SECOND_HOST_SEED),
                (&mut self.second_recorded, HOST_SEED),
            ] {
                next_recorded_meeting(
                    recorded,
                    PAYLOAD_ACCEPTED,
                    |fields| is_a_record_of(fields, other),
                    HOST_LEARNED_WAIT,
                )
                .await
                .or_fail_the_test();
            }
        }

        /// Closes the way between the hosts: every connection between them ends, no relay answers, and neither finds the other where it looks, once each has seen the other go.
        async fn part(&mut self) {
            self.way_is_open.store(false, Ordering::SeqCst);
            for (at, other) in [(&self.first, &self.second), (&self.second, &self.first)] {
                at.fed_lookup
                    .set_endpoint_info(iroh::EndpointAddr::from_parts(
                        other.host,
                        [TransportAddr::Relay(other.relay.clone())],
                    ));
            }
            for connection in self.connections() {
                connection.close(0_u32.into(), b"the way is closed");
            }
            for recorded in [&mut self.first_recorded, &mut self.second_recorded] {
                next_recorded_meeting(
                    recorded,
                    NEIGHBOR_DOWN_EVENT,
                    |_fields| true,
                    PEER_JOIN_WAIT,
                )
                .await
                .or_fail_the_test();
            }
        }

        /// Every connection between the hosts that is open.
        fn connections(&self) -> Vec<iroh::endpoint::Connection> {
            connections_open_with(
                &self.first.register,
                wire::WirePublicKey::from(self.second.host),
            )
        }

        /// Has each host find the other at its address again, though no relay answers yet.
        fn find_each_other(&self) {
            for (at, other) in [(&self.first, &self.second), (&self.second, &self.first)] {
                at.fed_lookup.set_endpoint_info(other.endpoint.addr());
            }
        }

        /// Has every relay answer from now on.
        fn relays_answer(&self) {
            self.way_is_open.store(true, Ordering::SeqCst);
        }

        /// Waits until a look has told each host that the other's relay does not answer.
        async fn see_a_look_fail(&mut self) {
            for recorded in [&mut self.first_recorded, &mut self.second_recorded] {
                next_recorded_meeting(
                    recorded,
                    RELAY_PROBED_EVENT,
                    |fields| fields.contains(&(ANSWERED_FIELD, serde_json::Value::from(false))),
                    PEER_JOIN_WAIT,
                )
                .await
                .or_fail_the_test();
            }
        }
    }

    /// Runs two hosts, the second of which names the first in its file, and has the test do what it does with them.
    async fn with_two_hosts(tag: &str, test: impl AsyncFnOnce(&mut TwoHosts)) {
        let first_scratch = Scratch::new(&format!("{tag}-first"));
        first_scratch.configure_network();
        first_scratch.certify(HOST_SEED);
        let second_scratch = Scratch::new(&format!("{tag}-second"));
        second_scratch.configure_network_with(vec![configured_host(HOST_SEED, SPEC_RELAY_URL)]);
        second_scratch.certify(SECOND_HOST_SEED);
        let (first_seen, second_seen) = (Seen::default(), Seen::default());
        let (stop_first, first_stopped) = stopped_on_signal();
        let (stop_second, second_stopped) = stopped_on_signal();
        let (first_record, first_recorded) = recorded_events();
        let (second_record, second_recorded) = recorded_events();
        let clock = ShiftedClock::default();
        let way_is_open = Arc::new(AtomicBool::new(true));
        let check_relay = {
            let way_is_open = Arc::clone(&way_is_open);
            answered_by(move |_relay| std::future::ready(way_is_open.load(Ordering::SeqCst)))
        };
        let first_plan = Plan {
            stopped: first_stopped,
            monotonic: clock.monotonic(),
            check_relay: Arc::clone(&check_relay),
            ..Plan::new(HOST_SEED).reporting_to(first_record)
        };

        let ((_printed, first_outcome), ()) = tokio::join!(
            Box::pin(run_planned(&first_scratch, first_plan, &first_seen)),
            async {
                let first = bound_host(&first_seen, 0).await;
                let second_plan = Plan {
                    domain: SECOND_DOMAIN,
                    reachable: vec![first.endpoint.addr()],
                    stopped: second_stopped,
                    monotonic: clock.monotonic(),
                    check_relay,
                    ..Plan::new(SECOND_HOST_SEED).reporting_to(second_record)
                };
                let ((_printed, second_outcome), ()) = tokio::join!(
                    Box::pin(run_planned(&second_scratch, second_plan, &second_seen)),
                    async {
                        let mut hosts = TwoHosts {
                            first,
                            second: bound_host(&second_seen, 0).await,
                            first_recorded,
                            second_recorded,
                            clock,
                            way_is_open,
                        };
                        test(&mut hosts).await;
                        stop_second.send(()).unwrap();
                    }
                );
                second_outcome.unwrap();
                stop_first.send(()).unwrap();
            }
        );
        first_outcome.unwrap();
    }

    /// Spec/each-host-is-known-by-itself.md, point 6: two hosts whose way to each other was closed for longer than a silence lasts hear each other again once it is open, though no session starts.
    #[tokio::test]
    async fn each_host_is_known_by_itself_6_two_hosts_that_lost_each_other_hear_each_other_again_once_the_way_is_open()
     {
        with_two_hosts("lost-each-other", async |hosts| {
            hosts.hear_each_other().await;
            hosts.part().await;
            hosts.find_each_other();
            hosts.relays_answer();
            hosts.clock.move_forward(SPEC_SILENT_AFTER);

            hosts.hear_each_other().await;
        })
        .await;
    }

    /// Spec/each-host-is-known-by-itself.md, point 6: a host that another does not hear is dialed only once its relay has answered a look, whatever address it is known at.
    #[tokio::test]
    async fn each_host_is_known_by_itself_6_a_silent_host_is_dialed_only_once_its_relay_answers() {
        with_two_hosts("dialed-once-answered", async |hosts| {
            hosts.hear_each_other().await;
            hosts.part().await;
            hosts.find_each_other();
            hosts.clock.move_forward(SPEC_SILENT_AFTER);
            hosts.see_a_look_fail().await;
            let connected = unexpectedly_found_within(NOBODY_JOINS_WITHIN, async || {
                hosts.connections().pop().map(|_connection| ())
            })
            .await;
            hosts.relays_answer();
            hosts.clock.move_forward(SPEC_LOOKED_FOR_EVERY);

            hosts.hear_each_other().await;
            assert_eq!(connected, None);
        })
        .await;
    }

    /// A host on a clock the test moves, a peer joined to it that hands it the records of other hosts, the relays that answer a look, and every look at a relay it made, with how long after its start.
    struct HostBesideAnother {
        host: Bound,
        clock: StandingClock,
        recorded: tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
        peer: Peer,
        looks: tokio::sync::watch::Receiver<Vec<(Duration, RelayUrl)>>,
        answering: tokio::sync::watch::Sender<Vec<&'static str>>,
        next_record: std::ops::RangeFrom<u64>,
    }

    impl HostBesideAnother {
        /// Moves the clock by the span once the host waits to look for the second host at the reading it then stands at, and waits until it has begun so many looks.
        async fn looks_again_after(&self, span: Duration, looks: usize) {
            self.clock
                .moved_by_the_span_a_waiter_waits("a look for the silent host", span)
                .await;
            self.has_begun(looks).await;
        }

        /// Waits until the host has begun so many looks.
        async fn has_begun(&self, looks: usize) {
            found_within(
                TOLD_WITHIN,
                &format!("look {looks} of the host"),
                async || (self.looks.borrow().len() >= looks).then_some(()),
            )
            .await
            .or_fail_the_test();
        }

        /// Moves the clock by the span and has the host take a record of the second host then.
        async fn hears_the_second_host_after(&mut self, span: Duration) {
            self.hears_after(span, SECOND_HOST_SEED, SPEC_SECOND_RELAY_URL)
                .await;
        }

        /// Moves the clock by the span and has the host take a record of the host of the seed at the relay then.
        async fn hears_after(&mut self, span: Duration, seed: u8, relay: &str) {
            self.clock.move_forward(span);
            let ts = self.next_record.next().unwrap();
            self.peer
                .topic
                .broadcast(&secret_key(seed), host_record(seed, relay, ts))
                .await
                .unwrap();
            next_recorded_meeting(
                &mut self.recorded,
                PAYLOAD_ACCEPTED,
                |fields| is_a_record_of(fields, seed),
                HOST_LEARNED_WAIT,
            )
            .await
            .or_fail_the_test();
        }
    }

    /// Runs a host whose file names the hosts given, where a relay leaves each look waiting until the test has it answer, and has the test do what it does with it.
    async fn with_a_host_that_names(
        named: Vec<Host>,
        tag: &str,
        test: impl AsyncFnOnce(&mut HostBesideAnother),
    ) {
        let scratch = Scratch::new(tag);
        scratch.configure_network_with(named);
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (record, recorded) = recorded_events();
        let clock = StandingClock::standing_an_hour_ahead();
        let started = clock.now();
        let (look_begun, looks) = tokio::sync::watch::channel(Vec::new());
        let (answering, answers) = tokio::sync::watch::channel(Vec::new());
        let check_relay = {
            let clock = clock.clone();
            answered_by(move |relay| {
                look_begun.send_modify(|looks| {
                    looks.push((
                        clock.now().saturating_duration_since(started),
                        relay.clone(),
                    ));
                });
                let mut answers = answers.clone();
                async move {
                    answers
                        .wait_for(|answering| answering.contains(&relay.as_str()))
                        .await
                        .is_ok()
                }
            })
        };
        let plan = Plan {
            stopped,
            monotonic: clock.monotonic(),
            check_relay,
            ..Plan::new(HOST_SEED).reporting_to(record)
        };

        let ((_printed, outcome), ()) = tokio::join!(
            Box::pin(run_planned(&scratch, plan, &seen)),
            Box::pin(async {
                let host = bound_host(&seen, 0).await;
                let peer = Peer::joined_through(PEER_SEED, &host.endpoint).await;
                let mut running = HostBesideAnother {
                    host,
                    clock,
                    recorded,
                    peer,
                    looks,
                    answering,
                    next_record: FROZEN_CLOCK_SECONDS..,
                };
                test(&mut running).await;
                stop.send(()).unwrap();
            })
        );
        outcome.unwrap();
    }

    /// Spec/each-host-is-known-by-itself.md, point 6: a host looks at the relay of another once it has not heard it for 10 seconds, or not since its own start, and every 30 seconds after that, a look that nothing answers ending after 10 and told once where the next ones fail alike; each record of the other ends that until the next silence, and it never looks for itself.
    #[tokio::test]
    async fn each_host_is_known_by_itself_6_a_host_looks_for_another_after_10_s_without_a_record_then_every_30_s_until_it_hears_one()
     {
        let seconds = Duration::from_secs;
        let itself_and_another = vec![
            configured_host(HOST_SEED, SPEC_RELAY_URL),
            configured_host(SECOND_HOST_SEED, SPEC_SECOND_RELAY_URL),
        ];
        with_a_host_that_names(itself_and_another, "looks-for-another", async |running| {
            running.looks_again_after(SPEC_SILENT_AFTER, 1).await;
            running.hears_the_second_host_after(seconds(2)).await;
            running
                .clock
                .moved_by_the_span_a_waiter_waits("the end of the look", seconds(8))
                .await;
            running.looks_again_after(seconds(2), 2).await;
            for later in [3, 9, 9, 9] {
                running.hears_the_second_host_after(seconds(later)).await;
            }
            running.looks_again_after(SPEC_SILENT_AFTER, 4).await;
            running
                .clock
                .moved_by_the_span_a_waiter_waits("the end of the look", SPEC_LOOK_BOUND)
                .await;
            running.looks_again_after(seconds(20), 5).await;

            let failures_told_again = std::iter::from_fn(|| running.recorded.try_recv().ok())
                .filter(|(name, _fields)| *name == RELAY_PROBED_EVENT)
                .count();
            assert_eq!(failures_told_again, 0);
            let looks = running.looks.borrow().clone();
            let (own, for_the_second): (Vec<_>, Vec<_>) = looks
                .into_iter()
                .partition(|(_after, relay)| relay.as_str() == SPEC_RELAY_URL);
            assert_eq!(
                for_the_second
                    .into_iter()
                    .map(|(after, _relay)| after)
                    .collect::<Vec<_>>(),
                [10, 22, 62, 92].map(seconds)
            );
            assert_eq!(own.len(), 1, "why it does not reach its own relay: {own:?}");
        })
        .await;
    }

    /// Spec/each-host-is-known-by-itself.md, point 6: a record heard while a look is under way ends the search, so an answer that comes after it has nobody joined; the answer to a look in the next silence has the host join the topic through the other.
    #[tokio::test]
    async fn each_host_is_known_by_itself_6_a_relay_that_answers_after_its_host_was_heard_has_nobody_join_through_it()
     {
        with_a_host_that_names(Vec::new(), "heard-before-the-answer", async |running| {
            let mut second = Peer::alone(SECOND_HOST_SEED, record_dropping_every_event()).await;
            running.hears_the_second_host_after(Duration::ZERO).await;
            running.looks_again_after(SPEC_SILENT_AFTER, 1).await;
            running
                .hears_the_second_host_after(Duration::from_secs(2))
                .await;
            running
                .host
                .fed_lookup
                .set_endpoint_info(second.endpoint.endpoint().addr());

            running.answering.send(vec![SPEC_SECOND_RELAY_URL]).unwrap();
            running
                .clock
                .asked_to_wake(
                    "the next look, asked for once the answer was taken",
                    later_by(running.clock.now(), SPEC_SILENT_AFTER),
                )
                .await;
            let joined_at_the_late_answer = second.joined_within(NOBODY_JOINS_WITHIN).await;
            running.clock.move_forward(SPEC_SILENT_AFTER);
            running.has_begun(2).await;

            assert!(!joined_at_the_late_answer);
            assert!(second.joined_within(PEER_JOIN_WAIT).await);
        })
        .await;
    }

    /// Spec/each-host-is-known-by-itself.md, point 6: of two silent hosts, the one whose relay answers is joined through and the other is not dialed.
    #[tokio::test]
    async fn each_host_is_known_by_itself_6_of_two_silent_hosts_the_one_whose_relay_answers_alone_is_joined_through()
     {
        with_a_host_that_names(Vec::new(), "one-of-two-answers", async |running| {
            let mut back = Peer::alone(SECOND_HOST_SEED, record_dropping_every_event()).await;
            let mut gone = Peer::alone(OTHER_HOST_SEED, record_dropping_every_event()).await;
            for (seed, relay, silent) in [
                (SECOND_HOST_SEED, SPEC_SECOND_RELAY_URL, &back),
                (OTHER_HOST_SEED, OTHER_HOST_RELAY_URL, &gone),
            ] {
                running.hears_after(Duration::ZERO, seed, relay).await;
                running
                    .host
                    .fed_lookup
                    .set_endpoint_info(silent.endpoint.endpoint().addr());
            }
            running.answering.send(vec![SPEC_SECOND_RELAY_URL]).unwrap();

            running.looks_again_after(SPEC_SILENT_AFTER, 2).await;

            assert!(back.joined_within(PEER_JOIN_WAIT).await);
            assert!(!gone.joined_within(NOBODY_JOINS_WITHIN).await);
        })
        .await;
    }

    /// Spec/each-host-is-known-by-itself.md, point 6: a host that falls silent while the look for another at the same relay is under way is looked for once that look has ended, also where a third is looked for meanwhile.
    #[tokio::test]
    async fn each_host_is_known_by_itself_6_two_silent_hosts_at_one_relay_have_it_looked_at_once_at_a_time()
     {
        let seconds = Duration::from_secs;
        with_a_host_that_names(Vec::new(), "one-relay-of-two", async |running| {
            for (later, seed, relay) in [
                (0, SECOND_HOST_SEED, SPEC_SECOND_RELAY_URL),
                (5, THIRD_HOST_SEED, SPEC_SECOND_RELAY_URL),
                (1, OTHER_HOST_SEED, OTHER_HOST_RELAY_URL),
            ] {
                running.hears_after(seconds(later), seed, relay).await;
            }
            running.looks_again_after(seconds(4), 1).await;
            running.looks_again_after(seconds(6), 2).await;
            running.looks_again_after(seconds(4), 3).await;

            let looks: Vec<_> = running
                .looks
                .borrow()
                .iter()
                .map(|(after, relay)| (after.as_secs(), relay.to_string()))
                .collect();
            assert_eq!(
                looks,
                [
                    (10, SPEC_SECOND_RELAY_URL),
                    (16, OTHER_HOST_RELAY_URL),
                    (20, SPEC_SECOND_RELAY_URL),
                ]
                .map(|(after, relay)| (after, relay.to_owned()))
            );
        })
        .await;
    }

    #[tokio::test]
    async fn spec_3_3_a_host_leaves_a_replaced_networks_file_as_it_stands_and_says_so_once() {
        let first_scratch = Scratch::new("replaced-under-first");
        first_scratch.configure_network();
        first_scratch.certify(HOST_SEED);
        let second_scratch = Scratch::new("replaced-under-second");
        second_scratch.configure_network_with(vec![configured_host(HOST_SEED, SPEC_RELAY_URL)]);
        second_scratch.certify(SECOND_HOST_SEED);
        let another_network = NetworkConfig {
            secret: data_encoding::HEXLOWER.encode(&OTHER_NETWORK_SECRET),
            owner: render_public_key(&secret_key(OWNER_SEED).public()),
            hosts: Vec::new(),
        };
        let (first_seen, second_seen) = (Seen::default(), Seen::default());
        let (stop_first, first_stopped) = stopped_on_signal();
        let (first_record, mut first_recorded) = recorded_events();
        let first_plan = Plan {
            stopped: first_stopped,
            report: first_record,
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, first_outcome), ()) = tokio::join!(
            run_planned(&first_scratch, first_plan, &first_seen),
            async {
                let first = bound_host(&first_seen, 0).await;
                another_network.write_over(&first_scratch.config_file());
                let (stop_second, second_stopped) = stopped_on_signal();
                let second_plan = Plan {
                    domain: SECOND_DOMAIN,
                    reachable: vec![first.endpoint.addr()],
                    stopped: second_stopped,
                    ..Plan::new(SECOND_HOST_SEED)
                };
                let ((_printed, second_outcome), ()) = tokio::join!(
                    run_planned(&second_scratch, second_plan, &second_seen),
                    async {
                        next_recorded_meeting(
                            &mut first_recorded,
                            KNOWN_HOSTS_NOT_SAVED,
                            |_fields| true,
                            HOST_LEARNED_WAIT,
                        )
                        .await
                        .or_fail_the_test();
                        stop_second.send(()).unwrap();
                    }
                );
                second_outcome.unwrap();
                stop_first.send(()).unwrap();
            }
        );

        first_outcome.unwrap();
        let told_again = std::iter::from_fn(|| first_recorded.try_recv().ok())
            .filter(|(name, _fields)| *name == KNOWN_HOSTS_NOT_SAVED)
            .count();
        assert_eq!(told_again, 0);
        assert_eq!(
            NetworkConfig::load(&first_scratch.config_file()).unwrap(),
            another_network
        );
    }

    struct EveryProcessRuns;

    impl ProcessTable for EveryProcessRuns {
        fn is_known_to_run(&self, _process_id: u32) -> bool {
            true
        }
    }

    async fn member_joined_through(
        scratch: &Scratch,
        host: &BoundEndpoint,
    ) -> (Node, BoundEndpoint, iroh::RelayMap) {
        let endpoint = NodeEndpoint::bind(
            secret_key(MEMBER_SEED),
            *network_keys().gate_key(),
            WayOut::default(),
            |nonce: &mut [u8; KEY_LEN]| *nonce = [MEMBER_SEED; KEY_LEN],
            |_ignored| {},
            crate::net::direct::tests::unrecorded_register(),
            crate::net::placement::EndpointPlacement::default(),
        )
        .await
        .unwrap();
        endpoint.replace_address(host.addr());
        let member_endpoint = endpoint.endpoint().clone();
        let member_relay_map = endpoint.relay_map();
        let config = NetworkConfig {
            secret: data_encoding::HEXLOWER.encode(&NETWORK_SECRET),
            owner: render_public_key(&secret_key(OWNER_SEED).public()),
            hosts: vec![configured_host(HOST_SEED, SPEC_RELAY_URL)],
        };
        let inbox = InboxSocket::start(
            &scratch.directories,
            u32::from(MEMBER_SEED),
            &EveryProcessRuns,
            Arc::new(RuntimeClock),
            |_failure| {},
        )
        .unwrap();
        let node = Node::start(
            endpoint,
            Identity {
                card_key: secret_key(MEMBER_SEED),
                requested_handle: MEMBER_HANDLE.parse().unwrap(),
                public: crate::card::PublicMapping::of(MEMBER_PUBLIC),
            },
            Network::new(config, scratch.root.join(MEMBER_CONFIG_FILE)).unwrap(),
            MembersHere::default(),
            NodeEffects {
                network_files: OperatingSystemFilesystem::of_this_process().unwrap(),
                clock: Arc::new(|| FROZEN_CLOCK_MS),
                monotonic: Arc::new(RuntimeClock),
                fill_probe_nonce: Arc::new(|nonce: &mut wire::Nonce| *nonce = PROBE_NONCE),
                report: Arc::new(|_record| {}),
                inbox: Arc::new(inbox),
                received_files: ReceivedFiles::in_runtime_directory(
                    scratch.directories.clone(),
                    OperatingSystemFilesystem::of_this_process().unwrap(),
                ),
                probe_relay: every_relay_answers(),
                doctor: crate::errors::tests::doctor_of_the_default_cards(NETWORK),
            },
        )
        .await
        .unwrap();
        (node, member_endpoint, member_relay_map)
    }

    async fn relay_map_holds_within(
        relay_map: &iroh::RelayMap,
        relay: &str,
        within: Duration,
    ) -> Result<(), WaitMissed> {
        found_within(
            within,
            &format!("relay {relay} in the relay map"),
            async || relay_map_holds(relay_map, relay).then_some(()),
        )
        .await
    }

    #[tokio::test]
    async fn spec_3_14_a_member_in_process_receives_the_hosts_record_and_learns_its_relay_and_address()
     {
        let scratch = Scratch::new("node");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let plan = Plan {
            stopped,
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), observed) =
            tokio::join!(run_planned(&scratch, plan, &seen), async {
                let host = bound_endpoint(&seen, 0).await;
                let (member, member_endpoint, member_relay_map) =
                    member_joined_through(&scratch, &host).await;
                let learned =
                    relay_map_holds_within(&member_relay_map, SPEC_RELAY_URL, HOST_LEARNED_WAIT)
                        .await;
                let looked_up = lookup_relays(&member_endpoint, HOST_SEED).await;
                let listed = member.peers().len();
                drop(member);
                stop.send(()).unwrap();
                (learned, looked_up, listed)
            });

        outcome.unwrap();
        let (learned, looked_up, listed) = observed;
        learned.or_fail_the_test();
        assert_eq!(looked_up, vec![SPEC_RELAY_URL]);
        assert_eq!(listed, 0);
    }

    fn host_record(host_seed: u8, relay: &str, ts: u64) -> Payload {
        Payload::Infrastructure(Infrastructure {
            v: Version::CURRENT,
            host: wire::WirePublicKey::from(secret_key(host_seed).public()),
            relay: wire::WireRelayUrl::try_from(relay.to_owned()).unwrap(),
            addr: Addr::from_endpoint_report([relay.to_owned()], []),
            ts,
            cert: spec_certificate_bytes(host_seed),
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    #[tokio::test]
    async fn spec_3_14_a_host_hearing_its_own_earlier_record_learns_no_host_from_it() {
        let scratch = Scratch::new("own-record");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let plan = Plan {
            stopped,
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), other_learned) =
            tokio::join!(run_planned(&scratch, plan, &seen), async {
                let host = bound_endpoint(&seen, 0).await;
                let peer = Peer::joined_through(PEER_SEED, &host).await;
                peer.topic
                    .broadcast(
                        &secret_key(HOST_SEED),
                        host_record(HOST_SEED, SPEC_RELAY_URL, REPLAYED_OWN_TS),
                    )
                    .await
                    .unwrap();
                peer.topic
                    .broadcast(
                        &secret_key(OTHER_HOST_SEED),
                        host_record(OTHER_HOST_SEED, OTHER_HOST_RELAY_URL, FROZEN_CLOCK_SECONDS),
                    )
                    .await
                    .unwrap();
                let other_learned =
                    saved_within(&scratch, OTHER_HOST_SEED, HOST_LEARNED_WAIT).await;
                stop.send(()).unwrap();
                other_learned
            });

        outcome.unwrap();
        assert_eq!(other_learned.or_fail_the_test().relay, OTHER_HOST_RELAY_URL);
        assert_eq!(scratch.saved_host(HOST_SEED), None);
    }

    const PEER_PRESENCE_SEQ: u64 = FROZEN_CLOCK_MS + 3;
    /// Bytes no payload decodes from.
    const NOT_A_PAYLOAD: &[u8] = b"not a payload";
    const BROADCAST_EVENT: &str = "gossip.payload_broadcast";
    const RECORDED_WAIT: Duration = Duration::from_secs(20);

    /// The five-byte id of the seed's key as the events file writes it.
    fn short_id(seed: u8) -> serde_json::Value {
        short_id_field(&secret_key(seed).public())
    }

    /// The fields of a received payload of the kind signed by the seed's key, named by no handle, with its stamp.
    fn received_fields(
        kind: &str,
        seed: u8,
        stamp: (&'static str, u64),
    ) -> crate::event::EventFields {
        vec![
            ("kind", serde_json::Value::from(kind)),
            (PEER_FIELD, short_id(seed)),
            (stamp.0, serde_json::Value::from(stamp.1)),
        ]
    }

    /// The peer's own Presence, within every rule of the payload layer.
    fn peer_presence() -> Payload {
        peer_presence_at(PEER_PRESENCE_SEQ)
    }

    /// The peer's own Presence carrying the seq, within every rule of the payload layer.
    fn peer_presence_at(seq: u64) -> Payload {
        Payload::Presence(wire::Presence {
            v: Version::CURRENT,
            card: wire::WirePublicKey::from(secret_key(PEER_SEED).public()),
            handle: PEER_HANDLE.to_owned(),
            public: PEER_PUBLIC.to_vec(),
            attached: true,
            addr: Addr::from_endpoint_report([], []),
            seq,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    #[tokio::test]
    async fn observability_decision_9_the_host_records_its_join_its_neighbor_each_payload_taken_or_dropped_by_rule_and_each_record_it_broadcasts()
     {
        let scratch = Scratch::new("gossip-recorded");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (record, mut recorded) = recorded_events();
        let plan = Plan {
            stopped,
            report: record,
            ..Plan::new(HOST_SEED)
        };
        let malformed_dropped = (
            "gossip.payload_dropped",
            vec![("rule", serde_json::Value::from("malformed"))],
        );

        let ((_printed, outcome), gossip) =
            tokio::join!(run_planned(&scratch, plan, &seen), async {
                let host = bound_endpoint(&seen, 0).await;
                let peer = Peer::joined_through(PEER_SEED, &host).await;
                peer.topic
                    .broadcast(&secret_key(PEER_SEED), peer_presence())
                    .await
                    .unwrap();
                peer.topic
                    .broadcast(
                        &secret_key(HOST_SEED),
                        host_record(HOST_SEED, SPEC_RELAY_URL, REPLAYED_OWN_TS),
                    )
                    .await
                    .unwrap();
                peer.topic
                    .broadcast(
                        &secret_key(OTHER_HOST_SEED),
                        host_record(OTHER_HOST_SEED, OTHER_HOST_RELAY_URL, FROZEN_CLOCK_SECONDS),
                    )
                    .await
                    .unwrap();
                peer.topic
                    .broadcast_bytes(NOT_A_PAYLOAD.to_vec())
                    .await
                    .unwrap();
                let gossip = gossip_events_recorded_until(
                    &mut recorded,
                    |gathered| gathered.last() == Some(&malformed_dropped),
                    RECORDED_WAIT,
                )
                .await
                .or_fail_the_test();
                stop.send(()).unwrap();
                gossip
            });

        outcome.unwrap();
        let (broadcast, received): (Vec<_>, Vec<_>) = gossip
            .into_iter()
            .partition(|(name, _fields)| *name == BROADCAST_EVENT);
        assert_eq!(
            received,
            vec![
                ("gossip.topic_joined", Vec::new()),
                (
                    "gossip.neighbor_up",
                    vec![(PEER_FIELD, short_id(PEER_SEED))]
                ),
                (
                    PAYLOAD_ACCEPTED,
                    received_fields("presence", PEER_SEED, ("seq", PEER_PRESENCE_SEQ)),
                ),
                (
                    PAYLOAD_ACCEPTED,
                    received_fields("infrastructure", HOST_SEED, ("ts", REPLAYED_OWN_TS)),
                ),
                (
                    PAYLOAD_ACCEPTED,
                    received_fields(
                        "infrastructure",
                        OTHER_HOST_SEED,
                        ("ts", FROZEN_CLOCK_SECONDS)
                    ),
                ),
                malformed_dropped,
            ]
        );
        assert_eq!(
            broadcast.first(),
            Some(&(
                BROADCAST_EVENT,
                vec![
                    ("kind", serde_json::Value::from("infrastructure")),
                    ("ts", serde_json::Value::from(FROZEN_CLOCK_SECONDS)),
                ]
            ))
        );
    }

    const PRESENCE_PAST_THE_FLOOD_SEQ: u64 = FROZEN_CLOCK_MS;
    const FAILURE_RECORDED_WITHIN: Duration = Duration::from_secs(60);
    const MARKER_ACCEPTED_AFTER_THE_FAILURE_WITHIN: Duration = Duration::from_secs(30);

    /// The host that `serve_host` starts on the plan's effects, joined to the topic, its loop not yet running.
    async fn host_with_its_loop_not_running(scratch: &Scratch, report: RunRecord) -> BootstrapNode {
        let plan = Plan {
            report,
            ..Plan::new(HOST_SEED)
        };
        let effects = plan.effects(&Seen::default());
        let domain = parse_relay_domain(DOMAIN).unwrap();
        let filesystem = OperatingSystemFilesystem::of_this_process().unwrap();
        let files = read_host_files(
            network_of_the_file(NETWORK.parse().unwrap(), &scratch.directories, &filesystem)
                .unwrap(),
            &domain.wire_url,
            &scratch.directories,
            &filesystem,
            effects.fill_from_secure_source,
            &mut io::sink(),
            &effects.report,
        )
        .unwrap();
        start_bootstrap_node(
            files,
            &domain,
            effects.bind_endpoint,
            effects.clock,
            effects.monotonic,
            effects.report,
            effects.check_relay,
        )
        .await
        .unwrap()
    }

    /// A relay whose shutdown ends at once.
    fn relay_that_shuts_down_at_once() -> RunningRelay {
        Box::new(|| Box::pin(async { Ok(()) }))
    }

    /// Past the shutdown bound on the paused clock, by which a host's stop must have ended.
    const STOP_ENDS_WITHIN: Duration = SHUTDOWN_BOUND.saturating_add(Duration::from_secs(1));

    #[tokio::test]
    async fn spec_3_14_a_host_whose_router_shutdown_never_ends_ends_its_stop_at_the_bound_and_records_the_failed_shutdown()
     {
        let scratch = Scratch::new("hung-router-stop");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let (report, kept) = events_kept();
        let mut host = host_with_its_loop_not_running(&scratch, report).await;
        host.router = router_whose_shutdown_never_ends(host.endpoint.endpoint());
        tokio::time::pause();
        let started = Instant::now();

        timeout(
            STOP_ENDS_WITHIN,
            host.stop(
                &OperatingSystemFilesystem::of_this_process().unwrap(),
                relay_that_shuts_down_at_once(),
            ),
        )
        .await
        .unwrap_or_else(|_elapsed| panic!("no end of the host's stop within {STOP_ENDS_WITHIN:?}"))
        .unwrap();

        assert_ended_at_the_shutdown_bound(started.elapsed());
        let failed_shutdowns: Vec<KeptEvent> = kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(name, _fields, _line)| *name == ROUTER_SHUTDOWN_FAILED_EVENT)
            .cloned()
            .collect();
        assert_eq!(
            failed_shutdowns,
            vec![(
                ROUTER_SHUTDOWN_FAILED_EVENT,
                Vec::new(),
                Some(router_shutdown_left_at_its_bound_line(SHUTDOWN_BOUND))
            )]
        );
    }

    #[tokio::test]
    async fn observability_decision_9_a_host_whose_topic_lagged_records_the_failure_and_goes_on_taking_payloads_with_no_rejoin()
     {
        let scratch = Scratch::new("lagged-topic");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let (report, mut recorded) = recorded_events();
        let mut host = host_with_its_loop_not_running(&scratch, report).await;
        let peer = Peer::joined_through(PEER_SEED, host.endpoint.endpoint()).await;
        presence_flood_below(FROZEN_CLOCK_MS, async |seq| {
            peer.topic
                .broadcast(&secret_key(PEER_SEED), peer_presence_at(seq))
                .await
                .unwrap();
        })
        .await;
        flood_received_by(&host.gossip).await;
        let (stop, stopped) = stopped_on_signal();
        let filesystem = OperatingSystemFilesystem::of_this_process().unwrap();
        let marker_fields =
            received_fields("presence", PEER_SEED, ("seq", PRESENCE_PAST_THE_FLOOD_SEQ));

        let (outcome, (between_the_failure_and_the_marker, accepted_marker)) =
            tokio::join!(host.serve_until(stopped, &filesystem), async {
                recorded_until(
                    &mut recorded,
                    TOPIC_FAILED,
                    |_fields| true,
                    FAILURE_RECORDED_WITHIN,
                )
                .await
                .or_fail_the_test();
                peer.topic
                    .broadcast(
                        &secret_key(PEER_SEED),
                        peer_presence_at(PRESENCE_PAST_THE_FLOOD_SEQ),
                    )
                    .await
                    .unwrap();
                let taken = recorded_until(
                    &mut recorded,
                    PAYLOAD_ACCEPTED,
                    |fields| fields == &marker_fields,
                    MARKER_ACCEPTED_AFTER_THE_FAILURE_WITHIN,
                )
                .await
                .or_fail_the_test();
                stop.send(()).unwrap();
                taken
            });
        host.stop(
            &OperatingSystemFilesystem::of_this_process().unwrap(),
            relay_that_shuts_down_at_once(),
        )
        .await
        .unwrap();

        outcome.unwrap();
        assert_eq!(accepted_marker, marker_fields);
        let rejoins: Vec<_> = between_the_failure_and_the_marker
            .iter()
            .filter(|(name, _fields)| *name == TOPIC_JOINED)
            .collect();
        assert!(rejoins.is_empty(), "{rejoins:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn observability_decisions_9_and_13_the_host_records_its_socket_and_gossip_counters_every_60_s_while_it_serves()
     {
        let scratch = Scratch::new("counters");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (record, mut recorded) = recorded_events();
        let plan = Plan {
            stopped,
            report: record,
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), (first, second)) =
            tokio::join!(run_planned(&scratch, plan, &seen), async {
                let first = crate::net::direct::tests::next_counters_snapshot(&mut recorded).await;
                let second = crate::net::direct::tests::next_counters_snapshot(&mut recorded).await;
                stop.send(()).unwrap();
                (first, second)
            });

        outcome.unwrap();
        assert_eq!(
            second.0.duration_since(first.0),
            SPEC_STATE_SNAPSHOT_INTERVAL
        );
        for (_at, fields) in [&first, &second] {
            assert!(was_taken_at(fields, INTERVAL_MOMENT), "{fields:?}");
            let names: Vec<&str> = fields.iter().map(|(name, _)| *name).collect();
            assert!(names.contains(&"socket.recv_datagrams"), "{names:?}");
            assert!(names.contains(&"gossip.neighbor_up"), "{names:?}");
        }
    }

    #[tokio::test]
    async fn observability_decisions_9_and_13_the_host_records_its_counters_once_its_handed_clock_reads_60_s_past_its_join_and_again_60_s_past_that_reading()
     {
        let scratch = Scratch::new("counters-on-the-clock");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (record, mut recorded) = recorded_events();
        let clock = StandingClock::standing_an_hour_ahead();
        let plan = Plan {
            stopped,
            report: record,
            monotonic: clock.monotonic(),
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), (before_the_first, snapshots)) =
            tokio::join!(run_planned(&scratch, plan, &seen), async {
                let mut asked = deadline_of_the_gossip_join_timeout(&clock);
                asked.insert(later_by(clock.now(), SPEC_UNREACHED_BEFORE_TOLD));
                let (before_the_first, first) = counters_snapshot_one_interval_on(
                    &clock,
                    &mut recorded,
                    "the host's first counters snapshot",
                    &mut asked,
                    |_fields| true,
                )
                .await;
                asked.insert(later_by(clock.now(), BUILT_RELAY_ANSWER_DEADLINE));
                let (_, second) = counters_snapshot_one_interval_on(
                    &clock,
                    &mut recorded,
                    "the host's second counters snapshot",
                    &mut asked,
                    |_fields| true,
                )
                .await;
                stop.send(()).unwrap();
                (before_the_first, [first, second])
            });

        outcome.unwrap();
        let counters_before_the_first: Vec<&RecordedEvent> = before_the_first
            .iter()
            .filter(|(name, _fields)| *name == STATE_COUNTERS)
            .collect();
        assert!(
            counters_before_the_first.is_empty(),
            "counters recorded before the clock read the first snapshot due: {counters_before_the_first:?}"
        );
        for snapshot in snapshots {
            assert!(was_taken_at(&snapshot, INTERVAL_MOMENT), "{snapshot:?}");
        }
    }

    /// How long a host has not reached its own relay before it says so (decision 10 of spec/what-a-person-is-told-after-an-update-and-at-a-refusal.md).
    const SPEC_UNREACHED_BEFORE_TOLD: Duration = Duration::from_secs(30);
    const OWN_RELAY_UNREACHED: &str = "transport.own_relay_unreached";
    #[cfg(feature = "relay")]
    const OWN_RELAY_EVENTS_PREFIX: &str = "transport.own_relay_";
    const RECORD_COUNTER_EVENTS_PREFIX: &str = "gossip.record_counter";
    const UNTRUSTED_CERTIFICATE: &str = "invalid peer certificate: UnknownIssuer";
    /// The web proxy a host's environment names, which nothing answers at.
    const WEB_PROXY_ADDRESS: &str = "http://proxy.estafette.invalid:3128";
    const THROUGH_THE_WEB_PROXY: &str =
        "the web proxy http://proxy.estafette.invalid:3128 that HTTPS_PROXY names";
    const ASKED_DIRECTLY: &str = "asked past every web proxy";
    /// The waiter a test expects to ask the host's clock to wake it once the host has gone unreached for its 30 s.
    const UNREACHED_WAITER: &str = "a host that has not reached its own relay";
    /// How far a test moves the host's clock off its start, so no deadline the host asks later can be taken for the one it asked then.
    #[cfg(feature = "relay")]
    const CLOCK_MOVED_OFF_THE_START: Duration = Duration::from_secs(1);
    /// How long a relay may take to answer a host that asks why it does not reach it, as built.
    const BUILT_RELAY_ANSWER_DEADLINE: Duration = Duration::from_secs(5);
    /// The longest a test waits for a host to tell of its own relay once its clock reads the time.
    const TOLD_WITHIN: Duration = Duration::from_secs(10);

    /// The question a host asks of its relay, asked for real of a server on this machine whose certificate no authority signed that estafette trusts.
    async fn certificate_of_an_untrusted_authority_met_at_every_relay() -> RelayCheck {
        let (server, _certificate) = web_server_certified_for(LOOPBACK_NAME, "").await;
        let ask = relay_check_as_a_member(
            &CaTlsConfig::embedded(),
            DnsResolver::new,
            SecretKey::generate,
        )
        .unwrap();
        Arc::new(move |_relay, web_proxy| ask(server.clone(), web_proxy))
    }

    /// The question asked of a relay whose certificate nobody trusts.
    #[cfg(feature = "relay")]
    fn certificate_untrusted_at_every_relay() -> RelayCheck {
        Arc::new(|_relay, _web_proxy| {
            Box::pin(async {
                RelayAnswer::CertificateRefused {
                    fault: CertificateFault::AuthorityNotTrusted,
                    cause: UNTRUSTED_CERTIFICATE.to_owned(),
                }
            })
        })
    }

    /// What a host says that has gone without its own relay, whose certificate nobody trusts.
    fn untrusted_certificate_line() -> String {
        format!(
            "this host does not reach itself at {DOMAIN}, so no session meets another through it until it does: {SPEC_RELAY_URL} presents a certificate signed by an authority that estafette does not trust; a web proxy that opens TLS signs with an authority of its own, which estafette trusts once SSL_CERT_FILE names a PEM file that holds it: {UNTRUSTED_CERTIFICATE}"
        )
    }

    /// The first event of the name that a run record kept, once there is one.
    async fn kept_once_told(kept: &Mutex<Vec<KeptEvent>>, told: &str) -> KeptEvent {
        found_within(TOLD_WITHIN, told, async || {
            kept.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .find(|(name, _fields, _line)| *name == told)
                .cloned()
        })
        .await
        .or_fail_the_test()
    }

    #[tokio::test]
    async fn told_after_an_update_decisions_10_and_14_a_host_that_has_not_reached_its_own_relay_30_s_after_its_start_says_so_with_the_fault_of_its_certificate()
     {
        let scratch = Scratch::new("unreached-at-its-start");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (report, kept) = events_kept();
        let clock = StandingClock::standing_an_hour_ahead();
        let plan = Plan {
            stopped,
            report,
            monotonic: clock.monotonic(),
            check_relay: certificate_of_an_untrusted_authority_met_at_every_relay().await,
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), told) = tokio::join!(run_planned(&scratch, plan, &seen), async {
            clock
                .moved_by_the_span_a_waiter_waits(UNREACHED_WAITER, SPEC_UNREACHED_BEFORE_TOLD)
                .await;
            let told = kept_once_told(&kept, OWN_RELAY_UNREACHED).await;
            stop.send(()).unwrap();
            told
        });

        outcome.unwrap();
        assert_eq!(
            told,
            (
                OWN_RELAY_UNREACHED,
                vec![
                    ("kind", serde_json::Value::from("relay")),
                    ("port", serde_json::Value::from(HTTPS_PORT)),
                    (
                        "location",
                        serde_json::Value::from(
                            LocationHash::of(&test_salt(), SPEC_RELAY_URL).hex(),
                        ),
                    ),
                    ("reason", serde_json::Value::from("certificate_refused")),
                ],
                Some(untrusted_certificate_line()),
            )
        );
    }

    #[tokio::test]
    async fn told_after_an_update_decision_10_a_host_whose_own_relay_leaves_it_waiting_says_so_5_s_after_it_asked()
     {
        let scratch = Scratch::new("left-waiting");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (report, kept) = events_kept();
        let clock = StandingClock::standing_an_hour_ahead();
        let plan = Plan {
            stopped,
            report,
            monotonic: clock.monotonic(),
            check_relay: Arc::new(|_relay, _web_proxy| Box::pin(std::future::pending())),
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), (_name, _fields, line)) =
            tokio::join!(run_planned(&scratch, plan, &seen), async {
                clock
                    .moved_by_the_span_a_waiter_waits(UNREACHED_WAITER, SPEC_UNREACHED_BEFORE_TOLD)
                    .await;
                clock
                    .moved_by_the_span_a_waiter_waits(
                        "the answer of the host's own relay",
                        BUILT_RELAY_ANSWER_DEADLINE,
                    )
                    .await;
                let told = kept_once_told(&kept, OWN_RELAY_UNREACHED).await;
                stop.send(()).unwrap();
                told
            });

        outcome.unwrap();
        assert_eq!(
            line,
            Some(format!(
                "this host does not reach itself at {DOMAIN}, so no session meets another through it until it does: {SPEC_RELAY_URL} does not answer within 5s"
            ))
        );
    }

    /// The question that a relay answers with the way it was asked.
    fn way_taken_told_by_every_relay() -> RelayCheck {
        Arc::new(|_relay, web_proxy| {
            let way_taken =
                web_proxy.map_or_else(|| ASKED_DIRECTLY.to_owned(), ToString::to_string);
            Box::pin(async { RelayAnswer::Silent(way_taken) })
        })
    }

    #[tokio::test]
    async fn told_after_an_update_decision_10_a_host_asks_its_own_relay_through_the_web_proxy_unless_the_relay_is_exempt()
     {
        for (exempt_hosts, way_taken) in [
            (None, THROUGH_THE_WEB_PROXY),
            (Some(DOMAIN), ASKED_DIRECTLY),
        ] {
            let scratch = Scratch::new("asked-through-a-web-proxy");
            scratch.configure_network();
            scratch.certify(HOST_SEED);
            let seen = Seen::default();
            let (stop, stopped) = stopped_on_signal();
            let (report, kept) = events_kept();
            let clock = StandingClock::standing_an_hour_ahead();
            let environment = |variable: Variable| match variable {
                Variable::HttpsProxy => Some(OsString::from(WEB_PROXY_ADDRESS)),
                Variable::NoProxy => exempt_hosts.map(OsString::from),
                _ => None,
            };
            let plan = Plan {
                stopped,
                report,
                monotonic: clock.monotonic(),
                check_relay: way_taken_told_by_every_relay(),
                way_out: Some(WayOut {
                    relays: vec![SPEC_RELAY_URL.parse().unwrap()],
                    way_to_relays: Arc::new(
                        WayToRelays::named_by(environment, CertificateResult::default()).unwrap(),
                    ),
                }),
                ..Plan::new(HOST_SEED)
            };

            let ((_printed, outcome), (_name, _fields, line)) =
                tokio::join!(run_planned(&scratch, plan, &seen), async {
                    clock
                        .moved_by_the_span_a_waiter_waits(
                            UNREACHED_WAITER,
                            SPEC_UNREACHED_BEFORE_TOLD,
                        )
                        .await;
                    let told = kept_once_told(&kept, OWN_RELAY_UNREACHED).await;
                    stop.send(()).unwrap();
                    told
                });

            outcome.unwrap();
            assert_eq!(
                line,
                Some(format!(
                    "this host does not reach itself at {DOMAIN}, so no session meets another through it until it does: {SPEC_RELAY_URL} does not answer: {way_taken}"
                )),
                "exempt hosts: {exempt_hosts:?}"
            );
        }
    }

    /// Waits until the host's endpoint says of its own relay that it is connected to it, or that it is not.
    #[cfg(feature = "relay")]
    async fn own_relay_connected(host: &BoundEndpoint, connected: bool) {
        found_within(
            TOLD_WITHIN,
            &format!("own relay of the host with connected: {connected}"),
            async || {
                let is_connected = host
                    .home_relay_status()
                    .get()
                    .iter()
                    .any(iroh::endpoint::RelayStatus::is_connected);
                (is_connected == connected).then_some(())
            },
        )
        .await
        .or_fail_the_test();
    }

    /// Moves the host's clock one snapshot interval on twice, by whose second snapshot the host has gone round its loop with the clock past every wait it began before.
    #[cfg(feature = "relay")]
    async fn host_gone_round_past_its_waits(clock: &StandingClock, kept: &Mutex<Vec<KeptEvent>>) {
        for _ in 0..2 {
            let snapshots = snapshots_kept(kept);
            clock.move_forward(SPEC_STATE_SNAPSHOT_INTERVAL);
            found_within(TOLD_WITHIN, "counters snapshot of the host", async || {
                (snapshots_kept(kept) > snapshots).then_some(())
            })
            .await
            .or_fail_the_test();
        }
    }

    /// How many counters snapshots a run record kept.
    #[cfg(feature = "relay")]
    fn snapshots_kept(kept: &Mutex<Vec<KeptEvent>>) -> usize {
        kept.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(name, _fields, _line)| *name == STATE_COUNTERS)
            .count()
    }

    /// A host that has reached its own relay behind a port, with the clock it runs on and the events it recorded so far.
    #[cfg(feature = "relay")]
    struct HostAtItsRelay {
        relay: RelayBehindAPort,
        endpoint: BoundEndpoint,
        clock: StandingClock,
        kept: Arc<Mutex<Vec<KeptEvent>>>,
    }

    #[cfg(feature = "relay")]
    impl HostAtItsRelay {
        /// Moves the clock on by the 30 s a host goes without its own relay before it says so, once the host waits for them.
        async fn unreached_for_30_s(&self) {
            self.clock
                .moved_by_the_span_a_waiter_waits(UNREACHED_WAITER, SPEC_UNREACHED_BEFORE_TOLD)
                .await;
        }

        /// Waits until the host has told of its own relay so many times.
        async fn told_times(&self, times: usize) {
            found_within(
                TOLD_WITHIN,
                &format!("{times} events of the host's own relay"),
                async || {
                    (told_of(&self.kept, OWN_RELAY_EVENTS_PREFIX).len() >= times).then_some(())
                },
            )
            .await
            .or_fail_the_test();
        }
    }

    /// What a host told of its own relay while the test did what it does with it, from the time the host had reached the relay.
    #[cfg(feature = "relay")]
    async fn told_by_a_host_at_its_relay(
        tag: &str,
        test: impl AsyncFnOnce(&HostAtItsRelay),
    ) -> Vec<(&'static str, Option<String>)> {
        let scratch = Scratch::new(tag);
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let relay = RelayBehindAPort::stalled().await;
        relay.answer();
        let seen = Seen::default();
        let (stop, stopped) = stopped_on_signal();
        let (report, kept) = events_kept();
        let clock = StandingClock::standing_an_hour_ahead();
        let plan = Plan {
            stopped,
            report,
            monotonic: clock.monotonic(),
            check_relay: certificate_untrusted_at_every_relay(),
            way_out: Some(relay.way_out()),
            ..Plan::new(HOST_SEED)
        };

        let ((_printed, outcome), host) = tokio::join!(run_planned(&scratch, plan, &seen), async {
            let host = HostAtItsRelay {
                relay,
                endpoint: bound_endpoint(&seen, 0).await,
                clock,
                kept,
            };
            own_relay_connected(&host.endpoint, true).await;
            host.clock.move_forward(CLOCK_MOVED_OFF_THE_START);
            test(&host).await;
            stop.send(()).unwrap();
            host
        });

        outcome.unwrap();
        told_of(&host.kept, OWN_RELAY_EVENTS_PREFIX)
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn told_after_an_update_decision_10_a_host_that_loses_its_own_relay_says_so_30_s_after_the_loss()
     {
        let told = told_by_a_host_at_its_relay("relay-lost", async |host| {
            host_gone_round_past_its_waits(&host.clock, &host.kept).await;
            assert_eq!(told_of(&host.kept, OWN_RELAY_EVENTS_PREFIX), []);
            host.relay.go_away();
            host.unreached_for_30_s().await;
            host.told_times(1).await;
        })
        .await;

        assert_eq!(
            told,
            [(OWN_RELAY_UNREACHED, Some(untrusted_certificate_line()))]
        );
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn told_after_an_update_decision_11_a_host_that_reached_its_own_relay_in_time_says_nothing_of_it()
     {
        let told = told_by_a_host_at_its_relay("reached-at-its-start", async |host| {
            host_gone_round_past_its_waits(&host.clock, &host.kept).await;
        })
        .await;

        assert_eq!(told, []);
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn told_after_an_update_decision_11_a_host_says_once_that_it_reaches_its_own_relay_again_and_tells_of_the_next_loss_too()
     {
        let told = told_by_a_host_at_its_relay("relay-back", async |host| {
            host.relay.go_away();
            host.unreached_for_30_s().await;
            host.told_times(1).await;
            host.relay.answer();
            host.told_times(2).await;
            host_gone_round_past_its_waits(&host.clock, &host.kept).await;
            host.relay.go_away();
            host.unreached_for_30_s().await;
            host.told_times(3).await;
        })
        .await;

        let unreached = (OWN_RELAY_UNREACHED, Some(untrusted_certificate_line()));
        assert_eq!(
            told,
            [
                unreached.clone(),
                (
                    "transport.own_relay_reached",
                    Some(format!(
                        "this host now reaches itself at {DOMAIN}, and sessions meet through it"
                    ))
                ),
                unreached,
            ]
        );
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn observability_decision_6_no_event_of_a_host_that_loses_and_regains_its_own_relay_writes_its_domain()
     {
        told_by_a_host_at_its_relay("relay-in-clear", async |host| {
            host.relay.go_away();
            host.unreached_for_30_s().await;
            host.told_times(1).await;
            host.relay.answer();
            host.told_times(2).await;

            for (name, fields, _line) in host
                .kept
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
            {
                assert!(
                    !format!("{fields:?}").to_lowercase().contains(DOMAIN),
                    "{name} writes the host's domain in clear: {fields:?}"
                );
            }
        })
        .await;
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn told_after_an_update_decision_11_a_loss_shorter_than_30_s_is_not_told_and_the_next_loss_waits_its_own_30_s()
     {
        let told = told_by_a_host_at_its_relay("relay-flaps", async |host| {
            host.relay.go_away();
            host.clock
                .asked_to_wake(
                    UNREACHED_WAITER,
                    later_by(host.clock.now(), SPEC_UNREACHED_BEFORE_TOLD),
                )
                .await;
            host.clock
                .move_forward(SPEC_UNREACHED_BEFORE_TOLD.saturating_sub(Duration::from_millis(1)));
            host.relay.answer();
            own_relay_connected(&host.endpoint, true).await;
            host_gone_round_past_its_waits(&host.clock, &host.kept).await;
            assert_eq!(told_of(&host.kept, OWN_RELAY_EVENTS_PREFIX), []);
            host.relay.go_away();
            host.unreached_for_30_s().await;
            host.told_times(1).await;
        })
        .await;

        assert_eq!(
            told,
            [(OWN_RELAY_UNREACHED, Some(untrusted_certificate_line()))]
        );
    }

    #[tokio::test]
    async fn spec_3_3_a_network_with_no_configuration_file_here_is_refused_before_any_key_is_made()
    {
        let scratch = Scratch::new("unconfigured");
        let seen = Seen::default();

        let (printed, outcome) = run_once(&scratch, HOST_SEED, &seen).await;

        assert_eq!(printed, "");
        assert_eq!(
            outcome.unwrap_err().to_string(),
            format!(
                "network {NETWORK} has no configuration file here: run `mkdir -p -m 700 '{directory}'` and copy {NETWORK}.toml there from where the network was made, leaving {NETWORK}.owner.key where it is",
                directory = scratch.config_file().parent().unwrap().display()
            )
        );
        assert!(!scratch.key_file().exists());
    }

    /// A standard output that is a file on a full disk, which takes nothing.
    struct OutputOnAFullDisk;

    impl Write for OutputOnAFullDisk {
        fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::StorageFull.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn spec_3_14_a_host_whose_address_line_standard_output_does_not_take_says_so_and_goes_on()
    {
        let scratch = Scratch::new("address-line-not-taken");
        scratch.configure_network();
        let (report, kept) = events_kept();
        let plan = Plan {
            report,
            ..Plan::new(HOST_SEED)
        };

        let outcome = run(
            command_for(DOMAIN),
            &scratch.directories,
            &OperatingSystemFilesystem::of_this_process().unwrap(),
            None,
            plan.effects(&Seen::default()),
            &mut OutputOnAFullDisk,
        )
        .await;

        let refusal = outcome.unwrap_err().to_string();
        assert!(refusal.contains("holds no certificate"), "{refusal}");
        assert!(
            refusal.contains(spec_host_line(HOST_SEED).trim_end()),
            "{refusal}"
        );
        assert_eq!(
            *kept.lock().unwrap(),
            [(
                "process.host_line_not_written",
                Vec::new(),
                Some(
                    "cannot write the host address line: no storage space; the host goes on"
                        .to_owned()
                )
            )]
        );
    }

    #[tokio::test]
    async fn spec_3_3_a_record_counter_file_that_is_not_a_decimal_integer_and_one_newline_is_refused_before_serving()
     {
        let scratch = Scratch::new("bad-counter");
        scratch.configure_network();
        scratch.certify(HOST_SEED);
        let counter_file = scratch
            .directories
            .infrastructure_last_record_timestamp_file(&NETWORK.parse().unwrap());
        let seen = Seen::default();

        for unreadable in ["", "\n", "12", "+12\n", "12 \n", "twelve\n"] {
            fs::write(&counter_file, unreadable).unwrap();

            let (_printed, outcome) = run_once(&scratch, HOST_SEED, &seen).await;

            assert!(
                outcome
                    .unwrap_err()
                    .to_string()
                    .contains("the last record counter must be a decimal integer")
            );
        }
        assert!(seen.relay_sites.lock().unwrap().is_empty());
    }

    #[derive(Debug, clap::Parser)]
    struct InfrastructureArguments {
        #[command(subcommand)]
        command: InfrastructureCommand,
    }

    fn parsed_domain(domain: &str) -> Result<String, clap::Error> {
        use clap::Parser;
        InfrastructureArguments::try_parse_from([
            "estafette",
            SPEC_COMMAND_NAME,
            NETWORK,
            SPEC_BIND_ADDRESS_TEXT,
            domain,
        ])
        .map(|arguments| match arguments.command {
            InfrastructureCommand::RunInfrastructure { domain, .. } => {
                domain.wire_url.as_str().to_owned()
            }
        })
    }

    #[test]
    fn spec_3_14_the_domain_is_refused_unless_it_is_the_whole_host_of_a_relay_url_within_128_bytes()
    {
        let longest = format!(
            "{}.{}",
            "a".repeat(LONGEST_LABEL),
            "b".repeat(LONGEST_DOMAIN - LONGEST_LABEL - 1)
        );
        let one_over = format!("{longest}c");

        assert_eq!(parsed_domain(DOMAIN).unwrap(), SPEC_RELAY_URL);
        assert_eq!(
            parsed_domain(&longest).unwrap().len(),
            wire::MAX_RELAY_URL_BYTES
        );
        for refused in [
            one_over.as_str(),
            "Relay-A.estafette.invalid",
            "relay-a.estafette.invalid:8443",
            "relay-a.estafette.invalid/path",
            "user@relay-a.estafette.invalid",
            "192.0.2.7",
            "[2001:db8::7]",
            "",
        ] {
            assert_eq!(
                parsed_domain(refused).unwrap_err().kind(),
                clap::error::ErrorKind::ValueValidation
            );
        }
    }

    #[test]
    fn spec_3_13_the_help_of_run_infrastructure_says_what_each_of_its_three_inputs_is() {
        use clap::CommandFactory;
        let mut arguments = InfrastructureArguments::command();
        let command = arguments.find_subcommand_mut(SPEC_COMMAND_NAME).unwrap();

        let described: Vec<(String, String)> = command
            .get_positionals()
            .map(|input| {
                let help = input
                    .get_help()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                (input.get_id().to_string(), help)
            })
            .collect();

        assert_eq!(
            described,
            [
                ("network".to_owned(), NETWORK_INPUT_HELP.to_owned()),
                (
                    "bind_address".to_owned(),
                    BIND_ADDRESS_INPUT_HELP.to_owned()
                ),
                ("domain".to_owned(), DOMAIN_INPUT_HELP.to_owned()),
            ]
        );
    }

    /// Requires the rendered long help of the command to hold each of the statements.
    #[track_caller]
    fn assert_the_help_says(statements: &[&str]) {
        use clap::CommandFactory;
        let mut arguments = InfrastructureArguments::command();

        let help = arguments
            .find_subcommand_mut(SPEC_COMMAND_NAME)
            .unwrap()
            .render_long_help()
            .to_string();

        let unsaid: Vec<&&str> = statements
            .iter()
            .filter(|statement| !help.contains(**statement))
            .collect();
        assert_eq!(unsaid, Vec::<&&str>::new(), "{help}");
    }

    #[test]
    fn host_behind_a_proxy_decision_7_the_help_says_what_the_option_does_and_what_the_proxy_must_do()
     {
        assert_the_help_says(&SPEC_BEHIND_PROXY_HELP_STATEMENTS);
    }

    #[test]
    fn the_program_keeps_no_identity_file_point_11_the_help_is_true_of_every_way_to_the_network() {
        assert_the_help_says(&HELP_ON_EACH_WAY_TO_THE_NETWORK);
    }
}
